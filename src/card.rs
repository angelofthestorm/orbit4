use super::*;
use crate::gcn::hlsl::{self, Shader};
use crate::texture::{Image, Sampler};
use crate::win::{GetClientRect, GetLastError};
use crate::gcn::Quick as HashMap;
use crate::gpu::ticks;
use std::ffi::c_void;
use std::fmt::Write;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, AtomicU64};

type P = *mut c_void;
pub static MODE: AtomicU32 = AtomicU32::new(0);
#[derive(PartialEq)]
pub enum Did { All, Nothing, Compare }

#[link(name = "d3d11")]
extern "system" {
    fn D3D11CreateDeviceAndSwapChain(adapter: P, kind: u32, module: P, flags: u32, levels: *const u32, n: u32, sdk: u32, desc: *const SwapDesc, swap: *mut P, dev: *mut P, level: *mut u32, ctx: *mut P) -> i32;
}
#[link(name = "d3dcompiler")]
extern "system" {
    fn D3DCompile(text: *const u8, n: usize, name: *const u8, defines: P, include: P, entry: *const u8, target: *const u8, f1: u32, f2: u32, code: *mut P, errors: *mut P) -> i32;
    fn D3DCreateBlob(size: usize, blob: *mut P) -> i32;
}
macro_rules! com {
    (@ $r:ty, $o:expr, $i:expr $(, $a:expr => $t:ty)*) => {{ let o: P = $o; let f: unsafe extern "system" fn(P $(, $t)*) -> $r = std::mem::transmute(*(*(o as *const *const usize)).add($i)); f(o $(, $a)*) }};
    ($o:expr, $i:expr $(, $a:expr => $t:ty)*) => { com!(@ i32, $o, $i $(, $a => $t)*) };
}
unsafe fn drop_com(o: P) { if !o.is_null() { com!(@ u32, o, 2); } }

#[repr(C)]
struct SwapDesc { w: u32, h: u32, rate: [u32; 2], format: u32, scan: u32, scaling: u32, samples: [u32; 2], usage: u32, count: u32, window: P, windowed: i32, effect: u32, flags: u32 }
#[repr(C)]
struct TexDesc { w: u32, h: u32, levels: u32, layers: u32, format: u32, samples: [u32; 2], usage: u32, bind: u32, cpu: u32, misc: u32 }
#[repr(C)]
struct BufDesc { size: u32, usage: u32, bind: u32, cpu: u32, misc: u32, stride: u32 }
#[repr(C)]
struct ViewDesc { format: u32, kind: u32, a: u32, b: u32, c: u32, d: u32 }
#[repr(C)]
struct SampDesc { filter: u32, wrap: [u32; 3], bias: f32, aniso: u32, compare: u32, border: [f32; 4], lo: f32, hi: f32 }
#[repr(C)]
struct RasterDesc { fill: u32, cull: u32, ccw: i32, bias: i32, clamp: f32, slope: f32, depth_clip: i32, scissor: i32, multi: i32, lines: i32 }
#[repr(C)]
struct Mapped { data: *mut u8, row: u32, depth: u32 }

fn extent(d: &Draw) -> (f32, f32) {
    d.targets.first().map(|t| (t.w, t.h)).or(d.depth.map(|z| (z.w, z.h))).map_or((1.0, 1.0), |(w, h)| (w as f32, h as f32))
}
fn format(dfmt: u32, nfmt: u32) -> Option<(u32, u32, bool)> {
    let pick = |storage: u32, unorm: u32, snorm: u32, float: u32, srgb: u32| {
        let v = match nfmt { 0 => unorm, 1 => snorm, 7 => float, 9 => srgb, _ => 0 };
        (v != 0).then_some((storage, v, false))
    };
    match dfmt {
        10 => pick(27, 28, 31, 0, 29), 14 => pick(1, 0, 0, 2, 0), 12 => pick(9, 11, 13, 10, 0), 11 => pick(15, 0, 0, 16, 0), 9 => pick(23, 24, 0, 0, 0),
        6 => pick(26, 0, 0, 26, 0), 5 => pick(33, 35, 37, 34, 0), 4 => pick(39, 0, 0, 41, 0), 3 => pick(48, 49, 51, 0, 0), 2 => pick(53, 56, 58, 54, 0), 1 => pick(60, 61, 63, 0, 0),
        35 => pick(70, 71, 0, 0, 72), 36 => pick(73, 74, 0, 0, 75), 37 => pick(76, 77, 0, 0, 78), 38 => pick(79, 80, 81, 0, 0), 39 => pick(82, 83, 84, 0, 0), 41 => pick(97, 98, 0, 0, 99),
        16 if nfmt == 0 => Some((85, 85, true)),
        17 if nfmt == 0 => Some((86, 86, true)),
        19 if nfmt == 0 => Some((115, 115, true)),
        _ => None,
    }
}

fn texture_format(dfmt: u32, nfmt: u32) -> Option<(u32, u32, bool)> {
    if !matches!(nfmt, 4 | 5) { return format(dfmt, nfmt); }
    let (storage, unsigned, signed) = match dfmt {
        1 => (60, 62, 64), 2 => (53, 57, 59), 3 => (48, 50, 52), 4 => (39, 42, 43), 5 => (33, 36, 38),
        10 => (27, 30, 32), 11 => (15, 17, 18), 12 => (9, 12, 14), 14 => (1, 3, 4), _ => return None,
    };
    Some((storage, if nfmt == 4 { unsigned } else { signed }, false))
}

struct Rt { pitch: u64, h: u64, bytes: u64, tiling: u32, storage: u32, tex: P, views: Vec<(u32, P)>, writes: Vec<(u32, P)>, len: u64, seen: u32, checked: u64, drawn: bool, version: u64 }
#[derive(Clone, Copy, PartialEq)]
enum From { Nowhere, Memory(u32), Picture(u64) }
struct Mip { at: u64, w: u32, h: u32, pitch: u64, len: u64, from: From, checked: u64 }
struct Tex { res: P, view: P, levels: Vec<Mip>, unpacked: bool, used: u64, sure: (u64, u64) }
struct Buf { res: P, view: P, seen: u32, checked: u64, used: u64, len: u64, cut: bool }
struct Ds { tex: P, view: P, w: u32, h: u32, version: u64, copy: Option<DsCopy> }
struct DsCopy { tex: P, views: [P; 2], version: u64 }

struct Card {
    dev: P, ctx: P, swap: P, back: P, size: [i32; 2], round: u64, version: u64,
    targets: HashMap<u64, Rt>, textures: HashMap<Image, Tex>, buffers: std::collections::BTreeMap<u64, Buf>, samplers: HashMap<[u32; 4], P>, blends: HashMap<[u32; 8], P>,
    shaders: HashMap<usize, (Arc<Program>, Option<Arc<Shader>>)>, pipes: HashMap<(usize, String), Option<P>>, vs: HashMap<usize, P>,
    vertices: HashMap<u32, (P, P)>, raster: P, blit: Option<P>, blits: HashMap<u32, P>,
    dead: Vec<P>,
    scratch: HashMap<(u32, u32), [P; 3]>, to_depth: P,
    depths: HashMap<u64, Ds>,
    stencils: HashMap<u64, u64>, cleared: HashMap<u64, (f32, u8)>, depth_states: HashMap<(u32, bool, Option<super::Stencil>), P>,
    uploads: u64, upload_bytes: u64, buffer_bytes: u64, backs: u64, kept: HashMap<u64, Vec<u8>>, worst: HashMap<u64, (u32, u64, u64)>,
    vshaders: HashMap<(usize, usize), (Arc<Program>, Option<Arc<Program>>, Option<Arc<Shader>>)>, vpipes: HashMap<(usize, usize, String), Option<P>>,
    cshaders: HashMap<(usize, usize), (Arc<Program>, Option<Arc<Shader>>)>, cpipes: HashMap<(usize, String), Option<P>>, wrote: Vec<Target>,
    deep: Vec<(u64, u64, u64, u32, Vec<u8>)>,
    clears: Vec<u32>, unclear: Vec<u32>,
    heads: HashMap<Vec<u32>, Head>, quick: HashMap<Vec<u32>, P>, quick_vs: HashMap<Vec<u32>, (P, P)>,
    gpipes: HashMap<String, Option<P>>,
    words: HashMap<(u32, u32), (P, Vec<u32>)>, bound: Option<Box<Bound>>, newer: u64, swept: HashMap<u64, (u64, bool)>, indices: HashMap<u32, P>, quads: (P, u32), rasters: HashMap<(u32, i32, i32), P>,
    shared: P, game: (u64, P, P),
}
pub(super) struct Hw<'a> {
    pub vs: Arc<Program>, pub fetch: Option<Arc<Program>>, pub user: Vec<u32>, pub indices: Option<&'a [u32]>, pub index: Option<(u64, bool)>, pub count: u32, pub instances: u32,
    pub offset: u32, pub place: [f32; 6], pub prim: u32,
    pub quads: bool,
    pub cull: u32, pub ccw: bool, pub depth_clip: bool,
}
unsafe impl Send for Card {}
static CARD: Mutex<Option<Card>> = Mutex::new(None);
static FAILED: AtomicU32 = AtomicU32::new(0);

fn with<T>(f: impl FnOnce(&mut Card) -> T) -> Option<T> {
    if MODE.load(Relaxed) == 0 || FAILED.load(Relaxed) != 0 { return None; }
    let mut g = CARD.lock().unwrap();
    if g.is_none() {
        match unsafe { Card::new() } { Some(c) => *g = Some(c), None => { FAILED.store(1, Relaxed); return None; } }
    }
    g.as_mut().map(f)
}
pub fn tick() { let _ = with(|c| c.round += 1); }
pub unsafe fn settle(at: u64, n: u64) { let _ = with(|c| { c.round += 1; c.write_back(at, n); }); }

pub(super) unsafe fn draw(d: &Draw, ps: u64) -> Did { draw_with(d, ps, None) }
pub(super) unsafe fn draw_hw(d: &Draw, ps: u64, hw: &Hw) -> Did {
    if MODE.load(Relaxed) != 1 { return Did::Nothing; }
    with(|c| match c.draw(d, ps, Some(hw)) {
        Ok(()) => { c.measure(d, ps); Did::All }
        Err(e) => { gcn::note(format!("vertex shader {:#x} with pixel shader {ps:#x} runs on the CPU: {e}", hw.vs.base)); Did::Nothing }
    }).unwrap_or(Did::Nothing)
}
unsafe fn draw_with(d: &Draw, ps: u64, hw: Option<&Hw>) -> Did {
    with(|c| {
        let compare = MODE.load(Relaxed) == 2;
        if compare { c.write_back(0, u64::MAX); c.round += 1; }
        match c.draw(d, ps, hw) {
            Ok(()) if compare => {
                c.kept.clear();
                for t in &d.targets {
                    if let Some(b) = c.read(t.base) { c.kept.insert(t.base, b); }
                    if let Some(r) = c.targets.get_mut(&t.base) { r.drawn = false; r.seen = 0; }
                }
                Did::Compare
            }
            Ok(()) => { c.measure(d, ps); Did::All }
            Err(e) => {
                gcn::note(format!("pixel shader {ps:#x} is drawn by the CPU: {e}"));
                c.write_back(0, u64::MAX);
                c.round += 1;
                Did::Nothing
            }
        }
    }).unwrap_or(Did::Nothing)
}
const BLIT: &str = "struct V { float4 p : SV_Position; float2 c : C; }; V main(uint i : SV_VertexID) { V o; o.c = float2(i << 1 & 2, i & 2); o.p = float4(o.c * float2(2, -2) + float2(-1, 1), 0.5, 1); return o; }";
static PARTS: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];
const NAMES: [&str; 9] = ["constants", "textures", "buffers", "program text", "targets", "vertices", "fetching back", "changes", "issuing"];
struct Clock(usize, u64);
fn clock(part: usize) -> Clock { Clock(part, ticks()) }
impl Drop for Clock { fn drop(&mut self) { PARTS[self.0].fetch_add(ticks().saturating_sub(self.1), Relaxed); } }
static SWEEPS: AtomicU64 = AtomicU64::new(0);
static LOOKS: AtomicU64 = AtomicU64::new(0);
static SINGLE: AtomicU64 = AtomicU64::new(0);
fn changes(a: u64, len: u64, inner: bool) -> (u32, u32) { let _c = clock(7); SINGLE.fetch_add(1, Relaxed); mem::changes(a, len, inner) }
const MARK: u32 = 0x7fc1_2345;
pub(super) struct Work<'a> { pub program: &'a Arc<Program>, pub cs: u64, pub user: &'a [u32], pub size: [usize; 3], pub groups: [usize; 3], pub ids: [bool; 3], pub tgsize: bool }
pub(super) unsafe fn compute(w: &Work) -> Did {
    with(|c| {
        let compare = MODE.load(Relaxed) == 2;
        c.round += 1;
        if compare { c.write_back(0, u64::MAX); c.round += 1; }
        match c.compute(w, compare) {
            Ok(false) => Did::Nothing,
            Ok(true) if compare => {
                c.kept.clear();
                for i in 0..c.wrote.len() {
                    let at = c.wrote[i].base;
                    if let Some(b) = c.read(at) { c.kept.insert(at, b); }
                    if let Some(r) = c.targets.get_mut(&at) { r.drawn = false; r.seen = 0; }
                }
                Did::Compare
            }
            Ok(true) => Did::All,
            Err(e) => { gcn::note(format!("compute shader {:#x} runs on the CPU: {e}", w.cs)); Did::Nothing }
        }
    }).unwrap_or(Did::Nothing)
}
pub(super) unsafe fn compare_compute(cs: u64) {
    let t = with(|c| std::mem::take(&mut c.wrote)).unwrap_or_default();
    compare_with(&t, cs, "compute");
    let _ = with(|c| for (at, w, pitch, tiling, card) in std::mem::take(&mut c.deep) {
        let mut cpu = vec![0u8; card.len()];
        texture::copy(tiling, at, pitch, 4, w, card.len() as u64 / w / 4, cpu.as_mut_ptr(), w as usize * 4, false);
        let (mut left, mut same, mut worst) = (0, 0, 0f32);
        for (a, b) in card.chunks_exact(4).zip(cpu.chunks_exact(4)) {
            let (a, b) = (u32::from_le_bytes(a.try_into().unwrap()), u32::from_le_bytes(b.try_into().unwrap()));
            if a == MARK { left += 1; } else if a == b { same += 1; } else { worst = worst.max((f32::from_bits(a) - f32::from_bits(b)).abs()); }
        }
        gcn::note(format!("compare: compute shader {cs:#x} on depth {at:#x}: of {} values {left} not written, {same} the same, {} different by up to {worst}", card.len() / 4, card.len() / 4 - left - same));
    });
}
pub(super) unsafe fn compare(d: &Draw, ps: u64) { compare_with(&d.targets, ps, "pixel") }
unsafe fn compare_with(targets: &[Target], ps: u64, what: &str) {
    let _ = with(|c| for t in targets {
        let Some(card) = c.kept.remove(&t.base) else { continue };
        let row = (t.pitch * t.bytes) as usize;
        let mut cpu = vec![0u8; card.len()];
        texture::copy(t.tiling, t.base, t.pitch, t.bytes, t.pitch, t.h as u64, cpu.as_mut_ptr(), row, false);
        let w = c.worst.entry(ps).or_default();
        let parts = |v: &[u8]| -> Vec<u16> {
            let words = || v.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap()));
            match t.dfmt {
                6 => words().flat_map(|w| [w & 0x7ff, w >> 11 & 0x7ff, w >> 22]).map(|p| p as u16).collect(),
                5 | 12 if t.nfmt == 7 => v.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect(),
                _ => v.iter().map(|b| *b as u16).collect(),
            }
        };
        let (cv, pv) = (parts(&card), parts(&cpu));
        let (mut most, mut at, mut off) = (0, 0, 0u64);
        for (i, (a, b)) in cv.iter().zip(&pv).enumerate() {
            let e = a.abs_diff(*b) as u32;
            if e > 3 { off += 1; }
            if e > most { most = e; at = i; }
        }
        w.1 += off;
        w.2 += pv.len() as u64;
        if t.dfmt == 6 && most > 0 {
            let light = |i: usize, p: u16| { let p = if i % 3 == 2 { p << 1 } else { p } as u32; if p < 64 { p as f32 / (1 << 20) as f32 } else { f32::from_bits(((p >> 6) + 112) << 23 | (p & 63) << 17) } };
            let (mut worst, mut seen) = (0f32, 0u64);
            for (i, (a, b)) in cv.iter().zip(&pv).enumerate() { let e = (light(i, *a) - light(i, *b)).abs(); worst = worst.max(e); seen += (e > 1.0 / 255.0) as u64; }
            gcn::note(format!("compare: {what} shader {ps:#x}: brightness differs by {worst:.3} at most, {:.3}% by more than 1/255", (seen as f64 * 1e5 / pv.len() as f64).round() / 1e3));
        }
        let each = pv.len() / (pv.len().min(cpu.len() / t.bytes as usize)).max(1);
        let across = t.pitch as usize * each;
        if what == "compute" { gcn::note(format!("compare: compute shader {ps:#x} on {:#x}: {} values, {off} off by more than 3, at most {most}", t.base, pv.len())); }
        if most > w.0 {
            let i = at / each * each;
            crate::log!("compare: {what} shader {ps:#x} differs by {most} at {},{}: card {:?}, CPU {:?}; {:.4}% of values off by more than 3", at % across / each, at / across, &cv[i..i + each], &pv[i..i + each], off as f64 * 100.0 / pv.len() as f64);
        }
        w.0 = w.0.max(most);
    });
}
pub fn report(frames: u64) {
    let _ = with(|c| {
        let n = frames as f64;
        let per = crate::gpu::tick_length();
        crate::log!("   memory looked at again {:.1} times a frame, {:.1} blocks and {:.1} single ranges", (c.round - LOOKS.swap(c.round, Relaxed)) as f64 / n, SWEEPS.swap(0, Relaxed) as f64 / n, SINGLE.swap(0, Relaxed) as f64 / n);
        let parts: Vec<String> = NAMES.iter().zip(&PARTS).map(|(k, v)| format!("{k} {:.2}", v.swap(0, Relaxed) as f64 * per / 1e6 / n)).collect();
        crate::log!("   the card's share, ms per frame: {}", parts.join(", "));
        crate::log!("   card: {:.1} textures ({:.2} MB) and {:.2} MB of buffers sent per frame, {:.1} pictures fetched back; holding {} pictures, {} textures, {} buffers, {} programs",
            c.uploads as f64 / n, c.upload_bytes as f64 / 1e6 / n, c.buffer_bytes as f64 / 1e6 / n, c.backs as f64 / n, c.targets.len(), c.textures.len(), c.buffers.len(), c.pipes.len());
        (c.uploads, c.upload_bytes, c.buffer_bytes, c.backs) = (0, 0, 0, 0);
        for (ps, (most, off, all)) in std::mem::take(&mut c.worst) {
            crate::log!("   compare: pixel shader {ps:#x}: largest difference {most}, {:.3}% of values off by more than 3", off as f64 * 100.0 / all.max(1) as f64);
        }
    });
}
pub unsafe fn clear_depth(at: u64, depth: Option<f32>, stencil: Option<u8>) {
    let _ = with(|c| {
        let e = c.cleared.entry(at).or_insert((1.0, 0));
        if let Some(v) = depth { e.0 = v; }
        if let Some(v) = stencil { e.1 = v; }
        let flags = depth.is_some() as u32 | (stencil.is_some() as u32) << 1;
        if let Some(ds) = c.depths.get_mut(&at) { ds.version += 1; com!(@ (), c.ctx, 53, ds.view => P, flags => u32, depth.unwrap_or(1.0) => f32, stencil.unwrap_or(0) as u32 => u32); }
    });
}
pub(super) unsafe fn clear_target(t: &Target, bits: u64) -> bool {
    if MODE.load(Relaxed) != 1 { return false; }
    with(|c| c.targets.get(&t.base).is_some_and(|r| r.pitch == t.pitch && r.h == t.h as u64 && r.bytes == t.bytes) && c.wipe(t.base, bits)).unwrap_or(false)
}
pub unsafe fn fill(at: u64, n: u64, v: [u32; 2]) -> bool {
    if MODE.load(Relaxed) != 1 || at % 4 != 0 || n % 4 != 0 || n == 0 || !mem::writable(at, n) { return false; }
    with(|c| {
        c.round += 1;
        let (inside, partly): (Vec<_>, Vec<_>) = c.targets.iter().filter(|(b, r)| **b < at + n && **b + r.len > at).map(|(b, r)| (*b, *b >= at && *b + r.len <= at + n)).partition(|t| t.1);
        for (b, _) in partly { let len = c.targets[&b].len; c.write_back(b, len); }
        let words = std::slice::from_raw_parts_mut(at as *mut u32, (n / 4) as usize);
        if v[0] == v[1] { words.fill(v[0]); } else { for p in words.chunks_mut(2) { p.copy_from_slice(&v[..p.len()]); } }
        let (one, bits) = (v[0] == v[1], v[0] as u64 | (v[1] as u64) << 32);
        for (b, _) in inside {
            let whole = match c.targets[&b].bytes { 1 => one && v[0] == (v[0] & 0xff) * 0x0101_0101, 2 => one && v[0] >> 16 == v[0] & 0xffff, 4 => one, 8 => one || (b - at) % 8 == 0, _ => false };
            if !(whole && c.wipe(b, bits)) { let r = c.targets.get_mut(&b).unwrap(); (r.drawn, r.seen) = (false, 0); }
        }
        c.round += 1;
        true
    }).unwrap_or(false)
}
pub unsafe fn fetch(at: u64) { let _ = with(|c| c.write_back(at, 1920 * 1080 * 4)); }
pub unsafe fn present(at: u64, keep: bool) -> bool {
    with(|c| {
        if MODE.load(Relaxed) == 2 { return false; }
        if keep {
            let plain = c.targets.get(&at).is_some_and(|r| r.pitch == 1920 && r.bytes == 4 && r.h >= 1080);
            match if plain { c.read(at) } else { None } {
                Some(mut b) if b.len() >= 1920 * 1080 * 4 => {
                    if !c.game_view().is_null() {
                        if let Some(g) = c.read_texture(c.game.1, 1920, 1080, 4, 28) {
                            for (m, g) in b.chunks_exact_mut(4).zip(g.chunks_exact(4)) { let a = m[3] as u32; for i in 0..3 { m[i] = ((m[i] as u32 * a + g[i] as u32 * (255 - a)) / 255) as u8; } }
                        }
                    }
                    let px: Vec<u32> = b.chunks_exact(4).take(1920 * 1080).map(|p| (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32).collect();
                    crate::window::show_pixels(&px, 1920, 1080, false);
                }
                _ => { c.write_back(at, 1920 * 1080 * 4); crate::window::show(at); }
            }
        }
        if c.shows() { c.show(at); }
        true
    }).unwrap_or(false)
}

pub(super) unsafe fn resolve(s: &Target, d: &Target) -> bool {
    with(|c| {
        if MODE.load(Relaxed) == 2 || !c.fresh(s.base) { return false; }
        let Some((storage, view, _)) = format(d.dfmt, d.nfmt) else { return false };
        let Some(r) = c.targets.get(&s.base) else { return false };
        if r.storage != storage || r.bytes != d.bytes || r.pitch < d.pitch.min(s.pitch) { return false; }
        let (src, w, h) = (r.tex, s.w.min(d.w) as u32, (s.h.min(d.h) as u64).min(r.h) as u32);
        if c.target(d, storage, view).is_err() { return false; }
        let dst = c.targets[&d.base].tex;
        com!(@ (), c.ctx, 46, dst => P, 0 => u32, 0 => u32, 0 => u32, 0 => u32, src => P, 0 => u32, [0, 0, 0, w, h, 1u32].as_ptr() => *const u32);
        true
    }).unwrap_or(false)
}
pub unsafe fn present_image(at: u64, w: u32, h: u32, pitch: u32, tiling: u32, sel: u32, dfmt: u32) -> bool {
    with(|c| {
        if MODE.load(Relaxed) == 2 { return false; }
        if !c.shows() && crate::window::HANDLE.load(Relaxed) as usize == 0 { com!(@ (), c.ctx, 111); return MODE.load(Relaxed) == 1; }
        if !c.shows() { return false; }
        c.show_image(Image { base: at, dfmt, nfmt: 0, w, h, pitch, depth: 1, tiling, kind: 9, sel, ..Default::default() });
        true
    }).unwrap_or(false)
}
fn layers_of(img: &Image) -> u32 { match img.kind { 11 => 6, 10 => img.depth.clamp(1, 2048), _ => 1 } }
pub fn tiling_of(at: u64) -> Option<u32> { with(|c| c.targets.get(&at).map(|r| r.tiling)).flatten() }

const CACHE: &str = "runtime/shader-cache";
fn cache_key(text: &str, target: &[u8]) -> u64 {
    text.bytes().chain(target.iter().copied()).fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}
unsafe fn compile(text: &str, target: &[u8]) -> Result<P, String> {
    let path = format!("{CACHE}/{:016x}.bin", cache_key(text, target));
    if let Ok(b) = std::fs::read(&path) {
        let mut blob = null_mut();
        if !b.is_empty() && D3DCreateBlob(b.len(), &mut blob) >= 0 && !blob.is_null() {
            std::ptr::copy_nonoverlapping(b.as_ptr(), com!(@ *mut u8, blob, 3), b.len());
            return Ok(blob);
        }
    }
    let made = compile_now(text, target);
    if let Ok(code) = made {
        let b = std::slice::from_raw_parts(com!(@ *const u8, code, 3), com!(@ usize, code, 4));
        let _ = std::fs::create_dir_all(CACHE);
        let tmp = format!("{path}.{}", std::process::id());
        if std::fs::write(&tmp, b).is_ok() { let _ = std::fs::rename(&tmp, &path); }
    }
    made
}
unsafe fn compile_now(text: &str, target: &[u8]) -> Result<P, String> {
    let (mut code, mut errors) = (null_mut(), null_mut());
    let r = D3DCompile(text.as_ptr(), text.len(), null(), null_mut(), null_mut(), b"main\0".as_ptr(), target.as_ptr(), 0x2000, 0, &mut code, &mut errors);
    let said = if errors.is_null() { String::new() } else { std::ffi::CStr::from_ptr(com!(@ *const std::ffi::c_char, errors, 3)).to_string_lossy().into_owned() };
    drop_com(errors);
    if r < 0 { Err(said.lines().filter(|l| l.contains("error")).take(4).collect::<Vec<_>>().join("; ")) } else { Ok(code) }
}

impl Card {
    unsafe fn new() -> Option<Card> {
        let window = crate::window::HANDLE.load(Relaxed) as P;
        let desc = SwapDesc { w: 0, h: 0, rate: [0, 1], format: 28, scan: 0, scaling: 0, samples: [1, 0], usage: 0x20, count: 2, window, windowed: 1, effect: 0, flags: 0 };
        let (mut swap, mut dev, mut ctx) = (null_mut(), null_mut(), null_mut());
        let on = !window.is_null() && MODE.load(Relaxed) == 1;
        let r = D3D11CreateDeviceAndSwapChain(null_mut(), 1, null_mut(), 0, [0xb000u32].as_ptr(), 1, 7, if on { &desc } else { null() }, if on { &mut swap } else { null_mut() }, &mut dev, null_mut(), &mut ctx);
        if r < 0 { crate::log!("gpu: no Direct3D 11 graphics card ({r:#x}, {}); drawing with the CPU", GetLastError()); return None; }
        let mut c = Card {
            dev, ctx, swap, back: null_mut(), size: [0; 2], round: 1, version: 1, targets: HashMap::default(), textures: HashMap::default(), buffers: std::collections::BTreeMap::new(), samplers: HashMap::default(), blends: HashMap::default(),
            shaders: HashMap::default(), pipes: HashMap::default(), vs: HashMap::default(), vertices: HashMap::default(), raster: null_mut(), blit: None, blits: HashMap::default(),
            dead: vec![], depths: HashMap::default(), stencils: HashMap::default(), cleared: HashMap::default(), depth_states: HashMap::default(), uploads: 0, upload_bytes: 0, buffer_bytes: 0, backs: 0, kept: HashMap::default(), worst: HashMap::default(),
            vshaders: HashMap::default(), vpipes: HashMap::default(), gpipes: HashMap::default(), scratch: HashMap::default(), to_depth: null_mut(), cshaders: HashMap::default(), cpipes: HashMap::default(), wrote: vec![], deep: vec![], clears: vec![], unclear: vec![], heads: HashMap::default(), quick: HashMap::default(), quick_vs: HashMap::default(), words: HashMap::default(), bound: None, newer: 0, swept: HashMap::default(), indices: HashMap::default(), quads: (null_mut(), 0), rasters: HashMap::default(),
            shared: null_mut(), game: (0, null_mut(), null_mut()),
        };
        if (crate::shell::GAME.load(Relaxed) || crate::keyhost::serving().is_some()) && MODE.load(Relaxed) == 1 {
            com!(dev, 5, &TexDesc { w: 1920, h: 1080, levels: 1, layers: 1, format: 28, samples: [1, 0], usage: 0, bind: 0x28, cpu: 0, misc: 2 } => *const TexDesc, null() => *const u8, &mut c.shared => *mut P);
            if !c.shared.is_null() { com!(dev, 9, c.shared => P, null() => *const u8, &mut c.back => *mut P); }
            let iid: [u8; 16] = [0xb4, 0x3a, 0x5f, 0x03, 0x2e, 0x48, 0x50, 0x4e, 0xb4, 0x1f, 0x8a, 0x7f, 0x8b, 0xd8, 0x96, 0x0b];
            let mut res = null_mut();
            let mut handle = 0u64;
            if !c.back.is_null() && com!(c.shared, 0, &iid => *const [u8; 16], &mut res => *mut P) >= 0 {
                com!(res, 8, &mut handle => *mut u64);
                drop_com(res);
            }
            if handle == 0 { crate::log!("gpu: the picture cannot be shared with the menu"); } else { c.size = [1920, 1080]; crate::shell::screen(handle); }
        }
        com!(dev, 22, &RasterDesc { fill: 3, cull: 1, ccw: 0, bias: 0, clamp: 0.0, slope: 0.0, depth_clip: 0, scissor: 1, multi: 0, lines: 0 } => *const RasterDesc, &mut c.raster => *mut P);
        if c.raster.is_null() { return None; }
        if on { crate::window::DIRECT.store(1, Relaxed); }
        crate::log!("gpu: drawing with the graphics card");
        Some(c)
    }
    unsafe fn surface_layers(&self, w: u32, h: u32, levels: u32, layers: u32, format: u32, bind: u32) -> P {
        let mut t = null_mut();
        com!(self.dev, 5, &TexDesc { w, h, levels, layers, format, samples: [1, 0], usage: 0, bind, cpu: 0, misc: 0 } => *const TexDesc, null() => *const u8, &mut t => *mut P);
        t
    }
    unsafe fn surface(&self, w: u32, h: u32, levels: u32, format: u32, usage: u32, bind: u32, cpu: u32) -> P {
        let mut t = null_mut();
        com!(self.dev, 5, &TexDesc { w, h, levels, layers: 1, format, samples: [1, 0], usage, bind, cpu, misc: 0 } => *const TexDesc, null() => *const u8, &mut t => *mut P);
        t
    }
    unsafe fn read(&self, at: u64) -> Option<Vec<u8>> {
        let r = self.targets.get(&at)?;
        self.read_texture(r.tex, r.pitch, r.h, r.bytes, r.storage)
    }
    unsafe fn read_texture(&self, tex: P, pitch: u64, h: u64, bytes: u64, storage: u32) -> Option<Vec<u8>> {
        struct T { pitch: u64, h: u64, bytes: u64, storage: u32, tex: P }
        let r = T { pitch, h, bytes, storage, tex };
        let s = self.surface(r.pitch as u32, r.h as u32, 1, r.storage, 3, 0, 0x20000);
        if s.is_null() { return None; }
        com!(@ (), self.ctx, 47, s => P, r.tex => P);
        let mut m = Mapped { data: null_mut(), row: 0, depth: 0 };
        let row = (r.pitch * r.bytes) as usize;
        let mut out = vec![0u8; row * r.h as usize];
        let ok = com!(self.ctx, 14, s => P, 0 => u32, 1 => u32, 0 => u32, &mut m => *mut Mapped) >= 0;
        if ok {
            for y in 0..r.h as usize { std::ptr::copy_nonoverlapping(m.data.add(y * m.row as usize), out.as_mut_ptr().add(y * row), row); }
            com!(@ (), self.ctx, 15, s => P, 0 => u32);
        }
        drop_com(s);
        ok.then_some(out)
    }
    unsafe fn measure(&self, d: &Draw, ps: u64) {
        if !crate::gpu::tracing() || std::env::var_os("ORBIT4_MEASURE").is_none() { return; }
        let Some(t) = d.targets.first() else { crate::log!("frame trace:   measure ps {ps:#x} depth only {:?}", d.depth.map(|z| (z.func, z.write, z.stencil))); return };
        let Some(b) = self.read(t.base) else { return };
        let n = b.len() / t.bytes as usize;
        let lit = b.chunks_exact(t.bytes as usize).filter(|p| p.iter().any(|v| *v != 0)).count();
        let sum = b.chunks_exact(4).fold(0u64, |h, p| (h ^ u32::from_le_bytes(p.try_into().unwrap()) as u64).wrapping_mul(0x100_0000_01b3));
        let mid = (t.pitch * (t.h as u64 / 2) + t.pitch / 2) as usize * t.bytes as usize;
        crate::log!("frame trace:   measure ps {ps:#x} {:#x}: {:.1}% not zero, sum {sum:x}, middle {:x?}, blend {:#x}, depth {:?}, stencil {:?}, clip {:?}, {} triangles, first {:?}", t.base, lit as f64 * 100.0 / n as f64, &b[mid..mid + t.bytes as usize], t.blend, d.depth.map(|z| (z.func, z.write)), d.depth.and_then(|z| z.stencil), d.clip, d.tris.len(), d.tris.first().map(|t| (t.x.map(|v| v >> 8), t.y.map(|v| v >> 8), t.z, d.corners[0].map(|c| d.params[c as usize * d.stride..][..d.stride].to_vec()))));
    }
    unsafe fn wipe(&mut self, at: u64, bits: u64) -> bool {
        self.unbind();
        let Some(r) = self.targets.get(&at) else { return false };
        let (storage, bytes) = (r.storage, r.bytes as usize);
        if self.unclear.contains(&storage) { return false; }
        let (view, parts): (u32, [u32; 4]) = match storage { 23 => (25, [10, 10, 10, 2]), 26 => (26, [11, 11, 10, 0]), 27 => (30, [8; 4]), 9 => (12, [16; 4]), _ => return false };
        let Ok(v) = self.writable(at, view) else { self.unclear.push(storage); return false };
        let ctx = self.ctx;
        let fill = |bits: u64| {
            let mut n = 0;
            let value = parts.map(|k| { let v = (bits >> n) as u32 & ((1u32 << k) - 1); n += k; v });
            com!(@ (), ctx, 33, 0 => u32, null() => *const P, null_mut() => P);
            if storage == 26 {
                let f = [small_float(value[0], 6), small_float(value[1], 6), small_float(value[2], 5), 0.0];
                com!(@ (), ctx, 52, v => P, f.as_ptr() => *const f32);
            } else { com!(@ (), ctx, 51, v => P, value.as_ptr() => *const u32); }
        };
        if !self.clears.contains(&storage) {
            self.clears.push(storage);
            let probe: u64 = match storage { 27 => 0x9c5a_31c7, 9 => 0x3a15_4b2c_1d3e_2f41, _ => 0x3aa | 0x455 << 11 | 0x1b3 << 22 };
            fill(probe);
            let want = &probe.to_le_bytes()[..bytes];
            let good = self.read(at).is_some_and(|b| b.chunks_exact(bytes).all(|p| p == want));
            crate::log!("gpu: clearing pictures of format {storage} on the card, tried with {probe:#x}: {}", if good { "exact" } else { "wrong, so it stays in memory" });
            if !good { self.unclear.push(storage); }
        }
        if self.unclear.contains(&storage) { return false; }
        fill(bits);
        self.version += 1;
        let (round, version) = (self.round, self.version);
        let r = self.targets.get_mut(&at).unwrap();
        r.seen = changes(at, r.len, true).1.max(1);
        (r.checked, r.drawn, r.version) = (round, true, version);
        true
    }
    unsafe fn write_back(&mut self, at: u64, n: u64) {
        let end = at.saturating_add(n);
        let hit: Vec<u64> = self.targets.iter().filter(|(b, r)| r.drawn && **b < end && **b + r.len > at).map(|(b, _)| *b).collect();
        for b in hit {
            if !self.fresh(b) { continue; }
            let _c = clock(6);
            if crate::gpu::tracing() { let r = &self.targets[&b]; crate::log!("frame trace:   fetch back {b:#x} ({}x{} storage {}) for {at:#x} + {n:#x}", r.pitch, r.h, r.storage); }
            let Some(rows) = self.read(b) else { continue };
            let r = self.targets.get_mut(&b).unwrap();
            if mem::writable(b, r.len) { texture::copy(r.tiling, b, r.pitch, r.bytes, r.pitch, r.h, rows.as_ptr() as *mut u8, (r.pitch * r.bytes) as usize, true); }
            r.drawn = false;
            r.seen = changes(b, r.len, true).1;
            self.backs += 1;
        }
    }
    fn fresh(&mut self, at: u64) -> bool {
        let round = self.round;
        let Some(r) = self.targets.get_mut(&at) else { return false };
        if r.checked != round {
            r.checked = round;
            if changes(at, r.len, true).0 > r.seen { r.drawn = false; r.seen = 0; }
        }
        r.seen != 0
    }
    unsafe fn target(&mut self, t: &Target, storage: u32, view: u32) -> Result<P, String> {
        let _c = clock(4);
        let len = t.pitch * t.h as u64 * t.bytes;
        let same = self.targets.get(&t.base).is_some_and(|r| r.pitch == t.pitch && r.h == t.h as u64 && r.storage == storage && r.tiling == t.tiling);
        if !same {
            self.write_back(t.base, len);
            let old: Vec<u64> = self.targets.iter().filter(|(b, r)| **b < t.base + len && **b + r.len > t.base).map(|(b, _)| *b).collect();
            for b in old { let r = self.targets.remove(&b).unwrap(); self.dead.extend(r.views.iter().chain(&r.writes).map(|v| v.1)); self.dead.push(r.tex); }
            let mut tex = self.surface(t.pitch as u32, t.h as u32, 1, storage, 0, 0xa8, 0);
            if tex.is_null() { tex = self.surface(t.pitch as u32, t.h as u32, 1, storage, 0, 0x28, 0); }
            if tex.is_null() { return Err(format!("no surface of {}x{} format {storage}", t.pitch, t.h)); }
            self.targets.insert(t.base, Rt { pitch: t.pitch, h: t.h as u64, bytes: t.bytes, tiling: t.tiling, storage, tex, views: vec![], writes: vec![], len, seen: 0, checked: 0, drawn: false, version: 0 });
        }
        if !self.fresh(t.base) {
            let seen = changes(t.base, len, true).1;
            let row = t.pitch * t.bytes;
            let mut b = vec![0u8; (row * t.h as u64) as usize];
            texture::copy(t.tiling, t.base, t.pitch, t.bytes, t.pitch, t.h as u64, b.as_mut_ptr(), row as usize, false);
            let tex = self.targets[&t.base].tex;
            com!(@ (), self.ctx, 48, tex => P, 0 => u32, null() => *const u32, b.as_ptr() => *const u8, row as u32 => u32, 0 => u32);
            self.uploads += 1;
            self.upload_bytes += b.len() as u64;
            if crate::gpu::tracing() { crate::log!("frame trace:   send target {:#x} {}x{} storage {storage}, same {same}", t.base, t.pitch, t.h); }
            self.targets.get_mut(&t.base).unwrap().seen = seen;
        }
        self.version += 1;
        let (dev, version) = (self.dev, self.version);
        let r = self.targets.get_mut(&t.base).unwrap();
        if !r.drawn { self.newer += 1; }
        r.drawn = true;
        r.version = version;
        if let Some(v) = r.views.iter().find(|v| v.0 == view) { return Ok(v.1); }
        let mut v = null_mut();
        com!(dev, 9, r.tex => P, &ViewDesc { format: view, kind: 4, a: 0, b: 0, c: 0, d: 0 } => *const ViewDesc, &mut v => *mut P);
        if v.is_null() { return Err("no view of the surface".into()); }
        r.views.push((view, v));
        Ok(v)
    }
    unsafe fn image(&mut self, img: &Image) -> Result<P, String> {
        let mut key = *img;
        key.sel = 0;
        let _c = clock(1);
        if let Some(t) = self.textures.get(&key).filter(|t| t.sure == (self.round, self.newer)) { return Ok(t.view); }
        let (storage, view, _) = texture_format(img.dfmt, img.nfmt).ok_or_else(|| format!("texture format {} {}", img.dfmt, img.nfmt))?;
        if !self.textures.contains_key(&key) {
            let mut levels = vec![];
            let faces = layers_of(img);
            for (face, l) in (0..faces).flat_map(|f| (img.first..=img.last.max(img.first)).map(move |l| (f, l))) {
                let (at, w, h, pitch) = img.level(l, img.layer * faces + face);
                let len = texture::footprint(img, h, pitch);
                if !mem::readable(at, len) { return Err(format!("texture {at:#x} is not in memory")); }
                levels.push(Mip { at, w, h, pitch, len, from: From::Nowhere, checked: 0 });
            }
            let (w, h, n) = (levels[0].w, levels[0].h, levels.len() as u32 / faces);
            let unpacked = img.dfmt >= 35 && (w % 4 != 0 || h % 4 != 0);
            if unpacked && !matches!(img.nfmt, 0 | 9) { return Err("odd-sized compressed texture".into()); }
            let (storage, view) = if unpacked { (27, if img.nfmt == 9 { 29 } else { 28 }) } else { (storage, view) };
            let res = self.surface_layers(w, h, n, faces, storage, 8);
            if res.is_null() { return Err(format!("no texture of {w}x{h}, {n} levels, format {storage}")); }
            let mut v = null_mut();
            let desc = if faces > 1 || img.kind == 10 { ViewDesc { format: view, kind: 5, a: 0, b: n, c: 0, d: faces } } else { ViewDesc { format: view, kind: 4, a: 0, b: n, c: 0, d: 0 } };
            com!(self.dev, 7, res => P, &desc => *const ViewDesc, &mut v => *mut P);
            if v.is_null() { return Err("no view of the texture".into()); }
            self.textures.insert(key, Tex { res, view: v, levels, unpacked, used: 0, sure: (0, 0) });
        }
        let mut t = self.textures.remove(&key).unwrap();
        t.used = self.round;
        let bytes = texture::size(img.dfmt);
        let per = (t.levels.len() / layers_of(img) as usize).max(1);
        for (i, l) in t.levels.iter_mut().enumerate() {
            let level = img.first + (i % per) as u32;
            if self.targets.get(&l.at).is_some_and(|r| r.drawn) && self.fresh(l.at) {
                let r = &self.targets[&l.at];
                if r.pitch == l.pitch && r.storage == storage && r.bytes == bytes && r.h >= l.h as u64 && texture::linear(r.tiling) == texture::linear(img.tiling) {
                    if l.from != From::Picture(r.version) {
                        com!(@ (), self.ctx, 46, t.res => P, i as u32 => u32, 0 => u32, 0 => u32, 0 => u32, r.tex => P, 0 => u32, [0, 0, 0, l.w, l.h, 1u32].as_ptr() => *const u32);
                        l.from = From::Picture(r.version);
                    }
                    continue;
                }
            }
            self.write_back(l.at, l.len);
            if l.checked == self.round && matches!(l.from, From::Memory(_)) { continue; }
            l.checked = self.round;
            let (newest, now) = Card::look(&mut self.swept, self.round, l.at, l.len);
            if matches!(l.from, From::Memory(seen) if newest <= seen) { continue; }
            if !mem::readable(l.at, l.len) { continue; }
            let b = if img.dfmt >= 35 { 4 } else { 1 };
            let (w, h) = (l.w.div_ceil(b) as u64, l.h.div_ceil(b) as u64);
            let (data, row) = if t.unpacked { (texture::unpack(img, img.tiling_at(level), l.at, l.w, l.h, l.pitch), l.w * 4) } else {
                let row = (w * bytes) as usize;
                let mut v = vec![0u32; (row * h as usize).div_ceil(4)];
                texture::copy(img.tiling_at(level), l.at, l.pitch, bytes, w, h, v.as_mut_ptr() as *mut u8, row, false);
                if std::env::var_os("ORBIT4_DUMP_TILED").is_some() { crate::gcn::note(format!("upload layout {} {}x{} pitch {} format {}", img.tiling, w, h, l.pitch, img.dfmt)); }
                if img.dfmt >= 35 && std::env::var_os("ORBIT4_DUMP_TILED").is_some() {
                    let px = texture::unpack(img, img.tiling_at(level), l.at, l.w, l.h, l.pitch);
                    let _ = std::fs::create_dir_all("runtime/tex");
                    let _ = std::fs::write(format!("runtime/tex/{:x}_{}x{}_p{}.rgba", l.at, l.w, l.h, l.pitch), std::slice::from_raw_parts(px.as_ptr() as *const u8, px.len() * 4));
                    let _ = std::fs::write(format!("runtime/tex/{:x}_{}x{}_p{}.raw", l.at, l.w, l.h, l.pitch), std::slice::from_raw_parts(l.at as *const u8, l.len as usize));
                }
                if texture::macro_tiled(img.tiling) && std::env::var_os("ORBIT4_DUMP_TILED").is_some() {
                    let n = l.len;
                    if crate::mem::readable(l.at, n) {
                        let _ = std::fs::create_dir_all("runtime/tiled");
                        let f = format!("runtime/tiled/{:x}_{}x{}_p{}_b{}_t{}_f{}.bin", l.at, w, h, l.pitch, bytes, img.tiling, img.dfmt);
                        if !std::path::Path::new(&f).exists() { let _ = std::fs::write(&f, std::slice::from_raw_parts(l.at as *const u8, n as usize)); }
                    }
                }
                (v, row as u32)
            };
            com!(@ (), self.ctx, 48, t.res => P, i as u32 => u32, null() => *const u32, data.as_ptr() => *const u32, row => u32, 0 => u32);
            self.uploads += 1;
            self.upload_bytes += data.len() as u64 * 4;
            if crate::gpu::tracing() { crate::log!("frame trace:   send texture {:#x} {}x{} format {}/{} layout {} level {level}, before {:?} newest {newest}", l.at, l.w, l.h, img.dfmt, img.nfmt, img.tiling, match l.from { From::Nowhere => 0, From::Memory(s) => s as i64, From::Picture(_) => -1 }); }
            l.from = From::Memory(now);
        }
        if t.levels.iter().all(|l| matches!(l.from, From::Memory(_)) && l.checked == self.round) { t.sure = (self.round, self.newer); }
        let v = t.view;
        self.textures.insert(key, t);
        Ok(v)
    }
    unsafe fn sampler(&mut self, raw: &[u32; 4]) -> P {
        if let Some(s) = self.samplers.get(raw) { return *s; }
        let s = Sampler::new(raw);
        let wrap = |w: u32| match w { 0 => 1, 1 => 2, 2 | 4 => 3, 3 | 5 => 5, _ => 4 };
        let (lo, hi) = if s.mips { (s.lo, s.hi.max(s.lo)) } else { (0.0, s.hi.min(0.25)) };
        let filter = (raw[2] >> 26 & 3 == 2) as u32 | (s.mag as u32) << 2 | (s.min as u32) << 4;
        let mut o = null_mut();
        com!(self.dev, 23, &SampDesc { filter, wrap: [wrap(s.wrap[0]), wrap(s.wrap[1]), 3], bias: s.bias, aniso: 1, compare: 1, border: s.border, lo, hi } => *const SampDesc, &mut o => *mut P);
        self.samplers.insert(*raw, o);
        o
    }
    fn look(swept: &mut HashMap<u64, (u64, bool)>, round: u64, at: u64, len: u64) -> (u32, u32) {
        if len == 0 || len > 1 << 24 { return changes(at, len, false); }
        let c = clock(7);
        let mut all = true;
        for block in at >> 22..=(at + len - 1) >> 22 {
            let s = swept.entry(block).or_insert((0, false));
            if s.0 != round { *s = (round, mem::sweep(block << 22, 1 << 22)); SWEEPS.fetch_add(1, Relaxed); }
            all &= s.1;
        }
        if all { return mem::newest(at, len); }
        drop(c);
        changes(at, len, false)
    }
    unsafe fn buffer(&mut self, at: u64, n: u64) -> Result<(P, u32, P), String> {
        let _c = clock(2);
        if at % 4 != 0 || n == 0 { return Err(format!("buffer {at:#x} of {n} bytes")); }
        let mut found = self.buffers.range(..=at).rev().take(8).find(|(s, b)| at < *s + b.len && (at + n <= *s + b.len || b.cut)).map(|(s, b)| (*s, b.len, b.checked));
        if let Some((s, len, _)) = found.filter(|f| f.2 != self.round && !mem::readable(f.0, f.1)) {
            gcn::note(format!("buffer region {s:#x} of {len:#x} bytes is no longer all there"));
            let b = self.buffers.remove(&s).unwrap();
            self.dead.extend([b.view, b.res]);
            found = None;
        }
        let start = match found {
            Some((s, ..)) => s,
            None => {
                let mut s = at & !0xffff;
                if at > s && !mem::readable(s, at - s) { s = at & !4095; }
                let want = (at + n).next_multiple_of(0x10000).min(s + (1 << 26));
                let mut e = at;
                while e < want { let step = (4096 - (e & 4095)).min(want - e); if !mem::readable(e, step) { break; } e += step; }
                if e <= at { return Err(format!("buffer {at:#x} of {n} bytes is not there")); }
                let cut = e < (at + n).next_multiple_of(0x10000);
                let len = e - s;
                let (mut res, mut view) = (null_mut(), null_mut());
                let size = len.next_multiple_of(4) as u32;
                com!(self.dev, 3, &BufDesc { size, usage: 0, bind: 8 | 2, cpu: 0, misc: 0, stride: 0 } => *const BufDesc, null() => *const u8, &mut res => *mut P);
                if res.is_null() { return Err("no buffer".into()); }
                com!(self.dev, 7, res => P, &ViewDesc { format: 42, kind: 1, a: 0, b: size / 4, c: 0, d: 0 } => *const ViewDesc, &mut view => *mut P);
                let inside: Vec<u64> = self.buffers.range(s..e).filter(|(k, b)| **k + b.len <= e).map(|(k, _)| *k).collect();
                for k in inside { let b = self.buffers.remove(&k).unwrap(); self.dead.extend([b.view, b.res]); }
                self.buffers.insert(s, Buf { res, view, seen: 0, checked: 0, used: 0, len, cut });
                s
            }
        };
        let len = self.buffers[&start].len;
        self.write_back(at, n.min(start + len - at));
        let (round, ctx) = (self.round, self.ctx);
        let b = self.buffers.get_mut(&start).unwrap();
        b.used = round;
        if b.checked != round {
            b.checked = round;
            let (newest, now) = Card::look(&mut self.swept, round, start, len);
            if b.seen == 0 {
                let mut v = vec![0u8; len.next_multiple_of(4) as usize];
                if !mem::copy_out(start, v.as_mut_ptr(), len as usize) { return Err(format!("buffer region {start:#x} went away")); }
                com!(@ (), ctx, 48, b.res => P, 0 => u32, null() => *const u32, v.as_ptr() => *const u8, 0 => u32, 0 => u32);
                b.seen = now;
                self.buffer_bytes += len;
            } else if newest > b.seen {
                for (lo, hi) in mem::changed_since(start, len, b.seen) {
                    let (l, r) = ((lo - start) as u32 & !3, ((hi - start) as u32).next_multiple_of(4).min(len.next_multiple_of(4) as u32));
                    let mut v = vec![0u8; (r - l) as usize];
                    let real = ((start + len).min(start + r as u64) - (start + l as u64)) as usize;
                    if !mem::copy_out(start + l as u64, v.as_mut_ptr(), real) { return Err(format!("buffer region {start:#x} went away")); }
                    let bx: [u32; 6] = [l, 0, 0, r, 1, 1];
                    com!(@ (), ctx, 48, b.res => P, 0 => u32, bx.as_ptr() => *const u32, v.as_ptr() => *const u8, 0 => u32, 0 => u32);
                    self.buffer_bytes += (r - l) as u64;
                }
                b.seen = now;
            }
        }
        Ok((b.view, (at - start) as u32, b.res))
    }
    unsafe fn blend(&mut self, key: [u32; 8]) -> P {
        if let Some(b) = self.blends.get(&key) { return *b; }
        let mut d = [0u32; 2 + 8 * 8];
        d[1] = 1;
        for i in 0..8 {
            let (b, mask) = if i < 4 { (key[i * 2], key[i * 2 + 1]) } else { (0, 0) };
            let rgb = |f: u32| match f { 0..=10 => f + 1, 13 | 19 => 14, 14 | 20 => 15, _ => 2 };
            let alpha = |f: u32| match rgb(f) { 3 => 5, 4 => 6, 9 => 7, 10 => 8, 11 => 2, v => v };
            let op = |o: u32| [1, 2, 4, 5, 3, 1, 1, 1][o as usize];
            let (sf, f, df) = (b & 31, b >> 5 & 7, b >> 8 & 31);
            let (sa, fa, da) = if b >> 29 & 1 == 1 { (b >> 16 & 31, b >> 21 & 7, b >> 24 & 31) } else { (sf, f, df) };
            d[2 + i * 8..10 + i * 8].copy_from_slice(&[b >> 30 & 1, rgb(sf), rgb(df), op(f), alpha(sa), alpha(da), op(fa), mask]);
        }
        let mut o = null_mut();
        com!(self.dev, 20, d.as_ptr() => *const u32, &mut o => *mut P);
        if o.is_null() { gcn::note(format!("blend mode {key:x?} was refused")); }
        self.blends.insert(key, o);
        o
    }
    unsafe fn depth_view(&mut self, z: &super::Depth, size: Option<(u32, u32)>) -> Result<P, String> {
        let at = z.base;
        if z.sbase != 0 { self.stencils.insert(z.sbase, at); }
        let (w, h) = size.or(self.depths.get(&at).map(|d| (d.w, d.h))).unwrap_or((z.w as u32, z.h as u32));
        let writes = z.write || z.stencil.is_some_and(|s| s.writes());
        if let Some(ds) = self.depths.get_mut(&at) {
            if ds.w == w && ds.h == h { ds.version += writes as u64; return Ok(ds.view); }
            let ds = self.depths.remove(&at).unwrap();
            if let Some(c) = ds.copy { self.dead.extend(c.views); self.dead.push(c.tex); }
            self.dead.extend([ds.view, ds.tex]);
        }
        let tex = self.surface(w, h, 1, 20, 0, 0x40, 0);
        if tex.is_null() { return Err(format!("no depth surface of {w}x{h}")); }
        let mut view = null_mut();
        com!(self.dev, 10, tex => P, &[20u32, 3, 0, 0, 0, 0] => *const [u32; 6], &mut view => *mut P);
        if view.is_null() { drop_com(tex); return Err("no depth view".into()); }
        let (value, s) = self.cleared.get(&at).copied().unwrap_or((1.0, 0));
        com!(@ (), self.ctx, 53, view => P, 3 => u32, value => f32, s as u32 => u32);
        self.depths.insert(at, Ds { tex, view, w, h, version: 1, copy: None });
        Ok(view)
    }
    fn depth_plane(&self, img: &Image) -> Option<(u64, bool)> {
        if img.kind != 9 { return None; }
        if (img.dfmt, img.nfmt) == (1, 4) { return self.stencils.get(&img.base).filter(|b| self.depths.contains_key(b)).map(|b| (*b, true)); }
        ((img.dfmt, img.nfmt) == (4, 7) && self.depths.contains_key(&img.base) && !self.targets.get(&img.base).is_some_and(|r| r.drawn && r.storage == 39)).then_some((img.base, false))
    }
    unsafe fn depth_copy(&mut self, at: u64, stencil: bool) -> Result<P, String> {
        let (w, h) = { let d = &self.depths[&at]; (d.w, d.h) };
        if self.depths[&at].copy.is_none() {
            let tex = self.surface(w, h, 1, 19, 0, 8, 0);
            if tex.is_null() { return Err("no copy of the depth surface".into()); }
            let mut views = [null_mut(); 2];
            for (v, format) in views.iter_mut().zip([21, 22]) { com!(self.dev, 7, tex => P, &ViewDesc { format, kind: 4, a: 0, b: 1, c: 0, d: 0 } => *const ViewDesc, v => *mut P); }
            self.depths.get_mut(&at).unwrap().copy = Some(DsCopy { tex, views, version: 0 });
        }
        let ctx = self.ctx;
        let d = self.depths.get_mut(&at).unwrap();
        let c = d.copy.as_mut().unwrap();
        if c.version != d.version { com!(@ (), ctx, 47, c.tex => P, d.tex => P); c.version = d.version; }
        let v = c.views[stencil as usize];
        if v.is_null() { Err("no view of the depth surface".into()) } else { Ok(v) }
    }
    unsafe fn depth_state(&mut self, z: &super::Depth) -> (P, u32) { self.depth_test(z.func, z.write, z.stencil) }
    unsafe fn depth_test(&mut self, func: u32, write: bool, st: Option<super::Stencil>) -> (P, u32) {
        let refv = st.map_or(0, |s| if [s.fail, s.zfail, s.pass].contains(&4) && ![s.fail, s.zfail, s.pass].contains(&3) { s.op } else { s.refv }) as u32;
        if let Some(o) = self.depth_states.get(&(func, write, st)) { return (*o, refv); }
        let op = |how: u32, s: &super::Stencil| match how {
            0 => 1, 1 => 2, 3 | 4 => 3, 7 => 6,
            5 | 8 if s.op == 1 => if how == 5 { 4 } else { 7 },
            6 | 9 if s.op == 1 => if how == 6 { 5 } else { 8 },
            _ => { gcn::note(format!("stencil operation {how} (value {}) is approximated", s.op)); 1 }
        };
        let mut desc: [u32; 13] = [1, write as u32, func + 1, 0, 0xffff, 1, 1, 1, 8, 1, 1, 1, 8];
        if let Some(s) = &st {
            let face = [op(s.fail, s), op(s.zfail, s), op(s.pass, s), s.func + 1];
            desc[3] = 1;
            desc[4] = s.mask as u32 | (s.wmask as u32) << 8;
            desc[5..9].copy_from_slice(&face);
            desc[9..13].copy_from_slice(&face);
        }
        let mut o = null_mut();
        com!(self.dev, 21, desc.as_ptr() => *const u32, &mut o => *mut P);
        if o.is_null() { gcn::note(format!("depth test {func} with stencil {st:?} was refused")); }
        self.depth_states.insert((func, write, st), o);
        (o, refv)
    }
    unsafe fn fill(&self, buf: P, f: impl FnOnce(*mut u8)) {
        let mut m = Mapped { data: null_mut(), row: 0, depth: 0 };
        if com!(self.ctx, 14, buf => P, 0 => u32, 4 => u32, 0 => u32, &mut m => *mut Mapped) >= 0 { f(m.data); com!(@ (), self.ctx, 15, buf => P, 0 => u32); }
    }

    unsafe fn draw(&mut self, d: &Draw, ps: u64, hw: Option<&Hw>) -> Result<(), String> {
        for o in std::mem::take(&mut self.dead) { drop_com(o); }
        let program = d.ps.clone().unwrap();
        let id = Arc::as_ptr(&program) as usize;
        if !self.shaders.contains_key(&id) {
            let s = hlsl::translate(&program, d.user.len()).map_err(|e| gcn::note(format!("pixel shader {ps:#x} cannot be translated: {e}"))).ok();
            self.shaders.insert(id, (program.clone(), s.map(Arc::new)));
        }
        let shader = self.shaders[&id].1.clone().ok_or("no translation")?;
        if d.ena & 0x78 != 0 && (hw.is_some() || d.tris.iter().any(|t| !t.flat2d)) { return Err("unusual interpolation".into()); }
        if d.ena & d.addr & !0x9f77 != 0 { return Err(format!("pixel inputs {:#x}", d.ena)); }

        if d.targets.len() > 4 || d.targets.iter().any(|t| t.w != d.targets[0].w || t.h != d.targets[0].h) { return Err("several targets of different size".into()); }
        struct Out { m: usize, form: u32, order: [usize; 4], written: bool, storage: u32, view: u32 }
        let mut outs: Vec<Out> = vec![];
        let mut key = [0u32; 8];
        let mut factor = d.constant;
        for (i, t) in d.targets.iter().enumerate() {
            let m = t.slot.max(i);
            let (storage, view, swap) = format(t.dfmt, t.nfmt).ok_or_else(|| format!("target format {} {}", t.dfmt, t.nfmt))?;
            let blends = t.blend >> 30 & 1 == 1;
            let parts = match t.dfmt { 1 | 2 | 4 => 1, 3 | 5 | 11 => 2, 6 | 7 | 16 => 3, _ => 4 };
            if swap { return Err(format!("target format {}", t.dfmt)); }
            if blends && (0..parts).any(|k| (t.order[k] == 3) != (k == 3)) { return Err(format!("target order {:?} with blending", t.order)); }
            let form = d.formats >> (m * 4) & 15;
            let written = shader.exports >> m & 1 == 1;
            if written && !matches!(form, 1..=6 | 9) { return Err(format!("output kind {form}")); }
            let mask = (0..parts).fold(0, |v, k| v | (t.mask >> t.order[k] & 1) << k);
            let alpha = matches!(t.blend & 31, 19 | 20) || matches!(t.blend >> 8 & 31, 19 | 20);
            if blends { factor = if alpha { [d.constant[3]; 4] } else { t.order.map(|k| d.constant[k]) }; }
            key[i * 2] = if blends { t.blend } else { 0 };
            key[i * 2 + 1] = if written { mask } else { 0 };
            outs.push(Out { m, form, order: t.order, written, storage, view });
        }
        let any = if d.targets.is_empty() { shader.exports as u32 & 255 } else { outs.iter().filter(|o| o.written).fold(0, |v, o| v | 1 << o.m) };
        if any == 0 { return Ok(()); }

        let k = { let _c = clock(0); WAVE.with(|w| shader.constants(&mut w.borrow_mut(), &d.user))? };
        let (head, mut views, samp, words) = self.resources(&shader, &k, format_args!("ps {ps:#x}"))?;

        let text_clock = clock(3);
        let na = shader.attrs.len();
        let attrs: Vec<(bool, (i32, u32, bool))> = shader.attrs.iter().map(|a| (a & 256 != 0, d.map.get((a & 255) as usize).copied().unwrap_or((-1, 0, false)))).collect();
        let mut quick: Vec<u32> = Vec::with_capacity(64);
        quick.extend([id as u32, (id >> 32) as u32, head.id, hw.is_some() as u32, d.stride as u32, d.ena, d.addr, outs.len() as u32]);
        for o in &outs { quick.push(o.order.iter().fold((o.m as u32) << 5 | o.form << 1 | o.written as u32, |v, q| v << 2 | *q as u32)); }
        inputs(&mut quick, &attrs);
        let pixel = if let Some(p) = self.quick.get(&quick) { *p } else {
        let mut init;
        if hw.is_some() {
            let (fields, _) = carried(&attrs, d.stride);
            if fields.matches(':').count() > 30 { return Err("too many inputs".into()); }
            init = format!("struct I {{ {fields}bool front : SV_IsFrontFace; }};\nstruct O {{");
            for i in 0..outs.len() { let _ = write!(init, " float4 c{i} : SV_Target{i};"); }
            init += " };\nO main(I i) {\n";
            for (a, (first, (off, default, flat))) in attrs.iter().enumerate() {
                let _ = if *off < 0 || (*off as usize + 1) * 4 > d.stride { let (c, al) = (default >> 1 & 1, default & 1); writeln!(init, "a{a} = float4({c}, {c}, {c}, {al});") }
                    else if *flat || *first { writeln!(init, "a{a} = i.p{a};") } else { writeln!(init, "a{a} = i.f{a} * i.ij.y + (i.e{a} * i.ij.x + i.p{a});") };
            }
        } else {
            init = format!("Buffer<float4> tri : register(t{});\nstruct I {{ float4 pos : SV_Position; float2 ij : IJ; uint id : SV_PrimitiveID; }};\nstruct O {{", views.len());
            for i in 0..outs.len() { let _ = write!(init, " float4 c{i} : SV_Target{i};"); }
            let _ = writeln!(init, " }};\nO main(I i) {{\nuint at = i.id * {};", 4 + 3 * na);
            for a in 0..na { let n = 4 + 3 * a; let _ = writeln!(init, "a{a} = tri[at + {}] * i.ij.y + (tri[at + {}] * i.ij.x + tri[at + {n}]);", n + 2, n + 1); }
        }
        let mut r = 0;
        for bit in 0..16 {
            if d.addr >> bit & 1 == 0 { continue; }
            let e = match bit { 8 => "asuint(i.pos.x)", 9 => "asuint(i.pos.y)", 10 => "asuint(i.pos.z)", 11 => "asuint(1.0 / i.pos.w)", 12 if hw.is_some() => "(i.front ? 1u : 0u)", 12 => "asuint(tri[at + 3].x)", 15 => "(uint)i.pos.x | (uint)i.pos.y << 16", _ => "" };
            if !e.is_empty() && d.ena >> bit & 1 == 1 && r <= shader.highest { let _ = writeln!(init, "v{r} = {e};"); }
            r += match bit { 0..=2 | 4..=6 => 2, 3 => 3, _ => 1 };
        }
        let mut tail = format!("body();\nif (!({})) discard;\nO o; float4 c;\n", (0..8).filter(|m| any >> m & 1 == 1).map(|m| format!("w{m}")).collect::<Vec<_>>().join(" || "));
        for (i, Out { m, form, order: q, written, .. }) in outs.iter().enumerate() {
            let e = if !written { "0".into() } else { match form { 4 => format!("f16tof32(x{m})"), 5 => format!("x{m} / 65535.0"), 6 => format!("max((float4)((int4)(x{m} << 16) >> 16) / 32767.0, -1.0)"), _ => format!("asfloat(x{m})") } };
            let _ = writeln!(tail, "c = {e}; o.c{i} = float4(c[{}], c[{}], c[{}], c[{}]);", q[0], q[1], q[2], q[3]);
        }
        tail += "return o;\n}\n";
        let name = (id, format!("{}{init}{tail}", head.text));
        if !self.pipes.contains_key(&name) {
            let text = hlsl::source(&shader, &head.text, &init, &tail);
            let began = std::time::Instant::now();
            let _ = std::fs::write(format!("runtime/gpu/ps_{ps:x}_{}.hlsl", self.pipes.len()), &text);
            let made = compile(&text, b"ps_5_0\0").and_then(|code| {
                let mut o = null_mut();
                let r = com!(self.dev, 15, com!(@ *const u8, code, 3) => *const u8, com!(@ usize, code, 4) => usize, null_mut() => P, &mut o => *mut P);
                drop_com(code);
                if r < 0 { Err(format!("refused ({r:#x})")) } else { Ok(o) }
            });
            crate::log!("gpu: pixel shader {ps:#x} compiled for the card in {} ms: {}", began.elapsed().as_millis(), made.as_ref().map_or_else(|e| e.clone(), |_| "ready".into()));
            self.pipes.insert(name.clone(), made.ok());
        }
        let pixel = self.pipes[&name].ok_or("it did not compile")?;
        self.quick.insert(quick, pixel);
        pixel
        };
        drop(text_clock);

        let (w, h) = extent(d);
        if let Some(hw) = hw {
            let geo = { let _c = clock(5); self.geometry(d, hw, &attrs)? };
            let _c = clock(8);
            let constants = self.constants(0, &words)?;
            let targets = d.targets.iter().zip(&outs).map(|(t, o)| self.target(t, o.storage, o.view)).collect::<Result<Vec<_>, _>>()?;
            let blend = self.blend(key);
            let (dsv, dstate) = match &d.depth {
                Some(z) => { let size = d.targets.first().map(|t| { let r = &self.targets[&t.base]; (r.pitch as u32, r.h as u32) }); (self.depth_view(z, size)?, self.depth_state(z)) }
                None => (null_mut(), (null_mut(), 0)),
            };
            let raster = self.raster_state(hw.cull, hw.ccw, hw.depth_clip);
            let c = self.ctx;
            self.spared(views.iter().chain(&geo.views).chain(&targets));
            let mut b = self.bound.take().unwrap_or_default();
            let set = !std::mem::replace(&mut b.on, true);
            if set || b.targets != targets || b.dsv != dsv {
                com!(@ (), c, 33, targets.len() as u32 => u32, targets.as_ptr() => *const P, dsv => P);
                (b.targets, b.dsv) = (targets, dsv);
                for s in &mut b.stages { s.views = None; }
            }
            if set || b.depth != dstate { com!(@ (), c, 36, dstate.0 => P, dstate.1 => u32); b.depth = dstate; }
            let factor = factor.map(f32::to_bits);
            if set || b.blend != (blend, factor) { com!(@ (), c, 35, blend => P, factor.as_ptr() as *const f32 => *const f32, !0 => u32); b.blend = (blend, factor); }
            if set || b.raster != raster { com!(@ (), c, 43, raster => P); b.raster = raster; }
            if set || b.size != (w, h) { com!(@ (), c, 44, 1 => u32, [0.0, 0.0, w, h, 0.0, 1.0f32].as_ptr() => *const f32); b.size = (w, h); }
            if set || b.clip != d.clip { com!(@ (), c, 45, 1 => u32, d.clip.as_ptr() => *const i32); b.clip = d.clip; }
            let s = &mut b.stages[0];
            if set || s.program != pixel { com!(@ (), c, 9, pixel => P, null_mut() => P, 0 => u32); s.program = pixel; }
            if set || s.constants != constants { com!(@ (), c, 16, 0 => u32, 1 => u32, &constants => *const P); s.constants = constants; }
            if s.views.as_ref() != Some(&views) { com!(@ (), c, 8, 0 => u32, views.len() as u32 => u32, views.as_ptr() => *const P); s.views = Some(views); }
            if s.samp != samp { if !samp.is_empty() { com!(@ (), c, 10, 0 => u32, samp.len() as u32 => u32, samp.as_ptr() => *const P); } s.samp = samp; }
            self.issue(hw, geo, &mut b, set);
            self.bound = Some(b);
            return Ok(());
        }
        self.unbind();
        let vs = self.vertex_program(na)?;
        let (vbuf, vview) = self.vertex_buffer(d.tris.len() * (4 + 3 * na) * 4)?;
        self.fill(vbuf, |p| {
            let mut p = p as *mut [f32; 4];
            let mut put = |v: [f32; 4]| { p.write_unaligned(v); p = p.add(1); };
            for (t, c) in d.tris.iter().zip(&d.corners) {
                for j in 0..3 {
                    let q = 1.0 / t.iw[j];
                    put([(t.x[j] as f32 / 256.0 / w * 2.0 - 1.0) * q, (1.0 - t.y[j] as f32 / 256.0 / h * 2.0) * q, t.z[j] * q, q]);
                }
                put([f32::from_bits(t.front as u32), 0.0, 0.0, 0.0]);
                for (first, (off, default, flat)) in &attrs {
                    if *off < 0 || (*off as usize + 1) * 4 > d.stride {
                        let (c, a) = ((default >> 1 & 1) as f32, (default & 1) as f32);
                        put([c, c, c, a]); put([0.0; 4]); put([0.0; 4]);
                        continue;
                    }
                    let at = |j: usize| -> [f32; 4] { let v = c[j] as usize * d.stride + *off as usize * 4; std::array::from_fn(|k| d.params[v + k]) };
                    let p0 = at(0);
                    put(p0);
                    for j in 1..3 { put(if *flat || *first { [0.0; 4] } else { let v = at(j); std::array::from_fn(|k| v[k] - p0[k]) }); }
                }
            }
        });
        let constants = self.constants(0, &words)?;
        let targets = d.targets.iter().zip(&outs).map(|(t, o)| self.target(t, o.storage, o.view)).collect::<Result<Vec<_>, _>>()?;
        let blend = self.blend(key);
        let (dsv, dstate) = match &d.depth {
            Some(z) => { let size = d.targets.first().map(|t| { let r = &self.targets[&t.base]; (r.pitch as u32, r.h as u32) }); (self.depth_view(z, size)?, self.depth_state(z)) }
            None => (null_mut(), (null_mut(), 0)),
        };

        let c = self.ctx;
        com!(@ (), c, 33, targets.len() as u32 => u32, targets.as_ptr() => *const P, dsv => P);
        com!(@ (), c, 36, dstate.0 => P, dstate.1 => u32);
        com!(@ (), c, 35, blend => P, factor.as_ptr() => *const f32, !0 => u32);
        com!(@ (), c, 43, self.raster => P);
        com!(@ (), c, 44, 1 => u32, [0.0, 0.0, w, h, 0.0, 1.0f32].as_ptr() => *const f32);
        com!(@ (), c, 45, 1 => u32, d.clip.as_ptr() => *const i32);
        com!(@ (), c, 24, 4 => u32);
        com!(@ (), c, 11, vs => P, null_mut() => P, 0 => u32);
        com!(@ (), c, 23, null_mut() => P, null_mut() => P, 0 => u32);
        com!(@ (), c, 25, 0 => u32, 1 => u32, &vview => *const P);
        com!(@ (), c, 9, pixel => P, null_mut() => P, 0 => u32);
        com!(@ (), c, 16, 0 => u32, 1 => u32, &constants => *const P);
        self.spared(views.iter().chain(&targets));
        views.push(vview);
        com!(@ (), c, 8, 0 => u32, views.len() as u32 => u32, views.as_ptr() => *const P);
        if !samp.is_empty() { com!(@ (), c, 10, 0 => u32, samp.len() as u32 => u32, samp.as_ptr() => *const P); }
        com!(@ (), c, 13, d.tris.len() as u32 * 3 => u32, 0 => u32);
        Ok(())
    }
    unsafe fn compute(&mut self, w: &Work, any: bool) -> Result<bool, String> {
        self.unbind();
        for o in std::mem::take(&mut self.dead) { drop_com(o); }
        let id = (Arc::as_ptr(w.program) as usize, w.user.len());
        if !self.cshaders.contains_key(&id) {
            let mut r = w.user.len();
            let ids = w.ids.map(|t| t.then(|| { r += 1; r - 1 }));
            let s = hlsl::translate_compute(w.program, w.user.len(), ids, w.tgsize.then_some(r)).and_then(|s| if s.stores.is_empty() { Err("it writes no picture".into()) } else { Ok(s) });
            let s = s.map_err(|e| gcn::note(format!("compute shader {:#x} stays on the CPU: {e}", w.cs))).ok();
            self.cshaders.insert(id, (w.program.clone(), s.map(Arc::new)));
        }
        let Some(shader) = self.cshaders[&id].1.clone() else { return Ok(false) };
        if w.size[2] > 64 || w.groups.iter().any(|g| *g > 65535) { return Err("too many threads".into()); }
        let k = WAVE.with(|v| shader.constants(&mut v.borrow_mut(), w.user))?;
        let at = |s: u16| if s == u16::MAX { 0 } else { k[s as usize] };
        let stores: Vec<Image> = shader.stores.iter().map(|s| Image::new(&s.map(at))).collect();
        let reads: Vec<Image> = shader.images.iter().map(|s| Image::new(&s.map(at))).collect();
        let held = |i: &Image| {
            if i.base == 0 { return false; }
            let (at, _, h, pitch) = i.level(i.first, i.layer * layers_of(i));
            let end = at + texture::footprint(i, h, pitch);
            self.targets.iter().any(|(b, r)| (r.drawn || any) && *b < end && *b + r.len > at)
        };
        let deep = |i: &Image| self.depths.contains_key(&i.level(i.first, i.layer * layers_of(i)).0);
        if !stores.iter().chain(&reads).any(held) && !stores.iter().any(deep) { return Ok(false); }
        let mut depth: Vec<Option<(u64, [P; 3])>> = vec![];
        let mut wrote: Vec<(Target, u32, u32)> = vec![];
        let (mut head, mut sizes) = (String::from("static uint g0, g1, g2;\n"), vec![]);
        for (i, img) in stores.iter().enumerate() {
            if !matches!(img.kind, 9 | 13) || img.base == 0 { return Err(format!("it writes a picture of kind {}", img.kind)); }
            if img.kind == 13 && img.depth > img.layer + 1 { return Err("it writes several layers".into()); }
            let (storage, view, swap) = texture_format(img.dfmt, img.nfmt).filter(|f| !f.2 && img.dfmt < 35 && img.nfmt != 9).ok_or_else(|| format!("it writes format {} {}", img.dfmt, img.nfmt))?;
            debug_assert!(!swap);
            let (at, iw, ih, pitch) = img.level(img.first, img.layer);
            let surface = self.depths.get(&at).map(|d| (d.w, d.h));
            depth.push(match surface {
                Some((w, h)) if (img.dfmt, img.nfmt) == (4, 7) && w >= iw && w as u64 <= pitch.max(iw as u64) && h >= ih && h <= ih + 128 => Some((at, self.scratch(iw, ih)?)),
                Some((w, h)) => return Err(format!("it writes a depth surface of {w}x{h} as {iw}x{ih}, pitch {pitch}, of format {} {}", img.dfmt, img.nfmt)),
                None => None,
            });
            if wrote.iter().any(|t| t.0.base == at) { return Err("it writes one picture in two ways".into()); }
            let (bytes, tiling, len) = (texture::size(img.dfmt), img.tiling_at(img.first), texture::footprint(img, ih, pitch));
            if !mem::readable(at, len) { return Err("the picture it writes is not in memory".into()); }
            let (h, tiling) = match self.targets.get(&at) {
                Some(r) if r.pitch == pitch && r.bytes == bytes && r.storage == storage && r.h >= ih as u64 && texture::linear(r.tiling) == texture::linear(tiling) => (r.h, r.tiling),
                _ => ((len / (pitch * bytes)).max(ih as u64), tiling),
            };
            let part = |k: u32| if img.sel == 0xfac { format!("l[{k}]") } else { (0..4).find(|r| img.sel >> (r * 3) & 7 == 4 + k).map_or("0u".into(), |r| format!("l[{r}]")) };
            let (kind, f) = match img.nfmt { 4 => ("uint4", ""), 5 => ("int4", "(int4)"), _ => ("float4", "asfloat") };
            let _ = writeln!(head, "RWTexture2D<{kind}> U{i} : register(u{i});\n#define P{i}(l) {f}(uint4({}, {}, {}, {}))", part(0), part(1), part(2), part(3));
            sizes.extend([iw, ih, 0, 0]);
            wrote.push((Target { slot: 0, base: at, pitch, w: iw as i32, h: h as i32, dfmt: img.dfmt, nfmt: img.nfmt, order: [0, 1, 2, 3], tiling, mask: 15, blend: 0, bytes }, storage, view));
        }
        let (more, views, samp, mut words) = self.resources(&shader, &k, format_args!("cs {:#x}", w.cs))?;
        head += &more.text;
        if shader.buffers.is_empty() { words.extend([0; 4]); }
        words.extend(&sizes);
        if words.len() * 4 > 65536 { return Err("too many constants".into()); }
        let mut tail = String::from("body();\n}\n");
        let mut init = format!("[numthreads({}, {}, {})] void main(uint3 g : SV_GroupID, uint3 t : SV_GroupThreadID) {{\ng0 = g.x; g1 = g.y; g2 = g.z;\n", w.size[0], w.size[1], w.size[2]);
        for (r, c) in ["x", "y", "z"].iter().enumerate() { if r <= shader.highest { let _ = writeln!(init, "v{r} = t.{c};"); } }
        let name = (id.0, format!("{head}{init}"));
        if !self.cpipes.contains_key(&name) {
            let text = hlsl::source(&shader, &head, &init, &std::mem::take(&mut tail));
            let began = std::time::Instant::now();
            let _ = std::fs::write(format!("runtime/gpu/cs_{:x}_{}.hlsl", w.cs, self.cpipes.len()), &text);
            let made = compile(&text, b"cs_5_0\0").and_then(|code| {
                let mut o = null_mut();
                let r = com!(self.dev, 18, com!(@ *const u8, code, 3) => *const u8, com!(@ usize, code, 4) => usize, null_mut() => P, &mut o => *mut P);
                drop_com(code);
                if r < 0 { Err(format!("refused ({r:#x})")) } else { Ok(o) }
            });
            crate::log!("gpu: compute shader {:#x} compiled for the card in {} ms: {}", w.cs, began.elapsed().as_millis(), made.as_ref().map_or_else(|e| e.clone(), |_| "ready".into()));
            self.cpipes.insert(name.clone(), made.ok());
        }
        let program = self.cpipes[&name].ok_or("it did not compile")?;
        let constants = self.constants(0, &words)?;
        let mut out = vec![];
        for ((t, storage, view), deep) in wrote.iter().zip(&depth) {
            if let Some((_, s)) = deep { com!(@ (), self.ctx, 51, s[1] => P, [MARK; 4].as_ptr() => *const u32); out.push(s[1]); continue; }
            self.target(t, *storage, *view)?;
            out.push(self.writable(t.base, *view)?);
        }
        let (c, none) = (self.ctx, [null_mut::<c_void>(); 8]);
        if out.len() > none.len() { return Err("it writes too many pictures".into()); }
        com!(@ (), c, 33, 0 => u32, null() => *const P, null_mut() => P);
        com!(@ (), c, 69, program => P, null_mut() => P, 0 => u32);
        com!(@ (), c, 71, 0 => u32, 1 => u32, &constants => *const P);
        if !views.is_empty() { com!(@ (), c, 67, 0 => u32, views.len() as u32 => u32, views.as_ptr() => *const P); }
        if !samp.is_empty() { com!(@ (), c, 70, 0 => u32, samp.len() as u32 => u32, samp.as_ptr() => *const P); }
        com!(@ (), c, 68, 0 => u32, out.len() as u32 => u32, out.as_ptr() => *const P, null() => *const u32);
        self.spared(views.iter().chain(&out));
        com!(@ (), c, 41, w.groups[0] as u32 => u32, w.groups[1] as u32 => u32, w.groups[2] as u32 => u32);
        com!(@ (), c, 68, 0 => u32, out.len() as u32 => u32, none.as_ptr() => *const P, null() => *const u32);
        self.deep.clear();
        for (((at, s), t), s_h) in depth.iter().zip(&wrote).zip(sizes.chunks(4)).filter_map(|((d, t), z)| d.map(|d| ((d, &t.0), z[1] as u64))) {
            if any { if let Some(b) = self.read_texture(s[0], t.w as u64, s_h, 4, 39) { self.deep.push((at, t.w as u64, t.pitch, t.tiling, b)); } }
            self.put_depth(at, &s)?;
        }
        self.wrote = wrote.into_iter().zip(&depth).filter(|(_, d)| d.is_none()).map(|(t, _)| t.0).collect();
        Ok(true)
    }
    unsafe fn scratch(&mut self, w: u32, h: u32) -> Result<[P; 3], String> {
        if let Some(s) = self.scratch.get(&(w, h)) { return Ok(*s); }
        let tex = self.surface(w, h, 1, 39, 0, 0x88, 0);
        if tex.is_null() { return Err(format!("no picture of {w}x{h} for depth")); }
        let (mut write, mut read) = (null_mut(), null_mut());
        com!(self.dev, 8, tex => P, &ViewDesc { format: 41, kind: 4, a: 0, b: 0, c: 0, d: 0 } => *const ViewDesc, &mut write => *mut P);
        com!(self.dev, 7, tex => P, &ViewDesc { format: 42, kind: 4, a: 0, b: 1, c: 0, d: 0 } => *const ViewDesc, &mut read => *mut P);
        if write.is_null() || read.is_null() { return Err("no view of the picture for depth".into()); }
        self.scratch.insert((w, h), [tex, write, read]);
        Ok([tex, write, read])
    }
    unsafe fn put_depth(&mut self, at: u64, s: &[P; 3]) -> Result<(), String> {
        self.unbind();
        if self.to_depth.is_null() {
            let text = format!("Texture2D<uint> t : register(t0); float main(float4 p : SV_Position) : SV_Depth {{ uint2 n; t.GetDimensions(n.x, n.y); uint v = t.Load(int3(p.xy, 0)); if (v == {MARK}u || any((uint2)p.xy >= n)) discard; return asfloat(v); }}");
            let code = compile(&text, b"ps_5_0\0")?;
            com!(self.dev, 15, com!(@ *const u8, code, 3) => *const u8, com!(@ usize, code, 4) => usize, null_mut() => P, &mut self.to_depth => *mut P);
            drop_com(code);
            if self.to_depth.is_null() { return Err("no program to write depth".into()); }
        }
        let (v, always) = (self.whole_screen().ok_or("no program for a whole picture")?, self.depth_test(7, true, None));
        if let Some(r) = self.targets.get_mut(&at).filter(|r| r.storage == 39) { r.drawn = false; r.seen = 0; }
        let d = self.depths.get_mut(&at).ok_or("the depth surface is gone")?;
        d.version += 1;
        let (view, w, h, c) = (d.view, d.w, d.h, self.ctx);
        com!(@ (), c, 33, 0 => u32, null() => *const P, view => P);
        com!(@ (), c, 36, always.0 => P, always.1 => u32);
        com!(@ (), c, 43, self.raster => P);
        com!(@ (), c, 44, 1 => u32, [0.0, 0.0, w as f32, h as f32, 0.0, 1.0f32].as_ptr() => *const f32);
        com!(@ (), c, 45, 1 => u32, [0, 0, w as i32, h as i32].as_ptr() => *const i32);
        com!(@ (), c, 24, 4 => u32);
        com!(@ (), c, 11, v => P, null_mut() => P, 0 => u32);
        com!(@ (), c, 23, null_mut() => P, null_mut() => P, 0 => u32);
        com!(@ (), c, 9, self.to_depth => P, null_mut() => P, 0 => u32);
        com!(@ (), c, 8, 0 => u32, 1 => u32, &s[2] => *const P);
        com!(@ (), c, 13, 3 => u32, 0 => u32);
        com!(@ (), c, 8, 0 => u32, 1 => u32, &null_mut() => *const P);
        Ok(())
    }
    unsafe fn whole_screen(&mut self) -> Option<P> {
        if self.blit.is_none() { self.blit = self.finish_vs(BLIT).ok(); }
        self.blit
    }
    unsafe fn writable(&mut self, at: u64, view: u32) -> Result<P, String> {
        let r = self.targets.get_mut(&at).ok_or("the picture is gone")?;
        if let Some(v) = r.writes.iter().find(|v| v.0 == view) { return Ok(v.1); }
        let mut v = null_mut();
        com!(self.dev, 8, r.tex => P, &ViewDesc { format: view, kind: 4, a: 0, b: 0, c: 0, d: 0 } => *const ViewDesc, &mut v => *mut P);
        if v.is_null() { return Err(format!("the card cannot write format {view} this way")); }
        r.writes.push((view, v));
        Ok(v)
    }
    unsafe fn resources(&mut self, shader: &Shader, k: &[u32], what: std::fmt::Arguments) -> Result<(Head, Vec<P>, Vec<P>, Vec<u32>), String> {
        let at = |s: u16| if s == u16::MAX { 0 } else { k[s as usize] };
        let mut images: Vec<Image> = shader.images.iter().map(|s| Image::new(&s.map(at))).collect();
        let samplers: Vec<[u32; 4]> = shader.samplers.iter().map(|s| s.map(at)).collect();
        if crate::gpu::tracing() { for (i, m) in images.iter().enumerate() { crate::log!("frame trace:   {what} texture {i}: {:#x} {}x{} pitch {} layout {} format {}/{} kind {} levels {}..{} layer {}", m.base, m.w, m.h, m.pitch, m.tiling, m.dfmt, m.nfmt, m.kind, m.first, m.last, m.layer); } }
        let (mut key, mut kinds) = (Vec::with_capacity(64), Vec::with_capacity(images.len()));
        let mut views = vec![];
        for (i, img) in images.iter_mut().enumerate() {
            let line = img.kind == 8 && (shader.flat | shader.leveled) >> i & 1 == 0;
            if line { img.h = 1; img.depth = 1; }
            let cube = img.kind == 11 && shader.flat >> i & 1 == 0 && img.base != 0;
            let vol = img.kind == 10 && shader.flat >> i & 1 == 0 && img.base != 0;
            if vol { img.last = img.first; }
            let plane = self.depth_plane(img);
            let scale = plane.map(|(at, _)| { let d = &self.depths[&at]; (img.w as f32 / d.w as f32, img.h as f32 / d.h as f32) });
            let what = Kind { line, cube, vol, depth: if vol { img.depth.max(1) } else { 0 }, scale, stencil: plane.is_some_and(|p| p.1), whole: if plane.is_none() && matches!(img.nfmt, 4 | 5) { img.nfmt } else { 0 },
                sel: img.sel, swap: format(img.dfmt, img.nfmt).is_some_and(|f| f.2) };
            what.key(&mut key);
            kinds.push(what);
            if let Some((at, stencil)) = plane { views.push(self.depth_copy(at, stencil)?); } else if img.base == 0 || img.dfmt == 0 { views.push(null_mut()); } else {
                if !line && !cube && !vol && !matches!(img.kind, 9 | 13) { return Err(format!("texture kind {}", img.kind)); }
                if img.kind == 13 && shader.mips >> i & 1 == 1 { return Err("a level of a texture array".into()); }
                if img.kind == 13 { gcn::note(format!("texture arrays use their first layer ({}x{}x{})", img.w, img.h, img.depth)); }
                views.push(self.image(img)?);
            }
        }
        for s in &samplers { key.push(s[0] >> 15 & 1); }
        key.push(images.len() as u32);
        let head = match self.heads.get(&key) {
            Some(h) => h.clone(),
            None => { let h = Head { id: self.heads.len() as u32, text: definitions(&kinds, &samplers).into() }; self.heads.insert(key, h.clone()); h }
        };
        let mut offsets: Vec<u32> = vec![];
        let mut words = k.to_vec();
        words.resize(k.len().next_multiple_of(4).max(4), 0);
        for b in &shader.buffers {
            let v = b.map(at);
            let (stride, records) = ((v[1] >> 16 & 0x3fff) as u64, v[2] as u64);
            let total = if stride == 0 { records } else { records * stride };
            let (view, off, _) = self.buffer(v[0] as u64 | (v[1] as u64 & 0xfff) << 32, total)?;
            views.push(view);
            offsets.push(off);
            words.extend([stride as u32, records as u32, total as u32, v[3]]);
        }
        if shader.buffers.is_empty() { words.extend([0; 4]); }
        for s in &samplers { let s = Sampler::new(s); words.extend([s.lo.to_bits(), s.hi.to_bits(), s.bias.to_bits(), 0]); }
        if samplers.is_empty() { words.extend([0; 4]); }
        for i in &images { words.extend([(i.w >> i.first).max(1) as f32, (i.h >> i.first).max(1) as f32, (i.last.max(i.first) - i.first + 1) as f32, 0.0].map(f32::to_bits)); }
        if images.is_empty() { words.extend([0; 4]); }
        for o in &offsets { words.extend([*o, 0, 0, 0]); }
        if words.len() * 4 > 65536 { return Err("too many constants".into()); }
        let samp: Vec<P> = samplers.iter().map(|s| self.sampler(s)).collect();
        Ok((head, views, samp, words))
    }
    unsafe fn geometry(&mut self, d: &Draw, hw: &Hw, attrs: &[(bool, (i32, u32, bool))]) -> Result<Geo, String> {
        let id = (Arc::as_ptr(&hw.vs) as usize, hw.fetch.as_ref().map_or(0, |f| Arc::as_ptr(f) as usize));
        if !self.vshaders.contains_key(&id) {
            let s = hlsl::translate_stage(&hw.vs, hw.fetch.as_ref(), hw.user.len(), true)
                .map_err(|e| gcn::note(format!("vertex shader {:#x} cannot be translated: {e}", hw.vs.base))).ok();
            self.vshaders.insert(id, (hw.vs.clone(), hw.fetch.clone(), s.map(Arc::new)));
        }
        let shader = self.vshaders[&id].2.clone().ok_or("no translation")?;
        if shader.exports >> 12 & 1 == 0 { return Err("no position".into()); }
        let k = WAVE.with(|w| shader.constants(&mut w.borrow_mut(), &hw.user))?;
        let (head, views, samp, words) = self.resources(&shader, &k, format_args!("vs {:#x}", hw.vs.base))?;
        let mut quick: Vec<u32> = Vec::with_capacity(64);
        quick.extend([id.0 as u32, (id.0 >> 32) as u32, id.1 as u32, (id.1 >> 32) as u32, head.id, d.stride as u32]);
        inputs(&mut quick, attrs);
        let (vs, gs) = if let Some(p) = self.quick_vs.get(&quick) { *p } else {
        let (fields, assign) = carried(attrs, d.stride);
        let mut params: Vec<usize> = attrs.iter().filter(|(_, (off, _, _))| *off >= 0 && (*off as usize + 1) * 4 <= d.stride).map(|(_, (off, _, _))| *off as usize).collect();
        params.sort(); params.dedup();
        let vstruct = format!("struct V {{ float4 pos : SV_Position; {}}};", params.iter().map(|p| format!("float4 o{p} : O{p}; ")).collect::<String>());
        let mut init = format!("cbuffer Q : register(b1) {{ float4 pa; float4 pb; uint4 pv; }};\n{vstruct}\nV main(uint id : SV_VertexID, uint inst : SV_InstanceID) {{\nv0 = id + pv.x;\n");
        for r in 1..=shader.highest.min(3) { let _ = writeln!(init, "v{r} = inst;"); }
        let mut tail = String::from("body();\nV o; float4 p = asfloat(x12);\no.pos = float4(p.x * pa.x + p.w * pa.y, p.y * pa.z + p.w * pa.w, p.z * pb.x + p.w * pb.y, p.w);\n");
        for p in &params { let _ = if shader.exports >> (32 + p) & 1 == 1 { writeln!(tail, "o.o{p} = asfloat(x{});", 32 + p) } else { writeln!(tail, "o.o{p} = 0;") }; }
        tail += "return o;\n}\n";
        let name = (id.0, id.1, format!("{}{init}{tail}", head.text));
        if !self.vpipes.contains_key(&name) {
            let text = hlsl::source(&shader, &head.text, &init, &tail);
            let began = std::time::Instant::now();
            let _ = std::fs::write(format!("runtime/gpu/vs_{:x}_{}.hlsl", hw.vs.base, self.vpipes.len()), &text);
            let made = self.finish_vs(&text);
            crate::log!("gpu: vertex shader {:#x} compiled for the card in {} ms: {}", hw.vs.base, began.elapsed().as_millis(), made.as_ref().map_or_else(|e| e.clone(), |_| "ready".into()));
            self.vpipes.insert(name.clone(), made.ok());
        }
        let vs = self.vpipes[&name].ok_or("the vertex program did not compile")?;
        let gtext = format!("{vstruct}\nstruct G {{ {fields}}};\n[maxvertexcount(3)]\nvoid main(triangle V v[3], inout TriangleStream<G> s) {{\nG g;\n[unroll] for (uint c = 0; c < 3; c++) {{\ng.pos = v[c].pos; g.ij = float2(c == 1, c == 2);\n{assign}s.Append(g);\n}}\n}}\n");
        if !self.gpipes.contains_key(&gtext) {
            let made = compile(&gtext, b"gs_5_0\0").and_then(|code| {
                let mut o = null_mut();
                let r = com!(self.dev, 13, com!(@ *const u8, code, 3) => *const u8, com!(@ usize, code, 4) => usize, null_mut() => P, &mut o => *mut P);
                drop_com(code);
                if r < 0 { Err(format!("refused ({r:#x})")) } else { Ok(o) }
            });
            if let Err(e) = &made { crate::log!("gpu: geometry program did not compile: {e}"); }
            self.gpipes.insert(gtext.clone(), made.ok());
        }
        let gs = self.gpipes[&gtext].ok_or("the geometry program did not compile")?;
        self.quick_vs.insert(quick, (vs, gs));
        (vs, gs)
        };
        let index = match hw.indices {
            _ if hw.index.is_some() => {
                let (at, wide) = hw.index.unwrap();
                let size = if wide { 4 } else { 2 };
                if at % size != 0 { return Err("index place".into()); }
                let (_, off, res) = self.buffer(at & !3, hw.count as u64 * size + at % 4)?;
                (res, if wide { 42 } else { 57 }, off + (at % 4) as u32)
            }
            Some(ix) => {
                if ix.is_empty() || ix.len() > 1 << 24 { return Err("index count".into()); }
                let b = self.index_buffer(ix.len())?;
                self.fill(b, |p| std::ptr::copy_nonoverlapping(ix.as_ptr(), p as *mut u32, ix.len()));
                (b, 42, 0)
            }
            None if hw.quads => (self.quad_buffer(hw.count)?, 42, 0),
            None => (null_mut(), 0, 0),
        };
        let (w, h) = extent(d);
        let [sx, ox, sy, oy, sz, oz] = hw.place;
        let place: [u32; 12] = [(2.0 * sx / w).to_bits(), (2.0 * ox / w - 1.0).to_bits(), (-2.0 * sy / h).to_bits(), (1.0 - 2.0 * oy / h).to_bits(), sz.to_bits(), oz.to_bits(), 0, 0, hw.offset, 0, 0, 0];
        let constants = [self.constants(1, &words)?, self.constants(2, &place)?];
        Ok(Geo { vs, gs, views, samp, index, constants })
    }
    fn spared<'a>(&self, mut used: impl Iterator<Item = &'a P>) {
        if !self.dead.is_empty() && used.any(|v| !v.is_null() && self.dead.contains(v)) { gcn::note("a draw uses a surface replaced while it was prepared; it was kept until the draw ended".into()); }
    }
    unsafe fn issue(&mut self, hw: &Hw, g: Geo, b: &mut Bound, set: bool) {
        let c = self.ctx;
        let s = &mut b.stages[1];
        if set || s.program != g.vs { com!(@ (), c, 11, g.vs => P, null_mut() => P, 0 => u32); s.program = g.vs; }
        if set || [s.constants, b.place] != g.constants { com!(@ (), c, 7, 0 => u32, 2 => u32, g.constants.as_ptr() => *const P); [s.constants, b.place] = g.constants; }
        if s.views.as_ref() != Some(&g.views) { if !g.views.is_empty() { com!(@ (), c, 25, 0 => u32, g.views.len() as u32 => u32, g.views.as_ptr() => *const P); } s.views = Some(g.views); }
        if s.samp != g.samp { if !g.samp.is_empty() { com!(@ (), c, 26, 0 => u32, g.samp.len() as u32 => u32, g.samp.as_ptr() => *const P); } s.samp = g.samp; }
        if set || b.gs != g.gs { com!(@ (), c, 23, g.gs => P, null_mut() => P, 0 => u32); b.gs = g.gs; }
        if set || b.strip != (hw.prim == 6) { com!(@ (), c, 24, if hw.prim == 6 { 5 } else { 4 } => u32); b.strip = hw.prim == 6; }
        let n = hw.indices.map_or(hw.count, |ix| ix.len() as u32);
        if g.index.0.is_null() {
            com!(@ (), c, 21, n => u32, hw.instances.max(1) => u32, 0 => u32, 0 => u32);
        } else {
            if set || b.index != g.index { com!(@ (), c, 19, g.index.0 => P, g.index.1 => u32, g.index.2 => u32); b.index = g.index; }
            com!(@ (), c, 20, n => u32, hw.instances.max(1) => u32, 0 => u32, 0 => i32, 0 => u32);
        }
    }
    unsafe fn unbind(&mut self) {
        if self.bound.take().is_some() { com!(@ (), self.ctx, 23, null_mut() => P, null_mut() => P, 0 => u32); }
    }
    unsafe fn constants(&mut self, stage: u32, words: &[u32]) -> Result<P, String> {
        let size = ((words.len() * 4) as u32).next_power_of_two().clamp(256, 65536);
        if !self.words.contains_key(&(stage, size)) {
            let mut b = null_mut();
            com!(self.dev, 3, &BufDesc { size, usage: 2, bind: 4, cpu: 0x10000, misc: 0, stride: 0 } => *const BufDesc, null() => *const u8, &mut b => *mut P);
            if b.is_null() { return Err("no constant buffer".into()); }
            self.words.insert((stage, size), (b, vec![]));
        }
        let (b, held) = &self.words[&(stage, size)];
        let b = *b;
        if held != words {
            self.fill(b, |p| std::ptr::copy_nonoverlapping(words.as_ptr(), p as *mut u32, words.len()));
            let held = &mut self.words.get_mut(&(stage, size)).unwrap().1;
            held.clear();
            held.extend(words);
        }
        Ok(b)
    }
    unsafe fn quad_buffer(&mut self, n: u32) -> Result<P, String> {
        if self.quads.1 >= n { return Ok(self.quads.0); }
        let quads = (n / 6).next_power_of_two().max(1 << 14);
        let list: Vec<u32> = (0..quads).flat_map(|i| [0, 1, 2, 0, 2, 3].map(|k| i * 4 + k)).collect();
        let mut b = null_mut();
        com!(self.dev, 3, &BufDesc { size: (list.len() * 4) as u32, usage: 2, bind: 2, cpu: 0x10000, misc: 0, stride: 0 } => *const BufDesc, null() => *const u8, &mut b => *mut P);
        if b.is_null() { return Err("no index buffer".into()); }
        self.fill(b, |p| std::ptr::copy_nonoverlapping(list.as_ptr(), p as *mut u32, list.len()));
        if !self.quads.0.is_null() { self.dead.push(self.quads.0); }
        self.quads = (b, list.len() as u32);
        Ok(b)
    }
    unsafe fn index_buffer(&mut self, n: usize) -> Result<P, String> {
        let size = ((n * 4) as u32).next_power_of_two().max(1 << 12);
        if let Some(b) = self.indices.get(&size) { return Ok(*b); }
        let mut res = null_mut();
        com!(self.dev, 3, &BufDesc { size, usage: 2, bind: 2, cpu: 0x10000, misc: 0, stride: 0 } => *const BufDesc, null() => *const u8, &mut res => *mut P);
        if res.is_null() { return Err("no index buffer".into()); }
        self.indices.insert(size, res);
        Ok(res)
    }
    unsafe fn raster_state(&mut self, cull: u32, ccw: bool, depth_clip: bool) -> P {
        let key = (cull, ccw as i32, depth_clip as i32);
        if let Some(r) = self.rasters.get(&key) { return *r; }
        let mut r = null_mut();
        com!(self.dev, 22, &RasterDesc { fill: 3, cull, ccw: key.1, bias: 0, clamp: 0.0, slope: 0.0, depth_clip: key.2, scissor: 1, multi: 0, lines: 0 } => *const RasterDesc, &mut r => *mut P);
        if r.is_null() { r = self.raster; }
        self.rasters.insert(key, r);
        r
    }
    unsafe fn finish_vs(&self, t: &str) -> Result<P, String> {
        let code = compile(t, b"vs_5_0\0")?;
        let mut o = null_mut();
        com!(self.dev, 12, com!(@ *const u8, code, 3) => *const u8, com!(@ usize, code, 4) => usize, null_mut() => P, &mut o => *mut P);
        drop_com(code);
        if o.is_null() { Err("vertex program refused".into()) } else { Ok(o) }
    }
    unsafe fn vertex_program(&mut self, n: usize) -> Result<P, String> {
        if let Some(v) = self.vs.get(&n) { return Ok(*v); }
        let t = format!("Buffer<float4> b : register(t0);
struct V {{ float4 pos : SV_Position; float2 ij : IJ; }};
V main(uint i : SV_VertexID) {{ V o; uint c = i % 3; o.pos = b[i / 3 * {} + c]; o.ij = float2(c == 1, c == 2); return o; }}", 4 + 3 * n);
        let o = self.finish_vs(&t)?;
        self.vs.insert(n, o);
        Ok(o)
    }
    unsafe fn vertex_buffer(&mut self, floats: usize) -> Result<(P, P), String> {
        if floats > 1 << 25 { return Err("too many triangles".into()); }
        let size = ((floats * 4) as u32).next_power_of_two().max(1 << 12);
        if let Some(v) = self.vertices.get(&size) { return Ok(*v); }
        let (mut res, mut view) = (null_mut(), null_mut());
        com!(self.dev, 3, &BufDesc { size, usage: 2, bind: 8, cpu: 0x10000, misc: 0, stride: 0 } => *const BufDesc, null() => *const u8, &mut res => *mut P);
        if res.is_null() { return Err("no vertex buffer".into()); }
        com!(self.dev, 7, res => P, &ViewDesc { format: 2, kind: 1, a: 0, b: size / 16, c: 0, d: 0 } => *const ViewDesc, &mut view => *mut P);
        self.vertices.insert(size, (res, view));
        Ok((res, view))
    }
    fn shows(&self) -> bool { !self.swap.is_null() || !self.shared.is_null() && !self.back.is_null() }
    unsafe fn game_view(&mut self) -> P {
        let h = if crate::entry::ours() { crate::keyhost::overlay() } else { crate::shell::game_screen() };
        if h != self.game.0 {
            drop_com(std::mem::replace(&mut self.game.2, null_mut()));
            drop_com(std::mem::replace(&mut self.game.1, null_mut()));
            self.game.0 = h;
            if h != 0 {
                let iid: [u8; 16] = [0xf2, 0xaa, 0x15, 0x6f, 0x08, 0xd2, 0x89, 0x4e, 0x9a, 0xb4, 0x48, 0x95, 0x35, 0xd3, 0x4f, 0x9c];
                com!(self.dev, 28, h => u64, &iid => *const [u8; 16], &mut self.game.1 => *mut P);
                if !self.game.1.is_null() { com!(self.dev, 7, self.game.1 => P, null() => *const u8, &mut self.game.2 => *mut P); }
                crate::log!("gpu: the game's picture {}", if self.game.2.is_null() { "could not be opened" } else { "is shared with the menu" });
            }
        }
        self.game.2
    }
    unsafe fn blit_program(&mut self, sel: u32, alpha: bool) -> Option<P> {
        let key = sel | (alpha as u32) << 31;
        if !self.blits.contains_key(&key) {
            let part = |k: u32| match if sel == 0xfac { k + 4 } else { sel >> (k * 3) & 7 } { n @ 4..=7 => ["c.r", "c.g", "c.b", "c.a"][n as usize - 4], 1 => "1", _ => "0" };
            let a = if alpha { part(3) } else { "1" };
            let text = format!("Texture2D t : register(t0); SamplerState s : register(s0); float4 main(float4 p : SV_Position, float2 uv : C) : SV_Target {{ float4 c = t.Sample(s, uv); return float4({}, {}, {}, {a}); }}", part(0), part(1), part(2));
            let code = compile(&text, b"ps_5_0\0").ok()?;
            let mut p = null_mut();
            com!(self.dev, 15, com!(@ *const u8, code, 3) => *const u8, com!(@ usize, code, 4) => usize, null_mut() => P, &mut p => *mut P);
            drop_com(code);
            if p.is_null() { return None; }
            self.blits.insert(key, p);
        }
        Some(self.blits[&key])
    }
    unsafe fn show(&mut self, at: u64) {
        self.show_image(Image { base: at, dfmt: 10, nfmt: 0, w: 1920, h: 1080, pitch: 1920, depth: 1, tiling: 8, kind: 9, sel: 0xfac, ..Default::default() });
    }
    unsafe fn show_image(&mut self, mut img: Image) {
        self.unbind();
        if let Some(r) = self.targets.get(&img.base) { img.tiling = r.tiling; }
        let mut r = [0i32; 4];
        let into_shared = !self.shared.is_null();
        if into_shared { r = [0, 0, 1920, 1080]; } else { GetClientRect(crate::window::HANDLE.load(Relaxed) as _, r.as_mut_ptr()); }
        if r[2] <= 0 || r[3] <= 0 { return; }
        let c = self.ctx;
        if !into_shared && (self.back.is_null() || self.size != [r[2], r[3]]) {
            com!(@ (), c, 33, 0 => u32, null() => *const P, null_mut() => P);
            drop_com(std::mem::replace(&mut self.back, null_mut()));
            com!(self.swap, 13, 0 => u32, r[2] as u32 => u32, r[3] as u32 => u32, 0 => u32, 0 => u32);
            let iid: [u8; 16] = [0xf2, 0xaa, 0x15, 0x6f, 0x08, 0xd2, 0x89, 0x4e, 0x9a, 0xb4, 0x48, 0x95, 0x35, 0xd3, 0x4f, 0x9c];
            let mut t = null_mut();
            com!(self.swap, 9, 0 => u32, &iid => *const [u8; 16], &mut t => *mut P);
            if t.is_null() { return; }
            com!(self.dev, 9, t => P, null() => *const u8, &mut self.back => *mut P);
            drop_com(t);
            self.size = [r[2], r[3]];
        }
        if self.whole_screen().is_none() { return; }
        let game = if into_shared { null_mut() } else { self.game_view() };
        let above = !game.is_null() && crate::entry::ours();
        let Some(p) = self.blit_program(if above { 0xfac } else { img.sel }, !game.is_null() || crate::keyhost::serving().is_some()) else { return };
        let v = self.blit.unwrap();
        let view = match self.image(&img) {
            Ok(v) => v,
            Err(e) => {
                static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                if !SAID.swap(true, Relaxed) { crate::log!("gpu: cannot show the picture at {:#x}: {e}", img.base); }
                return;
            }
        };
        let s = self.sampler(&[2 | 2 << 3, 0, 1 << 20 | 1 << 22, 0]);
        let plain = self.blend([0, 15, 0, 0, 0, 0, 0, 0]);
        let over = self.blend([1 << 30 | 4 | 5 << 8, 15, 0, 0, 0, 0, 0, 0]);
        let opaque = if game.is_null() { None } else { self.blit_program(if above { img.sel } else { 0xfac }, false) };
        let (game, view) = if above { (view, game) } else { (game, view) };
        com!(@ (), c, 33, 1 => u32, &self.back => *const P, null_mut() => P);
        com!(@ (), c, 43, self.raster => P);
        com!(@ (), c, 44, 1 => u32, [0.0, 0.0, r[2] as f32, r[3] as f32, 0.0, 1.0f32].as_ptr() => *const f32);
        com!(@ (), c, 45, 1 => u32, r.as_ptr() => *const i32);
        com!(@ (), c, 24, 4 => u32);
        com!(@ (), c, 11, v => P, null_mut() => P, 0 => u32);
        com!(@ (), c, 10, 0 => u32, 1 => u32, &s => *const P);
        if let Some(op) = opaque {
            com!(@ (), c, 35, plain => P, [0f32; 4].as_ptr() => *const f32, !0 => u32);
            com!(@ (), c, 9, op => P, null_mut() => P, 0 => u32);
            com!(@ (), c, 8, 0 => u32, 1 => u32, &game => *const P);
            com!(@ (), c, 13, 3 => u32, 0 => u32);
        }
        com!(@ (), c, 35, if opaque.is_some() { over } else { plain } => P, [0f32; 4].as_ptr() => *const f32, !0 => u32);
        com!(@ (), c, 9, p => P, null_mut() => P, 0 => u32);
        com!(@ (), c, 8, 0 => u32, 1 => u32, &view => *const P);
        com!(@ (), c, 13, 3 => u32, 0 => u32);
        if into_shared { com!(@ (), c, 111); } else { com!(self.swap, 8, 0 => u32, 0 => u32); }
        let old = self.round.saturating_sub(2000);
        if self.textures.len() > 500 { self.textures.retain(|_, t| { let keep = t.used > old; if !keep { drop_com(t.view); drop_com(t.res); } keep }); }
        if self.buffers.len() > 500 { self.buffers.retain(|_, t| { let keep = t.used > old; if !keep { drop_com(t.view); drop_com(t.res); } keep }); }
    }
}

#[derive(Clone)]
struct Head { id: u32, text: Arc<str> }
struct Geo { vs: P, gs: P, views: Vec<P>, samp: Vec<P>, index: (P, u32, u32), constants: [P; 2] }
#[derive(Default)]
struct Bound { on: bool, targets: Vec<P>, dsv: P, depth: (P, u32), blend: (P, [u32; 4]), raster: P, size: (f32, f32), clip: [i32; 4], stages: [Stage; 2], place: P, gs: P, strip: bool, index: (P, u32, u32) }
#[derive(Default)]
struct Stage { program: P, constants: P, views: Option<Vec<P>>, samp: Vec<P> }
fn small_float(v: u32, m: u32) -> f32 {
    let (e, f) = (v >> m & 31, (v & ((1 << m) - 1)) as f32 / (1 << m) as f32);
    match e { 0 => f * 2f32.powi(-14), 31 if f == 0.0 => f32::INFINITY, 31 => f32::NAN, _ => (1.0 + f) * 2f32.powi(e as i32 - 15) }
}
struct Kind { line: bool, cube: bool, vol: bool, depth: u32, scale: Option<(f32, f32)>, stencil: bool, whole: u32, sel: u32, swap: bool }
impl Kind {
    fn key(&self, k: &mut Vec<u32>) {
        let bits = [self.line, self.cube, self.vol, self.scale.is_some(), self.stencil, self.swap].iter().enumerate().fold(self.whole << 8 | self.sel << 16, |v, (i, b)| v | (*b as u32) << i);
        let (x, y) = self.scale.unwrap_or_default();
        k.extend([bits, self.depth, x.to_bits(), y.to_bits()]);
    }
}
fn definitions(kinds: &[Kind], samplers: &[[u32; 4]]) -> String {
    let mut head = String::new();
    for (i, k) in kinds.iter().enumerate() {
        let slice = format!("float3((c), clamp(floor((z) * {}.0), 0.0, {}.0))", k.depth, k.depth.max(1) - 1);
        let shrink = k.scale.map(|(x, y)| format!("((c) * float2({x:?}, {y:?}))"));
        let _ = writeln!(head, "#define D{i}(c, z) {}\n#define L{i}(z, l) {}", if let Some(s) = &shrink { s.as_str() } else if k.line { "float2((c).x, 0.5)" } else if k.cube { "float3((c) - 1.0, z)" } else if k.vol { slice.as_str() } else { "(c)" }, if k.cube || k.vol { "(l)" } else { "(z)" });
        let _ = writeln!(head, "{}<{}> T{i} : register(t{i});", if k.cube || k.vol { "Texture2DArray" } else { "Texture2D" }, if k.stencil || k.whole == 4 { "uint4" } else if k.whole != 0 { "int4" } else { "float4" });
        let part = |n: usize| match if k.sel == 0xfac { n as u32 + 4 } else { k.sel >> (n * 3) & 7 } {
            1 if k.whole != 0 => "1u",
            1 => "0x3f800000u",
            4 if k.stencil => "(l).y",
            n @ 4..=7 => ["(l).x", "(l).y", "(l).z", "(l).w"][if k.swap && n != 5 && n != 7 { 10 - n } else { n } as usize - 4],
            _ => "0u",
        };
        let _ = writeln!(head, "#define W{i}(l) uint4({}, {}, {}, {})", part(0), part(1), part(2), part(3));
    }
    for (i, s) in samplers.iter().enumerate() {
        let _ = writeln!(head, "SamplerState S{i} : register(s{i});\n#define N{i}(c, s) {}", if s[0] >> 15 & 1 == 1 { "((c) / (s))" } else { "(c)" });
    }
    head
}
fn inputs(k: &mut Vec<u32>, attrs: &[(bool, (i32, u32, bool))]) { for (first, (off, default, flat)) in attrs { k.extend([*off as u32, default << 2 | (*flat as u32) << 1 | *first as u32]); } }
fn carried(attrs: &[(bool, (i32, u32, bool))], stride: usize) -> (String, String) {
    let (mut f, mut g) = (String::from("float4 pos : SV_Position; float2 ij : IJ; "), String::new());
    for (a, (first, (off, _, flat))) in attrs.iter().enumerate() {
        if *off < 0 || (*off as usize + 1) * 4 > stride { continue; }
        let _ = write!(f, "nointerpolation float4 p{a} : P{a}; ");
        let _ = writeln!(g, "g.p{a} = v[0].o{off};");
        if !*flat && !*first {
            let _ = write!(f, "nointerpolation float4 e{a} : E{a}; nointerpolation float4 f{a} : F{a}; ");
            let _ = writeln!(g, "g.e{a} = v[1].o{off} - v[0].o{off}; g.f{a} = v[2].o{off} - v[0].o{off};");
        }
    }
    (f, g)
}
