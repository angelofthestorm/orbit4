mod ajm;
mod appdb;
mod crypto;
mod inflate;
mod pkg;
mod pup;
mod pkg_keys;
mod pkg_names;
mod atrac9;
mod compositor;
mod cpu;
mod entry;
mod fs;
mod gcn;
mod ipmi;
mod kernel;
mod keyhost;
mod linker;
mod local;
mod managed;
mod mem;
mod net;
mod nid;
mod offer;
mod shaders;
mod registry;
mod sound;
mod splash;
mod pad;
mod raster;
mod sync;
mod texture;
mod gpu;
mod heap;
mod threads;
mod win;
mod signal;
mod user;
mod videoout;
mod savedata;
mod window;
mod shell;
#[global_allocator]
static HEAP: heap::Heap = heap::Heap;
use std::path::PathBuf;

#[macro_export]
macro_rules! log { ($($a:tt)*) => { $crate::kernel::log_line(&format!($($a)*)) } }

fn main() {
    if let Some(pid) = std::env::var("ORBIT4_AFTER").ok().and_then(|p| p.parse::<u32>().ok()) {
        std::env::remove_var("ORBIT4_AFTER");
        unsafe {
            let h = win::OpenProcess(0x0010_0000, 0, pid);
            if !h.is_null() { win::WaitForSingleObject(h, 15_000); win::CloseHandle(h); }
        }
    }
    if let Err(e) = run() { kernel::log_flush(); eprintln!("error: {e}"); std::process::exit(1); }
}
fn copy(from: &PathBuf, to: &PathBuf) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        if e.file_type()?.is_dir() { copy(&e.path(), &to.join(e.file_name()))?; } else { std::fs::copy(e.path(), to.join(e.file_name()))?; }
    }
    Ok(())
}
fn factory_reset() -> Result<(), String> {
    let when = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let old = PathBuf::from(format!("runtime/before-reset-{when}"));
    for f in ["fs", "users.txt", "registry.txt"] {
        let from = PathBuf::from("runtime").join(f);
        if !from.exists() { continue; }
        std::fs::create_dir_all(&old).map_err(|e| e.to_string())?;
        std::fs::rename(&from, old.join(f)).map_err(|e| format!("{} cannot be moved ({e}); is the emulator still open?", from.display()))?;
        println!("{} is now in {}", from.display(), old.display());
    }
    Ok(())
}
fn firmware() -> PathBuf { std::env::var_os("ORBIT4_FIRMWARE").map_or("firmware".into(), PathBuf::from) }
fn prepare_storage(dump: &PathBuf) -> Result<(), String> {
    if !PathBuf::from("runtime/fs/system/priv/mms/app.db").exists() {
        if PathBuf::from("factory/fs/system/priv/mms/app.db").exists() {
            copy(&PathBuf::from("factory/fs"), &PathBuf::from("runtime/fs")).map_err(|e| format!("factory/fs cannot be copied ({e})"))?;
        } else {
            println!("first start: preparing the console's storage from the firmware");
            let (apps, tiles) = appdb::create_storage(&PathBuf::from("runtime/fs"), dump).map_err(|e| format!("the console's storage cannot be prepared: {e}"))?;
            println!("storage ready: {apps} system apps, {tiles} tiles");
        }
    }
    for d in ["user/home", "user/app", "user/appmeta", "system/priv/home", "system_data/priv", "mnt/savedlist"] { let _ = std::fs::create_dir_all(PathBuf::from("runtime/fs").join(d)); }
    Ok(())
}
fn run() -> Result<(), String> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    local::init();
    if a.iter().any(|x| x == "--from-menu") { shell::start_game_side(); }
    if shell::helper().is_some() { shell::start_helper_side(); }
    if keyhost::serving().is_some() { keyhost::serve(); }
    if a.iter().any(|x| x == "--factory-reset") { factory_reset()?; }
    if let Some(i) = a.iter().position(|x| x == "--install-firmware") {
        let files: Vec<PathBuf> = a[i + 1..].iter().map(PathBuf::from).collect();
        if files.is_empty() { return Err("usage: orbit4 --install-firmware <PS4UPDATE1.PUP.dec> <PS4UPDATE2.PUP.dec>".into()); }
        let _ = std::fs::create_dir_all("runtime");
        let _alone = appdb::hold("runtime/console.lock").ok_or("the home menu is running; close it first")?;
        let r = pup::install(&files, &PathBuf::from("."), &firmware(), &|_| {})?;
        println!("firmware installed: {} files, {} programs", r.files, r.programs);
        return Ok(());
    }
    if let Some(i) = a.iter().position(|x| x == "--unpack-firmware") {
        let (out, files) = a[i + 1..].split_first().filter(|x| !x.1.is_empty()).ok_or("usage: orbit4 --unpack-firmware <new folder> <PS4UPDATE1.PUP.dec> <PS4UPDATE2.PUP.dec>")?;
        let out = PathBuf::from(out);
        if out.exists() { return Err(format!("{} exists already; choose a new folder", out.display())); }
        let files: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
        let r = pup::unpack(&pup::with_partner(&files), &out, &|_| {})?;
        println!("version {}: {} files in {}, {} of {} programs encrypted", r.version.as_deref().unwrap_or("unknown"), r.files, r.folders.join(" and "), r.encrypted, r.programs);
        return Ok(());
    }
    if let Some(i) = a.iter().position(|x| x == "--install") {
        prepare_storage(&firmware())?;
        let busy = appdb::hold("runtime/installing.lock");
        let r = pkg::install_cli(&a[i + 1..]);
        drop(busy);
        if appdb::hold("runtime/console.lock").is_none() { println!("  the running home menu adds it now"); return r; }
        return appdb::register(&PathBuf::from("runtime/fs"), |m| println!("  {m}")).and(r);
    }
    if a.iter().any(|x| x == "--register") { prepare_storage(&firmware())?; return appdb::register(&PathBuf::from("runtime/fs"), |m| println!("{m}")); }
    let dump = PathBuf::from(a.first().ok_or("usage: orbit4 <ps4fs folder> [/guest/program] [--trace] [--seconds N] [--quick] [--record] [--no-window] [--press 95:right,96:cross,98:shot]")?);
    let game = a.iter().position(|x| x == "--game").and_then(|i| a.get(i + 1)).cloned();
    if game.is_some() { user::DIRECT.store(true, std::sync::atomic::Ordering::Relaxed); }
    let prog = match &game {
        Some(t) => format!("/user/app/{t}/eboot.bin"),
        None => a.get(1).filter(|s| s.starts_with('/')).cloned().unwrap_or("/system_ex/app/NPXS20001/eboot.bin".into()),
    };
    if let Some(t) = &game {
        if !PathBuf::from("runtime/fs/user/app").join(t).join("eboot.bin").exists() {
            return Err(format!("{t} is not installed; install it first with: orbit4 --install <game.pkg> [<update.pkg>]"));
        }
        if pkg::incomplete(&PathBuf::from("runtime/fs"), t) { return Err(format!("the installation of {t} was interrupted; install it again")); }
    }
    kernel::TRACE.store(a.iter().any(|x| x == "--trace"), std::sync::atomic::Ordering::Relaxed);
    if let Some(v) = a.iter().position(|x| x == "--catch").and_then(|i| a.get(i + 1)) {
        let (code, only) = v.split_once('@').map_or((v.as_str(), None), |(c, m)| (c, Some(m.to_string())));
        cpu::CATCH.store(u32::from_str_radix(code.trim_start_matches("0x"), 16).map_err(|_| "--catch needs a hexadecimal code")?, std::sync::atomic::Ordering::Relaxed);
        if let Some(m) = only { let _ = cpu::CATCH_IN.set(m); }
    }
    raster::card::MODE.store(if a.iter().any(|x| x == "--software") { 0 } else if a.iter().any(|x| x == "--compare") { 2 } else { 1 }, std::sync::atomic::Ordering::Relaxed);
    let app0 = std::env::var("ORBIT4_APP0").unwrap_or_else(|_| prog.rsplit_once('/').unwrap().0.to_string());
    let _ = fs::ROOTS.set(fs::Roots { dump: dump.clone(), overlay: PathBuf::from("runtime/fs"), app0: app0.clone() });
    if let Some(i) = a.iter().position(|x| x == "--at9") {
        let (from, to) = (a.get(i + 1).ok_or("--at9 needs two files")?, a.get(i + 2).ok_or("--at9 needs two files")?);
        return std::fs::write(to, atrac9::file(from).ok_or("cannot decode")?).map_err(|e| e.to_string());
    }
    prepare_storage(&dump)?;
    for f in ["priv/mms/dbr.db-err", "priv/mms/app.db-corrupt", "priv/mms/notification.db-corrupt", "priv/mms/addcont.db-corrupt", "priv/nui_data/voice/voice_gnd_gametitle.db-corrupt", "common/mms/av_content.db-corrupt"] {
        let _ = std::fs::remove_file(PathBuf::from("runtime/fs/system").join(f));
    }
    if game.is_none() && shell::helper().is_none() {
        let fs = PathBuf::from("runtime/fs");
        match appdb::complete_system(&fs, &dump) { Ok(0) => {} Ok(n) => log!("app list: completed {n} system apps"), Err(e) => log!("app list: {e}") }
        match appdb::hold("runtime/console.lock") {
            Some(f) => { if let Err(e) = appdb::register(&fs, |m| log!("app list: {m}")) { log!("app list: {e}"); } std::mem::forget(f); appdb::watch(fs); }
            None => log!("app list: another Orbit4 console is running from this folder; it keeps the list"),
        }
    }
    std::panic::set_hook(Box::new(|i| { kernel::log_line(&format!("emulator bug: {i}")); kernel::log_flush(); }));
    mem::init()?;
    cpu::init();
    sync::start_kicker();
    if let Some(t) = &game {
        let ov = PathBuf::from("runtime/fs/user");
        for (h, g) in [(ov.join("patch").join(t).join("sce_module"), "/app0/sce_module"), (ov.join("app").join(t).join("sce_module"), "/app0/sce_module"),
                       (ov.join("patch").join(t).join("prx"), "/app0/prx"), (ov.join("app").join(t).join("prx"), "/app0/prx"),
                       (ov.join("patch").join(t), "/app0"), (ov.join("app").join(t), "/app0")] {
            linker::add_dir(h, g);
        }
    }
    for d in ["/system/common/lib", "/system/priv/lib", "/system_ex/common_ex/lib", "/system_ex/priv_ex/lib", app0.as_str()] {
        linker::add_dir(dump.join(&d[1..]), d);
    }
    let host = fs::resolve(&prog).ok_or(format!("{prog} is not in the dump"))?;
    linker::load_tree(&host, &prog)?;
    linker::summary();
    let (entry, start, param) = {
        let w = linker::WORLD.read().unwrap();
        let k = w.mods.iter().find(|m| m.name.starts_with("libkernel")).ok_or("libkernel was not loaded")?;
        (w.mods[0].entry, k.entry, w.mods[0].proc_param)
    };
    if param.0 != 0 { log!("program built for system software {:#x}", unsafe { *((param.0 + 16) as *const u32) }); }

    const STACK: u64 = 0x200_0000;
    let stack = mem::map(0, STACK, 3, 0, false, "main stack").ok_or("no memory for stack")?;
    let top = stack + STACK - 0x1000;
    let name = top + 0x800;
    unsafe { std::ptr::copy_nonoverlapping(prog.as_ptr(), name as *mut u8, prog.len()); }
    let mut argv = vec![name];
    let mut free = name + prog.len() as u64 + 1;
    for (i, _) in a.iter().enumerate().filter(|(_, x)| *x == "--arg") {
        let Some(s) = a.get(i + 1) else { break };
        if free + s.len() as u64 + 1 >= stack + STACK { return Err("the program's arguments are too long".into()); }
        unsafe { std::ptr::copy_nonoverlapping(s.as_ptr(), free as *mut u8, s.len()); }
        argv.push(free);
        free += s.len() as u64 + 1;
    }
    let mut words = vec![argv.len() as u64];
    words.extend(argv);
    words.extend([0, 0,  3, 0, 6, 0x4000, 9, entry, 7, 0, 0, 0]);
    if let Ok(s) = std::env::var("ORBIT4_SOCKET") { kernel::give(&s).ok_or("the socket to the parent program is gone")?; }
    for (i, w) in words.iter().enumerate() { unsafe { *((top + i as u64 * 8) as *mut u64) = *w; } }
    kernel::set_main_stack(stack, STACK);

    if a.iter().any(|x| x == "--record") { sound::RECORD.store(true, std::sync::atomic::Ordering::Relaxed); }
    if a.iter().any(|x| x == "--quick") || game.is_some() { user::QUICK.store(true, std::sync::atomic::Ordering::Relaxed); pad::assign(user::USER); }
    pad::start(a.iter().position(|x| x == "--press").and_then(|i| a.get(i + 1)).cloned());
    if keyhost::serving().is_some() { sound::MUTE.store(a.iter().any(|x| x == "--mute"), std::sync::atomic::Ordering::Relaxed); }
    else if a.iter().any(|x| x == "--no-window") { sound::MUTE.store(true, std::sync::atomic::Ordering::Relaxed); } else if !shell::GAME.load(std::sync::atomic::Ordering::Relaxed) { window::open(); }
    kernel::watch();
    let rested = game.is_none() && shell::helper().is_none() && shell::after_rest();
    if rested || !a.iter().any(|x| x == "--quick") && game.is_none() && shell::helper().is_none() { splash::start(); }
    shell::running();
    if let Some(t) = &game { keyhost::game(&dump, t); }
    log!("starting {prog}: libkernel {} then {}", linker::describe(start), linker::describe(entry));
    let h = cpu::spawn(cpu::Start { entry: start, rdi: top, rsi: 0, sp: top - 8, fs: 0, tid: kernel::MAIN_TID });
    let secs = a.iter().position(|x| x == "--seconds").and_then(|i| a.get(i + 1)).and_then(|s| s.parse::<u32>().ok());
    unsafe { win::WaitForSingleObject(h, secs.map_or(u32::MAX, |s| s * 1000)); }
    log!("\n-- stopped: time limit reached or main thread exited --");
    kernel::finish(0)
}
