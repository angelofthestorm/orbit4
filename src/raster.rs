use crate::gcn::{self, Inputs, Program, Wave};
use crate::{mem, texture};
#[path = "card.rs"]
pub mod card;
use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

const TILE: i32 = 64;
thread_local!(static WAVE: RefCell<Wave> = RefCell::new(Wave::new()));

type Job = &'static (dyn Fn(usize) + Sync);
struct Pool { job: Mutex<(u64, Option<Job>, usize)>, go: Condvar, next: AtomicUsize, busy: Mutex<usize>, done: Condvar }
fn pool() -> &'static Pool {
    static P: OnceLock<&'static Pool> = OnceLock::new();
    P.get_or_init(|| {
        let p: &'static Pool = Box::leak(Box::new(Pool { job: Mutex::new((0, None, 0)), go: Condvar::new(), next: AtomicUsize::new(0), busy: Mutex::new(0), done: Condvar::new() }));
        for _ in 0..workers() {
            std::thread::spawn(move || {
                let mut last = 0;
                loop {
                    let (job, n) = {
                        let mut g = p.job.lock().unwrap();
                        while g.0 == last { g = p.go.wait(g).unwrap(); }
                        last = g.0;
                        (g.1.unwrap(), g.2)
                    };
                    work(p, job, n);
                    let mut b = p.busy.lock().unwrap();
                    *b -= 1;
                    if *b == 0 { p.done.notify_all(); }
                }
            });
        }
        p
    })
}
fn workers() -> usize { std::thread::available_parallelism().map_or(4, |n| n.get()).saturating_sub(4).clamp(1, 15) }
fn work(p: &Pool, job: Job, n: usize) { loop { let i = p.next.fetch_add(1, Relaxed); if i >= n { return; } job(i); } }
fn each(n: usize, wide: bool, f: &(dyn Fn(usize) + Sync)) {
    if !wide || n < 2 { for i in 0..n { f(i); } return; }
    let p = pool();
    let job: Job = unsafe { std::mem::transmute(f) };
    p.next.store(0, Relaxed);
    *p.busy.lock().unwrap() = workers();
    { let mut g = p.job.lock().unwrap(); *g = (g.0 + 1, Some(job), n); }
    p.go.notify_all();
    work(p, job, n);
    let mut b = p.busy.lock().unwrap();
    while *b > 0 { b = p.done.wait(b).unwrap(); }
}

struct Target { slot: usize, base: u64, pitch: u64, w: i32, h: i32, dfmt: u32, nfmt: u32, order: [usize; 4], tiling: u32, mask: u32, blend: u32, bytes: u64 }
impl Target {
    unsafe fn new(reg: &dyn Fn(u32) -> u32, slot: u32, masked: bool) -> Option<Target> {
        let r = |n: u32| reg(0xa318 + slot * 15 + n);
        let (info, mask) = (r(4), reg(0xa08e) >> (slot * 4) & 15 & (reg(0xa08f) >> (slot * 4) & 15));
        let (dfmt, kind) = (info >> 2 & 31, info >> 8 & 7);
        let bytes = texture::size(dfmt);
        if r(0) == 0 || (mask == 0 && !masked) || dfmt == 0 { return None; }
        if bytes == 0 || dfmt >= 35 { gcn::note(format!("render target format {dfmt} is not supported")); return None; }
        let pitch = ((r(1) & 0x7ff) as u64 + 1) * 8;
        let h = ((r(2) & 0x3f_ffff) as u64 + 1) * 64 / pitch;
        let tiling = if info >> 7 & 1 == 1 { 8 } else { r(5) & 31 };
        if texture::macro_tiled(tiling) { gcn::note(format!("render target layout {tiling} is only approximated ({pitch}x{h} format {dfmt})")); }
        let layer = (r(3) & 0x7ff) as u64;
        let base = ((r(0) as u64) << 8) + layer * pitch * h * bytes;
        if !mem::writable(base, pitch * texture::padded(tiling, bytes, h) * bytes) { gcn::note(format!("render target {base:#x} ({pitch}x{h} format {dfmt}) is not in memory")); return None; }
        let order = match (info >> 11 & 3, dfmt) {
            (0, _) => [0, 1, 2, 3],
            (s, 1 | 2 | 4) => [s as usize; 4],
            (1, 3 | 5 | 11) => [0, 3, 0, 0], (2, 3 | 5 | 11) => [1, 0, 0, 0], (_, 3 | 5 | 11) => [3, 0, 0, 0],
            (1, _) => [2, 1, 0, 3], (2, _) => [3, 2, 1, 0], _ => [3, 0, 1, 2],
        };
        Some(Target { slot: slot as usize, base, pitch, w: pitch as i32, h: h as i32, dfmt, nfmt: if kind == 6 { 9 } else { kind }, order, tiling, mask, blend: reg(0xa1e0 + slot), bytes })
    }
}
pub static OLD_CLEAR: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
fn news(table: u64) -> bool {
    static AT: Mutex<std::collections::BTreeMap<u64, (u64, u64)>> = Mutex::new(std::collections::BTreeMap::new());
    let now = (WROTE.load(Relaxed), crate::gpu::RUNS.load(Relaxed));
    AT.lock().unwrap().insert(table, now) != Some(now)
}
unsafe fn fast_clear(reg: &dyn Fn(u32) -> u32, slot: u32) {
    static SEEN: Mutex<std::collections::BTreeMap<u64, u32>> = Mutex::new(std::collections::BTreeMap::new());
    let r = |n: u32| reg(0xa318 + slot * 15 + n);
    if r(4) >> 13 & 1 == 0 || r(7) == 0 || !(news((r(7) as u64) << 8) || OLD_CLEAR.load(Relaxed)) { return; }
    let Some(t) = Target::new(reg, slot, false).or_else(|| {
        let bytes = texture::size(r(4) >> 2 & 31);
        let pitch = ((r(1) & 0x7ff) as u64 + 1) * 8;
        let h = ((r(2) & 0x3f_ffff) as u64 + 1) * 64 / pitch;
        (r(0) != 0 && bytes != 0 && mem::writable((r(0) as u64) << 8, pitch * h * bytes)).then(|| Target { slot: slot as usize, base: (r(0) as u64) << 8, pitch, w: pitch as i32, h: h as i32, dfmt: 0, nfmt: 0, order: [0; 4], tiling: 0, mask: 0, blend: 0, bytes })
    }) else { return };
    let cmask = (r(7) as u64) << 8;
    let len = ((r(8) & 0x3fff) as u64 + 1) * 128;
    if !mem::readable(cmask, len) { return; }
    if card::newer(cmask, len) { card::bring(cmask, len); }
    let (newest, now) = mem::changes(cmask, len, false);
    {
        let mut seen = SEEN.lock().unwrap();
        let s = seen.entry(cmask).or_insert(0);
        if newest <= *s && *s != 0 { return; }
        *s = now.max(1);
    }
    if std::slice::from_raw_parts(cmask as *const u8, len as usize).iter().any(|&b| b != 0) { return; }
    let (w0, w1) = (r(11), r(12));
    let n = (t.pitch * t.h as u64) as usize;
    let done = !OLD_CLEAR.load(Relaxed) && card::clear_target(&t, w0 as u64 | (w1 as u64) << 32);
    if crate::gpu::tracing() { crate::log!("frame trace:   clear {:#x} to {w0:#x} {w1:#x}, on the card: {done}", t.base); }
    if done { return; }
    match t.bytes {
        1 => std::ptr::write_bytes(t.base as *mut u8, w0 as u8, n),
        2 => std::slice::from_raw_parts_mut(t.base as *mut u16, n).fill(w0 as u16),
        4 => std::slice::from_raw_parts_mut(t.base as *mut u32, n).fill(w0),
        8 => std::slice::from_raw_parts_mut(t.base as *mut u64, n).fill(w0 as u64 | (w1 as u64) << 32),
        _ => return,
    }
    card::tick();
    SEEN.lock().unwrap().insert(cmask, mem::changes(cmask, len, false).1);
}
#[inline(always)]
fn factor(f: u32, s: &[f32; 4], d: &[f32; 4], k: &[f32; 4], i: usize) -> f32 {
    match f { 0 => 0.0, 1 => 1.0, 2 => s[i], 3 => 1.0 - s[i], 4 => s[3], 5 => 1.0 - s[3], 6 => d[3], 7 => 1.0 - d[3], 8 => d[i], 9 => 1.0 - d[i], 10 => if i == 3 { 1.0 } else { s[3].min(1.0 - d[3]) }, 13 => k[i], 14 => 1.0 - k[i], 19 => k[3], 20 => 1.0 - k[3], _ => 1.0 }
}
fn blend(b: u32, s: [f32; 4], d: [f32; 4], k: &[f32; 4]) -> [f32; 4] {
    let part = |i: usize, sf: u32, op: u32, df: u32| {
        let (x, y) = (s[i] * factor(sf, &s, &d, k, i), d[i] * factor(df, &s, &d, k, i));
        match op { 0 => x + y, 1 => x - y, 2 => s[i].min(d[i]), 3 => s[i].max(d[i]), _ => y - x }
    };
    let (sf, op, df) = (b & 31, b >> 5 & 7, b >> 8 & 31);
    let (sa, oa, da) = if b >> 29 & 1 == 1 { (b >> 16 & 31, b >> 21 & 7, b >> 24 & 31) } else { (sf, op, df) };
    [part(0, sf, op, df), part(1, sf, op, df), part(2, sf, op, df), part(3, sa, oa, da)]
}

#[derive(Clone, Copy)]
pub(super) struct Depth { pub base: u64, pub sbase: u64, pub w: i32, pub h: i32, pub func: u32, pub write: bool, pub clear: Option<f32>, pub late: bool, pub stencil: Option<Stencil>, pub sclear: Option<u8> }
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) struct Stencil { pub func: u32, pub refv: u8, pub mask: u8, pub wmask: u8, pub op: u8, pub fail: u32, pub zfail: u32, pub pass: u32 }
impl Stencil {
    pub fn writes(&self) -> bool { self.wmask != 0 && (self.fail | self.zfail | self.pass) != 0 }
    #[inline(always)]
    fn test(&self, old: u8) -> bool {
        let (r, s) = (self.refv & self.mask, old & self.mask);
        match self.func { 0 => false, 1 => r < s, 2 => r == s, 3 => r <= s, 4 => r > s, 5 => r != s, 6 => r >= s, _ => true }
    }
    #[inline(always)]
    fn apply(&self, how: u32, old: u8) -> u8 {
        let o = self.op;
        let v = match how { 0 => old, 1 => 0, 2 => 0xff, 3 => self.refv, 4 => o, 5 => old.saturating_add(o), 6 => old.saturating_sub(o), 7 => !old,
            8 => old.wrapping_add(o), 9 => old.wrapping_sub(o), 10 => old & o, 11 => old | o, 12 => old ^ o, 13 => !(old & o), 14 => !(old | o), _ => !(old ^ o) };
        old & !self.wmask | v & self.wmask
    }
}
fn depth_state(reg: &dyn Fn(u32) -> u32) -> Option<Depth> {
    let (ctl, info, sinfo, render) = (reg(0xa200), reg(0xa010), reg(0xa011), reg(0xa000));
    let (zs, ss) = (info & 3 != 0, sinfo & 1 != 0);
    if !zs && !ss { return None; }
    let clear = (zs && render & 1 == 1).then(|| f32::from_bits(reg(0xa00b)));
    let sclear = (ss && render >> 1 & 1 == 1).then(|| reg(0xa00a) as u8);
    let ztest = zs && ctl >> 1 & 1 == 1;
    let stencil = (ss && ctl & 1 == 1).then(|| {
        let (c, m) = (reg(0xa10b), reg(0xa10c));
        Stencil { func: ctl >> 8 & 7, refv: m as u8, mask: (m >> 8) as u8, wmask: (m >> 16) as u8, op: (m >> 24) as u8, fail: c & 15, zfail: c >> 8 & 15, pass: c >> 4 & 15 }
    }).filter(|s| s.func != 7 || s.writes());
    if !ztest && clear.is_none() && stencil.is_none() && sclear.is_none() { return None; }
    let size = reg(0xa016);
    Some(Depth {
        base: (reg(0xa014) as u64) << 8, sbase: (reg(0xa015) as u64) << 8, w: ((size & 0x7ff) as i32 + 1) * 8, h: ((size >> 11 & 0x7ff) as i32 + 1) * 8,
        func: if ztest { ctl >> 4 & 7 } else { 7 }, write: ztest && ctl >> 2 & 1 == 1, clear,
        late: reg(0xa203) & 0x41 != 0,
        stencil, sclear,
    })
}
unsafe fn fast_depth_clear(reg: &dyn Fn(u32) -> u32) {
    static SEEN: Mutex<std::collections::BTreeMap<u64, u32>> = Mutex::new(std::collections::BTreeMap::new());
    let (info, sinfo, size) = (reg(0xa010), reg(0xa011), reg(0xa016));
    let (table, base) = ((reg(0xa005) as u64) << 8, (reg(0xa014) as u64) << 8);
    if info & 3 == 0 || info >> 29 & 1 == 0 || table == 0 || base == 0 || !news(table) { return; }
    let (w, h) = ((size & 0x7ff) + 1, (size >> 11 & 0x7ff) + 1);
    let len = (w * h) as u64 * 4;
    if !mem::readable(table, len) { return; }
    if card::newer(table, len) { card::bring(table, len); }
    let newest = mem::changes(table, len, false);
    {
        let mut seen = SEEN.lock().unwrap();
        let s = seen.entry(table).or_insert(0);
        if newest.0 <= *s && *s != 0 { return; }
        *s = newest.1.max(1);
    }
    let t = std::slice::from_raw_parts(table as *const u32, (w * h) as usize);
    if t.iter().any(|v| v & 15 != 0) { gcn::note(format!("depth table {table:#x} of {base:#x} was written, starting {:#x}: not a whole clear", t[0])); return; }
    let z = f32::from_bits(reg(0xa00b));
    gcn::note(format!("depth surface {base:#x} is cleared to {z} through its table {table:#x} ({:#x})", t[0]));
    let stencil = (sinfo & 1 == 1 && sinfo >> 29 & 1 == 0).then(|| reg(0xa00a) as u8);
    clear_depth(&Depth { base, sbase: 0, w: w as i32 * 8, h: h as i32 * 8, func: 7, write: false, clear: Some(z), late: false, stencil: None, sclear: stencil });
}
pub static WROTE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
static SEEN: Mutex<std::collections::BTreeMap<u64, (u64, u32)>> = Mutex::new(std::collections::BTreeMap::new());
unsafe fn plane_in(at: u64, len: u64, fill: impl FnOnce()) {
    let mut seen = SEEN.lock().unwrap();
    let s = seen.entry(at).or_insert((0, 0));
    if s.1 != 0 && mem::changes(at, len, false).0 > s.1 { return; }
    fill();
    s.1 = mem::changes(at, len, false).1;
}
unsafe fn plain_depth_clear(reg: &dyn Fn(u32) -> u32) {
    let (info, sinfo, size, base) = (reg(0xa010), reg(0xa011), reg(0xa016), (reg(0xa014) as u64) << 8);
    if base == 0 { return; }
    let (w, h) = (((size & 0x7ff) + 1) * 8, ((size >> 11 & 0x7ff) + 1) * 8);
    let n = (w * h) as u64;
    let filled = |at: u64, len: u64| -> Option<u32> {
        let wrote = WROTE.load(Relaxed);
        if at == 0 { return None; }
        let mut seen = SEEN.lock().unwrap();
        let s = seen.entry(at).or_insert((0, 0));
        if s.0 == wrote { return None; }
        s.0 = wrote;
        if !mem::readable(at, len) { return None; }
        let (newest, now) = mem::changes(at, len, false);
        if newest <= s.1 { return None; }
        s.1 = now;
        let v = std::slice::from_raw_parts(at as *const u32, (len / 4) as usize);
        v.iter().all(|x| *x == v[0]).then_some(v[0])
    };
    let z = match info & 3 {
        3 if info >> 29 & 1 == 0 => filled(base, n * 4).map(f32::from_bits).filter(|v| (0.0..=1.0).contains(v)),
        1 if info >> 29 & 1 == 0 => filled(base, n * 2).filter(|v| v >> 16 == v & 0xffff).map(|v| (v & 0xffff) as f32 / 65535.0),
        _ => None,
    };
    let sbase = (reg(0xa015) as u64) << 8;
    let s = if sinfo & 1 == 1 { filled(sbase, n).filter(|v| *v == (*v & 255) * 0x0101_0101).map(|v| v as u8) } else { None };
    if z.is_none() && s.is_none() { return; }
    gcn::note(format!("depth surface {base:#x} is cleared in memory: depth {z:?}, stencil {s:?}"));
    clear_depth(&Depth { base, sbase, w: w as i32, h: h as i32, func: 7, write: false, clear: z, late: false, stencil: None, sclear: s });
}
#[inline(always)]
fn passes(func: u32, z: f32, old: f32) -> bool {
    match func { 0 => false, 1 => z < old, 2 => z == old, 3 => z <= old, 4 => z > old, 5 => z != old, 6 => z >= old, _ => true }
}
pub(super) struct DepthBuf { w: i32, h: i32, z: std::cell::UnsafeCell<Vec<f32>>, s: std::cell::UnsafeCell<Vec<u8>> }
unsafe impl Sync for DepthBuf {}
unsafe impl Send for DepthBuf {}
impl DepthBuf {
    #[inline(always)]
    fn at(&self, x: i32, y: i32) -> Option<*mut f32> {
        if x < 0 || y < 0 || x >= self.w || y >= self.h { return None; }
        Some(unsafe { (*self.z.get()).as_mut_ptr().add((y * self.w + x) as usize) })
    }
    #[inline(always)]
    fn st(&self, x: i32, y: i32) -> Option<*mut u8> {
        if x < 0 || y < 0 || x >= self.w || y >= self.h { return None; }
        Some(unsafe { (*self.s.get()).as_mut_ptr().add((y * self.w + x) as usize) })
    }
}
static DEPTHS: Mutex<std::collections::BTreeMap<u64, (f32, u8, Option<Arc<DepthBuf>>)>> = Mutex::new(std::collections::BTreeMap::new());
fn depth_buffer(z: &Depth) -> Arc<DepthBuf> {
    let mut g = DEPTHS.lock().unwrap();
    let e = g.entry(z.base).or_insert((1.0, 0, None));
    if !e.2.as_ref().is_some_and(|b| b.w == z.w && b.h == z.h) {
        let n = (z.w * z.h) as usize;
        e.2 = Some(Arc::new(DepthBuf { w: z.w, h: z.h, z: std::cell::UnsafeCell::new(vec![e.0; n]), s: std::cell::UnsafeCell::new(vec![e.1; n]) }));
    }
    e.2.clone().unwrap()
}
unsafe fn clear_depth(z: &Depth) {
    card::clear_depth(z.base, z.clear, z.sclear);
    let mut g = DEPTHS.lock().unwrap();
    let e = g.entry(z.base).or_insert((1.0, 0, None));
    if let Some(v) = z.clear { e.0 = v; if let Some(b) = &e.2 { (*b.z.get()).fill(v); } }
    if let Some(v) = z.sclear { e.1 = v; if let Some(b) = &e.2 { (*b.s.get()).fill(v); } }
}

struct Tri { x: [i64; 3], y: [i64; 3], iw: [f32; 3], z: [f32; 3], area: f32, flip: bool, front: bool, flat2d: bool }
struct Draw<'a> {
    tris: Vec<Tri>, corners: Vec<[u32; 3]>, params: Vec<f32>, stride: usize, map: Vec<(i32, u32, bool)>, targets: Vec<Target>,
    ps: Option<Arc<Program>>, user: Vec<u32>, ena: u32, addr: u32, clip: [i32; 4], formats: u32, constant: [f32; 4], reg: std::marker::PhantomData<&'a ()>,
    depth: Option<Depth>, zbuf: Option<Arc<DepthBuf>>,
    layer: u32,
    zout: bool,
}

unsafe fn resolve(reg: &dyn Fn(u32) -> u32) {
    let all = |r: u32| if r == 0xa08e || r == 0xa08f { u32::MAX } else { reg(r) };
    let (Some(s), Some(d)) = (Target::new(&all, 0, false), Target::new(&all, 1, false)) else { skip(0, "resolve without two targets"); return };
    if s.bytes != d.bytes { gcn::note(format!("resolve between formats {} and {} is skipped", s.dfmt, d.dfmt)); return; }
    if card::resolve(&s, &d) { return; }
    let (w, h) = (s.w.min(d.w) as u64, s.h.min(d.h) as u64);
    card::settle(s.base, s.pitch * s.h as u64 * s.bytes);
    card::settle(d.base, d.pitch * d.h as u64 * d.bytes);
    let row = (w * s.bytes) as usize;
    let mut rows = vec![0u8; row * h as usize];
    texture::copy(s.tiling, s.base, s.pitch, s.bytes, w, h, rows.as_mut_ptr(), row, false);
    texture::copy(d.tiling, d.base, d.pitch, d.bytes, w, h, rows.as_mut_ptr(), row, true);
}
static FETCHING: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static LAZY: Mutex<(bool, Vec<(u64, u64)>)> = Mutex::new((false, Vec::new()));
pub fn needs(at: u64, n: u64, img: Option<&texture::Image>) {
    if at == 0 || n == 0 { return; }
    if card::newer(at, n) { unsafe { card::bring(at, n); } }
    let mut g = LAZY.lock().unwrap();
    if !g.0 || g.1.iter().any(|&(a, m)| a <= at && at + n <= a + m) { return; }
    let began = std::time::Instant::now();
    if let Some(img) = img { unsafe { card::depth_in(img); } }
    unsafe { card::bring(at, n); }
    FETCHING.fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
    g.1.push((at, n));
}
static FILLED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
unsafe fn fills(p: &gcn::Program, user: &[u32], groups: [usize; 3]) -> Option<(u64, u64, [u32; 2])> {
    const CODE: [u32; 19] = [0xbeeb03ff, 0xd, 0x936ac00c, 0xc2060900, 0x4a00006a, 0xbf8c007f, 0x7da8000c, 0xbf88000a, 0xc2040901, 0xbf8c007f, 0x36020008,
        0xe0002000, 0x80000101, 0xd1a80000, 0x00020006, 0xbf8c0f70, 0xe0102000, 0x80010100, 0xbf810000];
    const SAME: [u32; 16] = [0xbeeb03ff, 0xb, 0x936ac008, 0xc2040500, 0x4a00006a, 0xbf8c007f, 0x7da80008, 0xbf880007, 0xc2020501, 0xbf8c007f, 0x7e020204, 0xd1a80004, 0x00020002,
        0xe0102000, 0x80000100, 0xbf810000];
    const ALL: [u32; 13] = [0xbeeb03ff, 0x9, 0xc2020500, 0x8f6a8608, 0xd2ba0000, 0x0401006a, 0xbf8c007f, 0x7e020204, 0xd1a80004, 0x00020002, 0xe0102000, 0x80000100, 0xbf810000];
    let all = p.is(&ALL);
    if user.len() == 8 && groups[1] == 1 && groups[2] == 1 && (all || p.is(&SAME)) {
        let v = &user[..4];
        if v[1] >> 16 != 4 || v[3] >> 15 & 15 != 4 || !matches!(v[3] >> 12 & 7, 4 | 5 | 7) || v[3] & 7 != 4 || v[3] >> 21 & 7 != 0 { return None; }
        let (to, room, k) = (v[0] as u64 | (v[1] as u64 & 0xfff) << 32, v[2], user[4] as u64 | (user[5] as u64 & 0xfff) << 32);
        if !mem::readable(k, 8) || card::newer(k, 8) { return None; }
        let (count, with) = if all { (u32::MAX, *(k as *const u32)) } else { (*(k as *const u32), *((k + 4) as *const u32)) };
        let n = (count as u64).min(room as u64).min(groups[0] as u64 * 64);
        return (n > 0).then_some((to, n * 4, [with; 2]));
    }
    if user.len() != 12 || groups[1] != 1 || groups[2] != 1 || !p.is(&CODE) { return None; }
    let plain = |v: &[u32]| (v[1] >> 16 == 4 && v[3] >> 15 & 15 == 4 && matches!(v[3] >> 12 & 7, 4 | 5 | 7) && v[3] & 7 == 4 && v[3] >> 21 & 7 == 0).then_some((v[0] as u64 | (v[1] as u64 & 0xfff) << 32, v[2]));
    let ((from, have), (to, room)) = (plain(&user[..4])?, plain(&user[4..8])?);
    let k = user[8] as u64 | (user[9] as u64 & 0xfff) << 32;
    if !mem::readable(k, 8) { return None; }
    let (count, mask) = (*(k as *const u32), *((k + 4) as *const u32));
    if mask > 255 || mask >= have || !mem::readable(from, (mask as u64 + 1) * 4) { return None; }
    let source = |i: u64| *((from + (i & mask as u64) * 4) as *const u32);
    let v = [source(0), source(1)];
    if (0..256).any(|i| source(i) != v[i as usize & 1]) { return None; }
    let n = (count as u64).min(room as u64).min(groups[0] as u64 * 64);
    (n > 0).then_some((to, n * 4, v))
}
pub unsafe fn dispatch(reg: &dyn Fn(u32) -> u32, cs: u64, groups: [u32; 3]) { run(reg, cs, groups, None); }
pub unsafe fn dispatch_from(reg: &dyn Fn(u32) -> u32, cs: u64, at: u64) -> bool { run(reg, cs, [1; 3], Some(at)) }
pub unsafe fn look_ahead(reg: &dyn Fn(u32) -> u32, cs: u64, groups: [u32; 3], indirect: Option<u64>) -> bool {
    let Some(p) = gcn::program(cs) else { return false };
    let size = [0x2e07, 0x2e08, 0x2e09].map(|r| (reg(r) & 0xffff).max(1) as usize);
    let rsrc2 = reg(0x2e13);
    let user: Vec<u32> = (0..(rsrc2 >> 1 & 31).min(16)).map(|i| reg(0x2e40 + i)).collect();
    if size.iter().product::<usize>() > 1024 || groups.contains(&0) { return false; }
    card::look_ahead(&card::Work { program: &p, cs, user: &user, size, groups: groups.map(|n| n as usize), ids: [7, 8, 9].map(|b| rsrc2 >> b & 1 == 1), tgsize: rsrc2 >> 10 & 1 == 1, indirect, shared: (rsrc2 >> 15 & 0x1ff) * 128 })
}
unsafe fn run(reg: &dyn Fn(u32) -> u32, cs: u64, groups: [u32; 3], indirect: Option<u64>) -> bool {
    let Some(p) = gcn::program(cs) else { if indirect.is_none() { skip(cs, "compute shader cannot be read"); } return false };
    let size = [0x2e07, 0x2e08, 0x2e09].map(|r| (reg(r) & 0xffff).max(1) as usize);
    let rsrc2 = reg(0x2e13);
    let nuser = (rsrc2 >> 1 & 31).min(16) as usize;
    let user: Vec<u32> = (0..nuser as u32).map(|i| reg(0x2e40 + i)).collect();
    let tg = [rsrc2 >> 7 & 1, rsrc2 >> 8 & 1, rsrc2 >> 9 & 1];
    let tgsize = rsrc2 >> 10 & 1 == 1;
    let threads = size[0] * size[1] * size[2];
    let waves = threads.div_ceil(64);
    let g = groups.map(|n| n as usize);
    let total = g[0] * g[1] * g[2];
    if total == 0 || total > 1 << 22 || threads > 1024 { skip(cs, &format!("compute size {g:?} x {size:?}")); return false; }
    if let Some((at, n, v)) = fills(&p, &user, g).filter(|_| indirect.is_none()) { if card::fill(at, n, v) {
        FILLED.fetch_add(1, Relaxed);
        WROTE.fetch_add(1, Relaxed);
        return true;
    } }
    static DISPATCHES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let gen = DISPATCHES.fetch_add(1, Relaxed);
    let began = std::time::Instant::now();
    struct Time(u64, std::time::Instant);
    impl Drop for Time { fn drop(&mut self) { let mut g = COMPUTE.lock().unwrap(); let e = g.entry(self.0).or_default(); e.0 += self.1.elapsed().as_nanos() as u64; e.1 += 1; } }
    let _time = Time(cs, began);
    let did = card::compute(&card::Work { program: &p, cs, user: &user, size, groups: g, ids: tg.map(|t| t == 1), tgsize, indirect, shared: (rsrc2 >> 15 & 0x1ff) * 128 });
    if did == card::Did::All { WROTE.fetch_add(1, Relaxed); return true; }
    if indirect.is_some() { return false; }
    LAZY.lock().unwrap().0 = true;
    LAZY.lock().unwrap().1.clear();
    struct Done;
    impl Drop for Done { fn drop(&mut self) { LAZY.lock().unwrap().0 = false; } }
    let _done = Done;
    struct Ran(u64, usize, std::time::Instant);
    impl Drop for Ran { fn drop(&mut self) { let mut g = ON_CPU.lock().unwrap(); let e = g.entry(self.0).or_default(); e.0 += self.2.elapsed().as_nanos() as u64; e.1 += 1; e.2 += self.1 as u64; } }
    let _ran = Ran(cs, total * threads, std::time::Instant::now());
    let failed = std::sync::atomic::AtomicBool::new(false);
    let none = Inputs { tris: &[], params: &[], stride: 0, map: &[] };
    let (p, user) = (&p, &user);
    gcn::STORED.lock().unwrap().clear();
    each(total, total > 3 && total * waves * p.work() > 2000, &|n| WAVE.with(|w| {
        let w = &mut *w.borrow_mut();
        let id = [n % g[0], n / g[0] % g[1], n / (g[0] * g[1])];
        w.stops = waves > 1 && p.meets();
        let mut parked = vec![];
        for wave in 0..waves {
            w.guest.begin(gen);
            w.s = [0; 130];
            w.s[..user.len()].copy_from_slice(user);
            let mut k = user.len();
            for d in 0..3 { if tg[d] == 1 { w.s[k] = id[d] as u32; k += 1; } }
            if tgsize { w.s[k] = (wave as u32) << 6 | waves as u32; }
            let first = wave * 64;
            let lanes = (threads - first).min(64);
            for l in 0..lanes {
                let t = first + l;
                w.v[0][l] = (t % size[0]) as u32;
                w.v[1][l] = (t / size[0] % size[1]) as u32;
                w.v[2][l] = (t / (size[0] * size[1])) as u32;
            }
            w.start(if lanes == 64 { !0 } else { (1u64 << lanes) - 1 });
            if !w.run(p, &none) { failed.store(true, Relaxed); }
            if let Some(at) = w.paused.take() { parked.push((at, w.s, w.scc, w.v.clone())); }
        }
        while !parked.is_empty() {
            for (at, s, scc, v) in std::mem::take(&mut parked) {
                (w.paused, w.s, w.scc, w.v) = (Some(at), s, scc, v);
                if !w.run(p, &none) { failed.store(true, Relaxed); }
                if let Some(at) = w.paused.take() { parked.push((at, w.s, w.scc, w.v.clone())); }
            }
        }
        w.stops = false;
    }));
    if failed.load(Relaxed) { skip(cs, "compute shader failed"); }
    WROTE.fetch_add(1, Relaxed);
    let to = std::mem::take(&mut *gcn::STORED.lock().unwrap());
    if p.stores_pictures() || to.len() > 32 || to.iter().any(|t| t.1 > 1 << 24) { card::tick(); } else { card::touched_all(&to); }
    if did == card::Did::Compare { drop(_done); card::compare_compute(cs); }
    true
}
pub static SKIPPED: Mutex<std::collections::BTreeMap<String, u64>> = Mutex::new(std::collections::BTreeMap::new());
fn skip(ps: u64, why: &str) { *SKIPPED.lock().unwrap().entry(format!("ps {ps:#x}: {why}")).or_default() += 1; }
pub unsafe fn draw(reg: &dyn Fn(u32) -> u32, vs: u64, ps: u64, index: Option<(u64, bool)>, count: u32, instances: u32) {
    let load = || index.map(|(at, wide)| (0..count as u64).map(|i| if wide { *((at + i * 4) as *const u32) } else { *((at + i * 2) as *const u16) as u32 }).collect::<Vec<u32>>());
    let began = std::time::Instant::now();
    for slot in 0..8 { fast_clear(reg, slot); }
    fast_depth_clear(reg);
    plain_depth_clear(reg);
    let mode = reg(0xa202) >> 4 & 7;
    let marks = |d: Option<Depth>| d.is_some_and(|z| z.write || z.stencil.is_some_and(|s| s.writes()));
    if mode == 3 { resolve(reg); return; }
    if mode != 1 && !(mode == 0 && depth_state(reg).is_some_and(|z| z.clear.is_some() || z.sclear.is_some() || marks(Some(z)))) { skip(ps, &format!("colour mode {mode}")); if mode > 2 { gcn::note(format!("colour mode {mode} is skipped")); } return; }
    let staged = reg(0xa2d5) == 0xb0;
    if reg(0xa2d5) != 0 && !staged { skip(ps, "geometry stages"); gcn::note(format!("draws with extra geometry stages ({:#x}) are skipped: es {:#x} gs {:#x} vs {vs:#x} ps {ps:#x}, gs mode {:#x}, out prim {:#x}, max vert {}, esgs item {:#x}, gsvs item {:#x}, vs out cfg {:#x}, prim {}",
        reg(0xa2d5), (reg(0x2cc8) as u64) << 8 | (reg(0x2cc9) as u64 & 0xff) << 40, (reg(0x2c88) as u64) << 8 | (reg(0x2c89) as u64 & 0xff) << 40, reg(0xa290), reg(0xa29b), reg(0xa2ce), reg(0xa2ab), reg(0xa2ac), reg(0xa1b1), reg(0xc242) & 63)); return; }
    let mut depth = depth_state(reg);
    let cleared = depth.is_some_and(|z| z.clear.is_some() || z.sclear.is_some());
    if let Some(z) = depth.filter(|_| cleared) { clear_depth(&z); depth = None; }
    let mut targets: Vec<Target> = (0..if mode == 0 { 0 } else { 8 }).filter_map(|i| Target::new(reg, i, false)).collect();
    if mode == 1 && targets.is_empty() && depth.is_some_and(|z| z.stencil.is_some_and(|s| s.writes())) { targets.extend(Target::new(reg, 0, true)); }
    if targets.is_empty() && !marks(depth) {
        if cleared { return; }
        if let Some(vp) = gcn::program(vs).filter(|p| p.stores()) {
            let user: Vec<u32> = (0..(reg(0x2c4b) >> 1 & 31).min(16)).map(|i| reg(0x2c4c + i)).collect();
            let ids = load().unwrap_or_else(|| (0..count).collect());
            LAZY.lock().unwrap().0 = true;
            LAZY.lock().unwrap().1.clear();
            card::tick();
            let ok = (0..instances.max(1)).all(|inst| vertices(&vp, &user, &ids, inst, reg(0xa102), 1).0.is_some());
            LAZY.lock().unwrap().0 = false;
            card::tick();
            if !ok { skip(ps, "storing vertex shader failed"); gcn::note(format!("vertex shader {vs:#x}, which stores to memory, failed")); }
            return;
        }
        skip(ps, "no target");
        gcn::note(format!("draw without a render target (pixel shader {ps:#x})"));
        return;
    }
    let Some(vp) = gcn::program(vs) else { gcn::note(format!("vertex shader {vs:#x} cannot be read")); return };
    let bare = ps == 0;
    let Some(pp) = (if bare { Some(gcn::plain()) } else { gcn::program(ps) }) else { gcn::note(format!("pixel shader {ps:#x} cannot be read")); return };

    let whole = depth.map_or([0, 0], |z| [z.w, z.h]);
    let mut clip = [0, 0, targets.iter().map(|t| t.w).min().unwrap_or(whole[0]), targets.iter().map(|t| t.h).min().unwrap_or(whole[1])];
    for r in [0xa00c, 0xa081, 0xa090, 0xa094] {
        let (a, b) = (reg(r), reg(r + 1));
        if b == 0 { continue; }
        let f = |v: u32| [(v & 0x7fff) as i32, (v >> 16 & 0x7fff) as i32];
        let (a, b) = (f(a), f(b));
        clip = [clip[0].max(a[0]), clip[1].max(a[1]), clip[2].min(b[0]), clip[3].min(b[1])];
    }
    if clip[0] >= clip[2] || clip[1] >= clip[3] || count == 0 { skip(ps, &format!("empty clip {clip:?}")); return; }

    let used = reg(0xa1b1) >> 1 & 31;
    let nparam = used as usize + 1;
    let stride = nparam * 4;
    let user = |at: u32, rsrc2: u32| (0..(rsrc2 >> 1 & 31).min(16)).map(|i| reg(at + i)).collect::<Vec<_>>();
    let vuser = user(0x2c4c, reg(0x2c4b));
    let prim = reg(0xc242) & 63;
    let mut d = Draw {
        tris: vec![], corners: vec![], params: vec![], stride, targets, ps: Some(pp), user: user(0x2c0c, reg(0x2c0b)), ena: reg(0xa1b3), addr: reg(0xa1b4), clip, formats: reg(0xa1c5),
        map: (0..32).map(|i| { let c = reg(0xa191 + i); (if c & 0x20 != 0 || (c & 31) > used { -1 } else { (c & 31) as i32 }, c >> 8 & 3, c >> 10 & 1 == 1) }).collect(),
        constant: std::array::from_fn(|i| f32::from_bits(reg(0xa105 + i as u32))), reg: std::marker::PhantomData, depth, zbuf: None, layer: 0, zout: reg(0xa203) & 1 == 1,
    };
    if bare {
        (d.ena, d.addr, d.formats) = (0, 0, 9);
        d.user.clear();
        for t in &mut d.targets { t.mask = 0; }
    }
    if staged {
        let code = |at: u32| gcn::program((reg(at) as u64) << 8 | (reg(at + 1) as u64 & 0xff) << 40);
        let (Some(es), Some(gs)) = (code(0x2cc8), code(0x2c88)) else { skip(ps, "geometry programs cannot be read"); return };
        let stages = Stages { es, esuser: user(0x2ccc, reg(0x2ccb)), gs, gsuser: user(0x2c8c, reg(0x2c8b)), copy: vp, copyuser: vuser.clone(), most: reg(0xa2ce).clamp(1, 1024) as usize };
        if reg(0xa29b) & 63 != 2 { skip(ps, "geometry program without triangles"); gcn::note(format!("geometry programs that make primitive type {} are skipped", reg(0xa29b) & 63)); return; }
        let ids = load().unwrap_or_else(|| (0..count).collect());
        let Some((pos, params, tris)) = stages.run(prim, &ids, instances, reg(0xa102), nparam) else { skip(ps, "geometry program failed"); gcn::note(format!("geometry program {:#x} failed", stages.gs.base)); return };
        d.params = params;
        let layered = reg(0xa207) >> 18 & 1 == 1;
        let layer = |t: &[u32; 3]| if layered { tris.1[t[0] as usize] } else { 0 };
        let mut layers: Vec<u32> = tris.0.iter().map(layer).collect();
        layers.sort(); layers.dedup();
        let bases: Vec<(u64, u64, u32)> = d.targets.iter().map(|t| {
            let view = reg(0xa318 + t.slot as u32 * 15 + 3);
            (t.base, (t.pitch * t.h as u64 * t.bytes).next_multiple_of(256), (view >> 13 & 0x7ff).saturating_sub(view & 0x7ff))
        }).collect();
        for l in layers {
            if bases.iter().any(|&(at, size, last)| l > last || !mem::writable(at + size * l as u64, size)) { continue; }
            for (t, b) in d.targets.iter_mut().zip(&bases) { t.base = b.0 + b.1 * l as u64; }
            d.layer = l;
            d.tris.clear(); d.corners.clear();
            let order: Vec<u32> = tris.0.iter().filter(|t| layer(t) == l).flatten().copied().collect();
            assemble(&mut d, reg, 4, &pos, &order, 0);
            if !d.tris.is_empty() { finish(&mut d, ps, began); }
        }
        return;
    }
    let mut indices = if prim == 4 { None } else { load() };
    if matches!(prim, 4 | 5 | 6 | 0x13) {
        let set = setup(reg);
        let cl = reg(0xa204);
        if set.su & 3 == 3 { return; }
        let fetch = match vp.calls() {
            Some(r) if r + 1 < vuser.len() => gcn::program(vuser[r] as u64 | (vuser[r + 1] as u64) << 32),
            Some(_) => None,
            None => None,
        };
        if set.vte >> 8 & 1 == 0 && set.vte >> 10 & 1 == 1 && (vp.calls().is_none() || fetch.is_some()) {
            let n = indices.as_ref().map_or(count, |ix| ix.len() as u32);
            let quads = prim == 0x13 && indices.is_none();
            let listed: Option<Vec<u32>> = match prim {
                0x13 if !quads => Some((0..n / 4).flat_map(|i| [0, 1, 2, 0, 2, 3].map(|k| i * 4 + k)).collect()),
                5 => Some((2..n).flat_map(|i| [0, i - 1, i]).collect()),
                _ => None,
            }.map(|l: Vec<u32>| match &indices { Some(ix) => l.into_iter().map(|i| ix[i as usize]).collect(), None => l });
            if quads && n < 4 || listed.as_ref().is_some_and(|l| l.is_empty()) { return; }
            let hw = card::Hw {
                vs: vp.clone(), fetch, user: vuser.clone(), indices: listed.as_deref().or(indices.as_deref()), index: index.filter(|_| prim == 4), count: if quads { n / 4 * 6 } else { count }, quads,
                instances, offset: reg(0xa102), place: set.place, prim: if prim == 6 { 6 } else { 4 },
                cull: match set.su & 3 { 1 => 2, 2 => 3, _ => 1 }, ccw: set.su >> 2 & 1 == 0, depth_clip: cl >> 16 & 1 == 0 && cl >> 26 & 3 == 0,
            };
            if card::draw_hw(&d, ps, &hw) == card::Did::All {
                let mut g = SPENT.lock().unwrap();
                let e = g.entry(ps).or_default();
                *e = (e.0 + began.elapsed().as_nanos() as u64, e.1 + 1, e.2);
                return;
            }
        }
    }
    if prim == 4 { indices = load(); }
    let mut ids = vec![];
    let order: Vec<u32> = match &indices {
        None => { ids.extend(0..count); (0..count).collect() }
        Some(ix) => {
            let mut at = vec![u32::MAX; ix.iter().max().map_or(0, |m| (*m as usize + 1).min(1 << 22))];
            ix.iter().map(|&i| match at.get_mut(i as usize) {
                Some(a) => { if *a == u32::MAX { *a = ids.len() as u32; ids.push(i); } *a }
                None => { ids.push(i); ids.len() as u32 - 1 }
            }).collect()
        }
    };
    let mut sample: Vec<[f32; 4]> = vec![];
    for inst in 0..instances.max(1) {
        let step = std::time::Instant::now();
        let first = d.params.len() / stride;
        let (pos, params) = vertices(&vp, &vuser, &ids, inst, reg(0xa102), nparam);
        let Some(pos) = pos else { skip(ps, "vertex shader failed"); return };
        if inst == 0 { sample = pos.iter().take(4).copied().collect(); }
        if first == 0 { d.params = params; } else { d.params.extend(params); }
        PARTS[0].fetch_add(step.elapsed().as_nanos() as u64, Relaxed);
        let step = std::time::Instant::now();
        assemble(&mut d, reg, prim, &pos, &order, first as u32);
        PARTS[1].fetch_add(step.elapsed().as_nanos() as u64, Relaxed);
    }
    explain(&d, vs, ps, &vuser);
    if d.tris.is_empty() {
        skip(ps, "no triangles on screen");
        static SEEN: Mutex<Vec<u64>> = Mutex::new(vec![]);
        if !SEEN.lock().unwrap().contains(&vs) {
            SEEN.lock().unwrap().push(vs);
            let set = setup(reg);
            if std::env::var_os("ORBIT4_VTRACE").is_some() && SEEN.lock().unwrap().len() <= 3 && !ids.is_empty() {
                crate::log!("trace of vs {vs:#x} vertex {}, user {vuser:x?}", ids[0]);
                gcn::TRACE_LANE.with(|t| t.set(true));
                let _ = vertices(&vp, &vuser, &ids[..1], 0, reg(0xa102), nparam);
                gcn::TRACE_LANE.with(|t| t.set(false));
            }
            gcn::note(format!("vs {vs:#x} ps {ps:#x}: no triangles from {} vertices x {} instances; first {sample:?}; vte {:#x} su {:#x} place {:?} clip {clip:?} planes {}", ids.len(), instances, set.vte, set.su, set.place, set.planes.len()));
        }
        return;
    }
    finish(&mut d, ps, began);
}
unsafe fn finish(d: &mut Draw, ps: u64, began: std::time::Instant) {
    let clip = d.clip;
    let did = card::draw(d, ps);
    let check = match did {
        card::Did::All => { let mut g = SPENT.lock().unwrap(); let e = g.entry(ps).or_default(); *e = (e.0 + began.elapsed().as_nanos() as u64, e.1 + 1, e.2); return; }
        did => did == card::Did::Compare,
    };

    if let Some(z) = &d.depth { d.zbuf = Some(depth_buffer(z)); }
    let (tx, ty) = ((clip[2] + TILE - 1) / TILE, (clip[3] + TILE - 1) / TILE);
    let mut bins: Vec<Vec<u32>> = vec![vec![]; (tx * ty) as usize];
    for (i, t) in d.tris.iter().enumerate() {
        let b = bounds(t, &clip);
        if b[0] >= b[2] || b[1] >= b[3] { continue; }
        for y in b[1] / TILE..=(b[3] - 1) / TILE { for x in b[0] / TILE..=(b[2] - 1) / TILE { bins[(y * tx + x) as usize].push(i as u32); } }
    }
    let busy: Vec<usize> = (0..bins.len()).filter(|&i| !bins[i].is_empty()).collect();
    let d = &*d;
    each(busy.len(), busy.len() > 3, &|n| {
        let i = busy[n];
        WAVE.with(|w| unsafe { tile(d, &mut w.borrow_mut(), &bins[i], i as i32 % tx * TILE, i as i32 / tx * TILE) });
    });
    if check { card::compare(d, ps); }
    let mut g = SPENT.lock().unwrap();
    let e = g.entry(ps).or_default();
    *e = (e.0 + began.elapsed().as_nanos() as u64, e.1 + 1, e.2 + busy.len() as u64);
}
static PARTS: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];
static ON_CPU: Mutex<std::collections::BTreeMap<u64, (u64, u64, u64)>> = Mutex::new(std::collections::BTreeMap::new());
static COMPUTE: Mutex<std::collections::BTreeMap<u64, (u64, u64)>> = Mutex::new(std::collections::BTreeMap::new());
static SPENT: Mutex<std::collections::BTreeMap<u64, (u64, u64, u64)>> = Mutex::new(std::collections::BTreeMap::new());
pub static WORST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub fn report(frames: u64, over: std::time::Duration) {
    let mut v: Vec<_> = std::mem::take(&mut *SPENT.lock().unwrap()).into_iter().collect();
    v.sort_by_key(|e| std::cmp::Reverse(e.1.0));
    let ms = |n: u64| n as f64 / 1e6 / frames as f64;
    crate::log!("speed: {:.1} frames a second, {:.1} ms of drawing per frame, longest frame {:.0} ms", frames as f64 / over.as_secs_f64(), ms(v.iter().map(|e| e.1.0).sum()), WORST.swap(0, Relaxed) as f64 / 1e3);
    let g = crate::gpu::TIMES.each_ref().map(|t| ms(t.swap(0, Relaxed)));
    crate::log!("   each frame takes {:.1} ms, of which the GPU's work {:.1} ms (compute shaders {:.1}, copies {:.1}, waiting on memory {:.1})", over.as_secs_f64() * 1e3 / frames as f64, g[0], g[1], g[2], g[3]);
    let mut p: Vec<(u32, u64)> = crate::gpu::BY_PACKET.iter().enumerate().map(|(k, v)| (k as u32, (v.swap(0, Relaxed) as f64 * crate::gpu::tick_length()) as u64)).filter(|p| p.1 != 0).collect();
    p.sort_by_key(|e| std::cmp::Reverse(e.1));
    let name = |k: u32| if k >= 0x100 { format!("draws in colour mode {}", k & 0xff) } else { format!("packet {k:#x}") };
    crate::log!("   by packet: {}", p.iter().take(8).map(|(k, n)| format!("{} {:.1} ms", name(*k), ms(*n))).collect::<Vec<_>>().join(", "));
    for (ps, (ns, draws, tiles)) in v.iter().take(8) { crate::log!("   pixel shader {ps:#x}: {:.2} ms, {:.1} draws, {:.0} tiles per frame", ms(*ns), *draws as f64 / frames as f64, *tiles as f64 / frames as f64); }
    let mut c: Vec<_> = std::mem::take(&mut *COMPUTE.lock().unwrap()).into_iter().collect();
    c.sort_by_key(|e| std::cmp::Reverse(e.1.0));
    crate::log!("   compute shaders waited {:.2} ms for pictures, {} plain fills", ms(FETCHING.swap(0, Relaxed)), FILLED.swap(0, Relaxed));
    for (cs, (ns, n)) in c.iter().take(4) { crate::log!("   compute shader {cs:#x}: {:.2} ms, {:.1} dispatches per frame", ms(*ns), *n as f64 / frames as f64); }
    crate::log!("   of which vertices {:.2} ms, triangles {:.2} ms", ms(PARTS[0].swap(0, Relaxed)), ms(PARTS[1].swap(0, Relaxed)));
    let mut o: Vec<_> = std::mem::take(&mut *ON_CPU.lock().unwrap()).into_iter().collect();
    o.sort_by_key(|e| std::cmp::Reverse(e.1.0));
    if !o.is_empty() { crate::log!("   on the processor: {}", o.iter().take(12).map(|(cs, (ns, n, t))| format!("{:x} {:.2} ms, {:.1} x {} threads", cs, ms(*ns), *n as f64 / frames as f64, t / n)).collect::<Vec<_>>().join("; ")); }
    card::report(frames);
    if gcn::PROFILE { gcn::costs(); }
}
unsafe fn explain(d: &Draw, vs: u64, ps: u64, vuser: &[u32]) {
    static LEFT: Mutex<std::collections::BTreeMap<String, ()>> = Mutex::new(std::collections::BTreeMap::new());
    if LEFT.lock().unwrap().len() >= 60 { return; }
    let floats = |u: &[u32]| {
        let mut s = String::new();
        for q in (0..u.len() / 4).map(|i| &u[i * 4..i * 4 + 4]) {
            let (at, n) = (q[0] as u64 | (q[1] as u64 & 0xfff) << 32, (q[1] >> 16 & 0x3fff) as u64 * q[2] as u64);
            if n == 0 || n > 0x1000 || !mem::readable(at, n) { continue; }
            s += &format!(" [{}]", (0..n.min(128) / 4).map(|i| format!("{}", *((at + i * 4) as *const f32))).collect::<Vec<_>>().join(" "));
        }
        s
    };
    let line = format!("vs {vs:#x}{}\n     ps {ps:#x}{}\n     {} triangles, blend {:#x}, clip {:?}, first {:?}", floats(vuser), floats(&d.user), d.tris.len(), d.targets.first().map_or(0, |t| t.blend), d.clip,
        d.tris.first().map(|t| (t.x.map(|v| v as f32 / 256.0), t.y.map(|v| v as f32 / 256.0), d.corners[0].map(|c| d.params[c as usize * d.stride..][..d.stride].to_vec()))));
    let mut g = LEFT.lock().unwrap();
    if g.len() < 60 && g.insert(line.clone(), ()).is_none() { crate::log!("draw {line}"); }
}
fn bounds(t: &Tri, c: &[i32; 4]) -> [i32; 4] {
    let f = |v: &[i64; 3]| ((*v.iter().min().unwrap() >> 8) as i32, (*v.iter().max().unwrap() >> 8) as i32 + 1);
    let ((x0, x1), (y0, y1)) = (f(&t.x), f(&t.y));
    [x0.max(c[0]), y0.max(c[1]), x1.min(c[2]), y1.min(c[3])]
}

unsafe fn vertices(vp: &Arc<Program>, user: &[u32], ids: &[u32], inst: u32, base: u32, nparam: usize) -> (Option<Vec<[f32; 4]>>, Vec<f32>) {
    let n = ids.len();
    let stride = nparam * 4;
    let (mut pos, mut params) = (vec![[0f32; 4]; n], vec![0f32; n * stride]);
    let none = Inputs { tris: &[], params: &[], stride: 0, map: &[] };
    let failed = std::sync::atomic::AtomicBool::new(false);
    let (pos_at, params_at) = (pos.as_mut_ptr() as usize, params.as_mut_ptr() as usize);
    let groups = n.div_ceil(64);
    each(groups, groups > 3, &|g| WAVE.with(|w| {
        let w = &mut *w.borrow_mut();
        let (pos, params) = (pos_at as *mut [f32; 4], params_at as *mut f32);
        w.guest.reset();
        let start = g * 64;
        let lanes = (n - start).min(64);
        w.s = [0; 130];
        w.s[..user.len()].copy_from_slice(user);
        for l in 0..lanes { w.v[0][l] = ids[start + l].wrapping_add(base); }
        for r in 1..4 { w.v[r] = [inst; 64]; }
        w.start(if lanes == 64 { !0 } else { (1 << lanes) - 1 });
        static TRACED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let want = g == 0 && std::env::var("ORBIT4_VTRACE").ok().and_then(|v| u64::from_str_radix(v.trim_start_matches("0x"), 16).ok()) == Some(vp.base) && !TRACED.swap(true, Relaxed);
        if want { crate::log!("trace of vs {:#x}, user {user:x?}", vp.base); gcn::TRACE_LANE.with(|t| t.set(true)); }
        let ran = w.run(vp, &none);
        if want { gcn::TRACE_LANE.with(|t| t.set(false)); }
        if !ran { failed.store(true, Relaxed); return; }
        for l in 0..lanes {
            *pos.add(start + l) = std::array::from_fn(|k| f32::from_bits(w.out[12][k][l]));
            for p in 0..nparam { if w.written[32 + p] != 0 { for k in 0..4 { *params.add((start + l) * stride + p * 4 + k) = f32::from_bits(w.out[32 + p][k][l]); } } }
        }
    }));
    ((!failed.load(Relaxed)).then_some(pos), params)
}

struct Stages { es: Arc<Program>, esuser: Vec<u32>, gs: Arc<Program>, gsuser: Vec<u32>, copy: Arc<Program>, copyuser: Vec<u32>, most: usize }
impl Stages {
    unsafe fn run(&self, prim: u32, ids: &[u32], instances: u32, base: u32, nparam: usize) -> Option<(Vec<[f32; 4]>, Vec<f32>, (Vec<[u32; 3]>, Vec<u32>))> {
        let n = ids.len();
        let input: Vec<[u32; 3]> = match prim {
            4 | 0x11 => ids.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect(),
            5 => (2..n).map(|i| [ids[0], ids[i - 1], ids[i]]).collect(),
            6 => (2..n).map(|i| if i % 2 == 0 { [ids[i - 2], ids[i - 1], ids[i]] } else { [ids[i - 1], ids[i - 2], ids[i]] }).collect(),
            _ => { gcn::note(format!("primitive type {prim:#x} with a geometry program is skipped")); return None; }
        };
        let (mut pos, mut params, mut tris, mut layers) = (vec![], vec![], vec![], vec![]);
        let none = Inputs { tris: &[], params: &[], stride: 0, map: &[] };
        let ok = WAVE.with(|w| {
            let w = &mut *w.borrow_mut();
            w.guest.reset();
            let mut ring = Box::new(gcn::Ring { most: self.most, ..Default::default() });
            let go = |w: &mut Wave, mut ring: Box<gcn::Ring>, stage: u32, p: &Arc<Program>, user: &[u32], lanes: usize| {
                w.s = [0; 130];
                w.s[..user.len()].copy_from_slice(user);
                w.start(if lanes == 64 { !0 } else { (1 << lanes) - 1 });
                ring.stage = stage;
                w.ring = Some(ring);
                let ran = w.run(p, &none);
                (ran, w.ring.take().unwrap())
            };
            for inst in 0..instances.max(1) {
                for (batch, set) in input.chunks(21).enumerate() {
                    for (l, id) in set.iter().flatten().enumerate() { w.v[0][l] = id.wrapping_add(base); }
                    for r in 1..4 { w.v[r] = [inst; 64]; }
                    let ran;
                    (ran, ring) = go(w, ring, 0, &self.es, &self.esuser, set.len() * 3);
                    if !ran { return false; }
                    for l in 0..set.len() { for (r, v) in [(0, l * 3), (1, l * 3 + 1), (2, batch * 21 + l), (3, l * 3 + 2)] { w.v[r][l] = v as u32; } }
                    for r in 4..8 { w.v[r] = [0; 64]; }
                    ring.made = vec![0; 64];
                    ring.cuts.clear();
                    let ran;
                    (ran, ring) = go(w, ring, 1, &self.gs, &self.gsuser, set.len());
                    if !ran { return false; }
                    let mut all: Vec<(usize, usize)> = vec![];
                    for l in 0..set.len() {
                        let first = (pos.len() + all.len()) as u32;
                        let made = ring.made[l].min(self.most as u32);
                        let mut start = 0;
                        for k in 0..made {
                            if ring.cuts.contains(&(l, k)) { start = k; }
                            let i = k - start;
                            if i >= 2 { let c = first + k; tris.push(if i % 2 == 0 { [c - 2, c - 1, c] } else { [c - 1, c - 2, c] }); }
                            all.push((l, k as usize));
                        }
                    }
                    for some in all.chunks((self.most * 16).min(64)) {
                        ring.list = some.to_vec();
                        for l in 0..64 { w.v[0][l] = l as u32; }
                        w.out[13] = [[0; 64]; 4];
                        let ran;
                        (ran, ring) = go(w, ring, 2, &self.copy, &self.copyuser, some.len());
                        if !ran { return false; }
                        for l in 0..some.len() {
                            pos.push(std::array::from_fn(|k| f32::from_bits(w.out[12][k][l])));
                            layers.push(w.out[13][2][l]);
                            for p in 0..nparam { for k in 0..4 { params.push(if w.written[32 + p] != 0 { f32::from_bits(w.out[32 + p][k][l]) } else { 0.0 }); } }
                        }
                    }
                }
            }
            true
        });
        ok.then_some((pos, params, (tris, layers)))
    }
}
fn assemble(d: &mut Draw, reg: &dyn Fn(u32) -> u32, prim: u32, pos: &[[f32; 4]], order: &[u32], first: u32) {
    let n = order.len() as u32;
    let set = &setup(reg);
    d.tris.reserve(order.len());
    d.corners.reserve(order.len());
    let mut add = |a: u32, b: u32, c: u32| { let v = [a, b, c].map(|i| order[i as usize]); triangle(d, set, v.map(|v| pos[v as usize]), v.map(|v| first + v)) };
    match prim {
        4 => for i in 0..n / 3 { add(i * 3, i * 3 + 1, i * 3 + 2); },
        5 => for i in 2..n { add(0, i - 1, i); },
        6 => for i in 2..n { if i % 2 == 0 { add(i - 2, i - 1, i) } else { add(i - 1, i - 2, i) } },
        0x13 => for i in 0..n / 4 { add(i * 4, i * 4 + 1, i * 4 + 2); add(i * 4, i * 4 + 2, i * 4 + 3); },
        0x11 => for i in 0..n / 3 {
            let v = [i * 3, i * 3 + 1, i * 3 + 2].map(|i| order[i as usize]);
            let p = v.map(|v| pos[v as usize]);
            let k = (0..3).find(|&k| { let (a, b, c) = (p[k], p[(k + 1) % 3], p[(k + 2) % 3]); (a[0] == b[0] && a[1] == c[1]) || (a[1] == b[1] && a[0] == c[0]) }).unwrap_or(1);
            let (a, b, c) = (k, (k + 1) % 3, (k + 2) % 3);
            let extra = std::array::from_fn(|i| p[b][i] + p[c][i] - p[a][i]);
            let new = (d.params.len() / d.stride) as u32;
            for j in 0..d.stride { let g = |q: usize| d.params[(first + v[q]) as usize * d.stride + j]; let e = g(b) + g(c) - g(a); d.params.push(e); }
            triangle(d, set, p, v.map(|v| first + v));
            triangle(d, set, [p[c], p[b], extra], [first + v[c], first + v[b], new]);
        },
        _ => gcn::note(format!("primitive type {prim:#x} is skipped")),
    }
}
struct Setup { planes: Vec<[f32; 4]>, vte: u32, su: u32, place: [f32; 6] }
fn setup(reg: &dyn Fn(u32) -> u32) -> Setup {
    let cl = reg(0xa204);
    let near = if cl >> 19 & 1 == 1 { [0.0, 0.0, 1.0, 0.0] } else { [0.0, 0.0, 1.0, 1.0] };
    const FAR_OUT: f32 = 12.0;
    let mut planes = vec![[0.0, 0.0, 0.0, 1.0], [1.0, 0.0, 0.0, FAR_OUT], [-1.0, 0.0, 0.0, FAR_OUT], [0.0, 1.0, 0.0, FAR_OUT], [0.0, -1.0, 0.0, FAR_OUT]];
    if cl >> 16 & 1 == 0 { if cl >> 26 & 1 == 0 { planes.push(near); } if cl >> 27 & 1 == 0 { planes.push([0.0, 0.0, -1.0, 1.0]); } }
    let vte = reg(0xa206);
    let vp = |i: u32, on: f32| if vte >> i & 1 == 1 { f32::from_bits(reg(0xa10f + i)) } else { on };
    Setup { planes, vte, su: reg(0xa205), place: [vp(0, 1.0), vp(1, 0.0), vp(2, 1.0), vp(3, 0.0), vp(4, 1.0), vp(5, 0.0)] }
}
#[inline]
fn dist(q: &[f32; 4], k: &[f32; 4]) -> f32 { q[0] * k[0] + q[1] * k[1] + q[2] * k[2] + q[3] * k[3] - if k[3] == 1.0 && k[2] == 0.0 { 1e-6 } else { 0.0 } }
fn triangle(d: &mut Draw, set: &Setup, p: [[f32; 4]; 3], v: [u32; 3]) {
    if p.iter().flatten().any(|f| !f.is_finite()) { return; }
    if set.planes.iter().all(|k| p.iter().all(|q| dist(q, k) >= 0.0)) { place(d, set, [(p[0], v[0]), (p[1], v[1]), (p[2], v[2])]); return; }
    let mut poly: Vec<([f32; 4], u32)> = p.into_iter().zip(v).collect();
    for k in &set.planes {
        if poly.iter().all(|q| dist(&q.0, k) >= 0.0) { continue; }
        let mut out = vec![];
        for i in 0..poly.len() {
            let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
            let (da, db) = (dist(&a.0, k), dist(&b.0, k));
            if da >= 0.0 { out.push(a); }
            if (da >= 0.0) != (db >= 0.0) {
                let t = da / (da - db);
                let new = (d.params.len() / d.stride) as u32;
                for j in 0..d.stride { let g = |v: u32| d.params[v as usize * d.stride + j]; let e = g(a.1) + (g(b.1) - g(a.1)) * t; d.params.push(e); }
                out.push((std::array::from_fn(|j| a.0[j] + (b.0[j] - a.0[j]) * t), new));
            }
        }
        poly = out;
        if poly.len() < 3 { return; }
    }
    for i in 2..poly.len() { place(d, set, [poly[0], poly[i - 1], poly[i]]); }
}
fn place(d: &mut Draw, set: &Setup, q: [([f32; 4], u32); 3]) {
    let (vte, su, [sx, ox, sy, oy, sz, oz]) = (set.vte, set.su, set.place);
    let iw = q.map(|q| if vte >> 10 & 1 == 1 { 1.0 / q.0[3] } else { q.0[3] });
    let div = |k: usize| std::array::from_fn::<f32, 3, _>(|j| if vte >> 8 & 1 == 1 && k < 2 { q[j].0[k] } else { q[j].0[k] * iw[j] });
    let x = div(0).map(|f| ((f * sx + ox) * 256.0).round() as i64);
    let y = div(1).map(|f| ((f * sy + oy) * 256.0).round() as i64);
    let z = div(2).map(|f| f * sz + oz);
    let area = (x[1] - x[0]) * (y[2] - y[0]) - (y[1] - y[0]) * (x[2] - x[0]);
    if area == 0 { return; }
    let front = (area > 0) == (su >> 2 & 1 == 1);
    if su >> (if front { 0 } else { 1 }) & 1 == 1 { return; }
    d.tris.push(Tri { x, y, iw, z, area: area as f32, flip: area < 0, front, flat2d: iw[0] == iw[1] && iw[1] == iw[2] });
    d.corners.push(q.map(|q| q.1));
}

struct Batch { n: usize, cover: u64, x: [i32; 64], y: [i32; 64], i: [f32; 64], j: [f32; 64], li: [f32; 64], lj: [f32; 64], z: [f32; 64], iw: [f32; 64], tri: [u32; 64], front: [bool; 64] }

unsafe fn tile(d: &Draw, w: &mut Wave, tris: &[u32], x0: i32, y0: i32) {
    w.guest.reset();
    let mut b = Batch { n: 0, cover: 0, x: [0; 64], y: [0; 64], i: [0.0; 64], j: [0.0; 64], li: [0.0; 64], lj: [0.0; 64], z: [0.0; 64], iw: [0.0; 64], tri: [0; 64], front: [true; 64] };
    let area = [x0.max(d.clip[0]), y0.max(d.clip[1]), (x0 + TILE).min(d.clip[2]), (y0 + TILE).min(d.clip[3])];
    for &ti in tris {
        let t = &d.tris[ti as usize];
        let r = bounds(t, &area);
        if r[0] >= r[2] || r[1] >= r[3] { continue; }
        let s = if t.flip { -1i64 } else { 1 };
        let e: [(i64, i64, i64, i64); 3] = std::array::from_fn(|k| {
            let (a, c) = ((k + 1) % 3, (k + 2) % 3);
            let (dx, dy) = ((t.x[c] - t.x[a]) * s, (t.y[c] - t.y[a]) * s);
            let (px, py) = (r[0] as i64 * 256 + 128 & !511 | 128, r[1] as i64 * 256 + 128 & !511 | 128);
            let start = dx * (py - t.y[a]) - dy * (px - t.x[a]);
            let keep = if dy < 0 || (dy == 0 && dx > 0) { 0 } else { 1 };
            (start, -dy * 256, dx * 256, keep)
        });
        let inv = 1.0 / t.area.abs();
        let (qx, qy) = (r[0] & !1, r[1] & !1);
        for y in (qy..r[3]).step_by(2) {
            let dy = (y - qy) as i64;
            for x in (qx..r[2]).step_by(2) {
                let dx = (x - qx) as i64;
                let at = |k: usize, l: i64| e[k].0 + e[k].1 * (dx + (l & 1)) + e[k].2 * (dy + (l >> 1));
                let mut cover = 0u64;
                for l in 0..4 {
                    let (px, py) = (x + (l & 1) as i32, y + (l >> 1) as i32);
                    let inside = at(0, l) >= e[0].3 && at(1, l) >= e[1].3 && at(2, l) >= e[2].3;
                    cover |= ((inside && px >= r[0] && px < r[2] && py >= r[1] && py < r[3]) as u64) << l;
                }
                if cover == 0 { continue; }
                if let (Some(z), Some(zb)) = (&d.depth, &d.zbuf) {
                    for l in 0..4 {
                        if cover >> l & 1 == 0 { continue; }
                        let (l1, l2) = (at(1, l) as f32 * inv, at(2, l) as f32 * inv);
                        let v = ((1.0 - l1 - l2) * t.z[0] + l1 * t.z[1] + l2 * t.z[2]).clamp(0.0, 1.0);
                        let (px, py) = (x + (l & 1) as i32, y + (l >> 1) as i32);
                        let Some(p) = zb.at(px, py) else { continue };
                        if let (Some(s), Some(q)) = (&z.stencil, zb.st(px, py)) {
                            if !s.test(*q) { *q = s.apply(s.fail, *q); cover &= !(1 << l); continue; }
                            if !passes(z.func, v, *p) { *q = s.apply(s.zfail, *q); cover &= !(1 << l); continue; }
                            if !z.late { *q = s.apply(s.pass, *q); }
                        } else if !passes(z.func, v, *p) { cover &= !(1 << l); continue; }
                        if z.write && !z.late { *p = v; }
                    }
                    if cover == 0 { continue; }
                }
                for l in 0..4 {
                    let n = b.n + l as usize;
                    let (l1, l2) = (at(1, l) as f32 * inv, at(2, l) as f32 * inv);
                    let l0 = 1.0 - l1 - l2;
                    let q = l0 * t.iw[0] + l1 * t.iw[1] + l2 * t.iw[2];
                    (b.x[n], b.y[n]) = (x + (l & 1) as i32, y + (l >> 1) as i32);
                    (b.li[n], b.lj[n]) = (l1, l2);
                    (b.i[n], b.j[n]) = if t.flat2d { (l1, l2) } else { (l1 * t.iw[1] / q, l2 * t.iw[2] / q) };
                    b.z[n] = l0 * t.z[0] + l1 * t.z[1] + l2 * t.z[2];
                    b.iw[n] = q;
                    b.tri[n] = ti;
                    b.front[n] = t.front;
                }
                b.cover |= cover << b.n;
                b.n += 4;
                if b.n == 64 { shade(d, w, &mut b); }
            }
        }
    }
    if b.n > 0 { shade(d, w, &mut b); }
}
unsafe fn shade(d: &Draw, w: &mut Wave, b: &mut Batch) {
    w.s = [0; 130];
    w.s[..d.user.len()].copy_from_slice(&d.user);
    w.tri = b.tri;
    w.one_tri = b.tri[..b.n].iter().all(|t| *t == b.tri[0]);
    let mut r = 0;
    for bit in 0..16 {
        if d.addr >> bit & 1 == 0 { continue; }
        let mut put = |f: &dyn Fn(usize) -> u32| { if d.ena >> bit & 1 == 1 { for l in 0..b.n { w.v[r][l] = f(l); } } r += 1; };
        match bit {
            0..=2 => { put(&|l| b.i[l].to_bits()); put(&|l| b.j[l].to_bits()); }
            3 => { put(&|l| (b.i[l] * b.iw[l]).to_bits()); put(&|l| (b.j[l] * b.iw[l]).to_bits()); put(&|l| b.iw[l].to_bits()); }
            4..=6 => { put(&|l| b.li[l].to_bits()); put(&|l| b.lj[l].to_bits()); }
            8 => put(&|l| (b.x[l] as f32 + 0.5).to_bits()),
            9 => put(&|l| (b.y[l] as f32 + 0.5).to_bits()),
            10 => put(&|l| b.z[l].to_bits()),
            11 => put(&|l| b.iw[l].to_bits()),
            12 => put(&|l| if b.front[l] { 1 } else { 0 }),
            13 => put(&|_| d.layer << 16),
            15 => put(&|l| b.x[l] as u32 | (b.y[l] as u32) << 16),
            _ => put(&|_| 0),
        }
    }
    w.start(b.cover);
    let inp = Inputs { tris: &d.corners, params: &d.params, stride: d.stride, map: &d.map };
    let ok = w.run(d.ps.as_ref().unwrap(), &inp);
    let cover = std::mem::take(&mut b.cover);
    b.n = 0;
    if !ok { return; }
    if let (Some(z), Some(zb)) = (&d.depth, &d.zbuf) {
        if z.late && (z.write || z.stencil.is_some()) {
            let mut kept = cover & (0..10).fold(0, |m, i| m | w.written[i]);
            while kept != 0 {
                let l = kept.trailing_zeros() as usize;
                kept &= kept - 1;
                if z.write { if let Some(p) = zb.at(b.x[l], b.y[l]) { *p = if d.zout && w.written[8] >> l & 1 == 1 { f32::from_bits(w.out[8][0][l]) } else { b.z[l] }.clamp(0.0, 1.0); } }
                if let (Some(s), Some(q)) = (&z.stencil, zb.st(b.x[l], b.y[l])) { *q = s.apply(s.pass, *q); }
            }
        }
    }
    let mut slot = 0;
    for t in &d.targets {
        let m = t.slot.max(slot);
        slot += 1;
        let mut live = w.written[m] & cover;
        let format = d.formats >> (m * 4) & 15;
        if t.dfmt == 10 && t.nfmt == 0 && matches!(format, 4 | 9) { live &= !output(d, t, w, b, live, m, format); }
        while live != 0 {
            let l = live.trailing_zeros() as usize;
            live &= live - 1;
            if b.x[l] >= t.w || b.y[l] >= t.h { continue; }
            let c: [f32; 4] = std::array::from_fn(|k| {
                let v = w.out[m][k][l];
                match format { 4 => texture::half(v), 5 => v as f32 / 65535.0, 6 => (v as i16 as f32 / 32767.0).max(-1.0), 8 => f32::from_bits(v as i16 as i32 as u32), _ => f32::from_bits(v) }
            });
            let p = (t.base + texture::offset(t.tiling, b.x[l] as u64, b.y[l] as u64, t.pitch, t.bytes)) as *mut u8;
            let (blends, integer) = (t.blend >> 30 & 1 == 1, matches!(t.nfmt, 4 | 5));
            let mut c = c;
            if (blends || t.mask != 15) && !integer {
                let raw = texture::fetch(p, t.dfmt, t.nfmt).map(f32::from_bits);
                let mut old = [0.0, 0.0, 0.0, 1.0];
                let n = match t.dfmt { 1 | 2 | 4 => 1, 3 | 5 | 11 => 2, 6 | 7 | 16 => 3, _ => 4 };
                for k in 0..n { old[t.order[k]] = raw[k]; }
                if t.nfmt == 0 || t.nfmt == 9 { for v in &mut c { *v = if *v > 0.0 { v.min(1.0) } else { 0.0 }; } }
                if blends { c = blend(t.blend, c, old, &d.constant); }
                for k in 0..4 { if t.mask >> k & 1 == 0 { c[k] = old[k]; } }
            }
            texture::store(p, t.dfmt, t.nfmt, t.order.map(|k| c[k]));
        }
    }
}
#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn output(d: &Draw, t: &Target, w: &Wave, b: &Batch, live: u64, m: usize, format: u32) -> u64 {
    use std::arch::x86_64::*;
    let blends = t.blend >> 30 & 1 == 1;
    let (sf, op, df) = (t.blend & 31, t.blend >> 5 & 7, t.blend >> 8 & 31);
    let (sa, oa, da) = if t.blend >> 29 & 1 == 1 { (t.blend >> 16 & 31, t.blend >> 21 & 7, t.blend >> 24 & 31) } else { (sf, op, df) };
    if blends && (op > 4 || oa > 4) { return 0; }
    let out = &w.out[m];
    let (one, zero, full) = (_mm_set1_ps(1.0), _mm_setzero_ps(), _mm_set1_ps(255.0));
    let k = _mm_loadu_ps(d.constant.as_ptr());
    let factor = |f: u32, s: __m128, o: __m128| -> __m128 {
        let a = |v: __m128| _mm_shuffle_ps::<0xff>(v, v);
        match f { 0 => zero, 2 => s, 3 => _mm_sub_ps(one, s), 4 => a(s), 5 => _mm_sub_ps(one, a(s)), 6 => a(o), 7 => _mm_sub_ps(one, a(o)), 8 => o, 9 => _mm_sub_ps(one, o),
            10 => _mm_blend_ps::<8>(_mm_min_ps(a(s), _mm_sub_ps(one, a(o))), one), 13 => k, 14 => _mm_sub_ps(one, k), 19 => a(k), 20 => _mm_sub_ps(one, a(k)), _ => one }
    };
    let join = |s: __m128, o: __m128, f: u32, op: u32, g: u32| -> __m128 {
        let (x, y) = (_mm_mul_ps(s, factor(f, s, o)), _mm_mul_ps(o, factor(g, s, o)));
        match op { 0 => _mm_add_ps(x, y), 1 => _mm_sub_ps(x, y), 2 => _mm_min_ps(s, o), 3 => _mm_max_ps(s, o), _ => _mm_sub_ps(y, x) }
    };
    let same = (sf, op, df) == (sa, oa, da);
    let (mut to, mut from) = ([-1i8; 16], [-1i8; 16]);
    for i in 0..4 { to[i] = t.order[i] as i8 * 4; from[t.order[i] * 4] = i as i8; }
    let (to, from) = (_mm_loadu_si128(to.as_ptr() as *const __m128i), _mm_loadu_si128(from.as_ptr() as *const __m128i));
    let keep = _mm_castsi128_ps(_mm_setr_epi32(-((t.mask & 1) as i32), -((t.mask >> 1 & 1) as i32), -((t.mask >> 2 & 1) as i32), -((t.mask >> 3 & 1) as i32)));
    let mut left = live;
    while left != 0 {
        let l = left.trailing_zeros() as usize;
        left &= left - 1;
        if b.x[l] >= t.w || b.y[l] >= t.h { continue; }
        let raw = _mm_setr_epi32(out[0][l] as i32, out[1][l] as i32, out[2][l] as i32, out[3][l] as i32);
        let c = if format == 4 { _mm_cvtph_ps(_mm_packus_epi32(_mm_and_si128(raw, _mm_set1_epi32(0xffff)), raw)) } else { _mm_castsi128_ps(raw) };
        let mut c = _mm_min_ps(_mm_max_ps(c, zero), one);
        let p = (t.base + texture::offset(t.tiling, b.x[l] as u64, b.y[l] as u64, t.pitch, 4)) as *mut u32;
        if blends || t.mask != 15 {
            let old = _mm_mul_ps(_mm_cvtepi32_ps(_mm_shuffle_epi8(_mm_cvtsi32_si128(*p as i32), from)), _mm_set1_ps(1.0 / 255.0));
            if blends {
                let rgb = join(c, old, sf, op, df);
                c = if same { rgb } else { _mm_blend_ps::<8>(rgb, join(c, old, sa, oa, da)) };
                c = _mm_min_ps(_mm_max_ps(c, zero), one);
            }
            c = _mm_blendv_ps(old, c, keep);
        }
        let v = _mm_cvttps_epi32(_mm_fmadd_ps(c, full, _mm_set1_ps(0.5)));
        *p = _mm_cvtsi128_si32(_mm_shuffle_epi8(v, to)) as u32;
    }
    live
}
