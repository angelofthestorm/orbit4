use crate::log;
use std::collections::BTreeSet;
use std::ffi::c_void;
use std::io::{BufRead, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::Sender;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[link(name = "ntdll")]
extern "system" {
    fn NtSuspendProcess(process: *mut c_void) -> i32;
    fn NtResumeProcess(process: *mut c_void) -> i32;
}
#[link(name = "kernel32")]
extern "system" {
    fn CreateJobObjectW(sec: *const c_void, name: *const u16) -> *mut c_void;
    fn SetInformationJobObject(job: *mut c_void, class: u32, info: *const c_void, n: u32) -> i32;
    fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
    fn GlobalMemoryStatusEx(s: *mut [u64; 8]) -> i32;
}

struct Host { child: Child, to: Sender<String>, asleep: bool, used: Instant, clients: BTreeSet<u32> }
static HOST: Mutex<Option<Host>> = Mutex::new(None);
static READY: AtomicBool = AtomicBool::new(false);
static SCREEN: AtomicU64 = AtomicU64::new(0);
static OPEN: AtomicU32 = AtomicU32::new(0);
static HELD: AtomicU32 = AtomicU32::new(0);

static GAME: Mutex<(Option<(std::path::PathBuf, String)>, bool)> = Mutex::new((None, false));
pub fn game(dump: &std::path::Path, title: &str) {
    let mut g = GAME.lock().unwrap();
    g.0 = Some((dump.into(), title.into()));
    if g.1 { start(dump, title); }
}
pub fn wanted() {
    let mut g = GAME.lock().unwrap();
    if std::mem::replace(&mut g.1, true) { return; }
    if let Some((dump, title)) = &g.0 { start(dump, title); }
}
fn start(dump: &std::path::Path, title: &str) {
    if !crate::entry::ours() || std::env::args().any(|a| a == "--no-keyboard" || a == "--software") { return; }
    let mut m = [0u64; 8];
    m[0] = 64;
    if unsafe { GlobalMemoryStatusEx(&mut m) } != 0 && m[2] < 5 << 30 { log!("keyboard: too little memory free for the console's own"); return; }
    if let Err(e) = begin(dump, title) { log!("keyboard: the console's own cannot be started ({e})"); }
}
fn begin(dump: &std::path::Path, title: &str) -> std::io::Result<()> {
    let folder = std::path::Path::new("runtime/keyboard");
    std::fs::create_dir_all(folder.join("runtime"))?;
    let _ = std::fs::copy("runtime/registry.txt", folder.join("runtime/registry.txt"));
    const BELOW_NORMAL: u32 = 0x4000;
    let mut child = Command::new(std::env::current_exe()?).arg(std::path::absolute(dump)?).args(["--no-window", "--quick"])
        .args(crate::sound::MUTE.load(Relaxed).then_some("--mute")).args(crate::sound::RECORD.load(Relaxed).then_some("--record"))
        .current_dir(std::path::absolute(folder)?).env("ORBIT4_KEYBOARD", title).env("ORBIT4_KEYBOARD_FOR", std::process::id().to_string())
        .creation_flags(BELOW_NORMAL).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        let mut limits = [0u64; 18];
        limits[2] = 0x2000;
        SetInformationJobObject(job, 9, limits.as_ptr() as _, 144);
        if AssignProcessToJobObject(job, child.as_raw_handle() as _) == 0 { log!("keyboard: the menu beside the game is not tied to it"); }
    }
    let (mut input, output) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
    let (to, lines) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || for l in lines { if input.write_all(format!("{l}\n").as_bytes()).and_then(|_| input.flush()).is_err() { break; } });
    log!("keyboard: a menu starts beside the game (process {})", child.id());
    *HOST.lock().unwrap() = Some(Host { child, to, asleep: false, used: Instant::now(), clients: BTreeSet::new() });
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(output).lines() {
            let Ok(line) = line else { break };
            let w: Vec<&str> = line.split_whitespace().collect();
            match w.as_slice() {
                ["answer", id, ..] => crate::shell::answered(id, line.splitn(3, ' ').nth(2).unwrap_or("")),
                ["screen", h] => SCREEN.store(u64::from_str_radix(h, 16).unwrap_or(0), Relaxed),
                ["ready"] if !READY.load(Relaxed) => {
                    while crate::entry::busy() { std::thread::sleep(Duration::from_millis(100)); }
                    if SCREEN.load(Relaxed) == 0 { log!("keyboard: the menu shares no picture"); break; }
                    if let Some(h) = HOST.lock().unwrap().as_mut() { h.used = Instant::now(); }
                    READY.store(true, Relaxed);
                    crate::entry::native(true);
                    log!("keyboard: the console's own is ready");
                }
                _ => {}
            }
        }
        log!("keyboard: the menu beside the game is gone; the text box takes over");
        READY.store(false, Relaxed);
        crate::entry::native(false);
        closed();
        if let Some(mut h) = HOST.lock().unwrap().take() { let _ = h.child.kill(); }
    });
    std::thread::spawn(|| loop {
        std::thread::sleep(Duration::from_millis(500));
        let mut g = HOST.lock().unwrap();
        let Some(h) = g.as_mut() else { return };
        if READY.load(Relaxed) && !h.asleep && h.clients.is_empty() && h.used.elapsed() > Duration::from_secs(3) {
            h.asleep = true;
            unsafe { NtSuspendProcess(h.child.as_raw_handle() as _); }
        }
    });
    Ok(())
}
pub fn say(line: String) {
    let mut g = HOST.lock().unwrap();
    let Some(h) = g.as_mut() else { return };
    h.used = Instant::now();
    if h.asleep { h.asleep = false; unsafe { NtResumeProcess(h.child.as_raw_handle() as _); } }
    let _ = h.to.send(line);
}
pub fn serves() -> bool { crate::shell::GAME.load(Relaxed) || READY.load(Relaxed) }
pub fn connected(client: u32) { if let Some(h) = HOST.lock().unwrap().as_mut() { h.clients.insert(client); } }
pub fn left(client: u32) {
    if let Some(h) = HOST.lock().unwrap().as_mut() { h.clients.remove(&client); h.used = Instant::now(); }
    if OPEN.load(Relaxed) == client { closed(); }
}
pub fn open() -> bool { OPEN.load(Relaxed) != 0 }
pub fn overlay() -> u64 { if open() { SCREEN.load(Relaxed) } else { 0 } }
pub fn called(client: u32, method: u32, status: Option<u32>) {
    if !READY.load(Relaxed) { return; }
    match (method, status) {
        (4, None) | (2, Some(1)) => if OPEN.swap(client, Relaxed) == 0 { HELD.store(crate::pad::buttons_now(), Relaxed); log!("keyboard: opened"); },
        (2, Some(_)) => closed(),
        _ => {}
    }
}
fn closed() {
    if OPEN.swap(0, Relaxed) == 0 { return; }
    log!("keyboard: closed");
    crate::entry::hold();
    say("pad 0 80808080 0".into());
}
pub fn pad(buttons: u32, sticks: [u8; 4], triggers: [u8; 2]) {
    let held = HELD.load(Relaxed) & buttons;
    HELD.store(held, Relaxed);
    say(format!("pad {:x} {:x} {:x}", buttons & !held & !crate::pad::PS, u32::from_le_bytes(sticks), triggers[0] as u32 | (triggers[1] as u32) << 8));
}

pub fn serving() -> Option<&'static str> {
    static V: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    V.get_or_init(|| if crate::shell::helper().is_some() { None } else { std::env::var("ORBIT4_KEYBOARD").ok() }).as_deref()
}
pub fn sound(open: bool) {
    if serving().is_none() { return; }
    static TURN: AtomicU32 = AtomicU32::new(0);
    let turn = TURN.fetch_add(1, Relaxed) + 1;
    if open { crate::sound::QUIET.store(false, Relaxed); return; }
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(800));
        if TURN.load(Relaxed) == turn { crate::sound::QUIET.store(true, Relaxed); }
    });
}
static SEEN: AtomicBool = AtomicBool::new(false);
pub fn waiting() -> bool { serving().is_some() && !SEEN.load(Relaxed) }
pub fn seen() {
    if SEEN.swap(true, Relaxed) { return; }
    std::thread::spawn(|| { std::thread::sleep(Duration::from_secs(4)); if let Some(t) = serving() { crate::shell::adopt(t); } });
}
pub fn tell(line: &str) {
    let mut o = std::io::stdout().lock();
    let _ = writeln!(o, "{line}");
    let _ = o.flush();
}
pub fn serve() {
    crate::sound::NO_MUSIC.store(true, Relaxed);
    crate::sound::QUIET.store(true, Relaxed);
    std::thread::spawn(|| {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            let w: Vec<&str> = line.split_whitespace().collect();
            match w.as_slice() {
                ["ask", id, ..] => {
                    let (id, q) = (id.to_string(), line.splitn(3, ' ').nth(2).unwrap_or("").to_string());
                    std::thread::spawn(move || tell(&format!("answer {id} {}", crate::ipmi::serve_remote(&q))));
                }
                ["pad", b, s, t] => {
                    let n = |x: &str| u32::from_str_radix(x, 16).unwrap_or(0);
                    crate::pad::given(n(b), n(s).to_le_bytes(), [n(t) as u8, (n(t) >> 8) as u8]);
                }
                _ => {}
            }
        }
        log!("-- stopped: the game is gone --");
        crate::kernel::finish(0)
    });
}
