use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, Once, OnceLock};
use std::time::{Duration, Instant};

type H = *mut c_void;
#[link(name = "user32")]
extern "system" {
    fn DestroyWindow(h: H) -> i32;
    fn SetWindowPos(h: H, after: H, x: i32, y: i32, w: i32, cy: i32, f: u32) -> i32;
    fn ClientToScreen(h: H, p: *mut [i32; 2]) -> i32;
    fn FillRect(dc: H, r: *const [i32; 4], brush: H) -> i32;
    fn DrawTextW(dc: H, s: *const u16, n: i32, r: *mut [i32; 4], fmt: u32) -> i32;
    fn IsIconic(h: H) -> i32;
    fn PostMessageW(h: H, m: u32, w: usize, l: isize) -> i32;
    fn SetLayeredWindowAttributes(h: H, key: u32, alpha: u8, how: u32) -> i32;
    fn GetDC(h: H) -> H;
    fn ReleaseDC(h: H, dc: H) -> i32;
}
#[link(name = "gdi32")]
extern "system" {
    fn CreateSolidBrush(c: u32) -> H;
    fn CreateFontW(h: i32, w: i32, esc: i32, ori: i32, weight: i32, it: u32, ul: u32, so: u32, cs: u32, op: u32, cp: u32, q: u32, pf: u32, face: *const u16) -> H;
    fn SelectObject(dc: H, o: H) -> H;
    fn DeleteObject(o: H) -> i32;
    fn SetBkMode(dc: H, m: i32) -> i32;
    fn SetTextColor(dc: H, c: u32) -> u32;
    fn CreateCompatibleDC(dc: H) -> H;
    fn CreateCompatibleBitmap(dc: H, w: i32, h: i32) -> H;
    fn BitBlt(dc: H, x: i32, y: i32, w: i32, h: i32, from: H, sx: i32, sy: i32, how: u32) -> i32;
    fn DeleteDC(dc: H) -> i32;
    fn GdiFlush() -> i32;
}
#[repr(C)]
struct GdipStart { version: u32, debug: H, no_thread: i32, no_codecs: i32 }
#[link(name = "gdiplus")]
extern "system" {
    fn GdiplusStartup(token: *mut usize, input: *const GdipStart, out: H) -> i32;
    fn GdipCreateBitmapFromFile(name: *const u16, img: *mut H) -> i32;
    fn GdipCreateFromHDC(dc: H, g: *mut H) -> i32;
    fn GdipDeleteGraphics(g: H) -> i32;
    fn GdipSetInterpolationMode(g: H, m: i32) -> i32;
    fn GdipSetPixelOffsetMode(g: H, m: i32) -> i32;
    fn GdipSetSmoothingMode(g: H, m: i32) -> i32;
    fn GdipDrawImageRectI(g: H, img: H, x: i32, y: i32, w: i32, h: i32) -> i32;
    fn GdipGetImageWidth(img: H, v: *mut u32) -> i32;
    fn GdipGetImageHeight(img: H, v: *mut u32) -> i32;
    fn GdipDisposeImage(img: H) -> i32;
    fn GdipCreateSolidFill(argb: u32, b: *mut H) -> i32;
    fn GdipDeleteBrush(b: H) -> i32;
    fn GdipFillRectangle(g: H, b: H, x: f32, y: f32, w: f32, h: f32) -> i32;
}
#[link(name = "dwmapi")]
extern "system" {
    fn DwmSetWindowAttribute(h: H, a: u32, v: *const i32, n: u32) -> i32;
    fn DwmFlush() -> i32;
}
#[link(name = "kernel32")]
extern "system" { fn GetCurrentThread() -> H; fn SetThreadPriority(t: H, p: i32) -> i32; }

static ALL: AtomicU32 = AtomicU32::new(0);
static LEFT: AtomicU32 = AtomicU32::new(0);
static WAITING: AtomicU32 = AtomicU32::new(0);
static PLAY: AtomicBool = AtomicBool::new(false);
#[derive(Clone, Copy, PartialEq, Default)]
pub struct State { pub done: u32, pub all: u32, pub waits: bool, pub cover: bool, pub again: bool }
const NOTHING: State = State { done: 0, all: 0, waits: false, cover: false, again: false };
static TOLD: Mutex<State> = Mutex::new(NOTHING);
static OWN: Mutex<State> = Mutex::new(NOTHING);
static ASKS: AtomicBool = AtomicBool::new(false);
static NOTE: AtomicU64 = AtomicU64::new(0);

fn option(name: &str) -> bool {
    static S: OnceLock<String> = OnceLock::new();
    S.get_or_init(|| std::env::var("ORBIT4_SHADERS").unwrap_or_default()).split(',').any(|w| w == name)
}
pub fn play_now() -> bool { PLAY.load(Relaxed) || option("now") }
pub struct Busy;
pub fn begin() -> Busy {
    static REPORT: Once = Once::new();
    REPORT.call_once(|| { std::thread::spawn(report); });
    if LEFT.fetch_add(1, Relaxed) == 0 && quiet(LONG) && !OWN.lock().unwrap().cover { ALL.store(0, Relaxed); }
    ALL.fetch_add(1, Relaxed);
    Busy
}
impl Drop for Busy { fn drop(&mut self) { *LAST.lock().unwrap() = Some(Instant::now()); LEFT.fetch_sub(1, Relaxed); } }
static LAST: Mutex<Option<Instant>> = Mutex::new(None);
const PAUSE: Duration = Duration::from_millis(2500);
const LONG: Duration = Duration::from_secs(60);
fn quiet(pause: Duration) -> bool { LAST.lock().unwrap().is_none_or(|t| t.elapsed() > pause) }
pub struct Waits;
pub fn waits() -> Waits { WAITING.fetch_add(1, Relaxed); Waits }
impl Drop for Waits { fn drop(&mut self) { WAITING.fetch_sub(1, Relaxed); } }

pub fn curious() -> bool {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    if !OWN.lock().unwrap().cover && LEFT.load(Relaxed) == 0 { return false; }
    let mut l = LAST.lock().unwrap();
    if l.is_some_and(|t| t.elapsed() < Duration::from_millis(600)) { return false; }
    *l = Some(Instant::now());
    true
}
static LIT: AtomicBool = AtomicBool::new(false);
pub fn lit(on: bool) { LIT.store(on, Relaxed); }

#[derive(Default)]
struct Cover { on: bool, again: bool, gone: f32, since: f32, still: f32, moving: f32, idle: f32 }
impl Cover {
    fn look(&mut self, step: f32, frames: u64, left: u32, lit: bool, hurry: bool) -> bool {
        self.still = if frames == 0 { self.still + step } else { 0.0 };
        self.moving = if frames == 0 { 0.0 } else { self.moving + step };
        self.idle = if left == 0 { self.idle + step } else { 0.0 };
        self.since += step;
        self.gone += step;
        if !self.on {
            let after = match (self.starts(), lit) { (true, false) => 1.2, (true, true) => 3.0, (false, false) => 4.0, (false, true) => f32::MAX };
            if left > 0 && self.still > after { (self.on, self.since) = (true, 0.0); }
        } else if self.since > 1.5 {
            let pause = (self.since * 0.25).clamp(3.0, 8.0);
            let seen = lit && self.moving > if hurry { 0.7 } else if self.idle > pause { 1.0 } else { 15.0 };
            if seen || self.moving > 20.0 && left == 0 || self.idle > 30.0 { (self.on, self.again, self.gone) = (false, true, 0.0); }
        }
        self.on
    }
    fn starts(&self) -> bool { !self.again || self.gone < 90.0 }
}
fn report() {
    const STEP: Duration = Duration::from_millis(200);
    let (mut last, mut cover, mut frames) = (NOTHING, Cover::default(), 0);
    let game = crate::fs::title().is_some();
    loop {
        std::thread::sleep(STEP);
        let (all, left, n) = (ALL.load(Relaxed), LEFT.load(Relaxed), crate::window::FRAMES.load(Relaxed));
        let on = game && cover.look(STEP.as_secs_f32(), n.wrapping_sub(frames), left, LIT.load(Relaxed), play_now());
        frames = n;
        let s = if left == 0 && quiet(PAUSE) && !on { NOTHING } else { State { done: all.saturating_sub(left), all, waits: WAITING.load(Relaxed) > 0 && !play_now(), cover: on, again: !cover.starts() } };
        if s == last { continue; }
        if s.cover != last.cover { crate::log!("shaders: {} of {}, the game's picture {}", s.done, s.all, if s.cover { "covers the window" } else { "is taken away" }); }
        last = s;
        *OWN.lock().unwrap() = s;
        crate::shell::tell_menu(&format!("shaders {} {} {} {} {}", s.done, s.all, s.waits as u32, s.cover as u32, s.again as u32));
    }
}
pub fn told(w: &[&str]) {
    let n = |i: usize| w.get(i).and_then(|w| w.parse::<u32>().ok()).unwrap_or(0);
    *TOLD.lock().unwrap() = State { done: n(0), all: n(1), waits: n(2) == 1, cover: n(3) == 1, again: n(4) == 1 };
}
pub fn skip() {
    if PLAY.swap(true, Relaxed) { return; }
    crate::log!("shaders: playing before all are ready");
    crate::raster::card::play_now();
}
pub fn chosen() -> bool {
    if !ASKS.swap(false, Relaxed) { return false; }
    SKIPPED.store(true, Relaxed);
    if crate::shell::running_title().is_some() { crate::shell::say("play"); } else { skip(); }
    true
}

fn wide(s: &str) -> Vec<u16> { s.encode_utf16().chain([0]).collect() }
unsafe fn place(owner: H) -> [i32; 4] {
    let (mut c, mut at) = ([0i32; 4], [0i32; 2]);
    crate::win::GetClientRect(owner, c.as_mut_ptr());
    ClientToScreen(owner, &mut at);
    if FULL.load(Relaxed) { return [at[0], at[1], c[2], c[3]]; }
    let k = (c[3] as f32 / 720.0).clamp(0.75, 3.0);
    let (w, h, gap) = ((320.0 * k) as i32, (76.0 * k) as i32, (24.0 * k) as i32);
    [at[0] + c[2] - w - gap, at[1] + c[3] - h - gap, w, h]
}
pub unsafe fn moved(owner: H) {
    let n = NOTE.load(Relaxed) as H;
    if n.is_null() || IsIconic(owner) != 0 { return; }
    let r = place(owner);
    SetWindowPos(n, null_mut(), r[0], r[1], r[2], r[3], 0x4 | 0x10);
}
struct Shown { from: Option<Instant>, small: Option<Instant>, now: State, ready: Option<Instant>, bar: f32, solid: f32, leaves: bool, drawn: Option<Instant>, pace: (u32, f32, f32), back: Option<(H, i32, i32, String)> }
thread_local! { static SHOWN: std::cell::RefCell<Shown> = const { std::cell::RefCell::new(Shown { from: None, small: None, now: NOTHING, ready: None, bar: 0.0, solid: 0.0, leaves: false, drawn: None, pace: (0, 0.0, 0.0), back: None }) }; }
fn state() -> (State, Option<String>) {
    let Some(t) = crate::shell::running_title() else { *TOLD.lock().unwrap() = NOTHING; return (*OWN.lock().unwrap(), crate::fs::title()) };
    let mut s = *TOLD.lock().unwrap();
    if !crate::shell::game_in_front() { s = State { cover: false, waits: false, ..s }; }
    (if s.all > 0 { s } else { *OWN.lock().unwrap() }, Some(t))
}
pub unsafe fn tick(owner: H) {
    if option("hide") { return; }
    let (s, title) = state();
    let n = NOTE.load(Relaxed) as H;
    let show = SHOWN.with(|v| {
        let v = &mut *v.borrow_mut();
        let t = Instant::now();
        v.from = if s.done < s.all { v.from.or(Some(t)) } else { None };
        if s.done != v.now.done { v.ready = Some(t); }
        let (up, full) = (!n.is_null(), FULL.load(Relaxed));
        if s.all > 0 { v.now = if up { State { cover: v.now.cover, again: v.now.again, ..s } } else { s }; }
        let small = up && !full && !v.leaves && s.all > 0 || !up && worth(s, v.from.map_or(0.0, |f| f.elapsed().as_secs_f32()), v.small.map_or(f32::MAX, |f| f.elapsed().as_secs_f32()));
        if up && !full { v.small = Some(t); }
        let show = (s.cover || small) && IsIconic(owner) == 0 && !crate::splash::ON.load(Relaxed) && (!up || full == s.cover);
        if up { v.leaves = !show; if !show { (v.from, v.small) = (None, Some(t)); } }
        show
    });
    ASKS.store(show && s.cover && !SKIPPED.load(Relaxed), Relaxed);
    if s.all == 0 { SKIPPED.store(false, Relaxed); }
    if show && n.is_null() { FULL.store(s.cover, Relaxed); open(owner, title.unwrap_or_default()); }
}
static SKIPPED: AtomicBool = AtomicBool::new(false);
fn worth(s: State, pending: f32, since: f32) -> bool {
    let left = s.all.saturating_sub(s.done);
    pending > 6.0 || pending > 3.5 && (left >= 10 || since > 30.0 && (left >= 4 || s.waits))
}
static FULL: AtomicBool = AtomicBool::new(false);
unsafe fn close(h: H) {
    NOTE.store(0, Relaxed);
    DestroyWindow(h);
    SetThreadPriority(GetCurrentThread(), 0);
    SHOWN.with(|v| { let v = &mut *v.borrow_mut(); let (n, t, most) = std::mem::take(&mut v.pace); crate::log!("shaders: notice up for {t:.1} s, {:.0} steps a second, longest gap {:.0} ms", n as f32 / t.max(0.01), most * 1000.0); (v.bar, v.solid, v.leaves, v.drawn) = (0.0, 0.0, false, None); if let Some(b) = v.back.take() { DeleteObject(b.0); } });
}
const STEP: u32 = 0x8001;
static ASKED: AtomicBool = AtomicBool::new(false);
unsafe fn open(owner: H, title: String) {
    let inst = crate::win::GetModuleHandleW(null_mut());
    let class = wide("Orbit4Shaders");
    static ONCE: Once = Once::new();
    ONCE.call_once(|| { crate::win::RegisterClassW(&crate::win::WndClassW { style: 3, proc: handle, extra: [0; 2], instance: inst, icon: null_mut(), cursor: crate::win::LoadCursorW(null_mut(), 32512 as _), brush: null_mut(), menu: null_mut(), name: class.as_ptr() }); });
    let r = place(owner);
    SHOWN.with(|v| v.borrow_mut().back = Some((null_mut(), 0, 0, title)));
    let h = crate::win::CreateWindowExW(0x0808_0080, class.as_ptr(), wide("Orbit4 shaders").as_ptr(), 0x8000_0000, r[0], r[1], r[2], r[3], owner, null_mut(), inst, null_mut());
    if h.is_null() { return; }
    DwmSetWindowAttribute(h, 33, &if FULL.load(Relaxed) { 1 } else { 3 }, 4);
    SetLayeredWindowAttributes(h, 0, 0, 2);
    NOTE.store(h as u64, Relaxed);
    ASKED.store(false, Relaxed);
    crate::win::ShowWindow(h, 4);
    SetThreadPriority(GetCurrentThread(), 2);
    let n = h as u64;
    std::thread::spawn(move || {
        SetThreadPriority(GetCurrentThread(), 2);
        while NOTE.load(Relaxed) == n {
            let t = Instant::now();
            if DwmFlush() != 0 || t.elapsed() < Duration::from_millis(2) { std::thread::sleep(Duration::from_millis(8)); }
            if !ASKED.swap(true, Relaxed) { PostMessageW(n as H, STEP, 0, 0); }
        }
    });
}
fn aim(s: State, leaves: bool, waited: f32) -> f32 {
    if leaves { return 1.0; }
    let all = if s.cover { s.all.max(24) } else { s.all.max(1) } as f32;
    let next = if s.done < s.all { 0.9 * (1.0 - (-waited / 8.0).exp()) } else { 0.0 };
    ((s.done.min(s.all) as f32 + next) / all).min(0.97)
}
unsafe fn step(h: H) {
    let mut c = [0i32; 4];
    crate::win::GetClientRect(h, c.as_mut_ptr());
    let gone = SHOWN.with(|v| {
        let v = &mut *v.borrow_mut();
        let t = Instant::now();
        let dt = v.drawn.map_or(0.0, |d| (t - d).as_secs_f32());
        v.pace = (v.pace.0 + 1, v.pace.1 + dt, v.pace.2.max(dt));
        let dt = dt.min(0.1);
        v.drawn = Some(t);
        let was = v.solid;
        v.solid = if v.leaves { v.solid - dt / 0.35 } else { v.solid + dt / 0.25 }.clamp(0.0, 1.0);
        if v.solid != was { let e = v.solid * v.solid * (3.0 - 2.0 * v.solid); SetLayeredWindowAttributes(h, 0, (e * 255.0) as u8, 2); }
        let to = aim(v.now, v.leaves, v.ready.map_or(0.0, |r| r.elapsed().as_secs_f32()));
        v.bar += (to - v.bar).max(0.0) * (1.0 - (-dt / if v.leaves { 0.08 } else { 0.5 }).exp());
        if v.leaves && v.solid <= 0.0 { return true; }
        let dc = GetDC(h);
        paint(dc, c[2], c[3], v, false);
        ReleaseDC(h, dc);
        false
    });
    if gone { close(h); }
}
fn words(s: State) -> (&'static str, String, &'static str) {
    let second = match (s.cover, s.again) {
        (true, false) => "Needed once per game. Press the touchpad or T to play without waiting.",
        (true, true) => "New scene, needed once. Press the touchpad or T to play without waiting.",
        (false, _) => "New scene, needed once",
    };
    ("Compiling shaders", format!("{} of {}", s.done.min(s.all), s.all), second)
}
unsafe fn fill(dc: H, r: [i32; 4], color: u32) { let b = CreateSolidBrush(color); FillRect(dc, &r, b); DeleteObject(b); }
unsafe fn line(dc: H, s: &str, r: [i32; 4], high: i32, face: &str, color: u32, how: u32) {
    let f = CreateFontW(-high, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 4, 0, wide(face).as_ptr());
    let old = SelectObject(dc, f);
    SetBkMode(dc, 1);
    SetTextColor(dc, color);
    DrawTextW(dc, wide(s).as_ptr(), -1, &mut { r }, 0x20 | 0x4 | 0x800 | 0x8000 | how);
    SelectObject(dc, old);
    DeleteObject(f);
}
unsafe fn picture(g: H, file: Option<std::path::PathBuf>, at: [i32; 4]) -> bool {
    let mut img = null_mut();
    let Some(p) = file else { return false };
    if GdipCreateBitmapFromFile(wide(&p.to_string_lossy()).as_ptr(), &mut img) != 0 || img.is_null() { return false; }
    let (mut w, mut h) = (0u32, 0u32);
    GdipGetImageWidth(img, &mut w);
    GdipGetImageHeight(img, &mut h);
    if w > 0 && h > 0 {
        let k = (at[2] as f64 / w as f64).max(at[3] as f64 / h as f64);
        let (dw, dh) = ((w as f64 * k).ceil() as i32 + 2, (h as f64 * k).ceil() as i32 + 2);
        GdipDrawImageRectI(g, img, at[0] + (at[2] - dw) / 2, at[1] + (at[3] - dh) / 2, dw, dh);
    }
    GdipDisposeImage(img);
    w > 0
}
unsafe fn graphics(dc: H) -> H {
    static START: Once = Once::new();
    START.call_once(|| { let mut t = 0; GdiplusStartup(&mut t, &GdipStart { version: 1, debug: null_mut(), no_thread: 0, no_codecs: 0 }, null_mut()); });
    let mut g = null_mut();
    GdipCreateFromHDC(dc, &mut g);
    GdipSetInterpolationMode(g, 7);
    GdipSetPixelOffsetMode(g, 4);
    GdipSetSmoothingMode(g, 4);
    g
}
fn of_title(title: &str, n: &str) -> Option<std::path::PathBuf> {
    [format!("/user/appmeta/{title}/{n}"), format!("/user/app/{title}/sce_sys/{n}")].iter().find_map(|p| crate::fs::resolve(p).filter(|p| p.is_file()))
}
unsafe fn still(dc: H, w: i32, h: i32, file: &dyn Fn(&str) -> Option<std::path::PathBuf>) {
    let k = h as f32 / 720.0;
    let px = |v: f32| (v * k) as i32;
    fill(dc, [0, 0, w, h], 0);
    let g = graphics(dc);
    let art = picture(g, file("pic1.png").or_else(|| file("pic0.png")), [0, 0, w, h]);
    if !art {
        let side = px(256.0);
        picture(g, file("icon0.png"), [(w - side) / 2, px(170.0), side, side]);
    }
    let (top, end) = (h * 9 / 16, h * 13 / 16);
    for y in top..h {
        let t = ((y - top) as f32 / (end - top) as f32).min(1.0);
        let mut b = null_mut();
        GdipCreateSolidFill(((t * t * (3.0 - 2.0 * t) * 240.0) as u32) << 24, &mut b);
        GdipFillRectangle(g, b, 0.0, y as f32, w as f32, 1.0);
        GdipDeleteBrush(b);
    }
    GdipDeleteGraphics(g);
    GdiFlush();
    if art { return; }
    let name = file("param.sfo").and_then(|p| std::fs::read(p).ok()).and_then(|b| crate::pkg::Sfo::parse(&b)).and_then(|s| s.text("TITLE"));
    line(dc, &name.unwrap_or_default(), [px(40.0), px(446.0), w - px(40.0), px(488.0)], px(30.0), "Segoe UI Light", 0xff_ffff, 1);
}
fn column(w: i32, k: f32) -> (i32, i32) { let long = ((600.0 * k) as i32).min(w - (48.0 * k) as i32); ((w - long) / 2, (w + long) / 2) }
unsafe fn bar(dc: H, a: i32, b: i32, y: f32, high: f32, part: f32) {
    let g = graphics(dc);
    for (color, long) in [(0x40_ffffff, 1.0), (0xff_ffffff, part)] {
        let mut br = null_mut();
        GdipCreateSolidFill(color, &mut br);
        GdipFillRectangle(g, br, a as f32, y.round(), (b - a) as f32 * long, high.round().max(2.0));
        GdipDeleteBrush(br);
    }
    GdipDeleteGraphics(g);
    GdiFlush();
}
unsafe fn paint(screen: H, w: i32, h: i32, v: &mut Shown, whole: bool) {
    let full = FULL.load(Relaxed);
    if w < 1 || h < 1 { return; }
    let old = !v.back.as_ref().is_some_and(|b| !b.0.is_null() && (b.1, b.2) == (w, h));
    if old {
        let Some(b) = v.back.take() else { return };
        DeleteObject(b.0);
        let (d, m) = (CreateCompatibleDC(screen), CreateCompatibleBitmap(screen, w, h));
        let o = SelectObject(d, m);
        if full { still(d, w, h, &|n| of_title(&b.3, n)); } else { fill(d, [0, 0, w, h], 0x1c_1614); }
        SelectObject(d, o);
        DeleteDC(d);
        v.back = Some((m, w, h, b.3));
    }
    let k = h as f32 / if full { 720.0 } else { 76.0 };
    let top = if full && !whole && !old { (600.0 * k) as i32 } else { 0 };
    let (dc, map, d) = (CreateCompatibleDC(screen), CreateCompatibleBitmap(screen, w, h - top), CreateCompatibleDC(screen));
    let (before, o) = (SelectObject(dc, map), SelectObject(d, v.back.as_ref().unwrap().0));
    BitBlt(dc, 0, 0, w, h - top, d, 0, top, 0x00cc_0020);
    moving(dc, w, h, top, v.now, full, v.bar);
    BitBlt(screen, 0, top, w, h - top, dc, 0, 0, 0x00cc_0020);
    SelectObject(d, o);
    SelectObject(dc, before);
    DeleteDC(d);
    DeleteObject(map);
    DeleteDC(dc);
}
unsafe fn moving(dc: H, w: i32, h: i32, top: i32, s: State, full: bool, part: f32) {
    let (first, count, second) = words(State { cover: full, ..s });
    let k = h as f32 / if full { 720.0 } else { 76.0 };
    let px = |v: f32| (v * k) as i32 - top;
    let size = |v: f32| (v * k) as i32;
    let ((a, b), rows, sizes) = if full { (column(w, k), [604.0, 632.0, 640.0, 654.0, 678.0], (18.0, 15.0)) } else { ((size(16.0), w - size(16.0)), [10.0, 33.0, 38.0, 46.0, 67.0], (15.0, 13.0)) };
    line(dc, first, [a, px(rows[0]), b, px(rows[1])], size(sizes.0), "Segoe UI", 0xff_ffff, 0);
    line(dc, &count, [a, px(rows[0]), b, px(rows[1])], size(sizes.0), "Segoe UI", 0xff_ffff, 2);
    bar(dc, a, b, rows[2] * k - top as f32, if full { 3.0 } else { 2.0 } * k, part);
    line(dc, second, [a, px(rows[3]), b, px(rows[4])], size(sizes.1), "Segoe UI", 0xc8_c4c0, 0);
}
unsafe extern "system" fn handle(h: H, m: u32, w: usize, l: isize) -> isize {
    match m {
        0x0f => {
            let mut ps = [0u64; 9];
            let screen = crate::win::BeginPaint(h, ps.as_mut_ptr() as _);
            let mut c = [0i32; 4];
            crate::win::GetClientRect(h, c.as_mut_ptr());
            SHOWN.with(|v| paint(screen, c[2], c[3], &mut v.borrow_mut(), true));
            crate::win::EndPaint(h, ps.as_ptr() as _);
            0
        }
        STEP => { ASKED.store(false, Relaxed); step(h); 0 }
        0x0201 => { chosen(); 0 }
        0x0021 => 3,
        0x14 => 1,
        _ => crate::win::DefWindowProcW(h, m, w, l),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const S: State = State { done: 3, all: 12, waits: true, cover: false, again: false };
    #[test]
    fn what_is_said() {
        let full = State { cover: true, ..S };
        assert_eq!(words(full).1, "3 of 12");
        for s in [State { waits: false, ..full }, State { done: 12, ..full }] { assert_eq!((words(s).0, words(s).2), (words(full).0, words(full).2)); }
    }
    #[test]
    fn when_the_small_notice_comes() {
        assert!(!worth(S, 3.0, f32::MAX) && worth(S, 4.0, f32::MAX));
        assert!(!worth(S, 4.0, 10.0));
        assert!(worth(State { all: 40, ..S }, 4.0, 10.0) && worth(S, 7.0, 10.0));
        assert!(!worth(State { done: 11, waits: false, ..S }, 4.0, f32::MAX));
    }
    #[test]
    fn the_bar_goes_on() {
        let s = State { cover: true, done: 20, all: 40, ..S };
        assert!(aim(s, false, 0.0) < aim(s, false, 5.0) && aim(s, false, 60.0) < aim(State { done: 21, ..s }, false, 0.0));
        assert!(aim(State { done: 3, all: 4, ..s }, false, 0.0) < 0.2 && aim(State { done: 40, ..s }, false, 0.0) < 1.0);
        assert_eq!(aim(s, true, 0.0), 1.0);
    }
    #[test]
    fn when_the_picture_covers_the_window() {
        let run = |c: &mut Cover, n: u32, frames, left, lit| { let mut on = false; for _ in 0..n { on = c.look(0.2, frames, left, lit, false); } on };
        let mut c = Cover::default();
        assert!(!run(&mut c, 50, 12, 5, true));
        assert!(!run(&mut c, 50, 0, 0, false));
        let mut c = Cover::default();
        assert!(!run(&mut c, 5, 0, 5, false));
        assert!(run(&mut c, 5, 0, 5, false));
        assert!(run(&mut c, 50, 12, 0, false));
        assert!(run(&mut c, 5, 0, 5, true));
        assert!(run(&mut c, 10, 12, 0, true));
        assert!(run(&mut c, 10, 0, 5, true));
        assert!(!run(&mut c, 80, 12, 0, true));
        assert!(run(&mut c, 8, 0, 5, false) && c.starts());
        assert!(!run(&mut c, 160, 0, 0, true));
        assert!(!run(&mut c, 600, 12, 0, true) && !c.starts());
        assert!(!run(&mut c, 100, 0, 5, true));
        assert!(run(&mut c, 25, 0, 5, false) && { c.look(1.0, 9, 5, true, true); !c.look(1.0, 9, 5, true, true) });
    }
    #[test]
    #[ignore]
    fn draws() {
        #[link(name = "gdi32")]
        extern "system" { fn GetDIBits(dc: H, b: H, a: u32, n: u32, p: *mut u32, i: *mut u32, how: u32) -> i32; }
        let (art, to) = (std::path::PathBuf::from(std::env::var("ORBIT4_ART").unwrap()), std::env::var("ORBIT4_DRAW").unwrap());
        let full = !to.contains("small");
        let (w, h) = if full { (1280, 720) } else { (320, 76) };
        unsafe {
            let screen = GetDC(null_mut());
            let (dc, m) = (CreateCompatibleDC(screen), CreateCompatibleBitmap(screen, w, h));
            SelectObject(dc, m);
            if full { still(dc, w, h, &|n| Some(art.join(n)).filter(|p| p.is_file())); } else { fill(dc, [0, 0, w, h], 0x1c_1614); }
            moving(dc, w, h, 0, State { done: 20, all: 32, waits: true, ..NOTHING }, full, 0.61);
            let mut px = vec![0u32; (w * h) as usize];
            let mut i = [40u32, w as u32, (-h) as u32, 1 | 32 << 16, 0, 0, 0, 0, 0, 0, 0];
            GetDIBits(dc, m, 0, h as u32, px.as_mut_ptr(), i.as_mut_ptr(), 0);
            let mut o = format!("P6 {w} {h} 255\n").into_bytes();
            for p in px { o.extend([(p >> 16) as u8, (p >> 8) as u8, p as u8]); }
            std::fs::write(to, o).unwrap();
        }
    }
}
