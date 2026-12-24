use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};

type H = *mut c_void;

#[link(name = "user32")]
extern "system" {
    fn RegisterClassW(c: *const crate::win::WndClassW) -> u16;
    fn CreateWindowExW(ex: u32, class: *const u16, title: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: H, menu: H, inst: H, p: H) -> H;
    fn DestroyWindow(h: H) -> i32;
    fn SetWindowPos(h: H, after: H, x: i32, y: i32, w: i32, cy: i32, f: u32) -> i32;
    fn ClientToScreen(h: H, p: *mut [i32; 2]) -> i32;
    fn FillRect(dc: H, r: *const [i32; 4], brush: H) -> i32;
    fn DrawTextW(dc: H, s: *const u16, n: i32, r: *mut [i32; 4], fmt: u32) -> i32;
    fn DrawIconEx(dc: H, x: i32, y: i32, icon: H, w: i32, h: i32, step: u32, brush: H, flags: u32) -> i32;
    fn LoadImageW(i: H, name: usize, kind: u32, w: i32, h: i32, flags: u32) -> H;
    fn DestroyIcon(i: H) -> i32;
    fn IsIconic(h: H) -> i32;
}
#[link(name = "gdi32")]
extern "system" {
    fn CreateSolidBrush(c: u32) -> H;
    fn CreateFontW(h: i32, w: i32, esc: i32, ori: i32, weight: i32, it: u32, ul: u32, so: u32, cs: u32, op: u32, cp: u32, q: u32, pf: u32, face: *const u16) -> H;
    fn SelectObject(dc: H, o: H) -> H;
    fn DeleteObject(o: H) -> i32;
    fn SetBkMode(dc: H, m: i32) -> i32;
    fn SetTextColor(dc: H, c: u32) -> u32;
}
#[link(name = "dwmapi")]
extern "system" { fn DwmSetWindowAttribute(h: H, a: u32, v: *const i32, n: u32) -> i32; }

const SECONDS: u32 = 25;
pub const BUTTON: u32 = 0x10_0000;
static NOTE: AtomicU64 = AtomicU64::new(0);
static TICKS: AtomicU32 = AtomicU32::new(0);

fn version() -> Option<&'static str> {
    static V: OnceLock<Option<String>> = OnceLock::new();
    V.get_or_init(|| std::env::var("ORBIT4_UPDATE").ok().filter(|v| v.len() < 16 && v.bytes().all(|c| c.is_ascii_digit() || c == b'.'))).as_deref()
}
fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain([0]).collect() }
pub fn shown() -> bool { NOTE.load(Relaxed) != 0 }

pub fn accept() {
    static ONCE: AtomicBool = AtomicBool::new(false);
    if ONCE.swap(true, Relaxed) { return; }
    crate::log!("-- stopped: to update Orbit4 --");
    std::thread::spawn(|| { println!("@update"); crate::kernel::finish(0) });
}

unsafe fn size(owner: H) -> (f32, [i32; 4]) {
    let (mut c, mut at) = ([0i32; 4], [0i32; 2]);
    crate::win::GetClientRect(owner, c.as_mut_ptr());
    ClientToScreen(owner, &mut at);
    let k = (c[3] as f32 / 720.0).clamp(0.75, 3.0);
    let (w, h, gap) = ((380.0 * k) as i32, (84.0 * k) as i32, (24.0 * k) as i32);
    (k, [at[0] + c[2] - w - gap, at[1] + gap, w, h])
}
pub unsafe fn place(owner: H) {
    let n = NOTE.load(Relaxed) as H;
    if n.is_null() || IsIconic(owner) != 0 { return; }
    let (_, r) = size(owner);
    SetWindowPos(n, null_mut(), r[0], r[1], r[2], r[3], 0x4 | 0x10);
}

pub unsafe fn tick(owner: H) {
    if version().is_none() || TICKS.load(Relaxed) > SECONDS { return; }
    let busy = crate::shell::running_title().is_some() || crate::shell::resting();
    if !shown() {
        if busy || crate::splash::ON.load(Relaxed) || crate::window::FRAMES.load(Relaxed) < 60 { return; }
        open(owner);
        return;
    }
    if busy || TICKS.fetch_add(1, Relaxed) >= SECONDS {
        TICKS.store(SECONDS + 1, Relaxed);
        DestroyWindow(NOTE.swap(0, Relaxed) as H);
    }
}

unsafe fn open(owner: H) {
    let inst = crate::win::GetModuleHandleW(null_mut());
    let class = wide("Orbit4Offer");
    RegisterClassW(&crate::win::WndClassW { style: 3, proc: handle, extra: [0; 2], instance: inst, icon: null_mut(), cursor: crate::win::LoadCursorW(null_mut(), 32649 as _), brush: null_mut(), menu: null_mut(), name: class.as_ptr() });
    let (_, r) = size(owner);
    let h = CreateWindowExW(0x0800_0080, class.as_ptr(), wide("Orbit4 update").as_ptr(), 0x8000_0000, r[0], r[1], r[2], r[3], owner, null_mut(), inst, null_mut());
    if h.is_null() { TICKS.store(SECONDS + 1, Relaxed); return; }
    DwmSetWindowAttribute(h, 33, &2, 4);
    NOTE.store(h as u64, Relaxed);
    crate::win::ShowWindow(h, 4);
    crate::log!("offering Orbit4 {}", version().unwrap_or(""));
}

unsafe extern "system" fn handle(h: H, m: u32, w: usize, l: isize) -> isize {
    match m {
        0x0f => {
            let mut ps = [0u64; 9];
            let dc = crate::win::BeginPaint(h, ps.as_mut_ptr() as _);
            let mut c = [0i32; 4];
            crate::win::GetClientRect(h, c.as_mut_ptr());
            let k = c[3] as f32 / 84.0;
            let px = |v: f32| (v * k) as i32;
            let back = CreateSolidBrush(0x5c_2a0b);
            FillRect(dc, &c, back);
            DeleteObject(back);
            let icon = LoadImageW(crate::win::GetModuleHandleW(null_mut()), 1, 1, px(44.0), px(44.0), 0);
            DrawIconEx(dc, px(18.0), px(20.0), icon, px(44.0), px(44.0), 0, null_mut(), 3);
            DestroyIcon(icon);
            SetBkMode(dc, 1);
            for (s, top, high, weight, color) in [(format!("Orbit4 {} is available", version().unwrap_or("")), 17.0, 18.0, 600, 0xff_ffff), ("Touchpad or T key: update now".to_string(), 44.0, 15.0, 400, 0xf2_d9c4)] {
                let f = CreateFontW(-px(high), 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, wide("Segoe UI").as_ptr());
                let old = SelectObject(dc, f);
                SetTextColor(dc, color);
                DrawTextW(dc, wide(&s).as_ptr(), -1, &mut [px(78.0), px(top), c[2] - px(12.0), px(top + 26.0)], 0x20 | 0x4 | 0x8000);
                SelectObject(dc, old);
                DeleteObject(f);
            }
            crate::win::EndPaint(h, ps.as_ptr() as _);
            0
        }
        0x0201 => { accept(); 0 }
        0x0021 => 3,
        0x14 => 1,
        _ => crate::win::DefWindowProcW(h, m, w, l),
    }
}
