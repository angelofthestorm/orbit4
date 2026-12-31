use crate::win::*;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::{Mutex, atomic::{AtomicU64, Ordering::Relaxed}};

pub const W: usize = 1920;
pub const H: usize = 1080;
pub static SCREEN: Mutex<Vec<u32>> = Mutex::new(Vec::new());
pub static HANDLE: AtomicU64 = AtomicU64::new(0);
pub static DIRECT: AtomicU64 = AtomicU64::new(0);
pub static FRAMES: AtomicU64 = AtomicU64::new(0);

pub fn open() {
    SCREEN.lock().unwrap().resize(W * H, 0);
    std::thread::spawn(|| unsafe { main_loop() });
}
pub unsafe fn show(at: u64) {
    if !crate::mem::readable(at, (W * H * 4) as u64) { return; }
    let from = std::slice::from_raw_parts(at as *const u32, W * H);
    let mut s = SCREEN.lock().unwrap();
    s.clear();
    s.extend(from.iter().map(|p| p >> 16 & 0xff | p & 0xff00 | (p & 0xff) << 16));
    drop(s);
    refresh();
}
pub fn show_pixels(px: &[u32], w: usize, h: usize, paint: bool) {
    if w == 0 || h == 0 || px.len() < w * h { return; }
    let mut s = SCREEN.lock().unwrap();
    s.clear();
    s.extend((0..W * H).map(|i| px[(i / W) * h / H * w + (i % W) * w / W]));
    drop(s);
    if paint { refresh(); }
}
pub fn refresh() {
    let h = HANDLE.load(Relaxed);
    if h != 0 { unsafe { InvalidateRect(h as _, null_mut(), 0); } }
}
static WANT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn wanted() -> bool { WANT.swap(false, Relaxed) }
pub fn save(path: &str) {
    WANT.store(true, Relaxed);
    let t = std::time::Instant::now();
    while WANT.load(Relaxed) && t.elapsed() < std::time::Duration::from_millis(300) { std::thread::sleep(std::time::Duration::from_millis(5)); }
    std::thread::sleep(std::time::Duration::from_millis(20));
    let s = SCREEN.lock().unwrap().clone();
    if s.len() != W * H { return; }
    let mut b = vec![0u8; 54];
    b[..2].copy_from_slice(b"BM");
    for (o, v) in [(2, 54 + (W * H * 4) as u32), (10, 54), (14, 40), (18, W as u32), (22, -(H as i32) as u32), (26, 1 | 32 << 16)] { b[o..o + 4].copy_from_slice(&v.to_le_bytes()); }
    b.extend(s.iter().flat_map(|p| p.to_le_bytes()));
    let _ = std::fs::write(path, b);
}
fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain([0]).collect() }

unsafe extern "system" fn handle(h: *mut c_void, m: u32, w: usize, l: isize) -> isize {
    match m {
        0x10 => { crate::log!("\n-- stopped: window closed --"); crate::kernel::finish(0) }
        0x0f => {
            let mut ps = [0u64; 9];
            let dc = BeginPaint(h, ps.as_mut_ptr() as _);
            if DIRECT.load(Relaxed) != 0 && !crate::splash::ON.load(Relaxed) { EndPaint(h, ps.as_ptr() as _); return 0; }
            let mut r = [0i32; 4];
            GetClientRect(h, r.as_mut_ptr());
            let info: [u32; 11] = [40, W as u32, -(H as i32) as u32, 1 | 32 << 16, 0, 0, 0, 0, 0, 0, 0];
            let s = SCREEN.lock().unwrap();
            SetStretchBltMode(dc, 4);
            StretchDIBits(dc, 0, 0, r[2], r[3], 0, 0, W as i32, H as i32, s.as_ptr() as _, info.as_ptr() as _, 0, 0x00CC_0020);
            drop(s);
            EndPaint(h, ps.as_ptr() as _);
            0
        }
        0x100 if l >> 30 & 1 == 1 => 0,
        0x100 | 0x101 if crate::pad::key(w, m == 0x100) => 0,
        crate::entry::SHOW..=0x8003 if crate::entry::message(h, m) => 0,
        0x08 => { crate::pad::release_keys(); 0 }
        0xff => { crate::pad::raw(l); DefWindowProcW(h, m, w, l) }
        0x03 | 0x05 => { crate::offer::place(h); crate::shaders::moved(h); crate::entry::place(h); DefWindowProcW(h, m, w, l) }
        0x14 => 1,
        0x113 if w == 2 => { crate::shaders::tick(h); 0 }
        0x113 => {
            static LAST: AtomicU64 = AtomicU64::new(0);
            crate::offer::tick(h);
            let n = FRAMES.load(Relaxed);
            let fps = n - LAST.swap(n, Relaxed);
            let draws = crate::gpu::GPU.try_lock().ok().and_then(|g| g.as_ref().map(|g| g.draws)).unwrap_or(0);
            if crate::shell::resting() { SetWindowTextW(h, wide("Orbit4 - rest mode (the PS button wakes it: P or Home on the keyboard)").as_ptr()); return 0; }
            SetWindowTextW(h, wide(&format!("Orbit4 - frame {n}, {fps} per second, {draws} draws")).as_ptr());
            0
        }
        _ => DefWindowProcW(h, m, w, l),
    }
}
unsafe fn main_loop() {
    let class = wide("Orbit4");
    let module = GetModuleHandleW(null_mut());
    let wc = WndClassW { style: 3, proc: handle, extra: [0; 2], instance: module, icon: LoadIconW(module, 1 as _), cursor: LoadCursorW(null_mut(), 32512 as _), brush: null_mut(), menu: null_mut(), name: class.as_ptr() };
    RegisterClassW(&wc);
    let mut r = [0i32, 0, 1280, 720];
    const OVERLAPPED: u32 = 0x00CF_0000;
    AdjustWindowRect(r.as_mut_ptr(), OVERLAPPED, 0);
    let (x, y, kind) = if std::env::var_os("ORBIT4_ASIDE").is_some() { (-9000, 0, 0x80) } else { (i32::MIN, i32::MIN, 0) };
    let h = CreateWindowExW(kind, class.as_ptr(), wide("Orbit4 - starting").as_ptr(), OVERLAPPED, x, y, r[2] - r[0], r[3] - r[1], null_mut(), null_mut(), module, null_mut());
    if h.is_null() { crate::log!("the output window could not be opened (error {})", GetLastError()); return; }
    if std::env::args().any(|a| a == "--live" || a == "--press") { ShowWindow(h, 4); } else { ShowWindow(h, 5); SetForegroundWindow(h); }
    HANDLE.store(h as u64, Relaxed);
    let pads: [u64; 2] = [1 | 5 << 16, h as u64];
    if RegisterRawInputDevices(pads.as_ptr() as _, 1, 16) == 0 { crate::log!("PlayStation controllers will not work (error {})", GetLastError()); }
    SetTimer(h, 1, 1000, null_mut());
    SetTimer(h, 2, 200, null_mut());
    let mut m = [0u64; 6];
    while GetMessageW(m.as_mut_ptr() as _, null_mut(), 0, 0) > 0 { TranslateMessage(m.as_ptr() as _); DispatchMessageW(m.as_ptr() as _); }
}
