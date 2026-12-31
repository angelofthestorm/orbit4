use crate::win::*;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const PS: u32 = 0x1_0000;
const BUTTONS: [(&str, u32, &[usize]); 18] = [
    ("up", 0x10, &[0x26]), ("right", 0x20, &[0x27]), ("down", 0x40, &[0x28]), ("left", 0x80, &[0x25]),
    ("cross", 0x4000, &[0x0d, 0x20]), ("circle", 0x2000, &[0x1b, 0x08]), ("square", 0x8000, &[0x53]), ("triangle", 0x1000, &[0x44]),
    ("l1", 0x400, &[0x51]), ("r1", 0x800, &[0x45]), ("l2", 0x100, &[0x31]), ("r2", 0x200, &[0x33]), ("l3", 2, &[0x5a]), ("r3", 4, &[0x43]),
    ("options", 8, &[0x4f]), ("share", 1, &[0x48]), ("touchpad", 0x10_0000, &[0x54]), ("ps", PS, &[0x50, 0x24]),
];
const STICKS: [(&str, usize, u8, usize); 8] = [
    ("ls-up", 1, 28, 0x49), ("ls-left", 0, 28, 0x4a), ("ls-down", 1, 228, 0x4b), ("ls-right", 0, 228, 0x4c),
    ("rs-up", 3, 0, 0x21), ("rs-down", 3, 255, 0x22), ("rs-left", 2, 0, 0x2e), ("rs-right", 2, 255, 0x23),
];
#[derive(Clone, Copy)]
struct State { buttons: u32, sticks: [u8; 4], triggers: [u8; 2] }
const REST: State = State { buttons: 0, sticks: [128; 4], triggers: [0; 2] };
static SOURCES: Mutex<[State; 4]> = Mutex::new([REST; 4]);
fn set(source: usize, s: State) { SOURCES.lock().unwrap()[source] = s; wake(); }
fn now() -> State {
    let mut r = REST;
    for s in SOURCES.lock().unwrap().iter() {
        r.buttons |= s.buttons;
        for i in 0..4 { if s.sticks[i].abs_diff(128) > r.sticks[i].abs_diff(128) { r.sticks[i] = s.sticks[i]; } }
        for i in 0..2 { r.triggers[i] = r.triggers[i].max(s.triggers[i]); }
    }
    for i in 0..2 { if r.buttons & 0x100 << i != 0 { r.triggers[i] = r.triggers[i].max(255); } else if r.triggers[i] > 30 { r.buttons |= 0x100 << i; } }
    r
}

pub fn key(code: usize, down: bool) -> bool {
    if let Some(&(_, axis, v, _)) = STICKS.iter().find(|k| k.3 == code) {
        let mut g = SOURCES.lock().unwrap();
        if down { g[0].sticks[axis] = v } else if g[0].sticks[axis] == v { g[0].sticks[axis] = 128 }
        drop(g);
        wake();
        return true;
    }
    let Some(b) = BUTTONS.iter().find(|b| b.2.contains(&code)) else { return false };
    let mut g = SOURCES.lock().unwrap();
    if down { g[0].buttons |= b.1 } else { g[0].buttons &= !b.1 }
    drop(g);
    wake();
    true
}
pub fn release_keys() { set(0, REST); }
fn forward(always: bool) {
    static LAST: Mutex<(u32, [u8; 4], [u8; 2])> = Mutex::new((0, [128; 4], [0; 2]));
    if crate::shell::GAME.load(Relaxed) { return; }
    let mut s = now();
    if s.buttons & crate::offer::BUTTON != 0 && crate::shaders::chosen() { s.buttons &= !crate::offer::BUTTON; }
    if crate::keyhost::open() { crate::keyhost::pad(s.buttons, s.sticks, s.triggers); return; }
    if s.buttons & crate::offer::BUTTON != 0 && crate::offer::shown() { crate::offer::accept(); s.buttons &= !crate::offer::BUTTON; }
    let k = (s.buttons, s.sticks, s.triggers);
    let mut l = LAST.lock().unwrap();
    if *l == k && !always { return; }
    *l = k;
    drop(l);
    crate::shell::wake(s.buttons);
    crate::shell::controller(s.buttons, s.sticks, s.triggers);
}
pub fn forward_now() { forward(true); }
pub fn buttons_now() -> u32 { now().buttons }
pub fn given(buttons: u32, sticks: [u8; 4], triggers: [u8; 2]) { set(0, State { buttons, sticks, triggers }); }

pub unsafe fn raw(l: isize) {
    let mut b = [0u64; 64];
    let mut n = 512u32;
    let got = GetRawInputData(l as _, 0x1000_0003, b.as_mut_ptr() as _, &mut n, 24);
    let b = std::slice::from_raw_parts(b.as_ptr() as *const u8, 512);
    if got == u32::MAX || got < 42 || b[0] != 2 { return; }
    let device = *(b.as_ptr().add(8) as *const u64);
    let mut info = [32u32, 0, 0, 0, 0, 0, 0, 0];
    let mut m = 32u32;
    if GetRawInputDeviceInfoW(device as _, 0x2000_000b, info.as_mut_ptr() as _, &mut m) == u32::MAX || info[2] != 0x54c { return; }
    let size = u32::from_le_bytes(b[24..28].try_into().unwrap()) as usize;
    let d = &b[32..(32 + size).min(512)];
    if d.len() < 10 { return; }
    let (at, new) = match (d[0], info[3]) { (1, 0x0ce6 | 0x0df2) if d.len() > 20 => (1, true), (1, _) => (1, false), (0x11, _) => (3, false), (0x31, 0x0ce6 | 0x0df2) => (2, true), _ => return };
    if d.len() < at + 10 { return; }
    let p = &d[at..];
    let (k, t) = if new { ([p[7], p[8], p[9]], [p[4], p[5]]) } else { ([p[4], p[5], p[6]], [p[7], p[8]]) };
    let mut buttons = [0x10, 0x30, 0x20, 0x60, 0x40, 0xc0, 0x80, 0x90].get(k[0] as usize & 15).copied().unwrap_or(0);
    for (bit, v) in [(4, 0x8000), (5, 0x4000), (6, 0x2000), (7, 0x1000), (8, 0x400), (9, 0x800), (10, 0x100), (11, 0x200), (12, 1), (13, 8), (14, 2), (15, 4), (16, PS), (17, 0x10_0000)] {
        if k[bit / 8] >> (bit % 8) & 1 == 1 { buttons |= v; }
    }
    set(2, State { buttons, sticks: [p[0], p[1], p[2], p[3]], triggers: t });
}
fn watch_xbox() {
    loop {
        let mut s = [0u8; 20];
        if unsafe { XInputGetStateEx(0, s.as_mut_ptr()) } != 0 { set(1, REST); std::thread::sleep(Duration::from_secs(2)); continue; }
        let w = u16::from_le_bytes([s[4], s[5]]) as u32;
        let mut buttons = 0;
        for (bit, v) in [(0, 0x10), (1, 0x40), (2, 0x80), (3, 0x20), (4, 8), (5, 1), (6, 2), (7, 4), (8, 0x400), (9, 0x800), (10, PS), (12, 0x4000), (13, 0x2000), (14, 0x8000), (15, 0x1000)] { if w >> bit & 1 == 1 { buttons |= v; } }
        let axis = |i: usize, flip: bool| { let v = i16::from_le_bytes([s[i], s[i + 1]]) as i32; let v = if v.abs() < 7000 { 0 } else { v }; ((if flip { -v } else { v }) / 256 + 128).clamp(0, 255) as u8 };
        set(1, State { buttons, sticks: [axis(8, false), axis(10, true), axis(12, false), axis(14, true)], triggers: [s[6], s[7]] });
        std::thread::sleep(Duration::from_millis(4));
    }
}
fn script(text: String) {
    let start = Instant::now();
    for step in text.split(',') {
        let Some((at, what)) = step.split_once(':') else { continue };
        let Ok(t) = at.trim().parse::<f64>() else { continue };
        std::thread::sleep(Duration::from_secs_f64(t).saturating_sub(start.elapsed()));
        act(what, at);
    }
}
fn act(what: &str, name: &str) {
    if let Some(t) = what.strip_prefix("app=") { crate::shell::launch(t); return; }
    if let Some(u) = what.strip_prefix("uri=") { crate::shell::open_uri(u); return; }
    if what == "scan" { crate::mem::scan(); return; }
    if let Some(t) = what.strip_prefix("type=") { crate::entry::typed(Some(&t.replace('_', " "))); return; }
    if what == "type-cancel" { crate::entry::typed(None); return; }
    if what == "shot" { crate::window::save(&crate::shell::file(&format!("shot-{name}.bmp"))); return; }
    let (what, held) = match what.strip_prefix("hold-") { Some(w) => (w, 1500), None => (what, 120) };
    let (what, held) = match what.split_once('=') { Some((w, t)) => (w, t.parse().unwrap_or(held)), None => (what, held) };
    let mut sticks = REST.sticks;
    for k in what.split('+').filter_map(|w| STICKS.iter().find(|k| k.0 == w)) { sticks[k.1] = k.2; }
    let buttons = what.split('+').filter_map(|w| BUTTONS.iter().find(|b| b.0 == w)).map(|b| b.1).sum();
    crate::log!("scripted press: {what}");
    set(3, State { buttons, sticks, ..REST });
    std::thread::sleep(Duration::from_millis(held));
    set(3, REST);
}
fn live() {
    let file = crate::shell::file("press.txt");
    loop {
        std::thread::sleep(Duration::from_millis(100));
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        if !text.ends_with('\n') { continue; }
        for w in text.split_whitespace() {
            if w == "find" { crate::mem::find(); continue; }
            if w == "scan" { crate::mem::scan(); continue; }
            if w == "watch" { crate::cpu::watch_toggle(); continue; }
            if w == "systrace" { let t = &crate::kernel::TRACE; t.store(!t.load(std::sync::atomic::Ordering::Relaxed), std::sync::atomic::Ordering::Relaxed); continue; }
            if w == "dump" {
                for l in std::fs::read_to_string(crate::shell::file("dump.txt")).unwrap_or_default().lines() {
                    let v: Vec<u64> = l.split_whitespace().filter_map(|x| u64::from_str_radix(x.trim_start_matches("0x"), 16).ok()).collect();
                    if v.len() < 2 || !crate::mem::readable(v[0], v[1]) { continue; }
                    unsafe {
                        crate::raster::card::settle(v[0], v[1]);
                        let _ = std::fs::write(crate::shell::file(&format!("dump-{:x}.bin", v[0])), std::slice::from_raw_parts(v[0] as *const u8, v[1] as usize));
                    }
                    crate::log!("dumped {:#x} ({:#x} bytes)", v[0], v[1]);
                }
                continue;
            }
            if w == "where" { crate::threads::report(); continue; }
            if w == "card" { crate::raster::card::MODE.store(1, std::sync::atomic::Ordering::Relaxed); continue; }
            if w == "compare" { crate::raster::card::MODE.store(2, std::sync::atomic::Ordering::Relaxed); continue; }
            if let Some(l) = w.strip_prefix("cpu=") { *crate::raster::card::HELD_BACK.lock().unwrap() = l.split(',').filter_map(|p| u64::from_str_radix(p, 16).ok()).collect(); continue; }
            if let Some(n) = w.strip_prefix("roll=") { crate::videoout::ROLL.store(n.parse().unwrap_or(0), std::sync::atomic::Ordering::Relaxed); continue; }
            if w == "patch" { crate::raster::card::REDO.store(true, std::sync::atomic::Ordering::Relaxed); continue; }
            if let Some(p) = w.strip_prefix("snap=") { crate::raster::card::SNAP.store(u64::from_str_radix(p, 16).unwrap_or(0), std::sync::atomic::Ordering::Relaxed); continue; }
            if w == "trace" { crate::gpu::TRACE_NOW.store(true, std::sync::atomic::Ordering::Relaxed); continue; }
            if w == "oldclear" { crate::raster::OLD_CLEAR.fetch_xor(true, std::sync::atomic::Ordering::Relaxed); continue; }
            if w == "quit" { let _ = std::fs::remove_file(&file); crate::log!("-- stopped: as asked --"); crate::kernel::finish(0) }
            if let Ok(t) = w.parse::<f64>() { std::thread::sleep(Duration::from_secs_f64(t)); } else { act(w, "live"); std::thread::sleep(Duration::from_millis(400)); }
        }
        let _ = std::fs::remove_file(&file);
    }
}
pub fn start(presses: Option<String>) {
    if !crate::shell::GAME.load(Relaxed) { std::thread::spawn(watch_xbox); }
    if std::env::args().any(|a| a == "--live") { std::thread::spawn(live); }
    if let Some(p) = presses { std::thread::spawn(|| script(p)); }
}

fn info() -> [u8; 0x40] {
    let mut b = [0u8; 0x40];
    b[4..8].copy_from_slice(&1u32.to_le_bytes());
    for (o, v) in [(0x10, 0x54c), (0x12, 0x9cc), (0x38, 1920), (0x3a, 943)] { b[o..o + 2].copy_from_slice(&(v as u16).to_le_bytes()); }
    b[0x34..0x38].copy_from_slice(&4486u32.to_le_bytes());
    b[0x3c] = 13; b[0x3d] = 13;
    b
}
unsafe fn give(p: u64, b: &[u8]) { if crate::mem::readable(p, b.len() as u64) { std::ptr::copy_nonoverlapping(b.as_ptr(), p as *mut u8, b.len()); } }
pub unsafe fn ioctl(cmd: u32, p: u64) -> Option<u64> {
    static NEXT: AtomicU32 = AtomicU32::new(0x101);
    let field = |i: u64| if crate::mem::readable(p + i * 8, 8) { ((p + i * 8) as *const u64).read_unaligned() } else { 0 };
    match cmd {
        0x800c_4802 => return Some(NEXT.fetch_add(1, Relaxed) as u64),
        0x8008_4803 | 0x8008_4809 | 0x8008_4827 | 0x8008_4824 | 0x8008_483c => {}
        0x8020_4814 => {}
        0x8010_4801 | 0x8010_480e => give(field(1), &info()),
        0x8030_482e => {
            give(field(4), &0u32.to_le_bytes());
            let on = CONNECTED.load(Relaxed);
            give(field(3), &(on as u32).to_le_bytes());
            let mut s = if on && crate::shell::in_front() && !crate::entry::open() && !crate::keyhost::open() { let mut s = now(); s.buttons = crate::entry::filter(s.buttons); s } else { REST };
            if let (true, Some(b)) = (on, crate::shell::menu_buttons(now().buttons)) { s.buttons = b; }
            if WAKING.load(Relaxed) { s.buttons &= !PS; }
            let mut b = [0u8; 0xa8];
            b[..8].copy_from_slice(&(crate::kernel::clock(4).as_micros() as u64).to_le_bytes());
            b[0xc..0x10].copy_from_slice(&s.buttons.to_le_bytes());
            b[0x10..0x14].copy_from_slice(&s.sticks);
            b[0x14..0x16].copy_from_slice(&s.triggers);
            give(field(1), &b);
            return Some(1);
        }
        0x8010_480f => give(field(0), &0u64.to_le_bytes()),
        _ => return None,
    }
    Some(0)
}

const DEVICE: u64 = 0x0001_0000_0000_0001;
pub static OWNER: AtomicI32 = AtomicI32::new(-1);
pub static CONNECTED: AtomicBool = AtomicBool::new(false);
static WAKING: AtomicBool = AtomicBool::new(false);
static SCRATCH: AtomicU32 = AtomicU32::new(0);
const ADDED: u32 = 1;
const REMOVED: u32 = 2;
const OWNER_CHANGED: u32 = 0x10;

const FUNCTIONS: [u32; 1] = [0];
fn record() -> [u8; 0x100] {
    let mut b = [0u8; 0x100];
    b[..8].copy_from_slice(&DEVICE.to_le_bytes());
    for (o, v) in [(8, 1), (0xc, 2), (0xc8, OWNER.load(Relaxed)), (0xe0, SCRATCH.load(Relaxed) as i32), (0xe4, 0x9cc << 16 | 0x54c)] { b[o..o + 4].copy_from_slice(&(v as i32).to_le_bytes()); }
    b[0x14..0x18].copy_from_slice(&(FUNCTIONS.len() as u32).to_le_bytes());
    for (i, f) in FUNCTIONS.iter().enumerate() { let at = 0x18 + i * 0x10; b[at..at + 4].copy_from_slice(&f.to_le_bytes()); }
    b
}
fn event(kind: u32) -> Vec<u8> {
    let mut b = vec![0u8; 0x30];
    b[..4].copy_from_slice(&kind.to_le_bytes());
    b[8..16].copy_from_slice(&DEVICE.to_le_bytes());
    b[16..24].copy_from_slice(&record()[8..16]);
    b[0x1c..0x20].copy_from_slice(&OWNER.load(Relaxed).to_le_bytes());
    b
}
pub fn assign(user: i32) { OWNER.store(user, Relaxed); CONNECTED.store(true, Relaxed); }
fn wake() {
    crate::entry::buttons(buttons_now());
    forward(false);
    let ps = SOURCES.lock().unwrap().iter().any(|s| s.buttons & PS != 0);
    if !ps { WAKING.store(false, Relaxed); return; }
    if CONNECTED.swap(true, Relaxed) { return; }
    WAKING.store(true, Relaxed);
    crate::log!("controller switched on");
    crate::ipmi::send("SceMbusIpc", event(ADDED));
}

pub fn mbus(method: u32, input: &[&[u8]], out: &mut [&mut [u8]]) -> Option<(u32, Option<Vec<u8>>)> {
    const NONE: u32 = 0x809b_0081;
    let a = input.first().copied().unwrap_or(&[]);
    let int = |o: usize| a.get(o..o + 4).map_or(0, |b| i32::from_le_bytes(b.try_into().unwrap()));
    let id = a.get(..8).map_or(0, |b| u64::from_le_bytes(b.try_into().unwrap()));
    let mut put = |i: usize, v: &[u8]| if let Some(o) = out.get_mut(i) { let n = v.len().min(o.len()); o[..n].copy_from_slice(&v[..n]); };
    let here = CONNECTED.load(Relaxed);
    Some(match method & 0xffff {
        4 => {
            OWNER.store(int(8), Relaxed);
            crate::log!("controller now belongs to user {:#x}", int(8));
            (0, Some(event(OWNER_CHANGED)))
        }
        0xb => {
            if !CONNECTED.swap(false, Relaxed) { return Some((NONE, None)); }
            let e = event(REMOVED);
            OWNER.store(-1, Relaxed);
            SCRATCH.store(0, Relaxed);
            crate::log!("controller switched off");
            (0, Some(e))
        }
        0x1d => if here && id == DEVICE { put(0, &record()); (0, None) } else { (NONE, None) },
        0x28 => {
            let r = record();
            let fits = |o: usize| matches!(int(o), 0 | -1) || a[o..o + 4] == r[o..o + 4];
            let yes = here && a.len() >= 0x108 && (matches!(id, 0 | u64::MAX) || id == DEVICE) && fits(8) && fits(0xc) && fits(0xc8);
            if yes && int(0x100) == 0 { put(0, &r); }
            put(1, &(yes as u32).to_le_bytes());
            ((yes && int(0x100) == 0) as u32, None)
        }
        0x2e => { SCRATCH.store(int(8) as u32, Relaxed); (0, None) }
        _ => return None,
    })
}
