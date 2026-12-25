use crate::cpu::Frame;
use crate::win::*;
use crate::{log, mem};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

type H = *mut c_void;
#[link(name = "user32")]
extern "system" {
    fn DestroyWindow(h: H) -> i32;
    fn SetWindowPos(h: H, after: H, x: i32, y: i32, w: i32, cy: i32, f: u32) -> i32;
    fn ClientToScreen(h: H, p: *mut [i32; 2]) -> i32;
    fn FillRect(dc: H, r: *const [i32; 4], brush: H) -> i32;
    fn DrawTextW(dc: H, s: *const u16, n: i32, r: *mut [i32; 4], fmt: u32) -> i32;
    fn SendMessageW(h: H, m: u32, w: usize, l: isize) -> isize;
    fn PostMessageW(h: H, m: u32, w: usize, l: isize) -> i32;
    fn SetFocus(h: H) -> H;
    fn GetKeyState(k: i32) -> i16;
    fn GetWindowTextW(h: H, s: *mut u16, n: i32) -> i32;
    fn SetWindowLongPtrW(h: H, i: i32, v: isize) -> isize;
    fn CallWindowProcW(p: isize, h: H, m: u32, w: usize, l: isize) -> isize;
}
#[link(name = "gdi32")]
extern "system" {
    fn CreateSolidBrush(c: u32) -> H;
    fn CreateFontW(h: i32, w: i32, esc: i32, ori: i32, weight: i32, it: u32, ul: u32, so: u32, cs: u32, op: u32, cp: u32, q: u32, pf: u32, face: *const u16) -> H;
    fn SelectObject(dc: H, o: H) -> H;
    fn DeleteObject(o: H) -> i32;
    fn SetBkMode(dc: H, m: i32) -> i32;
    fn SetBkColor(dc: H, c: u32) -> u32;
    fn SetTextColor(dc: H, c: u32) -> u32;
}
#[link(name = "dwmapi")]
extern "system" { fn DwmSetWindowAttribute(h: H, a: u32, v: *const i32, n: u32) -> i32; }

const BUSY: u64 = 0x80bc_0001;
const NOT_OPENED: u64 = 0x80bc_0002;
const BAD_LENGTH: u64 = 0x80bc_0016;
const BAD_ADDRESS: u64 = 0x80bc_0031;
const NOT_FINISHED: u64 = 0x80bc_0106;
const NOT_IN_USE: u64 = 0x80bc_0107;
const NUMBER: u32 = 4;
const MULTILINE: u32 = 1;
const PASSWORD: u32 = 4;
pub const SHOW: u32 = 0x8001;
const HIDE: u32 = 0x8002;
const SET: u32 = 0x8003;

#[derive(Clone, Copy, PartialEq, Debug)]
enum End { Done = 0, Cancelled = 1, Aborted = 2 }
#[derive(Clone, Copy, PartialEq, Debug)]
enum Event { Open = 0, Text = 1, Close = 4, Enter = 5 }

struct Entry {
    handler: Option<(u64, u64)>,
    title: String,
    text: Vec<u16>,
    before: Vec<u16>,
    max: usize,
    buffer: u64,
    kind: u32,
    option: u32,
    end: Option<End>,
    events: std::collections::VecDeque<Event>,
}
static ENTRY: Mutex<Option<Entry>> = Mutex::new(None);
static BOX: AtomicU64 = AtomicU64::new(0);
static EDIT: AtomicU64 = AtomicU64::new(0);
static OLD_EDIT: AtomicU64 = AtomicU64::new(0);
static FONT: AtomicU64 = AtomicU64::new(0);
static HELD: AtomicU32 = AtomicU32::new(0);
static OPEN: AtomicBool = AtomicBool::new(false);

pub fn ours() -> bool {
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| { let has = |n: &str| std::env::args().any(|a| a == n); has("--game") && !has("--from-menu") && crate::shell::helper().is_none() })
}
pub fn busy() -> bool { ENTRY.lock().unwrap().is_some() }
pub fn hold() { HELD.store(crate::pad::buttons_now(), Relaxed); }
static HOOKS: Mutex<(bool, Vec<(u64, u64, u64)>)> = Mutex::new((false, vec![]));
pub unsafe fn hooked(at: u64, jump: &[u8]) {
    let own = (at as *const u64).read_unaligned();
    let mut b = own.to_le_bytes();
    b[..jump.len()].copy_from_slice(jump);
    let mut g = HOOKS.lock().unwrap();
    let h = (at, own, u64::from_le_bytes(b));
    if !g.0 { (at as *mut u64).write_unaligned(h.2); }
    g.1.push(h);
    drop(g);
    crate::keyhost::wanted();
}
pub fn native(on: bool) {
    let mut g = HOOKS.lock().unwrap();
    g.0 = on;
    for (at, own, jump) in &g.1 {
        mem::protect(*at, 8, 7);
        unsafe { AtomicU64::from_ptr(*at as *mut u64).store(if on { *own } else { *jump }, Relaxed); FlushInstructionCache(GetCurrentProcess(), *at as _, 8); }
    }
}
pub fn open() -> bool { OPEN.load(Relaxed) }
pub fn filter(buttons: u32) -> u32 {
    let held = HELD.load(Relaxed);
    if held == 0 { return buttons; }
    HELD.store(held & buttons, Relaxed);
    buttons & !held
}
pub fn buttons(b: u32) {
    if !open() { return; }
    let held = HELD.load(Relaxed);
    HELD.store(held & b, Relaxed);
    match b & !held { n if n & 0x4000 != 0 => finish(End::Done), n if n & 0x2000 != 0 => finish(End::Cancelled), _ => {} }
}

fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain([0]).collect() }
fn post(m: u32) { let h = crate::window::HANDLE.load(Relaxed); if h != 0 { unsafe { PostMessageW(h as _, m, 0, 0); } } }
unsafe fn r32(at: u64) -> u32 { if mem::readable(at, 4) { (at as *const u32).read_unaligned() } else { 0 } }
unsafe fn r64(at: u64) -> u64 { if mem::readable(at, 8) { (at as *const u64).read_unaligned() } else { 0 } }
unsafe fn read16(at: u64, max: usize) -> Vec<u16> {
    let mut v = vec![];
    while at != 0 && v.len() < max && mem::readable(at + v.len() as u64 * 2, 2) {
        let c = ((at + v.len() as u64 * 2) as *const u16).read_unaligned();
        if c == 0 { break; }
        v.push(c);
    }
    v
}
unsafe fn write16(at: u64, s: &[u16]) {
    if at == 0 || !mem::writable(at, s.len() as u64 * 2 + 2) { return; }
    for (i, c) in s.iter().chain([&0]).enumerate() { ((at + i as u64 * 2) as *mut u16).write_unaligned(*c); }
}
fn cut(mut s: Vec<u16>, max: usize) -> Vec<u16> {
    s.truncate(max);
    if s.last().is_some_and(|c| (0xd800..0xdc00).contains(c)) { s.pop(); }
    s
}

unsafe fn begin(p: u64, handler: Option<(u64, u64)>, title: String) -> u64 {
    if !mem::readable(p, 0x60) { return BAD_ADDRESS; }
    let (kind, option, max, buffer) = (r32(p + 4), r32(p + 0x20), r32(p + 0x24) as usize, r64(p + 0x28));
    if max == 0 || max > 2048 { return BAD_LENGTH; }
    if buffer == 0 { return BAD_ADDRESS; }
    let mut g = ENTRY.lock().unwrap();
    if g.is_some() { return BUSY; }
    let text = read16(buffer, max);
    let events = if handler.is_some() { [Event::Open, Event::Text].into() } else { Default::default() };
    *g = Some(Entry { handler, title, before: text.clone(), text, max, buffer, kind, option, end: None, events });
    drop(g);
    HELD.store(crate::pad::buttons_now(), Relaxed);
    OPEN.store(true, Relaxed);
    log!("text entry: opened (kind {kind}, options {option:#x}, at most {max})");
    post(SHOW);
    0
}
fn finish(end: End) {
    let mut g = ENTRY.lock().unwrap();
    let Some(e) = g.as_mut().filter(|e| e.end.is_none()) else { return };
    e.end = Some(end);
    if end != End::Done && e.text != e.before { e.text = e.before.clone(); if e.handler.is_some() { e.events.push_back(Event::Text); } }
    if e.handler.is_some() { e.events.push_back(if end == End::Done { Event::Enter } else { Event::Close }); }
    else if end == End::Done { unsafe { write16(e.buffer, &e.text); } }
    drop(g);
    HELD.store(crate::pad::buttons_now(), Relaxed);
    OPEN.store(false, Relaxed);
    log!("text entry: {end:?}");
    post(HIDE);
}
fn changed(text: Vec<u16>) {
    let mut g = ENTRY.lock().unwrap();
    let Some(e) = g.as_mut().filter(|e| e.end.is_none()) else { return };
    let text = cut(text, e.max);
    if text == e.text { return; }
    e.text = text;
    if e.handler.is_some() { e.events.push_back(Event::Text); }
}
pub fn typed(text: Option<&str>) {
    match text { Some(t) => { changed(t.encode_utf16().collect()); finish(End::Done) } None => finish(End::Cancelled) }
}

pub unsafe fn dialog_init(f: &Frame) -> u64 {
    let p = f.arg(0);
    let mut title = read16(r64(p + 0x48), 128);
    if title.is_empty() { title = read16(r64(p + 0x40), 128); }
    begin(p, None, String::from_utf16_lossy(&title))
}
pub unsafe fn dialog_status(_: &Frame) -> u64 { ENTRY.lock().unwrap().as_ref().map_or(0, |e| if e.end.is_some() { 2 } else { 1 }) }
pub unsafe fn dialog_result(f: &Frame) -> u64 {
    let g = ENTRY.lock().unwrap();
    let Some(e) = g.as_ref() else { return NOT_IN_USE };
    if !mem::writable(f.arg(0), 16) { return BAD_ADDRESS; }
    let Some(end) = e.end else { return NOT_FINISHED };
    (f.arg(0) as *mut u32).write_unaligned(end as u32);
    0
}
pub unsafe fn dialog_abort(_: &Frame) -> u64 {
    if ENTRY.lock().unwrap().is_none() { return NOT_IN_USE; }
    finish(End::Aborted);
    0
}
pub unsafe fn dialog_term(_: &Frame) -> u64 {
    let mut g = ENTRY.lock().unwrap();
    match g.as_ref() { None => NOT_IN_USE, Some(e) if e.end.is_none() => NOT_FINISHED, _ => { *g = None; 0 } }
}

pub unsafe fn ime_open(f: &Frame) -> u64 {
    let p = f.arg(0);
    if r64(p + 0x50) == 0 { return BAD_ADDRESS; }
    begin(p, Some((r64(p + 0x50), r64(p + 0x48))), String::new())
}
pub unsafe fn ime_close(_: &Frame) -> u64 {
    if ENTRY.lock().unwrap().take().is_none() { return NOT_OPENED; }
    HELD.store(crate::pad::buttons_now(), Relaxed);
    OPEN.store(false, Relaxed);
    post(HIDE);
    0
}
pub unsafe fn ime_set_text(f: &Frame) -> u64 {
    let mut g = ENTRY.lock().unwrap();
    let Some(e) = g.as_mut() else { return NOT_OPENED };
    if f.arg(0) == 0 { return BAD_ADDRESS; }
    e.text = read16(f.arg(0), (f.arg(1) as u32 as usize).min(e.max));
    drop(g);
    post(SET);
    0
}
pub unsafe fn ime_set_caret(_: &Frame) -> u64 { if ENTRY.lock().unwrap().is_some() { 0 } else { NOT_OPENED } }
pub unsafe fn ime_update(f: &Frame) -> u64 {
    let mut g = ENTRY.lock().unwrap();
    let Some(e) = g.as_mut() else { return 0 };
    let Some((function, argument)) = e.handler else { return 0 };
    if f.arg(0) != function { return 0; }
    let Some(event) = e.events.pop_front() else { return 0 };
    let back = back();
    if back == 0 { return 0; }
    static MEMORY: OnceLock<u64> = OnceLock::new();
    let at = *MEMORY.get_or_init(|| Box::leak(vec![0u64; 0x240].into_boxed_slice()).as_mut_ptr() as u64);
    std::ptr::write_bytes(at as *mut u8, 0, 0x100);
    *(at as *mut u32) = event as u32;
    match event {
        Event::Open => { *((at + 8) as *mut [f32; 2]) = [560.0, 700.0]; *((at + 16) as *mut [u32; 2]) = [800, 200]; }
        Event::Text => {
            let n = e.text.len() as u32;
            for (i, c) in e.text.iter().chain([&0]).enumerate() { *((at + 0x100 + i as u64 * 2) as *mut u16) = *c; }
            write16(e.buffer, &e.text);
            *((at + 8) as *mut u64) = at + 0x100;
            *((at + 16) as *mut [u32; 5]) = [n, 1, 1, 0, n];
        }
        _ => {}
    }
    drop(g);
    let sp = f.rsp;
    *((sp - 8) as *mut u64) = back;
    *((sp - 16) as *mut u64) = function;
    DETOUR.with(|d| d.set(Some((sp - 16, argument, at))));
    0
}
thread_local! { static DETOUR: std::cell::Cell<Option<(u64, u64, u64)>> = const { std::cell::Cell::new(None) }; }
pub fn detour() -> Option<(u64, u64, u64)> { DETOUR.with(|d| d.take()) }
fn back() -> u64 {
    static CODE: OnceLock<u64> = OnceLock::new();
    *CODE.get_or_init(|| {
        let Some(at) = mem::map(0, 0x4000, 7, 0, false, "text entry") else { return 0 };
        let c = [0x48u8, 0x83, 0xc4, 0x08, 0x31, 0xc0, 0xc3];
        unsafe { std::ptr::copy_nonoverlapping(c.as_ptr(), at as *mut u8, c.len()); }
        at
    })
}

unsafe fn size(owner: H) -> (f32, [i32; 4]) {
    let (mut c, mut at) = ([0i32; 4], [0i32; 2]);
    GetClientRect(owner, c.as_mut_ptr());
    ClientToScreen(owner, &mut at);
    let k = (c[3] as f32 / 720.0).clamp(0.75, 3.0);
    let (w, h) = ((640.0 * k) as i32, (176.0 * k) as i32);
    (k, [at[0] + (c[2] - w) / 2, at[1] + c[3] - h - (48.0 * k) as i32, w, h])
}
pub unsafe fn place(owner: H) {
    let b = BOX.load(Relaxed) as H;
    if b.is_null() { return; }
    let (k, r) = size(owner);
    SetWindowPos(b, null_mut(), r[0], r[1], r[2], r[3], 0x4 | 0x10);
    let px = |v: f32| (v * k) as i32;
    let font = CreateFontW(-px(22.0), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, wide("Segoe UI").as_ptr());
    let e = EDIT.load(Relaxed) as H;
    SetWindowPos(e, null_mut(), px(38.0), px(63.0), r[2] - px(76.0), px(32.0), 0x4 | 0x10);
    SendMessageW(e, 0x30, font as usize, 1);
    DeleteObject(FONT.swap(font as u64, Relaxed) as H);
    InvalidateRect(b, null_mut(), 1);
}
pub unsafe fn message(owner: H, m: u32) -> bool {
    match m { SHOW => show(owner), HIDE => hide(), SET => fill(), _ => return false }
    true
}
unsafe fn hide() {
    if open() { return; }
    let b = BOX.swap(0, Relaxed) as H;
    EDIT.store(0, Relaxed);
    if !b.is_null() { DestroyWindow(b); }
    DeleteObject(FONT.swap(0, Relaxed) as H);
}
unsafe fn fill() {
    let Some(t) = ENTRY.lock().unwrap().as_ref().map(|e| e.text.clone()) else { return };
    let e = EDIT.load(Relaxed) as H;
    if e.is_null() { return; }
    let t: Vec<u16> = t.iter().flat_map(|&c| if c == 10 { vec![13, 10] } else { vec![c] }).chain([0]).collect();
    SetWindowTextW(e, t.as_ptr());
    SendMessageW(e, 0xb1, t.len(), t.len() as isize);
}
unsafe fn show(owner: H) {
    if !open() { return; }
    if BOX.load(Relaxed) != 0 { fill(); return; }
    let Some((kind, option, max)) = ENTRY.lock().unwrap().as_ref().map(|e| (e.kind, e.option, e.max)) else { return };
    let inst = GetModuleHandleW(null_mut());
    let class = wide("Orbit4Entry");
    RegisterClassW(&WndClassW { style: 3, proc: handle, extra: [0; 2], instance: inst, icon: null_mut(), cursor: LoadCursorW(null_mut(), 32512 as _), brush: null_mut(), menu: null_mut(), name: class.as_ptr() });
    let (_, r) = size(owner);
    let b = CreateWindowExW(0x80, class.as_ptr(), wide("Enter text").as_ptr(), 0x8200_0000, r[0], r[1], r[2], r[3], owner, null_mut(), inst, null_mut());
    if b.is_null() { log!("text entry: the box could not be opened"); finish(End::Cancelled); return; }
    DwmSetWindowAttribute(b, 33, &2, 4);
    let style = 0x5000_0080 | if option & MULTILINE != 0 { 0x44 } else { 0 } | if option & PASSWORD != 0 { 0x20 } else { 0 } | if kind == NUMBER { 0x2000 } else { 0 };
    let e = CreateWindowExW(0, wide("EDIT").as_ptr(), wide("").as_ptr(), style, 0, 0, 10, 10, b, null_mut(), inst, null_mut());
    BOX.store(b as u64, Relaxed);
    EDIT.store(e as u64, Relaxed);
    SendMessageW(e, 0xc5, if option & MULTILINE != 0 { max * 2 } else { max }, 0);
    OLD_EDIT.store(SetWindowLongPtrW(e, -4, edit as *const () as isize) as u64, Relaxed);
    fill();
    place(owner);
    ShowWindow(b, 5);
    SetFocus(e);
}
unsafe extern "system" fn edit(h: H, m: u32, w: usize, l: isize) -> isize {
    match (m, w) {
        (0x100, 0x0d) => {
            let lines = ENTRY.lock().unwrap().as_ref().is_some_and(|e| e.option & MULTILINE != 0);
            if lines && GetKeyState(0x10) < 0 { SendMessageW(h, 0xc2, 1, wide("\r\n").as_ptr() as isize); } else if l >> 30 & 1 == 0 { finish(End::Done); }
            0
        }
        (0x100, 0x1b) => { finish(End::Cancelled); 0 }
        (0x102, 13 | 10 | 27) => 0,
        (0x102, 1) => SendMessageW(h, 0xb1, 0, -1),
        _ => CallWindowProcW(OLD_EDIT.load(Relaxed) as isize, h, m, w, l),
    }
}
const BUTTONS: [(&str, f32); 2] = [("Done  (Enter)", 330.0), ("Cancel  (Esc)", 484.0)];
unsafe extern "system" fn handle(h: H, m: u32, w: usize, l: isize) -> isize {
    let mut c = [0i32; 4];
    GetClientRect(h, c.as_mut_ptr());
    let k = c[3] as f32 / 176.0;
    let px = |v: f32| (v * k) as i32;
    let button = |i: usize| [px(BUTTONS[i].1), px(118.0), px(BUTTONS[i].1 + 128.0), px(154.0)];
    match m {
        0x0f => {
            let mut ps = [0u64; 9];
            let dc = BeginPaint(h, ps.as_mut_ptr() as _);
            let fill = |r: [i32; 4], color: u32| { let b = CreateSolidBrush(color); FillRect(dc, &r, b); DeleteObject(b); };
            fill(c, 0x2a_1a10);
            fill([px(28.0), px(56.0), c[2] - px(28.0), px(102.0)], 0xff_ffff);
            fill(button(0), 0xe0_6a2f);
            fill(button(1), 0x4a_352a);
            SetBkMode(dc, 1);
            let title = ENTRY.lock().unwrap().as_ref().map(|e| e.title.clone()).filter(|t| !t.is_empty()).unwrap_or("Enter text".into());
            let draw = |s: &str, mut r: [i32; 4], high: f32, weight: i32, format: u32| {
                let f = CreateFontW(-px(high), 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, wide("Segoe UI").as_ptr());
                let old = SelectObject(dc, f);
                SetTextColor(dc, 0xff_ffff);
                DrawTextW(dc, wide(s).as_ptr(), -1, &mut r, format | 0x20 | 0x4 | 0x8000 | 0x800);
                SelectObject(dc, old);
                DeleteObject(f);
            };
            draw(&title, [px(28.0), px(16.0), c[2] - px(28.0), px(48.0)], 19.0, 600, 0);
            for i in 0..2 { draw(BUTTONS[i].0, button(i), 15.0, 600, 1); }
            EndPaint(h, ps.as_ptr() as _);
            0
        }
        0x111 if (w >> 16) & 0xffff == 0x300 => {
            let mut b = [0u16; 4100];
            let n = GetWindowTextW(l as H, b.as_mut_ptr(), b.len() as i32).max(0) as usize;
            changed(b[..n].iter().copied().filter(|c| *c != 13).collect());
            0
        }
        0x133 => { SetTextColor(w as H, 0x20_1810); SetBkColor(w as H, 0xff_ffff); static WHITE: OnceLock<u64> = OnceLock::new(); *WHITE.get_or_init(|| CreateSolidBrush(0xff_ffff) as u64) as isize }
        0x202 => {
            let (x, y) = (l as i16 as i32, (l >> 16) as i16 as i32);
            for (i, end) in [End::Done, End::Cancelled].into_iter().enumerate() { let r = button(i); if x >= r[0] && x < r[2] && y >= r[1] && y < r[3] { finish(end); return 0; } }
            SetFocus(EDIT.load(Relaxed) as H);
            0
        }
        0x07 => { SetFocus(EDIT.load(Relaxed) as H); 0 }
        0x10 => { finish(End::Cancelled); 0 }
        0x14 => 1,
        _ => DefWindowProcW(h, m, w, l),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn cutting() {
        assert_eq!(cut(vec![65, 66, 67], 2), [65, 66]);
        assert_eq!(cut(vec![65, 0xd83d, 0xde00], 2), [65]);
        assert_eq!(cut(vec![65, 0xd83d, 0xde00], 3).len(), 3);
    }
    #[test] fn held_buttons_wait() {
        HELD.store(0x4000, Relaxed);
        assert_eq!(filter(0x4010), 0x10);
        assert_eq!(filter(0x10), 0x10);
        assert_eq!(filter(0x4000), 0x4000);
    }
}
