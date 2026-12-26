use crate::win::*;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

static BASE: AtomicU64 = AtomicU64::new(0);
const ARENA_SIZE: u64 = 0xf8_0000_0000;
pub fn arena() -> u64 { BASE.load(Ordering::Relaxed) }
pub const PAGE: u64 = 0x4000;

#[derive(Clone, Debug)]
pub struct Region { pub end: u64, pub prot: u32, pub name: String, pub phys: Option<u64> }
static MAP: Mutex<BTreeMap<u64, Region>> = Mutex::new(BTreeMap::new());

pub fn up(v: u64, a: u64) -> u64 { v.wrapping_add(a - 1) & !(a - 1) }

pub fn init() -> Result<(), String> {
    for i in 0..60u64 {
        let want = if i == 0 { 0x8_0000_0000 } else { i * ARENA_SIZE };
        let take = |at: u64, n: u64| unsafe { VirtualAlloc(at as _, n as usize, MEM_RESERVE | MEM_WRITE_WATCH, 1) } as u64 == at;
        if take(want, SHARED) {
            if !take(want + SHARED + SHARED_SIZE, ARENA_SIZE - SHARED - SHARED_SIZE) { unsafe { VirtualFree(want as _, 0, 0x8000); } continue; }
            BASE.store(want, Ordering::Relaxed);
            return Ok(());
        }
    }
    Err(format!("could not reserve guest memory (error {})", unsafe { GetLastError() }))
}
fn win_prot(p: u32) -> u32 {
    let p = if p & 0x30 != 0 && p & 7 == 0 { p | 3 } else { p };
    match p & 7 { 0 => 0x01, 1 => 0x02, 2 | 3 => 0x04, 4 | 5 => 0x20, _ => 0x40 }
}
pub fn in_arena(a: u64, len: u64) -> bool { a >= arena() && a.checked_add(len).is_some_and(|e| e <= arena() + ARENA_SIZE && (e <= arena() + SHARED || a >= arena() + SHARED + SHARED_SIZE)) }
const SHARED: u64 = 0xe0_0000_0000;
const SHARED_SIZE: u64 = 0x4_0000_0000;
pub fn in_shared(a: u64) -> bool { a >= arena() + SHARED && a < arena() + SHARED + SHARED_SIZE }
pub fn code_place(len: u64) -> Option<u64> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let at = NEXT.fetch_add(up(len, 0x100_0000), Ordering::Relaxed);
    (at + len <= SHARED_SIZE / 4).then(|| arena() + SHARED + SHARED_SIZE / 4 * 3 + at)
}
pub fn map_code(o: &crate::local::Shm, at: u64, prot: u32) -> Option<u64> {
    let end = at + up(o.size(), PAGE);
    if !in_shared(at) || end > arena() + SHARED + SHARED_SIZE { return None; }
    let mut m = changing();
    if m.range(..end).next_back().is_some_and(|(_, r)| r.end > at) || !o.map_at(at) { return None; }
    m.insert(at, Region { end, prot: prot | 3, name: o.name.clone(), phys: None });
    Some(at)
}
pub fn map_shared(o: &crate::local::Shm, prot: u32) -> Option<u64> {
    let len = up(o.size(), PAGE);
    if len == 0 { return None; }
    let mut m = changing();
    let mut a = arena() + SHARED;
    while a + len <= arena() + SHARED + SHARED_SIZE {
        if let Some((_, r)) = m.range(..a + len).next_back().filter(|(_, r)| r.end > a) { a = up(r.end, 0x1_0000); continue; }
        if o.map_at(a) {
            m.insert(a, Region { end: a + len, prot: prot | 3, name: o.name.clone(), phys: None });
            return Some(a);
        }
        a += 0x10_0000;
    }
    None
}

fn carve(m: &mut BTreeMap<u64, Region>, a: u64, e: u64) -> Vec<(u64, Region)> {
    let keys: Vec<u64> = m.range(..e).filter(|(_, r)| r.end > a).map(|(k, _)| *k).collect();
    let mut out = vec![];
    for k in keys {
        let r = m.remove(&k).unwrap();
        if k < a { m.insert(k, Region { end: a, ..r.clone() }); }
        if r.end > e { m.insert(e, Region { phys: r.phys.map(|p| p + (e - k)), ..r.clone() }); }
        let s = k.max(a);
        out.push((s, Region { end: r.end.min(e), phys: r.phys.map(|p| p + (s - k)), ..r }));
    }
    out
}

pub fn map(hint: u64, len: u64, prot: u32, align: u64, fixed: bool, name: &str) -> Option<u64> {
    if len == 0 { return None; }
    let len = up(len, PAGE);
    let align = align.max(PAGE);
    let mut m = changing();
    let addr = if fixed { hint } else {
        let mut a = up(if in_arena(hint, len) { hint } else { arena() + 0x1_0000_0000 }, align);
        for (s, r) in m.iter() {
            if r.end <= a { continue; }
            if *s >= a + len { break; }
            a = up(r.end, align);
        }
        a
    };
    unsafe {
        if in_arena(addr, len) {
            if fixed && !carve(&mut m, addr, addr + len).is_empty() { VirtualFree(addr as _, len as usize, MEM_DECOMMIT); }
            if prot != 0 && VirtualAlloc(addr as _, len as usize, MEM_COMMIT, win_prot(prot)).is_null() { return None; }
        } else {
            if !fixed || VirtualAlloc(addr as _, len as usize, MEM_RESERVE | MEM_COMMIT, win_prot(prot)) as u64 != addr { return None; }
        }
    }
    m.insert(addr, Region { end: addr + len, prot, name: name.into(), phys: None });
    Some(addr)
}

pub fn unmap(a: u64, len: u64) -> bool {
    let len = up(len, PAGE);
    if in_shared(a) {
        let mut m = changing();
        if m.get(&a).is_some_and(|r| r.end <= a + len) { crate::local::unmap(a); m.remove(&a); }
        return true;
    }
    if !in_arena(a, len) || len == 0 { return false; }
    let mut m = changing();
    carve(&mut m, a, a + len);
    unsafe { VirtualFree(a as _, len as usize, MEM_DECOMMIT) != 0 }
}

pub fn protect(a: u64, len: u64, prot: u32) -> bool {
    if in_shared(a) { return true; }
    let s = a & !(PAGE - 1);
    let e = up(a + len, PAGE);
    let mut m = changing();
    for (k, mut r) in carve(&mut m, s, e) { r.prot = prot; m.insert(k, r); }
    unsafe { !VirtualAlloc(s as _, (e - s) as usize, MEM_COMMIT, win_prot(prot)).is_null() }
}

pub fn decommit(a: u64, len: u64) -> bool {
    let s = a & !(PAGE - 1);
    let e = up(a + len, PAGE);
    if !in_arena(s, e - s) { return false; }
    let mut m = changing();
    for (k, mut r) in carve(&mut m, s, e) { r.prot = 0; m.insert(k, r); }
    unsafe { VirtualFree(s as _, (e - s) as usize, MEM_DECOMMIT) != 0 }
}

pub fn set_name(a: u64, len: u64, name: &str) {
    let mut m = changing();
    if in_shared(a) { return; }
    for (k, mut r) in carve(&mut m, a, a + up(len, PAGE)) { r.name = name.into(); m.insert(k, r); }
}

pub fn set_phys(a: u64, phys: u64) { if let Some(r) = changing().get_mut(&a) { r.phys = Some(phys); } }

pub fn query(a: u64, next: bool) -> Option<(u64, Region)> {
    let m = MAP.lock().unwrap();
    if let Some((s, r)) = m.range(..=a).next_back() { if r.end > a { return Some((*s, r.clone())); } }
    if next { m.range(a..).next().map(|(s, r)| (*s, r.clone())) } else { None }
}

pub fn writable_span(a: u64) -> Option<(u64, u64)> {
    let m = MAP.lock().unwrap();
    m.range(..=a).next_back().filter(|(_, r)| r.end > a && r.prot & 0x22 != 0).map(|(s, r)| (*s, r.end))
}
pub fn writable(a: u64, len: u64) -> bool { a & 3 == 0 && writable_bytes(a, len) }
pub fn writable_bytes(a: u64, len: u64) -> bool {
    covered(a, len, 0x22)
}
pub fn find() {
    let Ok(n) = std::fs::read("runtime/find.bin") else { return };
    let regions: Vec<(u64, Region)> = MAP.lock().unwrap().iter().map(|(k, r)| (*k, r.clone())).collect();
    let mut hits = 0;
    for (k, r) in regions {
        if r.prot & 1 == 0 && r.prot & 0x10 == 0 || r.end - k > 1 << 32 { continue; }
        let m = unsafe { std::slice::from_raw_parts(k as *const u8, (r.end - k) as usize) };
        let needles: std::collections::HashMap<&[u8], usize> = n.chunks(16).enumerate().map(|(i, c)| (c, i)).collect();
        for i in (0..m.len().saturating_sub(16)).step_by(16) {
            if let Some(j) = needles.get(&m[i..i + 16]) { crate::log!("found {j} at {:#x} in {} region {k:#x}", k + i as u64, r.name); hits += 1; if hits > 400 { return; } }
        }
    }
    crate::log!("find: {hits} hits");
    for (k, r) in MAP.lock().unwrap().iter() { crate::log!("region {k:#x}-{:#x} prot {:#x} {}", r.end, r.prot, r.name); }
}
pub fn scan() {
    let Ok(t) = std::fs::read_to_string("runtime/scan.txt") else { return };
    let want: Vec<u64> = t.split(|c: char| c == ',' || c.is_whitespace()).filter_map(|x| x.parse::<f64>().ok()).map(f64::to_bits).collect();
    let wantf: Vec<u32> = t.split(|c: char| c == ',' || c.is_whitespace()).filter_map(|x| x.parse::<f32>().ok()).map(f32::to_bits).collect();
    if want.is_empty() { return; }
    let regions: Vec<(u64, Region)> = MAP.lock().unwrap().iter().map(|(k, r)| (*k, r.clone())).collect();
    let mut hits = 0;
    for (k, r) in regions {
        if r.prot & 0x3 == 0 || r.end - k > 1 << 33 || k < 0x1_0000_0000 { continue; }
        let mut spans = vec![];
        let mut a = k;
        while a < r.end {
            let mut info = [0u64; 6];
            if unsafe { crate::win::VirtualQuery(a as _, &mut info, 48) } == 0 { break; }
            let (base, size, state, protect) = (info[0], info[3], info[4] as u32, (info[4] >> 32) as u32);
            let end = (base + size).min(r.end);
            if state == 0x1000 && protect & 0x1 == 0 && protect & 0x100 == 0 && protect != 0 { spans.push((a, end)); }
            if end <= a { break; }
            a = end;
        }
        for (k, e) in spans {
        let n = ((e - k) / 8) as usize;
        let m = unsafe { std::slice::from_raw_parts(k as *const u64, n) };
        let mf = unsafe { std::slice::from_raw_parts(k as *const u32, n * 2) };
        let dump = |at: u64| {
            for row in 0..24u64 {
                let a = at.wrapping_sub(0xc0) + row * 16;
                if !readable(a, 16) { continue; }
                let (x, y) = unsafe { (*(a as *const u64), *((a + 8) as *const u64)) };
                let f = |v: u64| { let d = f64::from_bits(v); if d.is_finite() && d.abs() > 1e-6 && d.abs() < 1e9 { format!("{d:.3}") } else { "-".into() } };
                let g = |v: u64| format!("{:.3}/{:.3}", f32::from_bits(v as u32), f32::from_bits((v >> 32) as u32));
                crate::log!("   {a:#x}: {x:016x} {y:016x}  d {} {}  f {} {}", f(x), f(y), g(x), g(y));
            }
        };
        for i in 0..n.saturating_sub(want.len()) {
            if m[i] == want[0] && m[i..i + want.len()] == want[..] {
                let at = k + i as u64 * 8;
                crate::log!("scan: doubles at {at:#x} in {} region {k:#x}", r.name); dump(at);
                hits += 1; if hits > 30 { return; }
            }
        }
        for i in 0..(n * 2).saturating_sub(wantf.len()) {
            if mf[i] == wantf[0] && mf[i..i + wantf.len()] == wantf[..] {
                let at = k + i as u64 * 4;
                crate::log!("scan: floats at {at:#x} in {} region {k:#x}", r.name); dump(at);
                hits += 1; if hits > 30 { return; }
            }
        }
        }
    }
    crate::log!("scan: {hits} hits");
}
static GEN: AtomicU64 = AtomicU64::new(1);
fn changing() -> std::sync::MutexGuard<'static, BTreeMap<u64, Region>> { let g = MAP.lock().unwrap(); GEN.fetch_add(1, Ordering::Release); g }
thread_local!(static ASKED: std::cell::Cell<[(u64, u64, u64, u32); 16]> = const { std::cell::Cell::new([(0, 0, 0, 0); 16]) });
pub fn readable(a: u64, len: u64) -> bool { covered(a, len, !0) }
fn covered(a: u64, len: u64, prot: u32) -> bool {
    let Some(e) = a.checked_add(len) else { return false };
    if len == 0 { return true; }
    let slot = (a >> 20 & 15) as usize;
    let kept = ASKED.with(|k| unsafe { (*k.as_ptr())[slot] });
    if kept.0 == GEN.load(Ordering::Acquire) && a >= kept.1 && e <= kept.2 && kept.3 & prot != 0 { return true; }
    let m = MAP.lock().unwrap();
    let Some((s, r)) = m.range(..=a).next_back().filter(|(_, r)| r.end > a && r.prot & prot != 0) else { return false };
    ASKED.with(|k| unsafe { (*k.as_ptr())[slot] = (GEN.load(Ordering::Acquire), *s, r.end, r.prot) });
    let mut end = r.end;
    if end >= e { return true; }
    for (s, r) in m.range(end..) {
        if *s != end || r.prot & prot == 0 { return false; }
        end = r.end;
        if end >= e { return true; }
    }
    false
}
pub unsafe fn copy_out(from: u64, to: *mut u8, n: usize) -> bool {
    crate::win::ReadProcessMemory(crate::win::GetCurrentProcess(), from as _, to as _, n, std::ptr::null_mut()) != 0
}
struct Stamps { chunks: Vec<Option<Box<[u32]>>>, tops: Vec<u32> }
const CHUNK_PAGES: usize = (1 << 30) / 4096;
impl Stamps {
    fn get(&self, page: usize) -> u32 { self.chunks.get(page / CHUNK_PAGES).and_then(|c| c.as_ref()).map_or(0, |c| c[page % CHUNK_PAGES]) }
    fn set(&mut self, page: usize, v: u32) {
        let i = page / CHUNK_PAGES;
        if self.chunks.len() <= i { self.chunks.resize_with(i + 1, || None); }
        if self.tops.len() <= page / 64 { self.tops.resize((page / 64 + 1).next_multiple_of(1024), 0); }
        self.tops[page / 64] = self.tops[page / 64].max(v);
        self.chunks[i].get_or_insert_with(|| vec![0u32; CHUNK_PAGES].into_boxed_slice())[page % CHUNK_PAGES] = v;
    }
    fn highest(&self, from: usize, to: usize) -> u32 {
        let (mut p, mut best) = (from, 0);
        while p < to {
            let e = (p / 64 * 64 + 64).min(to);
            let top = self.tops.get(p / 64).copied().unwrap_or(0);
            if top > best { best = if e - p == 64 { top } else { (p..e).map(|q| self.get(q)).fold(best, u32::max) }; }
            p = e;
        }
        best
    }
    fn is_empty(&self) -> bool { self.chunks.is_empty() }
}
static STAMPS: Mutex<(u32, Stamps, Vec<u64>)> = Mutex::new((1, Stamps { chunks: Vec::new(), tops: Vec::new() }, Vec::new()));
pub fn changes(a: u64, len: u64, inner: bool) -> (u32, u32) {
    let (s, e) = if inner { (up(a, 4096), (a + len) & !4095) } else { (a & !4095, up(a + len, 4096)) };
    let mut g = STAMPS.lock().unwrap();
    let (now, stamps, found) = &mut *g;
    if in_shared(a) { *now += 1; return (*now, *now); }
    if e <= s || !in_arena(s, e - s) { return (0, *now); }
    if found.is_empty() { found.resize(1 << 16, 0); }
    let mut fresh = false;
    let mut room = FEW;
    loop {
        let (mut n, mut page) = (room, 0u32);
        if unsafe { GetWriteWatch(1, s as _, (e - s) as usize, found.as_mut_ptr(), &mut n, &mut page) } != 0 { break; }
        if n > 0 && !fresh { fresh = true; *now += 1; }
        for p in &found[..n] { stamps.set(((p - arena()) / 4096) as usize, *now); }
        if n < room { break; }
        room = found.len();
    }
    let i = ((s - arena()) / 4096) as usize;
    (stamps.highest(i, i + ((e - s) / 4096) as usize), *now)
}
const FEW: usize = 64;
pub fn touch(a: u64, len: u64) {
    static DONE: Mutex<(u64, std::collections::BTreeSet<(u64, u64)>)> = Mutex::new((0, std::collections::BTreeSet::new()));
    {
        let (mut d, now) = (DONE.lock().unwrap(), GEN.load(Ordering::Acquire));
        if d.0 != now || d.1.len() > 4096 { *d = (now, std::collections::BTreeSet::new()); }
        if !readable(a, len) || !d.1.insert((a, len)) { return; }
    }
    let mut p = a;
    while p < a + len { unsafe { (p as *const u8).read_volatile(); } p = (p & !4095) + 4096; }
}
pub fn sweep(a: u64, len: u64) -> bool {
    if in_shared(a) || !in_arena(a, len) { return false; }
    let mut g = STAMPS.lock().unwrap();
    let (now, stamps, found) = &mut *g;
    if found.is_empty() { found.resize(1 << 16, 0); }
    let (mut room, mut fresh) = (FEW, false);
    loop {
        let (mut n, mut page) = (room, 0u32);
        if unsafe { GetWriteWatch(1, a as _, len as usize, found.as_mut_ptr(), &mut n, &mut page) } != 0 { return false; }
        if n > 0 && !fresh { fresh = true; *now += 1; }
        for p in &found[..n] { stamps.set(((p - arena()) / 4096) as usize, *now); }
        if n < room { return true; }
        room = found.len();
    }
}
pub fn newest(a: u64, len: u64) -> (u32, u32) {
    let g = STAMPS.lock().unwrap();
    let i = (((a & !4095) - arena()) / 4096) as usize;
    (g.1.highest(i, i + ((up(a + len, 4096) - (a & !4095)) / 4096) as usize), g.0)
}
pub fn newest_inside(a: u64, len: u64) -> (u32, u32) {
    let (s, e) = (up(a, 4096), (a + len) & !4095);
    let g = STAMPS.lock().unwrap();
    if e <= s { return (0, g.0); }
    let i = ((s - arena()) / 4096) as usize;
    (g.1.highest(i, i + ((e - s) / 4096) as usize), g.0)
}
pub fn changed_since(a: u64, len: u64, since: u32) -> Vec<(u64, u64)> {
    let (s, e) = (a & !4095, up(a + len, 4096));
    let g = STAMPS.lock().unwrap();
    let mut out: Vec<(u64, u64)> = vec![];
    if e <= s || !in_arena(s, e - s) || g.1.is_empty() { return vec![(a, a + len)]; }
    let i = ((s - arena()) / 4096) as usize;
    for (k, t) in (i..i + ((e - s) / 4096) as usize).map(|p| g.1.get(p)).enumerate() {
        if t <= since { continue; }
        let p = s + k as u64 * 4096;
        let (lo, hi) = (p.max(a), (p + 4096).min(a + len));
        match out.last_mut() { Some(r) if r.1 == lo => r.1 = hi, _ => out.push((lo, hi)) }
    }
    out
}
pub unsafe fn cstr(p: u64) -> String {
    if p == 0 { return String::new(); }
    let mut v = vec![];
    while v.len() < 1024 {
        let a = p + v.len() as u64;
        if (v.is_empty() || a % PAGE == 0) && !readable(a, 1) { break; }
        let c = *(a as *const u8);
        if c == 0 { break; }
        v.push(c);
    }
    String::from_utf8_lossy(&v).into_owned()
}
