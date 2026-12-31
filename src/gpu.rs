use crate::{log, mem};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::time::Instant;

const PS_ADDR: u32 = 0x2c08;
const VS_ADDR: u32 = 0x2c48;
const CB0_BASE: u32 = 0xa318;
const CB0_INFO: u32 = 0xa31c;

struct Regs(Box<[u32]>);
impl Default for Regs { fn default() -> Regs { Regs(vec![0; 0x20000].into()) } }
impl Regs {
    #[inline(always)] fn get(&self, r: u32) -> u32 { self.0.get(r as usize).copied().unwrap_or(0) }
    fn set(&mut self, r: u32, v: u32) { if let Some(x) = self.0.get_mut(r as usize) { *x = v; } }
}
#[derive(Default)]
pub struct Gpu { looked: std::collections::HashSet<u64>, rest: Vec<(u64, u64)>, tally: BTreeMap<String, u64>, regs: Regs, seen: BTreeSet<String>, known: std::collections::HashSet<(u8, u64, u64, u64), std::hash::BuildHasherDefault<crate::gcn::Hash>>, unknown: BTreeSet<u8>, pub draws: u64, pub dispatches: u64, instances: u32, index_type: u32, index_base: u64, indirect: u64, queue: u64 }
pub static GPU: Mutex<Option<Gpu>> = Mutex::new(None);
pub static TRACE_NOW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn tracing() -> bool { trace_frame() }
static TRACING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[inline(always)]
fn trace_frame() -> bool { TRACING.load(std::sync::atomic::Ordering::Relaxed) }
fn trace_now() -> bool {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static AT: AtomicU64 = AtomicU64::new(u64::MAX);
    static UNTIL: Mutex<Option<Instant>> = Mutex::new(None);
    if TRACE_NOW.swap(false, Relaxed) { AT.store(crate::videoout::FLIPS.load(Relaxed) + 1, Relaxed); *UNTIL.lock().unwrap() = Some(Instant::now() + std::time::Duration::from_millis(250)); }
    if UNTIL.lock().unwrap().is_some_and(|u| Instant::now() < u) { return true; }
    static SECS: std::sync::OnceLock<Option<(Instant, u64)>> = std::sync::OnceLock::new();
    let flips = crate::videoout::FLIPS.load(Relaxed);
    if AT.load(Relaxed) == u64::MAX {
        let v = std::env::var("ORBIT4_FRAME").unwrap_or_default();
        if v == "first" { return flips < 3; }
        match v.strip_prefix('t') {
            Some(t) => {
                let s = SECS.get_or_init(|| t.parse().ok().map(|t| (Instant::now(), t)));
                match s { Some((from, t)) if from.elapsed().as_secs() >= *t => AT.store(flips + 1, Relaxed), Some(_) => return false, None => AT.store(0, Relaxed) }
            }
            None => AT.store(v.parse().unwrap_or(0), Relaxed),
        }
    }
    let at = AT.load(Relaxed);
    at != 0 && (at..at + 3).contains(&flips)
}

unsafe fn w32(p: u64, v: u32) { if mem::writable(p, 4) { (p as *mut u32).write_unaligned(v); } }
unsafe fn w64(p: u64, v: u64) { if mem::writable(p, 8) { (p as *mut u64).write_unaligned(v); } }
pub fn clock() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64 / 10 + 1
}

static SHOWN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static MARKS: Mutex<BTreeMap<u64, u32>> = Mutex::new(BTreeMap::new());
static BELL: (Mutex<()>, std::sync::Condvar) = (Mutex::new(()), std::sync::Condvar::new());
static WAITING: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
fn ring() {
    std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
    if WAITING.load(std::sync::atomic::Ordering::SeqCst) > 0 { drop(BELL.0.lock().unwrap()); BELL.1.notify_all(); }
}
#[allow(clippy::type_complexity)]
static PAST: Mutex<BTreeMap<u64, std::collections::VecDeque<(u64, u32, u32)>>> = Mutex::new(BTreeMap::new());
thread_local! {
    static WAS: std::cell::Cell<[u32; 2]> = const { std::cell::Cell::new([0; 2]) };
    pub static DUE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}
unsafe fn before(to: u64) { if mem::readable(to, 8) { WAS.with(|w| w.set(std::ptr::read_volatile(to as *const [u32; 2]))); } }
fn passed(at: u64, due: u64, test: &dyn Fn(u32) -> bool) -> Option<u64> {
    let (handed, mut now) = HANDED_WITH.with(|h| { let h = h.borrow(); (h.0, h.1.iter().find(|x| x.0 == at).map(|x| x.1)) });
    let p = PAST.lock().unwrap();
    let mut late = false;
    for &(t, was, is) in p.get(&at).into_iter().flatten() {
        if t <= handed { continue; }
        if t > due {
            if !late { late = true; if now.is_some_and(test) { return Some(due); } }
            if test(was) { return Some(due); }
            if test(is) { return Some(t); }
        }
        now = Some(is);
    }
    (!late && now.is_some_and(test)).then_some(due)
}
thread_local! {
    pub static HANDED_WITH: std::cell::RefCell<(u64, Vec<(u64, u32)>)> = const { std::cell::RefCell::new((0, Vec::new())) };
}
pub unsafe fn waited_for(at: u64, dwords: u64, depth: u32, out: &mut Vec<(u64, u32)>) {
    if depth > 4 || dwords == 0 || dwords > 1 << 22 || !mem::readable(at, dwords * 4) { return; }
    let w = std::slice::from_raw_parts(at as *const u32, dwords as usize);
    let mut i = 0;
    while i < w.len() {
        let h = w[i];
        if h == ONE_WORD_NOP { i += 1; continue; }
        if h >> 30 != 3 { i += if h >> 30 == 0 { (h >> 16 & 0x3fff) as usize + 2 } else { 1 }; continue; }
        let n = (h >> 16 & 0x3fff) as usize + 1;
        if i + 1 + n > w.len() { return; }
        let a = &w[i + 1..i + 1 + n];
        i += 1 + n;
        let addr = |k: usize| a[k] as u64 | (a[k + 1] as u64 & 0xffff) << 32;
        match (h >> 8) as u8 {
            0x3c if n >= 5 && a[0] >> 4 & 1 == 1 => { let to = addr(1) & !3; if !out.iter().any(|x| x.0 == to) && mem::readable(to, 4) { out.push((to, std::ptr::read_volatile(to as *const u32))); } }
            0x3f | 0x33 if n >= 3 => waited_for(addr(0), a[2] as u64 & 0xf_ffff, depth + 1, out),
            _ => {}
        }
    }
}
unsafe fn remember(to: u64, n: u64) {
    if !mem::readable(to, n.min(8)) { return; }
    let (now, was) = (clock(), WAS.with(|w| w.get()));
    let mut p = PAST.lock().unwrap();
    if p.len() > 8192 { p.clear(); }
    for i in 0..n.div_ceil(4).min(2) {
        let v = p.entry(to + i * 4).or_default();
        if v.len() >= 40 { v.pop_front(); }
        v.push_back((now, was[i as usize], std::ptr::read_volatile((to + i * 4) as *const u32)));
    }
}
unsafe fn mark(to: u64, n: u64) {
    if !mem::readable(to, 4) { return; }
    remember(to, n);
    { let mut m = MARKS.lock().unwrap(); if m.len() > 4096 { m.clear(); } m.insert(to, std::ptr::read_volatile(to as *const u32)); }
    crate::raster::card::touched(to, n);
    ring();
}
fn done_at() -> u64 {
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let (now, from) = (clock(), SHOWN.load(std::sync::atomic::Ordering::Relaxed));
    let at = from + now.saturating_sub(from) / 8;
    LAST.fetch_max(at, std::sync::atomic::Ordering::Relaxed).max(at)
}

static TURN: Mutex<bool> = Mutex::new(false);
static TURN_FREE: std::sync::Condvar = std::sync::Condvar::new();
fn take_turn() { let mut t = TURN.lock().unwrap(); while *t { t = TURN_FREE.wait(t).unwrap(); } *t = true; }
fn end_turn() { *TURN.lock().unwrap() = false; TURN_FREE.notify_one(); }
static COMPUTE: Mutex<BTreeMap<u64, Gpu>> = Mutex::new(BTreeMap::new());

thread_local! {
    pub static MAY_WAIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
static LONG: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static STEP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
fn patience() -> u64 {
    let (now, long, step) = (ticks(), LONG.load(std::sync::atomic::Ordering::SeqCst), STEP.load(std::sync::atomic::Ordering::SeqCst));
    let held = if step != 0 && now > step && is_long(now - step) { now - step } else { 0 };
    now.saturating_sub(long + held)
}
fn is_long(t: u64) -> bool { t > 80_000_000 }
unsafe fn wait_memory(a: &[u32]) {
    let get = |i: usize| a.get(i).copied().unwrap_or(0);
    if get(0) >> 4 & 1 == 0 || !MAY_WAIT.with(|w| w.get()) { return; }
    let (at, want, mask, how) = ((get(1) as u64 | (get(2) as u64 & 0xffff) << 32) & !3, get(3), get(4), get(0) & 7);
    if !mem::readable(at, 4) { return; }
    let test = |v: u32| { let v = v & mask; match how { 0 => true, 1 => v < want, 2 => v <= want, 3 => v == want, 4 => v != want, 5 => v >= want, _ => v > want } };
    let done = || test(std::ptr::read_volatile(at as *const u32));
    let due = DUE.with(|d| d.get());
    let came = || match passed(at, due, &test) { Some(t) => { DUE.with(|d| d.set(t.max(due))); true } None => false };
    if done() || came() { came(); return; }
    end_turn();
    crate::videoout::stalled(true);
    struct Back;
    impl Drop for Back { fn drop(&mut self) { crate::videoout::stalled(false); take_turn(); } }
    let _back = Back;
    let began = patience();
    while !done() && !came() {
        if patience().saturating_sub(began) as f64 * tick_length() >= 2e9 {
            static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            if SAID.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 20 { log!("gpu: gave up waiting for {at:#x} (function {how}, {want:#x} under mask {mask:#x}, value {:#x})", std::ptr::read_volatile(at as *const u32)); }
            return;
        }
        WAITING.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
        let g = BELL.0.lock().unwrap();
        if !done() { drop(BELL.1.wait_timeout(g, std::time::Duration::from_micros(500))); }
        WAITING.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
    if !came() { DUE.with(|d| d.set(clock())); }
}
pub fn keeping() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("ORBIT4_KEEP").is_some())
}
pub fn tallying() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("ORBIT4_DRAWS").is_some())
}
pub fn summary(frames: u64) {
    let t = GPU.lock().unwrap().as_mut().map(|g| std::mem::take(&mut g.tally)).unwrap_or_default();
    let mut v: Vec<_> = t.into_iter().collect();
    v.sort_by_key(|x| std::cmp::Reverse(x.1));
    log!("gpu: draws per frame over {frames} frames ({} kinds):", v.len());
    for (k, n) in v.iter().take(25) { log!("   {:.1} x {k}", *n as f64 / frames.max(1) as f64); }
    let sk = std::mem::take(&mut *crate::raster::SKIPPED.lock().unwrap());
    for (k, n) in sk.iter() { log!("   skipped {:.1} x {k}", *n as f64 / frames.max(1) as f64); }
}
pub static TIMES: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];
pub static BY_PACKET: [std::sync::atomic::AtomicU64; 0x108] = [const { std::sync::atomic::AtomicU64::new(0) }; 0x108];
#[inline(always)]
pub fn ticks() -> u64 { unsafe { std::arch::x86_64::_rdtsc() } }
pub fn tick_length() -> f64 {
    static FROM: std::sync::OnceLock<(u64, Instant)> = std::sync::OnceLock::new();
    let from = FROM.get_or_init(|| { let f = (ticks(), Instant::now()); std::thread::sleep(std::time::Duration::from_millis(5)); f });
    from.1.elapsed().as_nanos() as f64 / (ticks() - from.0).max(1) as f64
}
struct Spent(usize, Instant);
impl Drop for Spent { fn drop(&mut self) { spent(self.0, self.1); } }
fn spent(i: usize, from: Instant) { TIMES[i].fetch_add(from.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed); }
struct CeSync { ce: u64, de: u64, ce_done: bool, de_done: bool }
pub static PACKET: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static CE_SYNC: Mutex<CeSync> = Mutex::new(CeSync { ce: 0, de: 0, ce_done: true, de_done: true });
static CE_MOVED: std::sync::Condvar = std::sync::Condvar::new();
static CE_RAM: Mutex<Vec<u32>> = Mutex::new(Vec::new());
const CE_RAM_DWORDS: usize = 0x3000;
pub static CE_USED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub unsafe fn run_pair(dcb: (u64, u64), ccb: Option<(u64, u64)>) {
    let Some((cat, cdw)) = ccb else { return run(dcb.0, dcb.1) };
    CE_USED.store(true, std::sync::atomic::Ordering::Relaxed);
    { let mut s = CE_SYNC.lock().unwrap(); *s = CeSync { ce: 0, de: 0, ce_done: false, de_done: false }; }
    static FIRST: std::sync::Once = std::sync::Once::new();
    FIRST.call_once(|| log!("gpu: running a constant engine stream ({cdw} dwords at {cat:#x})"));
    std::thread::scope(|sc| {
        sc.spawn(move || {
            { let mut r = CE_RAM.lock().unwrap(); if r.len() < CE_RAM_DWORDS { r.resize(CE_RAM_DWORDS, 0); } }
            ce_run(cat, cdw, 0);
            let mut s = CE_SYNC.lock().unwrap(); s.ce_done = true; CE_MOVED.notify_all();
        });
        run(dcb.0, dcb.1);
        let mut s = CE_SYNC.lock().unwrap(); s.de_done = true; CE_MOVED.notify_all();
    });
}
const ONE_WORD_NOP: u32 = 0xffff_1000;
unsafe fn ce_run(at: u64, dwords: u64, depth: u32) {
    if depth > 4 || dwords == 0 || dwords > 1 << 22 || !mem::readable(at, dwords * 4) { return; }
    let w = std::slice::from_raw_parts(at as *const u32, dwords as usize);
    let mut i = 0;
    while i < w.len() {
        let h = w[i];
        if h == ONE_WORD_NOP { i += 1; continue; }
        if h >> 30 != 3 { i += if h >> 30 == 0 { (h >> 16 & 0x3fff) as usize + 2 } else { 1 }; continue; }
        let n = (h >> 16 & 0x3fff) as usize + 1;
        if i + 1 + n > w.len() { return; }
        let a = &w[i + 1..i + 1 + n];
        i += 1 + n;
        let arg = |k: usize| a.get(k).copied().unwrap_or(0);
        let addr = |k: usize| arg(k) as u64 | (arg(k + 1) as u64 & 0xffff) << 32;
        match (h >> 8) as u8 {
            0x80 => {
                let (from, cnt, off) = (addr(0) & !3, (arg(2) & 0x7fff) as usize, (arg(3) & 0xffff) as usize / 4);
                if off + cnt <= CE_RAM_DWORDS && mem::readable(from, cnt as u64 * 4) {
                    CE_RAM.lock().unwrap()[off..off + cnt].copy_from_slice(std::slice::from_raw_parts(from as *const u32, cnt));
                }
            }
            0x81 => {
                let off = (arg(0) & 0xffff) as usize / 4;
                let d = &a[1..];
                if off + d.len() <= CE_RAM_DWORDS { CE_RAM.lock().unwrap()[off..off + d.len()].copy_from_slice(d); }
            }
            0x83 => {
                let (off, cnt, to) = ((arg(0) & 0xffff) as usize / 4, (arg(1) & 0x7fff) as usize, addr(2) & !3);
                if off + cnt <= CE_RAM_DWORDS && mem::writable_bytes(to, cnt as u64 * 4) {
                    std::ptr::copy_nonoverlapping(CE_RAM.lock().unwrap()[off..].as_ptr(), to as *mut u32, cnt);
                }
            }
            0x84 => { let mut s = CE_SYNC.lock().unwrap(); s.ce += 1; CE_MOVED.notify_all(); }
            0x88 => {
                let diff = arg(0).max(1) as u64;
                let mut s = CE_SYNC.lock().unwrap();
                while !s.de_done && s.ce.saturating_sub(s.de) >= diff { s = CE_MOVED.wait(s).unwrap(); }
            }
            0x89 => { let mut s = CE_SYNC.lock().unwrap(); s.ce = arg(0) as u64 | (arg(1) as u64) << 32; s.de = s.ce; CE_MOVED.notify_all(); }
            0x33 | 0x3f => ce_run(addr(0) & !3, arg(2) as u64 & 0xf_ffff, depth + 1),
            _ => {}
        }
    }
}
pub static RUNS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
pub unsafe fn run(at: u64, dwords: u64) { run_on(0, at, dwords) }
pub unsafe fn run_on(queue: u64, at: u64, dwords: u64) {
    take_turn();
    RUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    TRACING.store(trace_now(), std::sync::atomic::Ordering::Relaxed);
    let t = Instant::now();
    crate::raster::card::begun();
    if queue == 0 { GPU.lock().unwrap().get_or_insert_with(Gpu::default).buffer(at, dwords, 0); } else {
        let mut g = COMPUTE.lock().unwrap().remove(&queue).unwrap_or_default();
        g.queue = queue;
        g.buffer(at, dwords, 0);
        COMPUTE.lock().unwrap().insert(queue, g);
    }
    spent(0, t);
    end_turn();
}

impl Gpu {
    fn reg(&self, r: u32) -> u32 { self.regs.get(r) }
    unsafe fn buffer(&mut self, at: u64, dwords: u64, depth: u32) {
        if depth > 4 || dwords == 0 || dwords > 1 << 22 || !mem::readable(at, dwords * 4) { return; }
        let w = std::slice::from_raw_parts(at as *const u32, dwords as usize);
        let mut i = 0;
        self.rest.truncate(depth as usize);
        self.rest.push((0, 0));
        while i < w.len() {
            let h = w[i];
            match h >> 30 {
                _ if h == ONE_WORD_NOP => i += 1,
                3 => {
                    let n = (h >> 16 & 0x3fff) as usize + 1;
                    if i + 1 + n > w.len() { return; }
                    self.rest.truncate(depth as usize + 1);
                    self.rest[depth as usize] = (at + (i + 1 + n) as u64 * 4, dwords - (i + 1 + n) as u64);
                    self.packet((h >> 8) as u8, &w[i + 1..i + 1 + n], depth);
                    i += 1 + n;
                }
                0 => i += (h >> 16 & 0x3fff) as usize + 2,
                _ => i += 1,
            }
        }
    }
    unsafe fn look_ahead(&mut self, cs: u64, groups: [u32; 3], indirect: Option<u64>) {
        if !self.looked.insert(cs) || crate::shaders::play_now() { return; }
        let regs = &self.regs;
        if !crate::raster::look_ahead(&|r| regs.get(r), cs, groups, indirect) { return; }
        let (mut regs, mut left, mut found) = (Regs(self.regs.0.clone()), 1 << 20, 0);
        let coming: Vec<(u64, u64)> = self.rest.iter().rev().copied().chain(crate::videoout::coming()).collect();
        for (at, n) in coming { self.look_through(&mut regs, at, n, 0, &mut left, &mut found); }
        if found > 0 { log!("gpu: {found} more long programs begun ahead of their turn"); }
    }
    unsafe fn look_through(&mut self, regs: &mut Regs, at: u64, dwords: u64, depth: u32, left: &mut u64, found: &mut u32) {
        if depth > 4 || dwords == 0 || dwords > *left || !mem::readable(at, dwords * 4) { return; }
        *left -= dwords;
        let w = std::slice::from_raw_parts(at as *const u32, dwords as usize);
        let mut i = 0;
        while i < w.len() {
            let h = w[i];
            if h == ONE_WORD_NOP || h >> 30 == 1 || h >> 30 == 2 { i += 1; continue; }
            let n = (h >> 16 & 0x3fff) as usize + 1;
            if i + 1 + n > w.len() { return; }
            let a = &w[i + 1..i + 1 + n];
            i += 1 + n;
            if h >> 30 == 0 { continue; }
            match (h >> 8) as u8 {
                op @ (0x68 | 0x76) => { let base = if op == 0x68 { 0x2000 } else { 0x2c00 }; for (i, v) in a[1..].iter().enumerate() { regs.set(base + (a[0] & 0xffff) + i as u32, *v); } }
                0x3f | 0x33 if a.len() >= 3 => self.look_through(regs, a[0] as u64 | (a[1] as u64 & 0xffff) << 32, a[2] as u64 & 0xf_ffff, depth + 1, left, found),
                op @ (0x15 | 0x16) => {
                    let cs = (regs.get(0x2e0c) as u64 | (regs.get(0x2e0d) as u64 & 0xff) << 32) << 8;
                    if !self.looked.insert(cs) { continue; }
                    let (groups, indirect) = if op == 0x15 && a.len() >= 3 { ([a[0], a[1], a[2]], None) } else { ([1; 3], Some(0)) };
                    if crate::raster::look_ahead(&|r| regs.get(r), cs, groups, indirect) { *found += 1; }
                }
                _ => {}
            }
        }
    }
    unsafe fn packet(&mut self, op: u8, a: &[u32], depth: u32) {
        if matches!(op, 0x3f | 0x33) { return self.packet_inner(op, a, depth); }
        let t = ticks();
        let key = if matches!(op, 0x27 | 0x2d | 0x35) { 0x100 | (self.reg(0xa202) >> 4 & 7) } else { op as u32 };
        if op != 0x3c { STEP.store(t, std::sync::atomic::Ordering::SeqCst); }
        self.packet_inner(op, a, depth);
        if op != 0x3c {
            let took = ticks().saturating_sub(t);
            if is_long(took) { LONG.fetch_add(took, std::sync::atomic::Ordering::SeqCst); }
            STEP.store(0, std::sync::atomic::Ordering::SeqCst);
        }
        BY_PACKET[key as usize].fetch_add(ticks().saturating_sub(t), std::sync::atomic::Ordering::Relaxed);
    }
    unsafe fn packet_inner(&mut self, op: u8, a: &[u32], depth: u32) {
        let addr = |lo: usize| a.get(lo).copied().unwrap_or(0) as u64 | (a.get(lo + 1).copied().unwrap_or(0) as u64 & 0xffff) << 32;
        let arg = |i: usize| a.get(i).copied().unwrap_or(0);
        if trace_frame() && !matches!(op, 0x10 | 0x69 | 0x76 | 0x68 | 0x79) { log!("frame trace: packet {op:#x} {:x?} on {}", &a[..a.len().min(8)], self.queue); }
        if tallying() && std::env::var_os("ORBIT4_PACKETS").is_some() {
            *self.tally.entry(format!("packet {op:#x}")).or_default() += 1;
            if op == 0x50 { *self.tally.entry(format!("copy {:#x} -> {:#x}, {:#x} bytes, control {:#x}", addr(1), addr(3), arg(5) & 0x1f_ffff, arg(0))).or_default() += 1; }
        }
        PACKET.store(op as u32, std::sync::atomic::Ordering::Relaxed);
        match op {
            0x68 | 0x69 | 0x76 | 0x79 => {
                let base = match op { 0x68 => 0x2000, 0x69 => 0xa000, 0x76 => 0x2c00, _ => 0xc000 };
                for (i, v) in a[1..].iter().enumerate() { self.regs.set(base + (a[0] & 0xffff) + i as u32, *v); }
            }
            0x12 => self.regs.0[0xa000..0xb000].fill(0),
            0x2f => self.instances = arg(0),
            0x11 => if arg(0) & 15 == 1 { self.indirect = addr(1) & !7; },
            0x16 => {
                let at = if self.queue != 0 && a.len() >= 3 { addr(0) & !3 } else { self.indirect + arg(0) as u64 };
                if crate::raster::card::newer(at, 12) {
                    self.look_ahead(self.shader(0x2e0c), [1; 3], Some(at));
                    let (s, regs) = (self.shader(0x2e0c), &self.regs);
                    let t = Instant::now();
                    let ran = crate::raster::dispatch_from(&|r| regs.get(r), s, at);
                    spent(1, t);
                    if ran { return; }
                }
                crate::raster::card::settle(at, 12);
                if trace_frame() && mem::readable(at, 12) { log!("frame trace:   sizes at {at:#x} from memory: {:?}", *(at as *const [u32; 3])); }
                if mem::readable(at, 12) { let n: [u32; 3] = std::array::from_fn(|i| ((at + i as u64 * 4) as *const u32).read_unaligned()); if n.iter().all(|n| *n != 0) { self.packet_inner(0x15, &[n[0], n[1], n[2], 1], depth); } }
            }
            0x27 => self.draw(arg(3), Some(addr(1))),
            0x2d => self.draw(arg(0), None),
            0x35 => self.draw(arg(2), Some(self.index_base + arg(1) as u64 * if self.index_type & 3 == 1 { 4 } else { 2 })),
            0x2a => self.index_type = arg(0),
            0x26 => self.index_base = addr(0),
            0x15 => { self.dispatches += 1; let s = self.shader(0x2e0c);
                if tallying() { *self.tally.entry(format!("compute {s:#x}, {}x{}x{} groups, user data {:x?}", arg(0), arg(1), arg(2), (0..8).map(|i| self.reg(0x2e40 + i)).collect::<Vec<_>>())).or_default() += 1; } self.note(format!("compute shader {s:#x}, {}x{}x{} groups", arg(0), arg(1), arg(2)));
                let f = format!("runtime/gpu/cs_{s:x}.bin");
                if self.seen.insert(f.clone()) && mem::readable(s, 0x4000) {
                    if keeping() { let _ = std::fs::write(&f, std::slice::from_raw_parts(s as *const u8, 0x4000)); }
                    log!("gpu: {f} size {:?} rsrc2 {:#x} user data {:x?}", [0x2e07, 0x2e08, 0x2e09].map(|r| self.reg(r)), self.reg(0x2e13), (0..16).map(|i| self.reg(0x2e40 + i)).collect::<Vec<_>>());
                }
                self.look_ahead(s, [arg(0), arg(1), arg(2)], None);
                let t = Instant::now(); let regs = &self.regs; crate::raster::dispatch(&|r| regs.get(r), s, [arg(0), arg(1), arg(2)]); spent(1, t); }
            0x10 if a.len() >= 4 && arg(0) & !0xf == 0x6875_0780 => {
                let to = addr(1) & !3;
                crate::raster::card::hand_back();
                before(to);
                if to != 0 && mem::writable_bytes(to, 4) { w32(to, arg(3)); mark(to, 4); }
                SHOWN.store(clock(), std::sync::atomic::Ordering::Relaxed);
                crate::videoout::end_of_pipe();
            }
            0x47 => {
                let to = addr(1) & !3;
                before(to);
                match arg(2) >> 29 { 1 => w32(to, arg(3)), 2 => w64(to, arg(3) as u64 | (arg(4) as u64) << 32), 3 | 4 => w64(to, done_at()), _ => {} }
                mark(to, 8);
                if arg(2) >> 24 & 3 != 0 { crate::videoout::end_of_pipe(); }
            }
            0x49 => {
                let to = addr(2) & !3;
                before(to);
                match arg(1) >> 29 { 1 => w32(to, arg(4)), 2 => w64(to, arg(4) as u64 | (arg(5) as u64) << 32), 3 | 4 => w64(to, done_at()), _ => {} }
                mark(to, 8);
                if arg(1) >> 24 & 3 != 0 { crate::videoout::end_of_pipe(); }
            }
            0x48 => if arg(2) >> 29 == 2 { before(addr(1) & !3); w32(addr(1) & !3, arg(3)); mark(addr(1) & !3, 4); },
            0x37 => if matches!(arg(0) >> 8 & 15, 1 | 2 | 5) {
                let to = addr(1) & !3;
                before(to);
                for (i, v) in a.iter().skip(3).enumerate() { w32(to + if arg(0) >> 16 & 1 == 0 { i as u64 * 4 } else { 0 }, *v); }
                crate::raster::card::wrote(to, a.len().saturating_sub(3) as u64 * 4);
                mark(to, a.len().saturating_sub(3).max(1) as u64 * 4);
            },
            0x50 => {
                let _t = Spent(2, Instant::now());
                let (from, to, n) = (addr(1), addr(3), arg(5) as u64 & 0x1f_ffff);
                static DMATRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
                if *DMATRACE.get_or_init(|| std::env::var_os("ORBIT4_DMATRACE").is_some()) { log!("dma: control {:#x} from {from:#x} to {to:#x} bytes {:#x} ({n:#x} done)", arg(0), arg(5)); }
                if arg(0) >> 20 & 3 != 1 && arg(0) >> 29 & 3 == 2 && crate::raster::card::fill(to, n, [arg(1); 2]) {
                    crate::raster::WROTE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                } else if arg(0) >> 20 & 3 != 1 && n > 0 && mem::writable_bytes(to, n) {
                    crate::raster::card::bring_pictures(to, n);
                    crate::raster::WROTE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if arg(0) >> 29 & 3 != 2 { crate::raster::card::bring(from, n); }
                    match arg(0) >> 29 & 3 {
                        2 => for i in 0..n / 4 { ((to + i * 4) as *mut u32).write_unaligned(arg(1)); },
                        0 | 3 if mem::readable(from, n) => std::ptr::copy(from as *const u8, to as *mut u8, n as usize),
                        _ => {}
                    }
                    crate::raster::card::wrote(to, n);
                    crate::raster::card::touched(to, n);
                }
            }
            0x3f | 0x33 => self.buffer(addr(0), arg(2) as u64 & 0xf_ffff, depth + 1),
            0x3c => { let t = Instant::now(); wait_memory(a); spent(3, t);
                let at = (arg(1) as u64 | (arg(2) as u64 & 0xffff) << 32) & !3;
                if arg(0) >> 4 & 1 == 1 && (!MARKS.lock().unwrap().get(&at).is_some_and(|v| mem::readable(at, 4) && *v == std::ptr::read_volatile(at as *const u32))) { crate::raster::card::tick(); }
            }
            0x85 => { let mut s = CE_SYNC.lock().unwrap(); s.de += 1; CE_MOVED.notify_all(); }
            0x86 => {
                let mut s = CE_SYNC.lock().unwrap();
                let t = Instant::now();
                while !s.ce_done && s.ce <= s.de && t.elapsed().as_secs() < 2 { s = CE_MOVED.wait_timeout(s, std::time::Duration::from_millis(100)).unwrap().0; }
            }
            0x89 => { let mut s = CE_SYNC.lock().unwrap(); s.ce = arg(0) as u64 | (arg(1) as u64) << 32; s.de = s.ce; CE_MOVED.notify_all(); }
            0x78 | 0x10 | 0x13 | 0x28 | 0x42 | 0x43 | 0x46 | 0x58 | 0x80..=0x88 => {}
            _ => if self.unknown.insert(op) { log!("gpu: packet {op:#x} is not handled yet ({a:x?})"); }
        }
    }
    fn shader(&self, r: u32) -> u64 { (self.reg(r) as u64 | (self.reg(r + 1) as u64 & 0xff) << 32) << 8 }
    unsafe fn draw(&mut self, count: u32, index: Option<u64>) {
        self.draws += 1;
        static TARGETS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *TARGETS.get_or_init(|| std::env::var_os("ORBIT4_TARGETS").is_some()) {
            static SEEN: Mutex<Option<std::collections::HashSet<u64>>> = Mutex::new(None);
            let cb = (self.reg(CB0_BASE) as u64) << 8;
            if SEEN.lock().unwrap().get_or_insert_with(Default::default).insert(cb) { log!("target seen: {cb:#x} info {:#x} size {:#x} mask {:#x}", self.reg(CB0_INFO), self.reg(0xa318 + 2), self.reg(0xa08e)); }
        }
        if trace_frame() { log!("frame trace: draw {count} vs {:#x} ps {:#x} cb0 {:#x} mask {:#x} mode {} cb1 {:#x} info1 {:#x} cb0 info {:#x} attrib {:#x}", self.shader(VS_ADDR), self.shader(PS_ADDR), (self.reg(CB0_BASE) as u64) << 8, self.reg(0xa08e), self.reg(0xa202) >> 4 & 7, (self.reg(0xa318 + 15) as u64) << 8, self.reg(0xa318 + 15 + 4), self.reg(CB0_INFO), self.reg(0xa318 + 5));
            log!("frame trace:   depth control {:#x} z info {:#x} stencil info {:#x} z read {:#x} z write {:#x} size {:#x} view {:#x} render {:#x} clear {} shader {:#x} clip {:#x} zscale {} zoffset {} zmin {} zmax {} htile {:#x}", self.reg(0xa200), self.reg(0xa010), self.reg(0xa011), (self.reg(0xa012) as u64) << 8, (self.reg(0xa014) as u64) << 8, self.reg(0xa016), self.reg(0xa002), self.reg(0xa000), f32::from_bits(self.reg(0xa00b)), self.reg(0xa203), self.reg(0xa204), f32::from_bits(self.reg(0xa113)), f32::from_bits(self.reg(0xa114)), f32::from_bits(self.reg(0xa0b4)), f32::from_bits(self.reg(0xa0b5)), self.reg(0xa2af));
            log!("frame trace:   vs user {:x?}", (0..16).map(|i| self.reg(0x2c4c + i)).collect::<Vec<_>>()); }
        let (vs, ps) = (self.shader(VS_ADDR), self.shader(PS_ADDR));
        if tallying() { *self.tally.entry(format!("{} vs {vs:#x} ps {ps:#x} -> {:#x} fmt {:#x} mask {:#x} depth {:#x}/{:#x}, {count} vertices",
            if index.is_some() { "indexed" } else { "plain" }, (self.reg(CB0_BASE) as u64) << 8, self.reg(CB0_INFO), self.reg(0xa08e), self.reg(0xa010), self.reg(0xa200))
            + &(1..8).filter(|i| self.reg(0xa318 + i * 15) != 0 && self.reg(0xa08e) >> (i * 4) & 15 != 0).map(|i| format!(" cb{i} {:#x}", (self.reg(0xa318 + i * 15) as u64) << 8)).collect::<String>()
            + &format!(" mode {}", self.reg(0xa202) >> 4 & 7)).or_default() += 1; }
        if self.known.insert((index.is_some() as u8 | (self.reg(0xc242) as u8) << 1, vs, ps, (self.reg(CB0_BASE) as u64) << 32 | self.reg(CB0_INFO) as u64)) { self.note(format!("{} draw, primitive {}, vertex shader {vs:#x}, pixel shader {ps:#x}, target {:#x} format {:#x} layout {}",
            if index.is_some() { "indexed" } else { "plain" }, self.reg(0xc242), (self.reg(CB0_BASE) as u64) << 8, self.reg(CB0_INFO), self.reg(CB0_INFO + 1) & 31)); }
        let (es, gs) = if self.reg(0xa2d5) != 0 { (self.shader(0x2cc8), self.shader(0x2c88)) } else { (0, 0) };
        for (kind, at, user) in [("vs", vs, 0x2c4c), ("ps", ps, 0x2c0c), ("es", es, 0x2ccc), ("gs", gs, 0x2c8c)] {
            if at == 0 || !self.known.insert((0xf0 | kind.as_bytes()[0] & 15, at, 0, 0)) { continue; }
            let f = format!("runtime/gpu/{kind}_{at:x}.bin");
            if self.seen.insert(f.clone()) && mem::readable(at, 0x4000) {
                if keeping() { let _ = std::fs::write(&f, std::slice::from_raw_parts(at as *const u8, 0x4000)); }
                log!("gpu: {f} user data {:x?}", (0..16).map(|i| self.reg(user + i)).collect::<Vec<_>>());
            }
        }
        if count == 0 || count > 1 << 20 { return; }
        let indices = match index {
            None => None,
            Some(at) => {
                let wide = self.index_type & 3 == 1;
                if !mem::readable(at, count as u64 * if wide { 4 } else { 2 }) { return; }
                Some((at, wide))
            }
        };
        let regs = &self.regs;
        crate::raster::draw(&|r| regs.get(r), vs, ps, indices, count, self.instances);
    }
    fn note(&mut self, s: String) { if self.seen.len() < 400 && self.seen.insert(s.clone()) { log!("gpu: {s}"); } }
}
