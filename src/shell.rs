use std::io::{BufRead, Write};
use std::os::windows::io::AsRawHandle;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Sender;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::Mutex;

pub static GAME: AtomicBool = AtomicBool::new(false);
static RUNNING: Mutex<Option<Game>> = Mutex::new(None);
struct Game { title: String, process: Process, to: Sender<String>, pipes: [usize; 2], suspended: bool, closing: bool }
struct Process { id: u32, handle: std::os::windows::io::OwnedHandle }
impl Process {
    fn raw(&self) -> *mut std::ffi::c_void { self.handle.as_raw_handle() as _ }
    fn ended(&self) -> bool { unsafe { crate::win::WaitForSingleObject(self.raw(), 0) == 0 } }
    fn wait(&self) { unsafe { crate::win::WaitForSingleObject(self.raw(), u32::MAX); } }
    fn kill(&self) { unsafe { crate::win::TerminateProcess(self.raw(), 1); } }
}
#[link(name = "ntdll")]
extern "system" {
    fn NtSuspendProcess(process: *mut std::ffi::c_void) -> i32;
    fn NtResumeProcess(process: *mut std::ffi::c_void) -> i32;
}

pub fn in_front() -> bool { GAME.load(Relaxed) || !game_has_controller() }

static HELPER: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
pub fn helper() -> Option<&'static str> { HELPER.get_or_init(|| std::env::var("ORBIT4_HELPER").ok()).as_deref() }
pub fn pid() -> u32 { if helper().is_some() { std::process::id() } else { 1000 } }
static HELPERS: Mutex<Vec<Child>> = Mutex::new(vec![]);
pub fn start_helper(path: &str, args: &[String], fd: i32) -> u32 {
    const FAILED: u32 = 0x8094_0005;
    let name = path.rsplit('/').next().unwrap_or("helper").trim_end_matches(".self").to_string();
    if crate::fs::resolve(path).is_none() { crate::log!("shell: {path} does not exist"); return FAILED; }
    let (Some(roots), Ok(exe), Some(end)) = (crate::fs::ROOTS.get(), std::env::current_exe(), crate::kernel::pair_end(fd)) else { crate::log!("shell: {name} cannot be started with descriptor {fd}"); return FAILED };
    let mut cmd = Command::new(exe);
    cmd.arg(&roots.dump).arg(path).args(["--no-window", "--quick"]);
    for a in args { cmd.arg("--arg").arg(a); }
    if std::env::var("ORBIT4_TRACE_HELPER").is_ok_and(|n| n == name) { cmd.arg("--trace"); }
    cmd.env("ORBIT4_HELPER", &name).env("ORBIT4_PARENT", std::process::id().to_string()).env("ORBIT4_APP0", &roots.app0).env("ORBIT4_SOCKET", end.text());
    match cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
        Ok(c) => {
            let id = c.id();
            crate::log!("shell: started {name} {args:?} (process {id})");
            HELPERS.lock().unwrap().push(c);
            std::thread::spawn(move || while end.holder() != id && HELPERS.lock().unwrap().iter_mut().any(|c| c.id() == id && c.try_wait().ok().flatten().is_none()) { std::thread::sleep(std::time::Duration::from_millis(50)); });
            id
        }
        Err(e) => { crate::log!("shell: {name} could not be started ({e})"); FAILED }
    }
}
pub fn stop_helper(id: u32) -> bool {
    HELPERS.lock().unwrap().iter_mut().find(|c| c.id() == id).is_some_and(|c| { crate::log!("shell: ending process {id}"); c.kill().is_ok() })
}
pub fn start_helper_side() {
    let Some(parent) = std::env::var("ORBIT4_PARENT").ok().and_then(|p| p.parse::<u32>().ok()) else { return };
    std::thread::spawn(move || unsafe {
        let h = crate::win::OpenProcess(0x0010_0000, 0, parent);
        if !h.is_null() { crate::win::WaitForSingleObject(h, u32::MAX); }
        crate::log!("-- stopped: the program that started this one ended --");
        crate::kernel::finish(0)
    });
}

pub fn file(name: &str) -> String {
    if let Some(h) = helper() { return match name.rsplit_once('.') { Some((a, b)) => format!("runtime/{a}-{h}.{b}"), None => format!("runtime/{name}-{h}") }; }
    if !GAME.load(Relaxed) { return format!("runtime/{name}"); }
    match name.rsplit_once('.') { Some((a, b)) => format!("runtime/{a}-game.{b}"), None => format!("runtime/{name}-game") }
}

pub fn start_game_side() {
    GAME.store(true, Relaxed);
    std::thread::spawn(|| {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if let Some(rest) = line.strip_prefix("answer ") {
                let (id, a) = rest.split_once(' ').unwrap_or((rest, ""));
                answered(id, a);
                continue;
            }
            let w: Vec<&str> = line.split_whitespace().collect();
            match w.as_slice() {
                ["quit"] => { crate::log!("-- stopped: closed from the menu --"); crate::kernel::finish(0) }
                ["play"] => crate::shaders::skip(),
                ["mute", m] => crate::sound::QUIET.store(*m == "1", Relaxed),
                ["pad", b, s, t] => {
                    let n = |x: &str| u32::from_str_radix(x, 16).unwrap_or(0);
                    crate::pad::given(n(b), n(s).to_le_bytes(), [n(t) as u8, (n(t) >> 8) as u8]);
                }
                _ => {}
            }
        }
        crate::log!("-- stopped: the menu closed --");
        crate::kernel::finish(0)
    });
}
pub fn tell_menu(line: &str) {
    if !GAME.load(Relaxed) { return; }
    let mut o = std::io::stdout().lock();
    let _ = writeln!(o, "{line}");
    let _ = o.flush();
}
pub fn answered(id: &str, a: &str) { if let Some(s) = ASKS.lock().unwrap().remove(&u32::from_str_radix(id, 16).unwrap_or(0)) { let _ = s.send(a.to_string()); } }
static ASKS: Mutex<std::collections::BTreeMap<u32, Sender<String>>> = Mutex::new(std::collections::BTreeMap::new());
pub fn ask(q: &str) -> String {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    let id = NEXT.fetch_add(1, Relaxed);
    let (tx, rx) = std::sync::mpsc::channel();
    ASKS.lock().unwrap().insert(id, tx);
    if GAME.load(Relaxed) { tell_menu(&format!("ask {id:x} {q}")); } else { crate::keyhost::say(format!("ask {id:x} {q}")); }
    let a = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap_or_default();
    ASKS.lock().unwrap().remove(&id);
    a
}
pub fn running() { tell_menu("running"); }
pub fn screen(handle: u64) { crate::log!("shell: pictures shared as {handle:#x}"); let l = format!("screen {handle:x}"); if GAME.load(Relaxed) { tell_menu(&l) } else { crate::keyhost::tell(&l) } }

pub const GAME_APP: u32 = 0x6000_0100;
const MENU_APP: u32 = 0x6000_0001;
pub const GAME_PID: u32 = 1001;
pub mod event {
    pub const LAUNCH_START: u32 = 1;
    pub const LAUNCH_END: u32 = 2;
    pub const KILL_START: u32 = 3;
    pub const KILL_END: u32 = 4;
    pub const SUSPENDING: u32 = 5;
    pub const SUSPENDED: u32 = 6;
    pub const RESUMING: u32 = 7;
    pub const RESUMED: u32 = 8;
    pub const FOCUS_START: u32 = 0x1001;
    pub const FOCUS_END: u32 = 0x1002;
}
fn tell(kind: u32, title: &str) { tell_app(kind, title, GAME_APP) }
fn tell_app(kind: u32, title: &str, app: u32) { tell_all(kind, title, app, 0, u32::MAX) }
fn tell_all(kind: u32, title: &str, app: u32, error: u32, existing: u32) {
    let mut b = vec![0u8; 0x1558];
    let mut put = |o: usize, v: i32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    put(0, kind as i32);
    put(0x14, app as i32);
    put(0x18, if app == GAME_APP || error != 0 { 5 } else { 1 });
    put(0x102c, error as i32);
    put(0x20, -1);
    put(0x24, LAUNCHED_BY.load(Relaxed));
    put(0x1034, -1);
    put(0x143c, existing as i32);
    let t = title.as_bytes();
    b[4..4 + t.len().min(15)].copy_from_slice(&t[..t.len().min(15)]);
    b[0x1038..0x1038 + 15].copy_from_slice(b"/app0/eboot.bin");
    b[0x1550..0x1552].copy_from_slice(b"gd");
    crate::log!("shell: tell the menu {kind:#x} for {title} ({app:#x}){}", if error != 0 { format!(", error {error:#x}") } else { String::new() });
    crate::ipmi::send("SceLncService", b);
}
fn message(kind: u32, data: &[u8]) {
    let mut b = vec![0u8; 0x2018];
    b[4..8].copy_from_slice(&kind.to_le_bytes());
    b[8..8 + data.len()].copy_from_slice(data);
    b[0x2008..0x2010].copy_from_slice(&(data.len() as u64).to_le_bytes());
    crate::sync::count("SceAppMessaging");
    crate::ipmi::send("SceAppMessaging", b);
}
fn who() -> i32 { match crate::user::front() { -1 => crate::user::USER, u => u } }
pub fn menu_event(id: u32, json: &str) {
    let mut d = vec![0u8; 0x1804];
    d[..4].copy_from_slice(&id.to_le_bytes());
    let n = json.len().min(0x17ff);
    d[4..4 + n].copy_from_slice(&json.as_bytes()[..n]);
    message(4, &d);
}
pub fn open_uri(uri: &str) {
    let mut d = vec![0u8; 0x1808];
    d[..4].copy_from_slice(&[0xff; 4]);
    d[4..8].copy_from_slice(&who().to_le_bytes());
    let n = uri.len().min(0x17ff);
    d[8..8 + n].copy_from_slice(&uri.as_bytes()[..n]);
    message(0, &d);
}
pub fn table_changed(table: &str) {
    menu_event(0x2d, &format!("{{\"DbPath\":\"/system/priv/mms/app.db\",\"TableName\":\"{table}\"}}"));
}
pub fn say(line: &str) {
    if let Some(g) = RUNNING.lock().unwrap().as_ref() { let _ = g.to.send(line.to_string()); }
}
static FOCUS: AtomicU32 = AtomicU32::new(0);
static CONTROLLER: AtomicU32 = AtomicU32::new(0);
static HELD: AtomicU32 = AtomicU32::new(0);
pub fn running_title() -> Option<String> { RUNNING.lock().unwrap().as_ref().map(|r| r.title.clone()) }
static SCREEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static LAUNCHED_AT: Mutex<Option<std::time::Instant>> = Mutex::new(None);
const LAUNCH_EFFECT: std::time::Duration = std::time::Duration::from_millis(1600);
fn splash(on: bool) { crate::log!("shell: launch picture {}", if on { "up" } else { "down" }); crate::sync::preset(&format!("SceShellCoreUtil{GAME_APP:x}"), if on { 4 } else { 0 }); }
pub fn hide_splash() { tell_menu("hide-splash"); }
const LAUNCH_LEAST: std::time::Duration = std::time::Duration::from_secs(7);
const LAUNCH_MOST: std::time::Duration = std::time::Duration::from_secs(25);
fn end_splash(after: std::time::Duration) {
    let Some(began) = *LAUNCHED_AT.lock().unwrap() else { return };
    std::thread::spawn(move || {
        std::thread::sleep(after.saturating_sub(began.elapsed()));
        let mut up = SPLASH.lock().unwrap();
        if *up == Some(began) { *up = None; splash(false); }
    });
}
static SPLASH: Mutex<Option<std::time::Instant>> = Mutex::new(None);
pub fn game_screen() -> u64 {
    if LAUNCHED_AT.lock().unwrap().is_some_and(|t| t.elapsed() < LAUNCH_EFFECT) { return 0; }
    SCREEN.load(Relaxed)
}
pub fn app_focus(app: u32) {
    if app == GAME_APP { resume(app); }
    let old = FOCUS.swap(app, Relaxed);
    crate::log!("shell: screen to {app:#x}");
    mix();
    if app == GAME_APP || app == 0 { controller_focus(app); }
    if old == app { return; }
    let title = running_title().unwrap_or_default();
    std::thread::spawn(move || {
        let name = |a: u32| if a == GAME_APP { title.clone() } else { "NPXS20001".to_string() };
        tell_app(event::FOCUS_END, &name(old), old);
        tell_app(event::FOCUS_START, &name(app), app);
    });
}
fn mix() {
    if crate::keyhost::serving().is_some() { return; }
    let game = running_title().is_some();
    let front = FOCUS.load(Relaxed) == GAME_APP;
    crate::sound::NO_MUSIC.store(game && front, Relaxed);
    if game { say(if front { "mute 0" } else { "mute 1" }); }
}
pub fn controller_focus(app: u32) {
    let old = CONTROLLER.swap(app, Relaxed);
    if old == app { return; }
    crate::log!("shell: controller to {app:#x}");
    mix();
    crate::pad::release_keys();
    HELD.store(if app == GAME_APP { crate::pad::buttons_now() } else { 0 }, Relaxed);
    if app == GAME_APP { crate::pad::forward_now(); } else { say("pad 0 80808080 0"); }
}
pub fn game_in_front() -> bool { FOCUS.load(Relaxed) == GAME_APP }
fn game_has_controller() -> bool { CONTROLLER.load(Relaxed) == GAME_APP && KEYBOARD.load(Relaxed) == 0 && running_title().is_some() }
static KEYBOARD: AtomicU32 = AtomicU32::new(0);
pub fn keyboard(client: u32) {
    if KEYBOARD.swap(client, Relaxed) == client { return; }
    crate::log!("shell: the game's keyboard {}", if client != 0 { "opened" } else { "closed" });
    crate::keyhost::sound(client != 0);
    crate::pad::release_keys();
    if client != 0 { say("pad 0 80808080 0"); } else if CONTROLLER.load(Relaxed) == GAME_APP { HELD.store(crate::pad::buttons_now(), Relaxed); crate::pad::forward_now(); }
}
pub fn keyboard_left(client: u32) { if KEYBOARD.load(Relaxed) == client { keyboard(0); } }
pub fn player() -> i32 { LAUNCHED_BY.load(Relaxed) }
pub fn controller(buttons: u32, sticks: [u8; 4], triggers: [u8; 2]) {
    if GAME.load(Relaxed) || !game_has_controller() { return; }
    if buttons & crate::pad::PS != 0 {
        crate::log!("shell: PS button");
        say("pad 0 80808080 0");
        return;
    }
    let held = HELD.load(Relaxed) & buttons;
    HELD.store(held, Relaxed);
    let buttons = buttons & !held;
    say(&format!("pad {buttons:x} {:x} {:x}", u32::from_le_bytes(sticks), triggers[0] as u32 | (triggers[1] as u32) << 8));
}
pub fn menu_buttons(buttons: u32) -> Option<u32> {
    if resting() { return Some(0); }
    if GAME.load(Relaxed) || !game_has_controller() { None } else { Some(buttons & crate::pad::PS) }
}

const CLOSE_FIRST: u32 = 0x8094_0010;
const NOT_RUNNING: u32 = 0x8094_0004;
fn mark_suspended(on: bool) { crate::sync::preset(&format!("SceLncUtilAppStatus{GAME_APP:08x}"), on as u64); }
pub fn close_app(app: u32) -> u32 {
    let mut g = RUNNING.lock().unwrap();
    let Some(r) = g.as_mut().filter(|_| app == GAME_APP) else { crate::log!("shell: nothing to close for {app:#x}"); return NOT_RUNNING };
    if r.closing { return 0; }
    crate::log!("shell: closing {}", r.title);
    r.closing = true;
    if r.suspended { r.suspended = false; unsafe { NtResumeProcess(r.process.raw()); } }
    let _ = r.to.send("quit".into());
    let (id, title) = (r.process.id, r.title.clone());
    drop(g);
    mark_suspended(false);
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(50));
        tell(event::KILL_START, &title);
        std::thread::sleep(std::time::Duration::from_secs(3));
        if let Some(r) = RUNNING.lock().unwrap().as_mut().filter(|r| r.process.id == id) { crate::log!("shell: {title} did not end by itself"); r.process.kill(); }
    });
    0
}
pub fn suspend(app: u32) -> u32 {
    let mut g = RUNNING.lock().unwrap();
    let Some(r) = g.as_mut().filter(|r| app == GAME_APP && !r.closing) else { return NOT_RUNNING };
    if r.suspended { return 0; }
    r.suspended = true;
    let _ = r.to.send("mute 1".into());
    let (id, title) = (r.process.id, r.title.clone());
    drop(g);
    std::thread::spawn(move || {
        tell(event::SUSPENDING, &title);
        std::thread::sleep(std::time::Duration::from_millis(200));
        let g = RUNNING.lock().unwrap();
        let Some(r) = g.as_ref().filter(|r| r.process.id == id && r.suspended) else { return };
        unsafe { NtSuspendProcess(r.process.raw()); }
        drop(g);
        crate::log!("shell: {title} is suspended");
        mark_suspended(true);
        tell(event::SUSPENDED, &title);
    });
    0
}
pub fn resume(app: u32) -> u32 {
    let mut g = RUNNING.lock().unwrap();
    let Some(r) = g.as_mut().filter(|_| app == GAME_APP) else { return NOT_RUNNING };
    if !r.suspended { return 0; }
    r.suspended = false;
    unsafe { NtResumeProcess(r.process.raw()); }
    let title = r.title.clone();
    drop(g);
    crate::log!("shell: {title} goes on");
    mark_suspended(false);
    std::thread::spawn(move || { tell(event::RESUMING, &title); tell(event::RESUMED, &title); });
    0
}

static LAUNCHED_BY: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(crate::user::USER);
pub fn launch(title: &str) -> u32 {
    const FAILED: u32 = 0x8094_0005;
    if title.starts_with("NPXS") && title != "NPXS20105" && crate::fs::ROOTS.get().is_some_and(|r| { let d = r.dump.join("system_ex/app").join(title); d.join("sce_sys/param.sfo").exists() && !d.join("eboot.bin").exists() }) {
        crate::log!("shell: {title} is one of the menu's own applications");
        let json = format!("{{\"appId\":{MENU_APP},\"userId\":{},\"titleId\":\"{title}\",\"argv\":[]}}", who());
        std::thread::spawn(move || { std::thread::sleep(std::time::Duration::from_millis(200)); menu_event(0x4b, &json); });
        return MENU_APP;
    }
    let mut g = RUNNING.lock().unwrap();
    if let Some(r) = g.as_mut() {
        if r.title == title && !r.closing && !r.process.ended() {
            crate::log!("shell: {title} is already running");
            return GAME_APP;
        }
        crate::log!("shell: {title} cannot start while {} is open", r.title);
        let title = title.to_string();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            tell_all(event::LAUNCH_END, &title, u32::MAX, CLOSE_FIRST, GAME_APP);
        });
        return CLOSE_FIRST;
    }
    if !std::path::Path::new("runtime/fs/user/app").join(title).join("eboot.bin").exists() {
        crate::log!("shell: {title} is not installed");
        return FAILED;
    }
    if crate::pkg::incomplete(std::path::Path::new("runtime/fs"), title) { crate::log!("shell: the installation of {title} was interrupted; install it again"); return FAILED; }
    let Some(dump) = crate::fs::ROOTS.get().map(|r| r.dump.clone()) else { return FAILED };
    let mut args: Vec<String> = vec![dump.display().to_string(), "--game".into(), title.into(), "--from-menu".into(), "--quick".into()];
    args.extend(std::env::args().filter(|a| matches!(a.as_str(), "--software" | "--compare" | "--live")));
    let exe = match std::env::current_exe() { Ok(e) => e, Err(e) => { crate::log!("shell: cannot find the emulator ({e})"); return FAILED } };
    let mut cmd = Command::new(exe);
        let mut child = match cmd.args(&args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() {
        Ok(c) => c,
        Err(e) => { crate::log!("shell: {title} could not be started ({e})"); return FAILED }
    };
    crate::log!("shell: started {title} (process {})", child.id());
    let input: std::os::windows::io::OwnedHandle = child.stdin.take().unwrap().into();
    let output: std::os::windows::io::OwnedHandle = child.stdout.take().unwrap().into();
    let id = child.id();
    let pipes = [input.as_raw_handle() as usize, output.as_raw_handle() as usize];
    *g = Some(Game { title: title.to_string(), process: Process { id, handle: child.into() }, to: writer(Pipe(input)), pipes, suspended: false, closing: false });
    mark_suspended(false);
    if crate::user::front() != -1 { LAUNCHED_BY.store(crate::user::front(), Relaxed); }
    SCREEN.store(0, Relaxed);
    let now = Some(std::time::Instant::now());
    *LAUNCHED_AT.lock().unwrap() = now;
    *SPLASH.lock().unwrap() = now;
    splash(true);
    drop(g);
    let title = title.to_string();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        tell(event::LAUNCH_START, &title);
        follow(title, id, Pipe(output));
    });
    GAME_APP
}
struct Pipe(std::os::windows::io::OwnedHandle);
#[repr(C)]
struct Overlapped { state: [usize; 2], offset: u64, event: *mut core::ffi::c_void }
#[link(name = "kernel32")]
extern "system" {
    fn ReadFile(h: *mut core::ffi::c_void, to: *mut u8, n: u32, done: *mut u32, o: *mut Overlapped) -> i32;
    fn WriteFile(h: *mut core::ffi::c_void, from: *const u8, n: u32, done: *mut u32, o: *mut Overlapped) -> i32;
    fn GetOverlappedResult(h: *mut core::ffi::c_void, o: *mut Overlapped, done: *mut u32, wait: i32) -> i32;
}
impl Pipe {
    fn run(&self, start: impl FnOnce(*mut core::ffi::c_void, *mut Overlapped) -> i32) -> std::io::Result<usize> {
        const PENDING: i32 = 997;
        unsafe {
            let event = crate::win::CreateEventW(std::ptr::null(), 1, 0, std::ptr::null());
            if event.is_null() { return Err(std::io::Error::last_os_error()); }
            let (h, mut o, mut done) = (self.0.as_raw_handle() as _, Overlapped { state: [0; 2], offset: 0, event }, 0);
            let mut r = if start(h, &mut o) != 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) };
            if r.as_ref().err().is_none_or(|e| e.raw_os_error() == Some(PENDING)) {
                r = if GetOverlappedResult(h, &mut o, &mut done, 1) != 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) };
            }
            crate::win::CloseHandle(event);
            r.map(|_| done as usize)
        }
    }
}
impl std::io::Read for Pipe {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        match self.run(|h, o| unsafe { ReadFile(h, b.as_mut_ptr(), b.len() as u32, std::ptr::null_mut(), o) }) { Err(e) if e.raw_os_error() == Some(109) => Ok(0), r => r }
    }
}
impl Write for Pipe {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> { self.run(|h, o| unsafe { WriteFile(h, b.as_ptr(), b.len() as u32, std::ptr::null_mut(), o) }) }
    fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
}
pub fn adopt(title: &str) {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    let id = std::env::var("ORBIT4_KEYBOARD_FOR").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    let h = unsafe { crate::win::OpenProcess(0x10_0000, 0, id) };
    if h.is_null() { return; }
    let (to, lines) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || for _ in lines {});
    *RUNNING.lock().unwrap() = Some(Game { title: title.into(), process: Process { id, handle: unsafe { OwnedHandle::from_raw_handle(h as _) } }, to, pipes: [0; 2], suspended: false, closing: false });
    if crate::user::front() != -1 { LAUNCHED_BY.store(crate::user::front(), Relaxed); }
    let now = Some(std::time::Instant::now());
    *LAUNCHED_AT.lock().unwrap() = now;
    *SPLASH.lock().unwrap() = now;
    splash(true);
    crate::log!("shell: {title} (process {id}) is served with keyboards");
    tell(event::LAUNCH_START, title);
    tell(event::LAUNCH_END, title);
    end_splash(LAUNCH_LEAST);
    let mut calm = 0;
    for _ in 0..600 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        calm = if SPLASH.lock().unwrap().is_none() && CONTROLLER.load(Relaxed) == GAME_APP { calm + 1 } else { 0 };
        if calm == 15 { return crate::keyhost::tell("ready"); }
    }
    crate::log!("shell: the menu never settled behind {title}");
}
fn writer(mut input: Pipe) -> Sender<String> {
    let (to, lines) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || for l in lines { if writeln!(input, "{l}").and_then(|_| input.flush()).is_err() { break; } });
    to
}
fn follow(title: String, id: u32, output: Pipe) {
        for line in std::io::BufReader::new(output).lines() {
            let Ok(line) = line else { break };
            let w: Vec<&str> = line.split_whitespace().collect();
            match w.as_slice() {
                ["ask", id, ..] => {
                    let (id, q) = (id.to_string(), line.splitn(3, ' ').nth(2).unwrap_or("").to_string());
                    std::thread::spawn(move || say(&format!("answer {id} {}", crate::ipmi::serve_remote(&q))));
                }
                ["running"] => { crate::log!("shell: {title} is running"); tell(event::LAUNCH_END, &title); }
                ["shaders", s @ ..] => crate::shaders::told(s),
                ["screen", h] => { crate::log!("shell: {title} shares its pictures"); SCREEN.store(u64::from_str_radix(h, 16).unwrap_or(0), Relaxed); end_splash(LAUNCH_MOST); }
                ["hide-splash"] => { crate::log!("shell: {title} takes the launch picture down"); end_splash(LAUNCH_LEAST); }
                _ => {}
            }
        }
        crate::log!("shell: {title} has ended");
        let was = { let mut g = RUNNING.lock().unwrap(); if g.as_ref().is_some_and(|r| r.process.id == id) { g.take() } else { None } };
        let Some(was) = was else { return };
        was.process.wait();
        if SPLASH.lock().unwrap().take().is_some() { splash(false); }
        SCREEN.store(0, Relaxed);
        KEYBOARD.store(0, Relaxed);
        mix();
        if CONTROLLER.load(Relaxed) == GAME_APP { controller_focus(0); }
        if !was.closing { tell(event::KILL_START, &title); }
        tell(event::KILL_END, &title);
}
pub fn open_apps() -> Option<Vec<u8>> {
    if RUNNING.lock().unwrap().is_none() { return None; }
    let mut b = vec![0u8; 0x42c];
    let mut put = |o: usize, v: i32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    put(0, GAME_APP as i32);
    put(4, 5);
    put(0xc, -1);
    put(0x10, LAUNCHED_BY.load(Relaxed));
    put(0x420, -1);
    b[0x18..0x18 + 15].copy_from_slice(b"/app0/eboot.bin");
    b[0x428..0x42a].copy_from_slice(b"gd");
    Some(b)
}

pub fn power(bits: u64) {
    static COUNTDOWN: Mutex<Option<(std::time::Instant, u64, u64)>> = Mutex::new(None);
    static ROUND: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    crate::log!("shell: power request {bits:#x}");
    let secs = std::time::Duration::from_secs(4);
    if bits & 0x100000 != 0 { *COUNTDOWN.lock().unwrap() = None; crate::log!("shell: the countdown is cancelled"); }
    if bits & 0x480000 != 0 { if let Some(c) = COUNTDOWN.lock().unwrap().as_mut() { c.0 = std::time::Instant::now() + secs; } }
    if bits & 0x70000 != 0 {
        let what = bits & 0x70000;
        let round = ROUND.fetch_add(1, Relaxed) + 1;
        *COUNTDOWN.lock().unwrap() = Some((std::time::Instant::now() + secs, what, round));
        crate::log!("shell: the console {} in a few seconds", match what { 0x20000 => "restarts", 0x40000 => "goes to rest", _ => "turns off" });
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_millis(100));
            let c = *COUNTDOWN.lock().unwrap();
            match c {
                Some((when, what, r)) if r == round => if std::time::Instant::now() >= when { if what == 0x40000 { *COUNTDOWN.lock().unwrap() = None; rest(); return; } power_now(what == 0x20000); },
                _ => return,
            }
        });
    }
    if bits & 0x300 != 0 { power_now(bits & 0x200 != 0); } else if bits & 0x400 != 0 { rest(); }
}
static RESTING: AtomicBool = AtomicBool::new(false);
pub fn resting() -> bool { RESTING.load(Relaxed) }
fn system_state(v: u64) { crate::log!("shell: system state {v}"); crate::sync::preset("SceSystemStateMgrInfo", 1 << 32 | v); }
fn rest() {
    if RESTING.swap(true, Relaxed) { return; }
    crate::log!("shell: the console rests");
    suspend(GAME_APP);
    system_state(300);
    crate::sound::QUIET.store(true, Relaxed);
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_millis(600));
        let Ok(exe) = std::env::current_exe() else { return power_now(true) };
        let mut cmd = Command::new(exe);
        cmd.args(std::env::args().skip(1)).env("ORBIT4_AFTER", std::process::id().to_string()).env("ORBIT4_REST", "1");
        let game = RUNNING.lock().unwrap().take().filter(|r| !r.closing && !r.process.ended());
        if let Some(r) = &game {
            let own = [r.process.raw() as usize, r.pipes[0], r.pipes[1]];
            for h in own { unsafe { crate::win::SetHandleInformation(h as _, 1, 1); } }
            cmd.env("ORBIT4_GAME", format!("{} {} {} {} {} {} {}", r.title, r.process.id, own[0], own[1], own[2], SCREEN.load(Relaxed), LAUNCHED_BY.load(Relaxed)));
        }
        if let Err(e) = cmd.spawn() {
            crate::log!("shell: the menu cannot start again: {e}");
            if let Some(r) = game { r.process.kill(); }
        }
        crate::log!("-- stopped: the console went to rest --");
        crate::kernel::finish(0)
    });
}
pub fn after_rest() -> bool {
    if std::env::var_os("ORBIT4_REST").is_none() { return false; }
    std::env::remove_var("ORBIT4_REST");
    RESTING.store(true, Relaxed);
    crate::sound::QUIET.store(true, Relaxed);
    let text = std::env::var("ORBIT4_GAME").unwrap_or_default();
    std::env::remove_var("ORBIT4_GAME");
    let w: Vec<&str> = text.split(' ').collect();
    let n = |i: usize| w.get(i).and_then(|t| t.parse::<i64>().ok()).unwrap_or(0);
    if w.len() != 7 || (1..5).any(|i| n(i) == 0) { return true; }
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    let own = |i: usize| unsafe { crate::win::SetHandleInformation(n(i) as _, 1, 0); OwnedHandle::from_raw_handle(n(i) as _) };
    let (title, id) = (w[0].to_string(), n(1) as u32);
    let (process, input, output) = (own(2), own(3), own(4));
    SCREEN.store(n(5) as u64, Relaxed);
    LAUNCHED_BY.store(n(6) as i32, Relaxed);
    *RUNNING.lock().unwrap() = Some(Game { title: title.clone(), process: Process { id, handle: process }, to: writer(Pipe(input)), pipes: [n(3) as usize, n(4) as usize], suspended: true, closing: false });
    mark_suspended(true);
    crate::log!("shell: {title} (process {id}) is still open, suspended");
    std::thread::spawn(move || follow(title, id, Pipe(output)));
    true
}
pub fn wake(buttons: u32) {
    if buttons & crate::pad::PS == 0 || !RESTING.swap(false, Relaxed) { return; }
    crate::log!("shell: the console wakes");
    crate::sound::QUIET.store(false, Relaxed);
}
fn power_now(again: bool) {
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Relaxed) { return; }
    crate::log!("shell: the console {}", if again { "restarts" } else { "turns off" });
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        if again {
            if let Ok(exe) = std::env::current_exe() {
                let r = Command::new(exe).args(std::env::args().skip(1)).env("ORBIT4_AFTER", std::process::id().to_string()).spawn();
                if let Err(e) = r { crate::log!("shell: cannot start again: {e}"); }
            }
        }
        crate::log!("-- stopped: the console was {} --", if again { "restarted" } else { "turned off" });
        crate::kernel::finish(0)
    });
}
pub fn close() {
    for c in HELPERS.lock().unwrap_or_else(|e| e.into_inner()).iter_mut() { let _ = c.kill(); }
    if let Some(r) = RUNNING.lock().unwrap().take() { r.process.kill(); }
}
