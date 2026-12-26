use crate::texture::{self, Image, Level, Sampler};
use crate::{log, mem};
#[path = "hlsl.rs"]
pub mod hlsl;
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, atomic::{AtomicU64, Ordering::Relaxed}};

pub type Lanes = [u32; 64];
#[derive(Clone, Copy, PartialEq, Debug)]
enum F { Sop2, Sopk, Sop1, Sopc, Sopp, Smrd, Vop2, Vop1, Vopc, Vop3, Interp, Mubuf, Mtbuf, Mimg, Exp, Other }
#[derive(Clone, Copy)]
pub(crate) struct Inst { f: F, op: u16, w: u32, x: u32, lit: u32, at: u32, next: u32 }
pub struct Program { pub base: u64, code: Vec<u32>, insts: Vec<Inst>, index: Vec<u32> }

impl Program {
    pub unsafe fn load(base: u64) -> Option<Program> { Program::decode(base, true) }
    unsafe fn decode(base: u64, guest: bool) -> Option<Program> {
        let mut p = Program { base, code: vec![], insts: vec![], index: vec![] };
        let (mut i, mut far) = (0u32, 0u32);
        loop {
            if i > 1 << 16 || guest && !mem::readable(base + i as u64 * 4, 12) { return None; }
            let rd = |n: u32| *((base + n as u64 * 4) as *const u32);
            let w = rd(i);
            let (f, op, mut len) = match w >> 23 {
                0x17d => (F::Sop1, w >> 8 & 255, 1), 0x17e => (F::Sopc, w >> 16 & 127, 1), 0x17f => (F::Sopp, w >> 16 & 127, 1),
                _ => match w >> 25 {
                    0x3f => (F::Vop1, w >> 9 & 255, 1), 0x3e => (F::Vopc, w >> 17 & 255, 1),
                    _ => match w >> 26 {
                        0x32 => (F::Interp, w >> 16 & 3, 1), 0x34 => (F::Vop3, w >> 17 & 511, 2), 0x38 => (F::Mubuf, w >> 18 & 127, 2),
                        0x3a => (F::Mtbuf, w >> 16 & 7, 2), 0x3c => (F::Mimg, w >> 18 & 127, 2), 0x3e => (F::Exp, 0, 2), 0x36 | 0x37 => (F::Other, w >> 18 & 255, 2),
                        _ => match w >> 28 { 0xb => (F::Sopk, w >> 23 & 31, 1), 0xc if w >> 27 == 0x18 => (F::Smrd, w >> 22 & 31, 1), 8..=10 => (F::Sop2, w >> 23 & 127, 1), 0..=7 => (F::Vop2, w >> 25, 1), _ => return None },
                    },
                },
            };
            let x = if len == 2 { rd(i + 1) } else { 0 };
            let literal = match f {
                F::Sop2 | F::Sopc => w & 255 == 255 || w >> 8 & 255 == 255, F::Sop1 => w & 255 == 255, F::Vop1 | F::Vopc => w & 511 == 255,
                F::Vop2 => w & 511 == 255 || op == 32 || op == 33, F::Sopk => op == 21, F::Smrd => w >> 8 & 1 == 0 && w & 255 == 255 && op < 16, _ => false,
            };
            let lit = if literal { len = 2; rd(i + 1) } else { 0 };
            p.index.resize(i as usize, u32::MAX);
            p.index.push(p.insts.len() as u32);
            p.insts.push(Inst { f, op: op as u16, w, x, lit, at: i, next: i + len });
            if f == F::Sopp && matches!(op, 2 | 4..=9) { far = far.max((i as i32 + 1 + (w as i16) as i32).max(0) as u32); }
            i += len;
            if i > far && ((f == F::Sopp && op == 1) || (f == F::Sop1 && op == 32)) { break; }
        }
        p.code = std::slice::from_raw_parts(base as *const u32, i as usize).to_vec();
        p.index.resize(i as usize + 1, u32::MAX);
        Some(p)
    }
    pub fn calls(&self) -> Option<usize> { self.insts.iter().find(|n| n.f == F::Sop1 && n.op == 33).map(|n| (n.w & 255) as usize) }
    pub fn is(&self, code: &[u32]) -> bool { self.code == code }
    pub fn work(&self) -> usize { if self.insts.iter().any(|n| n.f == F::Sopp && matches!(n.op, 2 | 4..=9) && n.w & 0x8000 != 0) { 1 << 20 } else { self.insts.len() } }
    pub fn meets(&self) -> bool { self.insts.iter().any(|n| n.f == F::Sopp && n.op == 10) }
    pub fn stores_pictures(&self) -> bool { self.insts.iter().any(|n| n.f == F::Mimg && matches!(n.op, 8 | 9 | 15..=31)) }
    pub fn stores(&self) -> bool { self.insts.iter().any(|n| match n.f { F::Mtbuf => n.op >= 4, F::Mubuf => matches!(n.op, 4..=7 | 24..=31 | 48..=59), F::Mimg => matches!(n.op, 8 | 9), _ => false }) }
    pub unsafe fn current(&self) -> bool { mem::readable(self.base, self.code.len() as u64 * 4) && std::slice::from_raw_parts(self.base as *const u32, self.code.len()) == self.code }
}
pub fn plain() -> Arc<Program> {
    static CODE: [u32; 8] = [0xf800_180f, 0, 0xbf81_0000, 0xbf81_0000, 0xbf81_0000, 0xbf81_0000, 0xbf81_0000, 0xbf81_0000];
    static MADE: std::sync::OnceLock<Arc<Program>> = std::sync::OnceLock::new();
    MADE.get_or_init(|| Arc::new(unsafe { Program::decode(CODE.as_ptr() as u64, false) }.unwrap())).clone()
}
static CACHE: Mutex<Option<Quick<u64, (Arc<Program>, (u64, u64))>>> = Mutex::new(None);
pub type Quick<K, V> = std::collections::HashMap<K, V, std::hash::BuildHasherDefault<Hash>>;
#[derive(Default)]
pub struct Hash(u64);
impl Hash { #[inline] fn add(&mut self, v: u64) { self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x517c_c1b7_2722_0a95); } }
impl std::hash::Hasher for Hash {
    #[inline]
    fn finish(&self) -> u64 { let h = self.0 ^ self.0 >> 32; h.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ h >> 29 }
    #[inline]
    fn write(&mut self, b: &[u8]) {
        let mut c = b.chunks_exact(8);
        for w in &mut c { self.add(u64::from_le_bytes(w.try_into().unwrap())); }
        let r = c.remainder();
        if !r.is_empty() { let mut w = [0; 8]; w[..r.len()].copy_from_slice(r); self.add(u64::from_le_bytes(w)); }
    }
    #[inline]
    fn write_u8(&mut self, v: u8) { self.add(v as u64); }
    #[inline]
    fn write_u32(&mut self, v: u32) { self.add(v as u64); }
    #[inline]
    fn write_u64(&mut self, v: u64) { self.add(v); }
    #[inline]
    fn write_usize(&mut self, v: usize) { self.add(v as u64); }
}
pub fn program(at: u64) -> Option<Arc<Program>> {
    let mut c = CACHE.lock().unwrap();
    let c = c.get_or_insert_with(Default::default);
    let now = (crate::gpu::RUNS.load(std::sync::atomic::Ordering::Relaxed), crate::raster::WROTE.load(std::sync::atomic::Ordering::Relaxed));
    if let Some((p, when)) = c.get_mut(&at) {
        if *when == now || unsafe { p.current() } { *when = now; return Some(p.clone()); }
        c.remove(&at);
    }
    let p = Arc::new(unsafe { Program::load(at)? });
    c.insert(at, (p.clone(), now));
    Some(p)
}

pub static STORED: std::sync::Mutex<Vec<(u64, u64)>> = std::sync::Mutex::new(Vec::new());
pub struct Guest { ok: Vec<(u64, u64)>, wok: Vec<(u64, u64)>, pub blocks: Vec<(u64, [u32; 16])>, pub decoded: bool, needed: Vec<(u64, u64)>, told: Vec<(u64, u64)>, gen: u64,
    pub quiet: bool }
impl Guest {
    pub fn new() -> Guest { Guest { ok: vec![], wok: vec![], blocks: vec![(0, [0; 16]); 512], decoded: false, needed: vec![], told: vec![], gen: 0, quiet: false } }
    pub fn reset(&mut self) { self.ok.clear(); self.wok.clear(); self.needed.clear(); self.gen = 0; self.forget(); }
    fn forget(&mut self) { if std::mem::take(&mut self.decoded) { for b in &mut self.blocks { b.0 = 0; } } }
    pub fn begin(&mut self, dispatch: u64) {
        if self.gen != dispatch { self.ok.clear(); self.wok.clear(); self.needed.clear(); self.told.clear(); self.gen = dispatch; }
        self.forget();
    }
    pub fn touched(&self) -> &[(u64, u64)] { &self.ok }
    fn stores(&mut self, a: u64, n: u64) {
        if self.gen == 0 || n == 0 || self.told.contains(&(a, n)) { return; }
        self.told.push((a, n));
        let mut g = STORED.lock().unwrap();
        if !g.contains(&(a, n)) { g.push((a, n)); }
    }
    fn need(&mut self, a: u64, n: u64, img: Option<&Image>) {
        if self.needed.iter().any(|r| a >= r.0 && a + n <= r.1) { return; }
        crate::raster::needs(a, n, img);
        self.needed.push((a, a + n));
    }
    #[inline]
    pub fn ok(&mut self, a: u64, n: u64) -> bool {
        if self.ok.iter().any(|r| a >= r.0 && a + n <= r.1) { return true; }
        if n == 0 || a < 0x1000 || a > 1 << 47 || !mem::readable(a, n) { return false; }
        self.ok.push((a, a + n));
        true
    }
    #[inline]
    pub fn writable(&mut self, a: u64, n: u64) -> bool {
        if self.wok.iter().any(|r| a >= r.0 && a + n <= r.1) { return true; }
        if n == 0 || a < 0x1000 || a > 1 << 47 { return false; }
        if let Some(r) = mem::writable_span(a).filter(|r| a + n <= r.1) { self.wok.push(r); return true; }
        if !mem::writable_bytes(a, n) { return false; }
        self.wok.push((a, a + n));
        true
    }
}
pub struct Inputs<'a> { pub tris: &'a [[u32; 3]], pub params: &'a [f32], pub stride: usize, pub map: &'a [(i32, u32, bool)] }
impl Inputs<'_> {
    #[inline]
    fn corner(&self, tri: u32, attr: u32, chan: u32) -> (f32, f32, f32) {
        let (off, default, flat) = self.map.get(attr as usize).copied().unwrap_or((-1, 0, false));
        if off < 0 || (off as usize + 1) * 4 > self.stride { return (if default & if chan == 3 { 1 } else { 2 } != 0 { 1.0 } else { 0.0 }, 0.0, 0.0); }
        let t = self.tris[tri as usize];
        let v = |i: usize| self.params[t[i] as usize * self.stride + off as usize * 4 + chan as usize];
        if flat { (v(0), 0.0, 0.0) } else { (v(0), v(1) - v(0), v(2) - v(0)) }
    }
}
pub struct Wave { pub s: [u32; 130], pub v: Vec<Lanes>, pub scc: bool, pub out: Vec<[Lanes; 4]>, pub written: [u64; 64], pub tri: Lanes, pub one_tri: bool, pub guest: Guest, last: (u64, usize), pub ring: Option<Box<Ring>>, lds: Vec<u32>,
    pub stops: bool, pub paused: Option<usize> }
#[derive(Default)]
pub struct Ring { pub stage: u32, pub es: Vec<Lanes>, pub gs: Vec<Lanes>, pub most: usize, pub made: Vec<u32>, pub cuts: Vec<(usize, u32)>, pub list: Vec<(usize, usize)> }
impl Ring {
    fn write(&mut self, at: usize, lane: usize, v: u32) {
        let r = if self.stage == 0 { &mut self.es } else { &mut self.gs };
        if at >= 4096 { return; }
        if r.len() <= at { r.resize(at + 1, [0; 64]); }
        r[at][lane] = v;
    }
    fn read(&self, at: usize) -> u32 {
        if self.stage == 1 { return self.es.get(at / 256).map_or(0, |r| r[at % 256 / 4]); }
        let part = self.most * 64;
        self.list.get(at % part / 4).and_then(|&(lane, k)| self.gs.get(at / part * self.most + k).map(|r| r[lane])).unwrap_or(0)
    }
}

pub const PROFILE: bool = false;
static COST: [(AtomicU64, AtomicU64); 0x2000] = [const { (AtomicU64::new(0), AtomicU64::new(0)) }; 0x2000];
pub fn costs() {
    const NAMES: [&str; 16] = ["sop2", "sopk", "sop1", "sopc", "sopp", "smrd", "vop2", "vop1", "vopc", "vop3", "interp", "mubuf", "mtbuf", "mimg", "exp", "other"];
    let mut v: Vec<_> = COST.iter().enumerate().map(|(i, c)| (c.0.swap(0, Relaxed), c.1.swap(0, Relaxed), i)).collect();
    v.sort_by_key(|e| std::cmp::Reverse(e.0));
    let all: u64 = v.iter().map(|e| e.0).sum::<u64>().max(1);
    for (t, n, i) in v.iter().take(16).filter(|e| e.1 > 0) { log!("   {} {:#x}: {:.1}%, {n} times, {} cycles each", NAMES[i >> 9], i & 511, *t as f64 * 100.0 / all as f64, t / n); }
}

static NOTED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
thread_local! { pub static TRACE_LANE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
#[cold]
pub fn note(s: String) { if NOTED.lock().unwrap().insert(s.clone()) { log!("gpu: {s}"); } }

const EXEC: usize = 126;
const VCC: usize = 106;
const M0: usize = 124;
#[inline(always)] fn fl(v: u32) -> f32 { f32::from_bits(v) }

impl Wave {
    pub fn new() -> Wave { Wave { s: [0; 130], v: vec![[0; 64]; 256], scc: false, out: vec![[[0; 64]; 4]; 64], written: [0; 64], tri: [0; 64], one_tri: true, guest: Guest::new(), last: (0, 0x1fff), ring: None, lds: vec![], stops: false, paused: None } }
    pub fn start(&mut self, exec: u64) { self.written = [0; 64]; self.scc = false; self.set64(EXEC, exec); }
    fn set64(&mut self, r: usize, v: u64) { self.s[r] = v as u32; self.s[r + 1] = (v >> 32) as u32; }
    #[inline(always)]
    fn get64(&self, r: usize) -> u64 { self.s[r] as u64 | (self.s[r + 1] as u64) << 32 }
    fn ssrc(&self, c: u32, lit: u32) -> u32 {
        match c {
            0..=127 => self.s[c as usize],
            128..=192 => c - 128,
            193..=208 => (192 - c as i32) as u32,
            240..=247 => [0.5f32, -0.5, 1.0, -1.0, 2.0, -2.0, 4.0, -4.0][c as usize - 240].to_bits(),
            251 => (self.get64(VCC) == 0) as u32,
            252 => (self.get64(EXEC) == 0) as u32,
            253 => self.scc as u32,
            255 => lit,
            _ => 0,
        }
    }
    fn ssrc64(&self, c: u32, lit: u32) -> u64 { if c < 127 { self.get64(c as usize) } else if c == 255 { lit as u64 } else { self.ssrc(c, lit) as i32 as i64 as u64 } }
    #[inline(always)]
    fn src(&self, c: u32, lit: u32) -> Lanes { if c >= 256 { self.v[c as usize - 256] } else { [self.ssrc(c, lit); 64] } }
    #[inline(always)]
    fn put(&mut self, d: usize, r: &Lanes) {
        let e = self.get64(EXEC);
        let t = &mut self.v[d];
        if e == !0 { *t = *r; return; }
        for i in 0..64 { let m = 0u32.wrapping_sub((e >> i) as u32 & 1); t[i] = r[i] & m | t[i] & !m; }
    }

    #[target_feature(enable = "avx2,fma,bmi1,bmi2,lzcnt,popcnt")]
    pub(crate) unsafe fn compare(&mut self, n: Inst) -> bool {
        self.set64(EXEC, 1);
        let w = n.w;
        match n.f {
            F::Vopc => { self.vector(n.op as u32, 0, VCC, [w & 511, 256 + (w >> 9 & 255), 0], 0, 0, 0, false, n.lit); self.get64(VCC) & 1 == 1 }
            F::Vop3 => {
                let (x, sdst) = (n.x, (w & 255) as usize);
                self.vector(n.op as u32 | 1 << 31, w & 255, sdst, [x & 511, x >> 9 & 511, x >> 18 & 511], w >> 8 & 7, x >> 29, x >> 27 & 3, w >> 11 & 1 == 1, 0);
                self.get64(sdst) & 1 == 1
            }
            _ => false,
        }
    }
    pub unsafe fn run(&mut self, main: &Arc<Program>, inp: &Inputs) -> bool {
        let mut p = main.clone();
        let mut i = self.paused.take().unwrap_or(0);
        if PROFILE { self.last = (std::arch::x86_64::_rdtsc(), 0x1fff); }
        let tr = TRACE_LANE.with(|t| t.get());
        let mut snap: Option<([u32; 130], Vec<u32>, String)> = None;
        for _ in 0..200_000 {
            let Some(&n) = p.insts.get(i) else { return false };
            if tr {
                if let Some((s0, v0, t)) = snap.take() {
                    let mut d = String::new();
                    for r in 0..130 { if self.s[r] != s0[r] { d += &format!(" s{r}={:#x}", self.s[r]); } }
                    for r in 0..256 { if self.v[r][0] != v0[r] { d += &format!(" v{r}={:#x}({})", self.v[r][0], f32::from_bits(self.v[r][0])); } }
                    crate::log!("trace {t}:{d}");
                }
                snap = Some((self.s, (0..256).map(|r| self.v[r][0]).collect(), format!("{:#x} {:?} {:#x} {:08x} {:08x}", p.base + n.at as u64 * 4, n.f, n.op, n.w, n.x)));
            }
            i += 1;
            if PROFILE { let t = std::arch::x86_64::_rdtsc(); let k = (n.f as usize) << 9 | (n.op as usize & 511); let c = &COST[self.last.1]; c.0.fetch_add(t - self.last.0, Relaxed); c.1.fetch_add(1, Relaxed); self.last = (t, k); }
            let w = n.w;
            match n.f {
                F::Vop2 => {
                    let srcs = [w & 511, 256 + (w >> 9 & 255), 0];
                    self.vector(256 + n.op as u32, w >> 17 & 255, VCC, srcs, 0, 0, 0, false, n.lit);
                }
                F::Vop1 => self.vector(384 + n.op as u32, w >> 17 & 255, VCC, [w & 511, 0, 0], 0, 0, 0, false, n.lit),
                F::Vopc => self.vector(n.op as u32, 0, VCC, [w & 511, 256 + (w >> 9 & 255), 0], 0, 0, 0, false, n.lit),
                F::Vop3 if matches!(n.op, 374 | 375) => self.mad64(n),
                F::Vop3 => {
                    let op = n.op as u32;
                    let x = n.x;
                    let carry = matches!(op, 293..=298 | 365 | 366);
                    let sdst = if op < 256 { w & 255 } else if carry { w >> 8 & 127 } else { VCC as u32 };
                    let (abs, clamp) = if carry { (0, false) } else { (w >> 8 & 7, w >> 11 & 1 == 1) };
                    self.vector(op | 1 << 31, w & 255, sdst as usize, [x & 511, x >> 9 & 511, x >> 18 & 511], abs, x >> 29, x >> 27 & 3, clamp, 0);
                }
                F::Interp => self.interp(n.op, w, inp),
                F::Sopp => match n.op {
                    1 => return true,
                    10 if self.stops => { self.paused = Some(i); return true; }
                    2 | 4..=9 => {
                        let take = match n.op { 2 => true, 4 => !self.scc, 5 => self.scc, 6 => self.get64(VCC) == 0, 7 => self.get64(VCC) != 0, 8 => self.get64(EXEC) == 0, _ => self.get64(EXEC) != 0 };
                        if take {
                            let to = (n.next as i64 + (w as i16) as i64) as usize;
                            i = p.index.get(to).copied().unwrap_or(u32::MAX) as usize;
                        }
                    }
                    16 if w & 15 == 2 => {
                        let e = self.get64(EXEC);
                        if let Some(r) = &mut self.ring {
                            for l in (0..64).filter(|l| e >> l & 1 == 1) {
                                if w >> 5 & 1 == 1 { r.made[l] += 1; }
                                if w >> 4 & 1 == 1 { let n = r.made[l]; r.cuts.push((l, n)); }
                            }
                        }
                    }
                    _ => {}
                },
                F::Sop1 if matches!(n.op, 31..=33) => {
                    let to = self.ssrc64(w & 255, n.lit);
                    if n.op != 32 { self.set64((w >> 16 & 127) as usize, p.base + n.next as u64 * 4); }
                    if n.op != 31 {
                        let inside = |q: &Arc<Program>| to >= q.base && to < q.base + q.code.len() as u64 * 4;
                        if inside(main) { p = main.clone(); } else if !inside(&p) { let Some(q) = program(to) else { return false }; p = q; }
                        i = p.index.get(((to - p.base) / 4) as usize).copied().unwrap_or(u32::MAX) as usize;
                    }
                }
                F::Sop1 => self.sop1(n.op, (w >> 16 & 127) as usize, w & 255, n.lit),
                F::Sop2 => self.sop2(n.op, (w >> 16 & 127) as usize, w & 255, w >> 8 & 255, n.lit),
                F::Sopk => self.sopk(n.op, (w >> 16 & 127) as usize, w as i16 as i32),
                F::Sopc => self.sopc(&n),
                F::Smrd => self.smrd(n.op, w, n.lit),
                F::Exp => {
                    let x = n.x;
                    let t = (w >> 4 & 63) as usize;
                    let r = [x & 255, x >> 8 & 255, x >> 16 & 255, x >> 24].map(|r| r as usize);
                    let e = self.get64(EXEC);
                    if w & 15 == 0 && t == 9 && w >> 12 & 1 == 1 { self.written[9] = e; }
                    if w & 15 != 0 {
                        for k in 0..4 { if w >> k & 1 == 1 { self.out[t][k] = self.v[if w >> 10 & 1 == 1 { r[k / 2] } else { r[k] }]; } else { self.out[t][k] = [0; 64]; } }
                        if w >> 10 & 1 == 1 { for k in 0..4 { for l in 0..64 { let v = self.out[t][k][l]; self.out[t][k][l] = if k % 2 == 0 { v & 0xffff } else { v >> 16 }; } } }
                        self.written[t] = e | 0;
                    }
                }
                F::Mubuf | F::Mtbuf => self.buffer(n),
                F::Mimg => self.image(n),
                F::Other if w >> 26 == 0x36 && w >> 17 & 1 == 0 => self.shared(n),
                F::Other => note(format!("shader instruction {:08x} {:08x} at {:#x} is not supported", w, n.x, p.base + n.at as u64 * 4)),
            }
        }
        note(format!("shader {:#x} never finishes", main.base));
        false
    }

    #[inline(always)]
    unsafe fn interp(&mut self, op: u16, w: u32, inp: &Inputs) {
        let (d, attr, chan, src) = ((w >> 18 & 255) as usize, w >> 10 & 63, w >> 8 & 3, (w & 255) as usize);
        let mut r = [0u32; 64];
        if self.one_tri {
            let (p0, p10, p20) = inp.corner(self.tri[0], attr, chan);
            match op {
                0 => { let a = &self.v[src]; for i in 0..64 { r[i] = (p10 * fl(a[i]) + p0).to_bits(); } }
                1 => { let (a, b) = (&self.v[src], &self.v[d]); for i in 0..64 { r[i] = (p20 * fl(a[i]) + fl(b[i])).to_bits(); } }
                _ => r = [[p10, p20, p0, 0.0][src & 3].to_bits(); 64],
            }
        } else {
            for i in 0..64 {
                let (p0, p10, p20) = inp.corner(self.tri[i], attr, chan);
                r[i] = match op { 0 => p10 * fl(self.v[src][i]) + p0, 1 => p20 * fl(self.v[src][i]) + fl(self.v[d][i]), _ => [p10, p20, p0, 0.0][src & 3] }.to_bits();
            }
        }
        self.put(d, &r);
    }

    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    unsafe fn vector(&mut self, op: u32, d: u32, sdst: usize, c: [u32; 3], abs: u32, neg: u32, omod: u32, clamp: bool, lit: u32) {
        let e64 = op >> 31 == 1;
        let op = op & 0x7fff_ffff;
        let d = d as usize;
        let mut a = self.src(c[0], lit);
        let mut b = self.src(c[1], lit);
        let mut z = if op >= 320 && op < 384 { self.src(c[2], lit) } else { [0; 64] };
        if abs | neg != 0 {
            for (k, s) in [&mut a, &mut b, &mut z].into_iter().enumerate() {
                let (m, x) = (if abs >> k & 1 == 1 { 0x7fff_ffff } else { !0 }, (neg >> k & 1) << 31);
                for v in s.iter_mut() { *v = *v & m ^ x; }
            }
        }
        let exec = self.get64(EXEC);
        let mut r = [0u32; 64];
        macro_rules! u { ($a:ident, $b:ident, $z:ident => $e:expr) => { for i in 0..64 { let ($a, $b, $z) = (a[i], b[i], z[i]); let _ = ($a, $b, $z); r[i] = $e; } } }
        macro_rules! f { ($a:ident, $b:ident, $z:ident => $e:expr) => { for i in 0..64 { let ($a, $b, $z) = (fl(a[i]), fl(b[i]), fl(z[i])); let _ = ($a, $b, $z); r[i] = ($e as f32).to_bits(); } } }
        if op < 256 {
            let mut m = 0u64;
            macro_rules! cmp { ($e:expr) => { for i in 0..64 { m |= ($e(a[i], b[i]) as u64) << i; } } }
            let x = op & 15;
            match op >> 4 {
                0 | 1 | 4 | 5 => match x {
                    0 => {} 1 => cmp!(|a, b| fl(a) < fl(b)), 2 => cmp!(|a, b| fl(a) == fl(b)), 3 => cmp!(|a, b| fl(a) <= fl(b)), 4 => cmp!(|a, b| fl(a) > fl(b)),
                    5 => cmp!(|a, b| fl(a) < fl(b) || fl(a) > fl(b)), 6 => cmp!(|a, b| fl(a) >= fl(b)), 7 => cmp!(|a, b| !fl(a).is_nan() && !fl(b).is_nan()),
                    8 => cmp!(|a, b| fl(a).is_nan() || fl(b).is_nan()), 9 => cmp!(|a, b| !(fl(a) >= fl(b))), 10 => cmp!(|a, b| !(fl(a) < fl(b) || fl(a) > fl(b))),
                    11 => cmp!(|a, b| !(fl(a) > fl(b))), 12 => cmp!(|a, b| !(fl(a) <= fl(b))), 13 => cmp!(|a, b| fl(a) != fl(b)), 14 => cmp!(|a, b| !(fl(a) < fl(b))), _ => m = !0,
                },
                8 | 9 if x < 8 => match x {
                    0 => {} 1 => cmp!(|a, b| (a as i32) < b as i32), 2 => cmp!(|a, b| a == b), 3 => cmp!(|a, b| a as i32 <= b as i32),
                    4 => cmp!(|a, b| a as i32 > b as i32), 5 => cmp!(|a, b| a != b), 6 => cmp!(|a, b| a as i32 >= b as i32), _ => m = !0,
                },
                8 | 9 if x == 8 => cmp!(|a: u32, b: u32| class(a) & b != 0),
                12 | 13 if x < 8 => match x { 0 => {} 1 => cmp!(|a, b| a < b), 2 => cmp!(|a, b| a == b), 3 => cmp!(|a, b| a <= b), 4 => cmp!(|a, b| a > b), 5 => cmp!(|a, b| a != b), 6 => cmp!(|a, b| a >= b), _ => m = !0 },
                _ => note(format!("shader comparison {op:#x} is not supported")),
            }
            m &= exec;
            self.set64(sdst.min(126), m);
            if op & 0x10 != 0 { self.set64(EXEC, m); }
            return;
        }
        let cc = if e64 && c[2] < 127 { self.get64(c[2] as usize) } else { self.get64(VCC) };
        let mut carry = 0u64;
        macro_rules! add { ($e:expr) => { { for i in 0..64 { let k = cc >> i & 1; let t: (u32, bool) = $e(a[i] as u64, b[i] as u64, k); r[i] = t.0; carry |= (t.1 as u64) << i; } self.set64(sdst.min(126), carry & exec); } } }
        let mut float = true;
        match op {
            256 => { float = false; for i in 0..64 { r[i] = if cc >> i & 1 == 1 { b[i] } else { a[i] }; } }
            257 => { let l = self.ssrc(if e64 { c[1] } else { c[1] - 256 }, lit) & 63; self.s[d & 127] = self.v[(c[0].max(256) - 256) as usize][l as usize]; return; }
            258 => { let l = self.ssrc(c[1], lit) & 63; self.v[d][l as usize] = self.ssrc(c[0], lit); return; }
            259 => f!(a, b, z => a + b), 260 => f!(a, b, z => a - b), 261 => f!(a, b, z => b - a),
            262 => { z = self.v[d]; f!(a, b, z => if a == 0.0 || b == 0.0 { z } else { a * b + z }) }
            263 => f!(a, b, z => if a == 0.0 || b == 0.0 { 0.0 } else { a * b }), 264 => f!(a, b, z => a * b),
            265 => { float = false; u!(a, b, z => (((a << 8) as i32 >> 8).wrapping_mul((b << 8) as i32 >> 8)) as u32) }
            266 => { float = false; u!(a, b, z => ((((a << 8) as i32 >> 8) as i64 * ((b << 8) as i32 >> 8) as i64) >> 32) as u32) }
            267 => { float = false; u!(a, b, z => (a & 0xff_ffff).wrapping_mul(b & 0xff_ffff)) }
            268 => { float = false; u!(a, b, z => (((a & 0xff_ffff) as u64 * (b & 0xff_ffff) as u64) >> 32) as u32) }
            269 | 271 => f!(a, b, z => if a < b || b != b { a } else { b }), 270 | 272 => f!(a, b, z => if a > b || b != b { a } else { b }),
            273 => { float = false; u!(a, b, z => (a as i32).min(b as i32) as u32) } 274 => { float = false; u!(a, b, z => (a as i32).max(b as i32) as u32) }
            275 => { float = false; u!(a, b, z => a.min(b)) } 276 => { float = false; u!(a, b, z => a.max(b)) }
            277 => { float = false; u!(a, b, z => a >> (b & 31)) } 278 => { float = false; u!(a, b, z => b >> (a & 31)) }
            279 => { float = false; u!(a, b, z => (a as i32 >> (b & 31)) as u32) } 280 => { float = false; u!(a, b, z => (b as i32 >> (a & 31)) as u32) }
            281 => { float = false; u!(a, b, z => a << (b & 31)) } 282 => { float = false; u!(a, b, z => b << (a & 31)) }
            283 => { float = false; u!(a, b, z => a & b) } 284 => { float = false; u!(a, b, z => a | b) } 285 => { float = false; u!(a, b, z => a ^ b) }
            286 => { float = false; u!(a, b, z => ((1u32 << (a & 31)) - 1) << (b & 31)) }
            287 => { z = self.v[d]; f!(a, b, z => a * b + z) }
            288 => { let k = fl(lit); f!(a, b, z => a * k + b) } 289 => { let k = fl(lit); f!(a, b, z => a * b + k) }
            290 => { float = false; u!(a, b, z => a.count_ones().wrapping_add(b)) }
            291 | 292 => { float = false; for i in 0..64usize { let m = if op == 291 { if i >= 32 { !0 } else { (1u32 << i) - 1 } } else if i > 32 { ((1u64 << (i - 32)) - 1) as u32 } else { 0 }; r[i] = (a[i] & m).count_ones().wrapping_add(b[i]); } }
            293 => { float = false; add!(|a: u64, b: u64, _| ((a + b) as u32, a + b > 0xffff_ffff)) }
            294 => { float = false; add!(|a: u64, b: u64, _| (a.wrapping_sub(b) as u32, b > a)) }
            295 => { float = false; add!(|a: u64, b: u64, _| (b.wrapping_sub(a) as u32, a > b)) }
            296 => { float = false; add!(|a: u64, b: u64, k: u64| ((a + b + k) as u32, a + b + k > 0xffff_ffff)) }
            297 => { float = false; add!(|a: u64, b: u64, k: u64| (a.wrapping_sub(b + k) as u32, b + k > a)) }
            298 => { float = false; add!(|a: u64, b: u64, k: u64| (b.wrapping_sub(a + k) as u32, a + k > b)) }
            299 => for i in 0..64 { r[i] = (fl(a[i]) * 2f32.powi((b[i] as i32).clamp(-280, 280))).to_bits(); },
            301 => { float = false; f!(a, b, z => f32::from_bits((sn16(a) & 0xffff) | sn16(b) << 16)) }
            302 => { float = false; f!(a, b, z => f32::from_bits(un16(a) | un16(b) << 16)) }
            303 => { float = false; f!(a, b, z => f32::from_bits(texture::to_half(a) | texture::to_half(b) << 16)) }
            304 => { float = false; u!(a, b, z => a.min(0xffff) | b.min(0xffff) << 16) }
            305 => { float = false; u!(a, b, z => (a as i32).clamp(-32768, 32767) as u32 & 0xffff | ((b as i32).clamp(-32768, 32767) as u32) << 16) }
            320 => f!(a, b, z => if a == 0.0 || b == 0.0 { z } else { a * b + z }), 321 => f!(a, b, z => a * b + z),
            322 => { float = false; u!(a, b, z => (((a << 8) as i32 >> 8).wrapping_mul((b << 8) as i32 >> 8) as u32).wrapping_add(z)) }
            323 => { float = false; u!(a, b, z => (a & 0xff_ffff).wrapping_mul(b & 0xff_ffff).wrapping_add(z)) }
            324..=327 => f!(a, b, z => cube(op - 324, a, b, z)),
            328 => { float = false; u!(a, b, z => { let (o, n) = (b & 31, z & 31); a >> o & ((1u32 << n) - 1) }) }
            329 => { float = false; u!(a, b, z => { let (o, n) = (b & 31, z & 31); if n == 0 { 0 } else if o + n >= 32 { (a as i32 >> o) as u32 } else { ((a << (32 - o - n)) as i32 >> (32 - n)) as u32 } }) }
            330 => { float = false; u!(a, b, z => a & b | !a & z) }
            331 => f!(a, b, z => a.mul_add(b, z)),
            333 => { float = false; u!(a, b, z => (0..4).fold(0, |v, k| v | ((a >> (k * 8) & 255) + (b >> (k * 8) & 255) + (z >> (k * 8) & 1)) / 2 << (k * 8))) }
            334 => { float = false; u!(a, b, z => ((((a as u64) << 32) | b as u64) >> (z & 31)) as u32) } 335 => { float = false; u!(a, b, z => ((((a as u64) << 32) | b as u64) >> ((z & 3) * 8)) as u32) }
            337 => f!(a, b, z => a.min(b).min(z)), 340 => f!(a, b, z => a.max(b).max(z)), 343 => f!(a, b, z => a.max(b).min(a.min(b).max(z))),
            338 => { float = false; u!(a, b, z => (a as i32).min(b as i32).min(z as i32) as u32) } 341 => { float = false; u!(a, b, z => (a as i32).max(b as i32).max(z as i32) as u32) }
            339 => { float = false; u!(a, b, z => a.min(b).min(z)) } 342 => { float = false; u!(a, b, z => a.max(b).max(z)) }
            344 => { float = false; u!(a, b, z => { let (a, b, z) = (a as i32, b as i32, z as i32); a.max(b).min(a.min(b).max(z)) as u32 }) } 345 => { float = false; u!(a, b, z => a.max(b).min(a.min(b).max(z))) }
            349 => { float = false; u!(a, b, z => a.abs_diff(b).wrapping_add(z)) }
            350 => { float = false; for i in 0..64 { let k = (b[i] & 3) * 8; r[i] = z[i] & !(255 << k) | (fl(a[i]).clamp(0.0, 255.0) as u32) << k; } }
            351 => f!(a, b, z => if b == 0.0 { f32::INFINITY.copysign(z) } else { z / b }),
            361 | 363 => { float = false; u!(a, b, z => a.wrapping_mul(b)) } 362 => { float = false; u!(a, b, z => ((a as u64 * b as u64) >> 32) as u32) }
            364 => { float = false; u!(a, b, z => ((a as i32 as i64 * b as i32 as i64) >> 32) as u32) }
            365 => { self.set64(sdst.min(126), 0); r = a; float = false; }
            367 => f!(a, b, z => a * b + z),
            384 | 449 => return, 385 | 393 => { float = e64; r = a; }
            386 => { let l = if exec == 0 { 0 } else { exec.trailing_zeros() as usize }; self.s[d & 127] = a[l]; return; }
            389 => u!(a, b, z => (a as i32 as f32).to_bits()), 390 => u!(a, b, z => (a as f32).to_bits()),
            391 => { float = false; for i in 0..64 { r[i] = fl(a[i]) as u32; } } 392 => { float = false; for i in 0..64 { r[i] = fl(a[i]) as i32 as u32; } }
            394 => { float = false; for i in 0..64 { r[i] = texture::to_half(fl(a[i])); } } 395 => u!(a, b, z => texture::half(a & 0xffff).to_bits()),
            396 => { float = false; for i in 0..64 { r[i] = (fl(a[i]) + 0.5).floor() as i32 as u32; } } 397 => { float = false; for i in 0..64 { r[i] = fl(a[i]).floor() as i32 as u32; } }
            398 => u!(a, b, z => (((a << 28) as i32 >> 28) as f32 / 16.0).to_bits()),
            401..=404 => { let k = (op - 401) * 8; u!(a, b, z => ((a >> k & 255) as f32).to_bits()) }
            416 => f!(a, b, z => (a - a.floor()).min(0.999_999_94)), 417 => f!(a, b, z => a.trunc()), 418 => f!(a, b, z => a.ceil()), 419 => f!(a, b, z => a.round_ties_even()), 420 => f!(a, b, z => a.floor()),
            421 => f!(a, b, z => a.exp2()), 422 => f!(a, b, z => a.log2().max(f32::MIN)), 423 => f!(a, b, z => a.log2()),
            424 => f!(a, b, z => (1.0 / a).clamp(f32::MIN, f32::MAX)), 425 => f!(a, b, z => if a == 0.0 { 0.0 } else { 1.0 / a }), 426 | 427 => f!(a, b, z => 1.0 / a),
            428 => f!(a, b, z => (1.0 / a.sqrt()).min(f32::MAX)), 429 => f!(a, b, z => if a == 0.0 { 0.0 } else { 1.0 / a.sqrt() }), 430 => f!(a, b, z => 1.0 / a.sqrt()),
            435 => f!(a, b, z => a.sqrt()), 437 => f!(a, b, z => (a * std::f32::consts::TAU).sin()), 438 => f!(a, b, z => (a * std::f32::consts::TAU).cos()),
            439 => { float = false; u!(a, b, z => !a) } 440 => { float = false; u!(a, b, z => a.reverse_bits()) }
            441 => { float = false; u!(a, b, z => if a == 0 { !0 } else { a.leading_zeros() }) } 442 => { float = false; u!(a, b, z => if a == 0 { !0 } else { a.trailing_zeros() }) }
            443 => { float = false; u!(a, b, z => { let t = a ^ (a as i32 >> 31) as u32; if t == 0 { !0 } else { t.leading_zeros() } }) }
            447 => { float = false; u!(a, b, z => if a & 0x7fff_ffff == 0 { 0 } else { (a >> 23 & 255).wrapping_sub(126) }) } 448 => u!(a, b, z => if a & 0x7fff_ffff == 0 { a } else { a & 0x807f_ffff | 0x3f00_0000 }),
            450 => { let t = (d + self.s[M0] as usize) & 255; self.put(t, &a); return; }
            451 => { r = self.v[(c[0] as usize + self.s[M0] as usize) & 255]; float = false; }
            _ => note(format!("shader instruction {op} (vector) is not supported")),
        }
        if float && (omod != 0 || clamp) {
            let k = [1.0, 2.0, 4.0, 0.5][omod as usize];
            for v in r.iter_mut() { let f = fl(*v) * k; *v = if clamp { if f > 0.0 { f.min(1.0) } else { 0.0 } } else { f }.to_bits(); }
        }
        self.put(d, &r);
    }

    fn sopc(&mut self, n: &Inst) {
        let w = n.w;
        let (a, b) = (self.ssrc(w & 255, n.lit), self.ssrc(w >> 8 & 255, n.lit));
        let (x, y) = (a as i32, b as i32);
        self.scc = match n.op {
            0 | 6 => a == b, 1 | 7 => a != b, 2 => x > y, 3 => x >= y, 4 => x < y, 5 => x <= y, 8 => a > b, 9 => a >= b, 10 => a < b, 11 => a <= b,
            12 => a >> (b & 31) & 1 == 0, 13 => a >> (b & 31) & 1 == 1,
            14 | 15 => (self.ssrc64(w & 255, n.lit) >> (b & 63) & 1 == 1) == (n.op == 15),
            _ => { note(format!("shader compare {:#x} is not supported", n.op)); false }
        };
    }
    fn sop1(&mut self, op: u16, d: usize, c: u32, lit: u32) {
        let (a, q) = (self.ssrc(c, lit), self.ssrc64(c, lit));
        let quads = |v: u64| { let t = (v | v >> 1 | v >> 2 | v >> 3) & 0x1111_1111_1111_1111; t * 15 };
        macro_rules! r32 { ($e:expr, $s:expr) => { { let v: u32 = $e; if $s { self.scc = v != 0; } self.s[d] = v; } } }
        macro_rules! r64 { ($e:expr, $s:expr) => { { let v: u64 = $e; if $s { self.scc = v != 0; } self.set64(d, v); } } }
        match op {
            3 => r32!(a, false), 4 => r64!(q, false), 5 => if self.scc { self.s[d] = a }, 6 => if self.scc { self.set64(d, q) },
            7 => r32!(!a, true), 8 => r64!(!q, true), 9 => r32!(quads(a as u64) as u32, true), 10 => r64!(quads(q), true),
            11 => r32!(a.reverse_bits(), false), 12 => r64!(q.reverse_bits(), false), 13 => r32!(a.count_zeros(), true), 14 => r32!(q.count_zeros(), true), 15 => r32!(a.count_ones(), true), 16 => r32!(q.count_ones(), true),
            17 | 19 => { let v = if op == 17 { !a } else { a }; r32!(if v == 0 { !0 } else { v.trailing_zeros() }, false) } 18 | 20 => { let v = if op == 18 { !q } else { q }; r32!(if v == 0 { !0 } else { v.trailing_zeros() }, false) }
            21 => r32!(if a == 0 { !0 } else { a.leading_zeros() }, false), 22 => r32!(if q == 0 { !0 } else { q.leading_zeros() }, false),
            25 => r32!(a as i8 as i32 as u32, false), 26 => r32!(a as i16 as i32 as u32, false), 27 => self.s[d] &= !(1 << (a & 31)), 29 => self.s[d] |= 1 << (a & 31),
            36..=43 => {
                let e = self.get64(EXEC);
                let v = match op { 36 => q & e, 37 => q | e, 38 => q ^ e, 39 => q & !e, 40 => q | !e, 41 => !(q & e), 42 => !(q | e), _ => !(q ^ e) };
                self.set64(d, e); self.set64(EXEC, v); self.scc = v != 0;
            }
            45 => r64!({ let t = (q | q >> 1 | q >> 2 | q >> 3) & 0x1111_1111_1111_1111; (0..16).fold(0, |v, i| v | (t >> (i * 4) & 1) << i) }, true),
            46 => { let v = self.s[(c as usize + self.s[M0] as usize) & 127]; self.s[d] = v; } 48 => { let t = (d + self.s[M0] as usize) & 127; self.s[t] = a; }
            52 => r32!((a as i32).wrapping_abs() as u32, true),
            _ => note(format!("shader instruction {op} (scalar, one operand) is not supported")),
        }
    }
    fn sop2(&mut self, op: u16, d: usize, c0: u32, c1: u32, lit: u32) {
        let (a, b) = (self.ssrc(c0, lit), self.ssrc(c1, lit));
        let (p, q) = (self.ssrc64(c0, lit), self.ssrc64(c1, lit));
        let (x, y) = (a as i32, b as i32);
        macro_rules! r { ($e:expr) => { { let v: u32 = $e; self.scc = v != 0; self.s[d] = v; } } }
        macro_rules! l { ($e:expr) => { { let v: u64 = $e; self.scc = v != 0; self.set64(d, v); } } }
        let mut sum = |t: (u32, bool)| { self.s[d] = t.0; self.scc = t.1; };
        match op {
            0 => sum(a.overflowing_add(b)), 1 => sum(a.overflowing_sub(b)), 2 => { let t = x.overflowing_add(y); sum((t.0 as u32, t.1)) } 3 => { let t = x.overflowing_sub(y); sum((t.0 as u32, t.1)) }
            4 => { let t = a as u64 + b as u64 + self.scc as u64; self.s[d] = t as u32; self.scc = t >> 32 != 0; } 5 => { let t = b as u64 + self.scc as u64; self.s[d] = (a as u64).wrapping_sub(t) as u32; self.scc = t > a as u64; }
            6 => sum((x.min(y) as u32, x < y)), 7 => sum((a.min(b), a < b)), 8 => sum((x.max(y) as u32, x > y)), 9 => sum((a.max(b), a > b)),
            10 => self.s[d] = if self.scc { a } else { b }, 11 => { let v = if self.scc { p } else { q }; self.set64(d, v) }
            14 => r!(a & b), 15 => l!(p & q), 16 => r!(a | b), 17 => l!(p | q), 18 => r!(a ^ b), 19 => l!(p ^ q), 20 => r!(a & !b), 21 => l!(p & !q), 22 => r!(a | !b), 23 => l!(p | !q),
            24 => r!(!(a & b)), 25 => l!(!(p & q)), 26 => r!(!(a | b)), 27 => l!(!(p | q)), 28 => r!(!(a ^ b)), 29 => l!(!(p ^ q)),
            30 => r!(a << (b & 31)), 31 => l!(p << (b & 63)), 32 => r!(a >> (b & 31)), 33 => l!(p >> (b & 63)), 34 => r!((x >> (b & 31)) as u32), 35 => l!((p as i64 >> (b & 63)) as u64),
            36 => self.s[d] = ((1u32 << (a & 31)) - 1) << (b & 31), 37 => self.set64(d, ((1u64 << (a & 63)) - 1) << (b & 63)), 38 => self.s[d] = a.wrapping_mul(b),
            39 => { let (o, n) = (b & 31, b >> 16 & 127); r!(if n >= 32 { a >> o } else { a >> o & ((1 << n) - 1) }) }
            40 => { let (o, n) = (b & 31, b >> 16 & 127); r!(if n == 0 { 0 } else if o + n >= 32 { (x >> o) as u32 } else { ((a << (32 - o - n)) as i32 >> (32 - n)) as u32 }) }
            41 => { let (o, n) = (b & 63, b >> 16 & 127); l!(if n >= 64 { p >> o } else { p >> o & ((1 << n) - 1) }) }
            44 => r!(x.abs_diff(y)),
            _ => note(format!("shader instruction {op} (scalar, two operands) is not supported")),
        }
    }
    fn sopk(&mut self, op: u16, d: usize, k: i32) {
        let a = self.s[d];
        let (x, u) = (a as i32, k as u32 & 0xffff);
        match op {
            0 => self.s[d] = k as u32, 2 => if self.scc { self.s[d] = k as u32 },
            3..=14 => self.scc = match op { 3 => x == k, 4 => x != k, 5 => x > k, 6 => x >= k, 7 => x < k, 8 => x <= k, 9 => a == u, 10 => a != u, 11 => a > u, 12 => a >= u, 13 => a < u, _ => a <= u },
            15 => { let t = x.overflowing_add(k); self.s[d] = t.0 as u32; self.scc = t.1; } 16 => self.s[d] = x.wrapping_mul(k) as u32,
            18 => self.s[d] = 0, 19 | 21 => {}
            _ => note(format!("shader instruction {op} (scalar, constant) is not supported")),
        }
    }
    unsafe fn smrd(&mut self, op: u16, w: u32, lit: u32) {
        let (d, base) = ((w >> 15 & 127) as usize, (w >> 9 & 63) as usize * 2);
        let off = if w >> 8 & 1 == 1 { (w & 255) as u64 * 4 } else if w & 255 == 255 { lit as u64 * 4 } else { self.ssrc(w & 255, 0) as u64 } & !3;
        if op > 12 || (op & 7) > 4 { return; }
        let n = 1usize << (op & 7);
        let (at, limit) = if op < 8 { (self.get64(base), u64::MAX) } else {
            let (stride, records) = (self.s[base + 1] >> 16 & 0x3fff, self.s[base + 2] as u64);
            (self.get64(base) & 0xfff_ffff_ffff, records * stride.max(1) as u64)
        };
        if !self.guest.quiet && crate::raster::card::newer(at + off, n as u64 * 4) { crate::raster::card::settle(at + off, n as u64 * 4); }
        let whole = self.guest.ok(at + off, n as u64 * 4) && off + n as u64 * 4 <= limit;
        for i in 0..n.min(128 - d) {
            let o = off + i as u64 * 4;
            self.s[d + i] = if whole || (o + 4 <= limit && self.guest.ok(at + o, 4)) { ((at + o) as *const u32).read_unaligned() } else { 0 };
        }
    }
    fn mad64(&mut self, n: Inst) {
        let (w, x) = (n.w, n.x);
        let (a, b, c) = (self.src(x & 511, 0), self.src(x >> 9 & 511, 0), x >> 18 & 511);
        let (d, sdst, exec) = ((w & 255) as usize, (w >> 8 & 127) as usize, self.get64(EXEC));
        let (lo, hi) = if c >= 256 { (self.v[c as usize - 256], self.v[(c as usize - 255) & 255]) } else { let v = self.ssrc64(c, 0); ([v as u32; 64], [(v >> 32) as u32; 64]) };
        let mut carry = 0u64;
        for l in 0..64 {
            if exec >> l & 1 == 0 { continue; }
            let add = lo[l] as u64 | (hi[l] as u64) << 32;
            let (v, over) = if n.op == 374 { (a[l] as u64 * b[l] as u64).overflowing_add(add) } else { let (v, o) = (a[l] as i32 as i64 * b[l] as i32 as i64).overflowing_add(add as i64); (v as u64, o) };
            (self.v[d][l], self.v[(d + 1) & 255][l]) = (v as u32, (v >> 32) as u32);
            carry |= (over as u64) << l;
        }
        self.set64(sdst, carry);
    }
    fn shared(&mut self, n: Inst) {
        let (w, x, op) = (n.w, n.x, n.w >> 18 & 255);
        let [addr, d0, d1, dst] = [x & 255, x >> 8 & 255, x >> 16 & 255, x >> 24].map(|r| r as usize);
        let (o0, o1) = ((w & 255) as usize, (w >> 8 & 255) as usize);
        let exec = self.get64(EXEC);
        if self.lds.is_empty() { self.lds = vec![0; 16384]; }
        if op == 53 {
            let (how, from) = (o0 | o1 << 8, self.v[addr]);
            for l in (0..64).filter(|l| exec >> l & 1 == 1) {
                let s = if how >> 15 & 1 == 1 { l & !3 | how >> ((l & 3) * 2) & 3 } else { let i = l & 31; l & 32 | ((i & how & 31 | how >> 5 & 31) ^ how >> 10 & 31) };
                self.v[dst][l] = if exec >> s & 1 == 1 { from[s] } else { 0 };
            }
            return;
        }
        let (words, places, unit) = match op {
            13 | 54 => (1, 1, 1), 14 | 55 => (1, 2, 4), 15 | 56 => (1, 2, 256),
            77 | 118 => (2, 1, 1), 78 | 119 => (2, 2, 8), 79 | 120 => (2, 2, 512),
            0..=11 | 32..=43 => (1, 0, 1),
            _ => { note(format!("shared memory instruction {op:#x} is not supported")); return; }
        };
        let offs = if places == 2 { [o0 * unit, o1 * unit] } else { [o0 | o1 << 8, 0] };
        let reads = matches!(op, 54..=56 | 118..=120);
        for l in (0..64).filter(|l| exec >> l & 1 == 1) {
            let a = self.v[addr][l] as usize;
            if places == 0 {
                let i = a.wrapping_add(offs[0]) / 4;
                let Some(&old) = self.lds.get(i) else { if op >= 32 { self.v[dst][l] = 0; } continue };
                let v = self.v[d0][l];
                self.lds[i] = match op & 31 {
                    0 => old.wrapping_add(v), 1 => old.wrapping_sub(v), 2 => v.wrapping_sub(old), 3 => if old >= v { 0 } else { old + 1 }, 4 => if old == 0 || old > v { v } else { old - 1 },
                    5 => (old as i32).min(v as i32) as u32, 6 => (old as i32).max(v as i32) as u32, 7 => old.min(v), 8 => old.max(v), 9 => old & v, 10 => old | v, _ => old ^ v,
                };
                if op >= 32 { self.v[dst][l] = old; }
                continue;
            }
            for p in 0..places {
                for k in 0..words {
                    let i = a.wrapping_add(offs[p]) / 4 + k;
                    if reads { self.v[(dst + p * words + k) & 255][l] = self.lds.get(i).copied().unwrap_or(0); }
                    else { let v = self.v[(if p == 0 { d0 } else { d1 } + k) & 255][l]; if let Some(m) = self.lds.get_mut(i) { *m = v; } }
                }
            }
        }
    }
    unsafe fn atomic(&mut self, n: Inst) {
        use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
        let (w, x, op) = (n.w, n.x, n.op as u32);
        let r = (x >> 16 & 31) as usize * 4;
        let v: [u32; 4] = self.s[r..r + 4].try_into().unwrap();
        let (base, stride, records) = (v[0] as u64 | (v[1] as u64 & 0xfff) << 32, (v[1] >> 16 & 0x3fff) as u64, v[2] as u64);
        let (offen, idxen, back) = (w >> 12 & 1 == 1, w >> 13 & 1 == 1, w >> 14 & 1 == 1);
        let fixed = (w & 0xfff) as u64 + self.ssrc(x >> 24, 0) as u64;
        let (addr, data, exec) = ((x & 255) as usize, (x >> 8 & 255) as usize, self.get64(EXEC));
        let total = if stride == 0 { records } else { records * stride };
        self.guest.need(base, total.min(1 << 28), None);
        self.guest.stores(base, total);
        for l in (0..64).filter(|l| exec >> l & 1 == 1) {
            let idx = if idxen { self.v[addr][l] as u64 } else { 0 };
            let o = fixed + if offen { self.v[(addr + idxen as usize) & 255][l] as u64 } else { 0 } + idx * stride;
            let mut old = 0;
            if (stride == 0 || idx < records) && o + 4 <= total && (base + o) % 4 == 0 && self.guest.writable(base + o, 4) {
                let (m, v) = (&*((base + o) as *const AtomicU32), self.v[data][l]);
                old = match op {
                    48 => m.swap(v, SeqCst),
                    49 => m.compare_exchange(self.v[(data + 1) & 255][l], v, SeqCst, SeqCst).unwrap_or_else(|e| e),
                    50 => m.fetch_add(v, SeqCst), 51 => m.fetch_sub(v, SeqCst),
                    53 => m.try_update(SeqCst, SeqCst, |q| Some((q as i32).min(v as i32) as u32)).unwrap(), 54 => m.fetch_min(v, SeqCst),
                    55 => m.try_update(SeqCst, SeqCst, |q| Some((q as i32).max(v as i32) as u32)).unwrap(), 56 => m.fetch_max(v, SeqCst),
                    57 => m.fetch_and(v, SeqCst), 58 => m.fetch_or(v, SeqCst), _ => m.fetch_xor(v, SeqCst),
                };
            }
            if back { self.v[data][l] = old; }
        }
    }
    unsafe fn buffer(&mut self, n: Inst) {
        if n.f == F::Mubuf && matches!(n.op, 48..=51 | 53..=59) { return self.atomic(n); }
        let (w, x) = (n.w, n.x);
        let r = (x >> 16 & 31) as usize * 4;
        let v: [u32; 4] = self.s[r..r + 4].try_into().unwrap();
        let (base, stride, records) = (v[0] as u64 | (v[1] as u64 & 0xfff) << 32, (v[1] >> 16 & 0x3fff) as u64, v[2] as u64);
        let (offen, idxen) = (w >> 12 & 1 == 1, w >> 13 & 1 == 1);
        let fixed = (w & 0xfff) as u64 + self.ssrc(x >> 24, 0) as u64;
        let (addr, data) = ((x & 255) as usize, (x >> 8 & 255) as usize);
        let exec = self.get64(EXEC);
        let typed = n.f == F::Mtbuf;
        let op = n.op as u32;
        let (mut dfmt, mut nfmt) = if typed { (w >> 19 & 15, w >> 23 & 7) } else { (v[3] >> 15 & 15, v[3] >> 12 & 7) };
        let (count, writes, formatted) = match (typed, op) {
            (_, 0..=3) => (op + 1, false, true), (_, 4..=7) => (op - 3, true, true),
            (_, 8..=11) => (1, false, false), (_, 12) => (1, false, false), (_, 13) => (2, false, false), (_, 14) => (4, false, false), (_, 15) => (3, false, false),
            (_, 24 | 26 | 28) => (1, true, false), (_, 29) => (2, true, false), (_, 30) => (4, true, false), (_, 31) => (3, true, false),
            _ => { note(format!("shader buffer instruction {op:#x} is not supported")); return; }
        };
        if !formatted && w >> 14 & 1 == 1 {
            if let Some(ring) = &mut self.ring {
                for l in (0..64).filter(|l| exec >> l & 1 == 1) {
                    let o = (fixed + if offen { self.v[addr + idxen as usize][l] as u64 } else { 0 }) as usize;
                    for k in 0..count as usize {
                        let r = (data + k) & 255;
                        if writes { ring.write(o / 4 + k, l, self.v[r][l]); } else { self.v[r][l] = ring.read(o + k * if ring.stage == 1 { 256 } else { ring.most * 64 }); }
                    }
                }
                return;
            }
        }
        if !formatted { (dfmt, nfmt) = match op { 8 | 24 => (1, 4), 9 => (1, 5), 10 | 26 => (2, 4), 11 => (2, 5), _ => (4, 4) }; }
        let each = if formatted { texture::size(dfmt) } else { texture::size(dfmt) * count as u64 };
        if each == 0 { note(format!("buffer format {dfmt} is not supported")); return; }
        let total = if stride == 0 { records } else { records * stride };
        self.guest.need(base, total.min(1 << 28), None);
        if writes { self.guest.stores(base, total); }
        let whole = total > 0 && self.guest.ok(base, total);
        let wwhole = writes && whole && self.guest.writable(base, total);
        let formatted = formatted && !(writes && dfmt == 4 && matches!(nfmt, 4 | 5 | 7));
        for l in 0..64 {
            if exec >> l & 1 == 0 { continue; }
            let idx = if idxen { self.v[addr][l] as u64 } else { 0 };
            let o = fixed + if offen { self.v[addr + idxen as usize][l] as u64 } else { 0 } + idx * stride;
            let ok = (stride == 0 || idx < records) && o + each <= total.max(each) && (whole || self.guest.ok(base + o, each));
            let p = (base + o) as *mut u8;
            if writes {
                if !ok || !(wwhole || self.guest.writable(p as u64, each)) { continue; }
                if formatted { texture::store(p, dfmt, nfmt, std::array::from_fn(|k| if k < count as usize { fl(self.v[(data + k) & 255][l]) } else { 0.0 })); }
                else if each < 4 { std::ptr::copy_nonoverlapping(&self.v[data][l] as *const u32 as *const u8, p, each as usize); }
                else { for k in 0..(each / 4) as usize { (p as *mut u32).add(k).write_unaligned(self.v[(data + k) & 255][l]); } }
                continue;
            }
            if formatted {
                let t = if ok { texture::fetch(p, dfmt, nfmt) } else { [0; 4] };
                let one = if matches!(nfmt, 4 | 5) { 1 } else { 1f32.to_bits() };
                for k in 0..count as usize {
                    self.v[(data + k) & 255][l] = if typed { t[k] } else { match v[3] >> (k * 3) & 7 { 1 => one, s @ 4..=7 => t[s as usize - 4], _ => 0 } };
                }
            } else if each < 4 { self.v[data][l] = if ok { texture::fetch(p, dfmt, nfmt)[0] } else { 0 }; }
            else { for k in 0..count as usize { self.v[(data + k) & 255][l] = if ok { (p as *const u32).add(k).read_unaligned() } else { 0 }; } }
        }
    }
    unsafe fn image(&mut self, n: Inst) {
        let (w, x, op) = (n.w, n.x, n.op as u32);
        let (r, q) = ((x >> 16 & 31) as usize * 4, (x >> 21 & 31) as usize * 4);
        let mut t = [0u32; 8];
        t[..4].copy_from_slice(&self.s[r..r + 4]);
        if w >> 15 & 1 == 0 && r + 8 <= 128 { t[4..].copy_from_slice(&self.s[r + 4..r + 8]); }
        let img = Image::new(&t);
        if img.base != 0 { self.guest.need(img.base, img.pitch.max(img.w) as u64 * img.h.max(1) as u64 * texture::size(img.dfmt).max(1) * if img.kind == 11 { 6 } else { 1 } * img.depth.max(1) as u64 * 2, Some(&img)); }
        let (dmask, data) = (w >> 8 & 15, (x >> 8 & 255) as usize);
        let mut a = (x & 255) as usize;
        let exec = self.get64(EXEC);
        let mut res = [[0u32; 64]; 4];
        if !texture::known(img.dfmt) && img.base != 0 { note(format!("texture format {} is not supported ({img:?})", img.dfmt)); }
        if texture::macro_tiled(img.tiling) && img.base != 0 { note(format!("texture layout {} is only approximated ({}x{} format {})", img.tiling, img.w, img.h, img.dfmt)); }
        match op {
            0 | 1 => {
                let array = matches!(img.kind, 10 | 11 | 13);
                let mut held: Option<(u32, u32, Level)> = None;
                for l in 0..64 {
                    if exec >> l & 1 == 0 { continue; }
                    let g = |k: usize| self.v[(a + k) & 255][l];
                    let layer = if array { g(2) } else { 0 };
                    if img.kind == 10 && layer >= img.depth { continue; }
                    let mip = if op == 1 { g(if array { 3 } else { 2 }) } else { 0 };
                    let (px, py) = (g(0), if img.kind == 8 { 0 } else { g(1) });
                    let (mip, lay) = (img.first + mip, img.layer + layer);
                    if !matches!(&held, Some(h) if h.0 == mip && h.1 == lay) { held = Some((mip, lay, Level::new(&mut self.guest, &img, mip, lay))); }
                    let lv = &held.as_ref().unwrap().2;
                    let c = lv.load(&mut self.guest, px, py);
                    for k in 0..4 { res[k][l] = c[k]; }
                }
            }
            8 | 9 => {
                let array = matches!(img.kind, 10 | 11 | 13);
                let mut held: Option<(u32, u32, Level)> = None;
                for l in 0..64 {
                    if exec >> l & 1 == 0 { continue; }
                    let g = |k: usize| self.v[(a + k) & 255][l];
                    let layer = if array { g(2) } else { 0 };
                    if img.kind == 10 && layer >= img.depth { continue; }
                    let mip = if op == 9 { g(if array { 3 } else { 2 }) } else { 0 };
                    let (px, py) = (g(0), if img.kind == 8 { 0 } else { g(1) });
                    let (mip, lay) = (img.first + mip, img.layer + layer);
                    if !matches!(&held, Some(h) if h.0 == mip && h.1 == lay) { held = Some((mip, lay, Level::new(&mut self.guest, &img, mip, lay))); }
                    let mut c = [0u32; 4];
                    let mut k = 0;
                    for (i, v) in c.iter_mut().enumerate() { if dmask >> i & 1 == 1 { *v = self.v[(data + k) & 255][l]; k += 1; } }
                    held.as_ref().unwrap().2.put(px, py, c);
                }
                return;
            }
            14 => for l in 0..64 {
                let m = self.v[a][l];
                for (k, v) in [(img.w >> m).max(1), (img.h >> m).max(1), img.depth, img.last - img.first.min(img.last) + 1].into_iter().enumerate() { res[k][l] = v; }
            },
            32..=63 | 64..=95 => {
                let s = Sampler::new(&self.s[q..q + 4].try_into().unwrap());
                let gather = op >= 64;
                let kind = op & 7;
                let off = if op >> 4 & 1 == 1 { a += 1; Some(self.v[a - 1]) } else { None };
                let bias = if matches!(kind, 5 | 6) { a += 1; Some(self.v[a - 1]) } else { None };
                let compare = if op >> 3 & 1 == 1 { a += 1; Some(self.v[a - 1]) } else { None };
                let dims = match img.kind { 8 | 12 => 1, 10 | 11 => 3, _ => 2 };
                let given = if matches!(kind, 2 | 3) { a += dims * 2; Some(a - dims * 2) } else { None };
                let (u, v) = (self.v[a], if dims == 1 { [0; 64] } else { self.v[(a + 1) & 255] });
                let third = matches!(img.kind, 10 | 11 | 12 | 13);
                let layer = if third { self.v[(a + if img.kind == 12 { 1 } else { 2 }) & 255] } else { [0; 64] };
                let cube = if img.kind == 11 { 1.0 } else { 0.0 };
                let lod_at = a + dims.min(2) + third as usize;
                let wants = s.mag != s.min || (s.mips && img.last > img.first);
                let mut held: Option<(u32, u32, Level)> = None;
                if !wants && !gather && !third && off.is_none() && compare.is_none() && dims == 2 {
                    let lv = Level::new(&mut self.guest, &img, img.first, img.layer);
                    if let Some(all) = lv.sample_all(&s, &u, &v, exec, s.mag) {
                        let mut k = 0;
                        for (i, r) in all.iter().enumerate() { if dmask >> i & 1 == 1 { self.put((data + k) & 255, r); k += 1; } }
                        return;
                    }
                }
                if let Some(o) = off.filter(|_| !wants && !gather && !third && compare.is_none() && dims == 2) {
                    let lv = Level::new(&mut self.guest, &img, img.first, img.layer);
                    let mut c = [[0u32; 64]; 2];
                    for l in 0..64 {
                        let part = |b: u32| (((o[l] >> b) << 26) as i32 >> 26) as f32;
                        c[0][l] = (fl(u[l]) + part(0) / lv.w as f32).to_bits();
                        c[1][l] = (fl(v[l]) + part(8) / lv.h as f32).to_bits();
                    }
                    if let Some(all) = lv.sample_all(&s, &c[0], &c[1], exec, s.mag) {
                        let mut k = 0;
                        for (i, r) in all.iter().enumerate() { if dmask >> i & 1 == 1 { self.put((data + k) & 255, r); k += 1; } }
                        return;
                    }
                }
                if PROFILE { note(format!("slow sample {op:#x} wants {wants} format {} {} kind {} {}x{} mips {}-{} sampler {:x?} ", img.dfmt, img.nfmt, img.kind, img.w, img.h, img.first, img.last, &self.s[q..q + 4])); }
                for quad in (0..64).step_by(4) {
                    if exec >> quad & 15 == 0 { continue; }
                    let (fw, fh) = if s.lo == s.hi && s.hi == 0.0 { (0.0, 0.0) } else { (img.w as f32, img.h as f32) };
                    let auto = match given {
                        None if wants && kind != 7 && kind != 4 => {
                            let dd = |c: &Lanes, o: usize, n: f32| (fl(c[quad + o]) - fl(c[quad])) * n;
                            let (a, b, c, d) = (dd(&u, 1, fw), dd(&v, 1, fh), dd(&u, 2, fw), dd(&v, 2, fh));
                            0.5 * (a * a + b * b).max(c * c + d * d).log2()
                        }
                        _ => 0.0,
                    };
                    for l in quad..quad + 4 {
                        if exec >> l & 1 == 0 { continue; }
                        let mut lod = match kind { 7 => 0.0, 4 => fl(self.v[lod_at & 255][l]), _ => auto };
                        if let Some(g) = given {
                            let d = |k: usize, n: f32| fl(self.v[(g + k) & 255][l]) * n;
                            lod = 0.5 * (d(0, fw).powi(2) + d(1, fh).powi(2)).max(d(dims, fw).powi(2) + d(dims + 1, fh).powi(2)).log2();
                        }
                        if kind != 7 { lod += s.bias + bias.map_or(0.0, |b| fl(b[l])); }
                        lod = lod.clamp(s.lo, s.hi.max(s.lo));
                        if lod.is_nan() { lod = 0.0; }
                        let mip = img.first + if s.mips { (lod + 0.5) as u32 } else { 0 };
                        let lay = img.layer + if third { (fl(layer[l]) * if img.kind == 10 { img.depth as f32 } else { 1.0 } + if img.kind == 10 { 0.0 } else { 0.5 }).max(0.0) as u32 } else { 0 };
                        let lay = if img.kind == 11 { let f = lay - img.layer; (img.layer + f / 8) * 6 + f % 8 } else { lay };
                        if !matches!(&held, Some(h) if h.0 == mip && h.1 == lay) { held = Some((mip, lay, Level::new(&mut self.guest, &img, mip, lay))); }
                        let lv = &held.as_ref().unwrap().2;
                        let (mut fu, mut fv) = (fl(u[l]) - cube, fl(v[l]) - cube);
                        if let Some(o) = &off { let o = |b: u32| (((o[l] >> b) << 26) as i32 >> 26) as f32; fu += o(0) / lv.w as f32; fv += o(8) / lv.h as f32; }
                        if gather {
                            let k = dmask.trailing_zeros() as usize & 3;
                            for (i, (dx, dy)) in [(-0.5, 0.5), (0.5, 0.5), (0.5, -0.5), (-0.5, -0.5)].into_iter().enumerate() {
                                res[i][l] = lv.sample(&mut self.guest, &s, fu + dx / lv.w as f32, fv + dy / lv.h as f32, false)[k];
                            }
                            continue;
                        }
                        let c = lv.sample(&mut self.guest, &s, fu, fv, if lod <= 0.0 { s.mag } else { s.min });
                        for k in 0..4 { res[k][l] = c[k]; }
                        if let Some(z) = &compare { note("shadow texture comparisons are simplified".into()); res[0][l] = if fl(z[l]) <= fl(c[0]) { 1f32 } else { 0.0 }.to_bits(); }
                    }
                }
            }
            0x60 => {
                let s = Sampler::new(&self.s[q..q + 4].try_into().unwrap());
                for quad in (0..64).step_by(4) {
                    let dd = |k: usize, o: usize, n: u32| { let c = &self.v[(a + k) & 255]; (fl(c[quad + o]) - fl(c[quad])) * n as f32 };
                    let lod = 0.5 * (dd(0, 1, img.w).powi(2) + dd(1, 1, img.h).powi(2)).max(dd(0, 2, img.w).powi(2) + dd(1, 2, img.h).powi(2)).log2() + s.bias;
                    let used = lod.max(s.lo).min(s.hi.max(s.lo)).min((img.last.max(img.first) - img.first) as f32);
                    for l in quad..quad + 4 { res[0][l] = used.to_bits(); res[1][l] = lod.to_bits(); }
                }
            }
            _ => { note(format!("shader image instruction {op:#x} is not supported")); return; }
        }
        let mut k = 0;
        let mask = if op >= 64 && op < 96 { 15 } else { dmask };
        for (i, v) in res.iter().enumerate() { if mask >> i & 1 == 1 { self.put((data + k) & 255, v); k += 1; } }
    }
}
#[inline(always)] fn un16(v: f32) -> u32 { (v.clamp(0.0, 1.0) * 65535.0 + 0.5) as u32 }
#[inline(always)] fn sn16(v: f32) -> u32 { (v.clamp(-1.0, 1.0) * 32767.0).round() as i32 as u32 }
fn class(v: u32) -> u32 {
    let f = fl(v);
    let s = v >> 31 == 1;
    use std::num::FpCategory::*;
    match (f.classify(), s) { (Nan, _) => 3, (Infinite, true) => 4, (Normal, true) => 8, (Subnormal, true) => 16, (Zero, true) => 32, (Zero, _) => 64, (Subnormal, _) => 128, (Normal, _) => 256, (Infinite, _) => 512 }
}
fn cube(what: u32, x: f32, y: f32, z: f32) -> f32 {
    let (ax, ay, az) = (x.abs(), y.abs(), z.abs());
    let (face, s, t, m) = if az >= ax && az >= ay { if z < 0.0 { (5.0, -x, -y, z) } else { (4.0, x, -y, z) } }
        else if ay >= ax { if y < 0.0 { (3.0, x, -z, y) } else { (2.0, x, z, y) } }
        else if x < 0.0 { (1.0, z, -y, x) } else { (0.0, -z, -y, x) };
    [face, s, t, m * 2.0][what as usize]
}
