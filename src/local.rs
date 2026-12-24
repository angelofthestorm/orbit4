use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::{Relaxed, SeqCst}};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[link(name = "kernel32")]
extern "system" {
    fn CreateFileMappingW(file: *mut c_void, sec: *const c_void, prot: u32, hi: u32, lo: u32, name: *const u16) -> *mut c_void;
    fn OpenFileMappingW(access: u32, inherit: i32, name: *const u16) -> *mut c_void;
    fn MapViewOfFileEx(h: *mut c_void, access: u32, hi: u32, lo: u32, n: usize, at: *mut c_void) -> *mut c_void;
    fn UnmapViewOfFile(at: *const c_void) -> i32;
    fn SetEvent(h: *mut c_void) -> i32;
}
use crate::win::{CloseHandle, CreateEventW, GetLastError, OpenProcess, WaitForSingleObject};
type R<T = u64> = Result<T, u32>;
const EINTR: u32 = 4;
const EAGAIN: u32 = 35;
const EPIPE: u32 = 32;

fn session() -> &'static str {
    static S: OnceLock<String> = OnceLock::new();
    S.get_or_init(|| std::env::var("ORBIT4_SESSION").unwrap_or_else(|_| { let s = std::process::id().to_string(); std::env::set_var("ORBIT4_SESSION", &s); s }))
}
pub fn init() { session(); }
fn wide(name: &str) -> Vec<u16> { format!("Local\\orbit4-{}-{}", session(), name.replace(['\\', '/'], "_")).encode_utf16().chain([0]).collect() }

struct Handle(*mut c_void);
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}
impl Drop for Handle { fn drop(&mut self) { unsafe { CloseHandle(self.0); } } }

pub struct Shm { pub name: String, map: Mutex<Option<(Handle, u64)>> }
impl Shm {
    pub fn new(name: &str) -> Arc<Shm> { Arc::new(Shm { name: name.into(), map: Mutex::new(None) }) }
    pub fn code_address(&self) -> Option<u64> { u64::from_str_radix(self.name.strip_prefix("code-")?.split('-').next()?, 16).ok() }
    fn access(name: &str) -> u32 { if name.starts_with("code-") { 0x26 } else { 6 } }
    pub fn open(name: &str, size: u64) -> Option<Arc<Shm>> {
        let h = unsafe { OpenFileMappingW(Shm::access(name), 0, wide(name).as_ptr()) };
        (!h.is_null()).then(|| Arc::new(Shm { name: name.into(), map: Mutex::new(Some((Handle(h), size))) }))
    }
    pub fn size(&self) -> u64 { self.map.lock().unwrap().as_ref().map_or(0, |m| m.1) }
    pub fn resize(&self, n: u64) -> R {
        let mut g = self.map.lock().unwrap();
        if let Some(m) = g.as_ref() { return if n <= crate::mem::up(m.1, crate::mem::PAGE) { Ok(0) } else { Err(22) }; }
        if n == 0 { return Ok(0); }
        let room = crate::mem::up(n, 0x1_0000);
        let h = unsafe { CreateFileMappingW(usize::MAX as _, std::ptr::null(), if self.code_address().is_some() { 0x40 } else { 4 }, (room >> 32) as u32, room as u32, wide(&self.name).as_ptr()) };
        if h.is_null() { crate::log!("shared memory \"{}\": {n:#x} bytes refused (error {})", self.name, unsafe { GetLastError() }); return Err(12); }
        *g = Some((Handle(h), n));
        Ok(0)
    }
    pub fn map_at(&self, at: u64) -> bool {
        self.map.lock().unwrap().as_ref().is_some_and(|m| unsafe { MapViewOfFileEx(m.0.0, Shm::access(&self.name), 0, 0, 0, at as _) } as u64 == at)
    }
}
pub fn unmap(at: u64) -> bool { unsafe { UnmapViewOfFile(at as _) != 0 } }

#[derive(Clone)]
pub enum Pass { Sock(Arc<Local>), Shm(Arc<Shm>) }
impl Pass {
    fn text(&self) -> String {
        match self { Pass::Sock(s) => s.text(), Pass::Shm(m) => format!("shm|{}|{}", m.name, m.size()) }
    }
    pub fn open(t: &str) -> Option<Pass> {
        let w: Vec<&str> = t.split('|').collect();
        match w.as_slice() {
            ["shm", name, size] => Some(Pass::Shm(Shm::open(name, size.parse().ok()?)?)),
            ["sock", name, side, kind] => Some(Pass::Sock(Local::open(name, side.parse().ok()?, kind.parse().ok()?)?)),
            _ => None,
        }
    }
}

const RING: u64 = 1 << 19;
const NAME: usize = 128;
#[repr(C)]
struct Lane { lock: AtomicU32, shut: AtomicU32, w: AtomicU64, r: AtomicU64, taken: AtomicU64, bytes: AtomicU64, pad: [u64; 3] }
#[repr(C)]
struct Head { lanes: [Lane; 2], refs: [AtomicU32; 2], pid: [AtomicU32; 2] }

pub struct Local { name: String, side: usize, pub kind: u32, head: *mut Head, _map: Handle, news: [Handle; 2], checked: Mutex<(Option<Instant>, bool)> }
unsafe impl Send for Local {}
unsafe impl Sync for Local {}
impl Drop for Local {
    fn drop(&mut self) {
        self.h().refs[self.side].fetch_sub(1, SeqCst);
        for n in &self.news { unsafe { SetEvent(n.0); } }
        unsafe { UnmapViewOfFile(self.head as _); }
    }
}
static ON_THE_WAY: Mutex<Vec<(Arc<Local>, u64, Vec<Pass>)>> = Mutex::new(vec![]);
fn sweep() {
    static START: std::sync::Once = std::sync::Once::new();
    START.call_once(|| { std::thread::spawn(|| loop {
        std::thread::sleep(Duration::from_millis(100));
        let gone: Vec<_> = { let mut g = ON_THE_WAY.lock().unwrap(); let (keep, gone) = std::mem::take(&mut *g).into_iter().partition(|(s, end, _)| s.h().lanes[s.side].r.load(SeqCst) < *end && !s.peer_gone()); *g = keep; gone };
        drop(gone);
    }); });
}

impl Local {
    fn h(&self) -> &Head { unsafe { &*self.head } }
    pub fn text(&self) -> String { format!("sock|{}|{}|{}", self.name, self.side, self.kind) }
    pub fn pair(kind: u32) -> R<(Arc<Local>, Arc<Local>)> {
        static N: AtomicU32 = AtomicU32::new(0);
        let name = format!("pair-{}-{}", std::process::id(), N.fetch_add(1, Relaxed));
        let size = 4096 + 2 * RING;
        let h = unsafe { CreateFileMappingW(usize::MAX as _, std::ptr::null(), 4, 0, size as u32, wide(&name).as_ptr()) };
        if h.is_null() { return Err(12); }
        let r = (Local::open(&name, 0, kind).ok_or(12u32)?, Local::open(&name, 1, kind).ok_or(12u32)?);
        unsafe { CloseHandle(h); }
        Ok(r)
    }
    pub fn open(name: &str, side: usize, kind: u32) -> Option<Arc<Local>> {
        if side > 1 { return None; }
        unsafe {
            let h = OpenFileMappingW(6, 0, wide(name).as_ptr());
            if h.is_null() { return None; }
            let map = Handle(h);
            let head = MapViewOfFileEx(h, 6, 0, 0, 0, std::ptr::null_mut()) as *mut Head;
            if head.is_null() { return None; }
            let news = [0, 1].map(|i| Handle(CreateEventW(std::ptr::null(), 0, 0, wide(&format!("{name}-{i}")).as_ptr())));
            (*head).pid[side].store(std::process::id(), SeqCst);
            (*head).refs[side].fetch_add(1, SeqCst);
            Some(Arc::new(Local { name: name.into(), side, kind, head, _map: map, news, checked: Mutex::new((None, false)) }))
        }
    }
    fn lock(l: &Lane) { let mut n = 0u32; while l.lock.compare_exchange(0, 1, SeqCst, SeqCst).is_err() { n += 1; if n > 100 { std::thread::yield_now(); } else { std::hint::spin_loop(); } } }
    unsafe fn ring(&self, lane: usize) -> *mut u8 { (self.head as *mut u8).add(4096 + lane * RING as usize) }
    unsafe fn put(&self, lane: usize, at: u64, b: &[u8]) {
        let (p, i) = (self.ring(lane), (at % RING) as usize);
        let k = b.len().min(RING as usize - i);
        std::ptr::copy_nonoverlapping(b.as_ptr(), p.add(i), k);
        std::ptr::copy_nonoverlapping(b.as_ptr().add(k), p, b.len() - k);
    }
    unsafe fn get(&self, lane: usize, at: u64, b: &mut [u8]) {
        let (p, i) = (self.ring(lane), (at % RING) as usize);
        let k = b.len().min(RING as usize - i);
        std::ptr::copy_nonoverlapping(p.add(i), b.as_mut_ptr(), k);
        std::ptr::copy_nonoverlapping(p, b.as_mut_ptr().add(k), b.len() - k);
    }
    pub fn peer_gone(&self) -> bool {
        let (h, o) = (self.h(), 1 - self.side);
        if h.refs[o].load(SeqCst) == 0 { return true; }
        let mut c = self.checked.lock().unwrap();
        if c.0.is_none_or(|t| t.elapsed() > Duration::from_millis(100)) {
            let pid = h.pid[o].load(SeqCst);
            c.1 = pid != std::process::id() && unsafe {
                let p = OpenProcess(0x0010_0000, 0, pid);
                let dead = p.is_null() || WaitForSingleObject(p, 0) == 0;
                if !p.is_null() { CloseHandle(p); }
                dead
            };
            c.0 = Some(Instant::now());
        }
        c.1
    }
    pub fn holder(&self) -> u32 { self.h().pid[self.side].load(SeqCst) }
    pub fn waiting(&self) -> u32 { self.h().lanes[1 - self.side].bytes.load(SeqCst) as u32 }
    fn has_mail(&self) -> bool { let l = &self.h().lanes[1 - self.side]; l.w.load(SeqCst) != l.r.load(SeqCst) }
    pub fn ended(&self) -> bool { !self.has_mail() && (self.h().lanes[1 - self.side].shut.load(SeqCst) != 0 || self.peer_gone()) }
    pub fn ready(&self) -> (bool, bool, bool) {
        let l = &self.h().lanes[self.side];
        let gone = self.peer_gone();
        (self.has_mail() || self.ended(), gone || RING - (l.w.load(SeqCst) - l.r.load(SeqCst)) > RING / 4, gone)
    }
    pub fn shutdown(&self, how: i32) {
        if how != 1 { self.h().lanes[1 - self.side].shut.store(1, SeqCst); }
        if how != 0 { self.h().lanes[self.side].shut.store(1, SeqCst); }
        for n in &self.news { unsafe { SetEvent(n.0); } }
    }
    fn pause(&self, lane: usize) { unsafe { WaitForSingleObject(self.news[lane].0, 2); } }

    pub fn send(self: &Arc<Self>, b: &[u8], pass: Vec<Pass>, quick: bool, stop: impl Fn() -> bool) -> R {
        const MOST: usize = (RING / 4) as usize;
        if self.kind != 1 && b.len() + pass.len() * NAME + 64 > RING as usize / 2 { return Err(40); }
        let mut pass = Some(pass);
        let mut done = 0;
        loop {
            let part = if self.kind == 1 { &b[done..(done + MOST).min(b.len())] } else { b };
            let names: Vec<String> = pass.as_ref().map_or(vec![], |p| p.iter().map(|x| x.text()).collect());
            let need = (8 + part.len() + names.len() * NAME).next_multiple_of(8) as u64;
            let l = &self.h().lanes[self.side];
            loop {
                if l.shut.load(SeqCst) != 0 || self.peer_gone() { return if done > 0 { Ok(done as u64) } else { Err(EPIPE) }; }
                Local::lock(l);
                let w = l.w.load(SeqCst);
                if RING - (w - l.r.load(SeqCst)) >= need {
                    unsafe {
                        self.put(self.side, w, &(part.len() as u32).to_le_bytes());
                        self.put(self.side, w + 4, &(names.len() as u32).to_le_bytes());
                        self.put(self.side, w + 8, part);
                        for (i, n) in names.iter().enumerate() {
                            let mut t = [0u8; NAME];
                            t[..n.len().min(NAME - 1)].copy_from_slice(&n.as_bytes()[..n.len().min(NAME - 1)]);
                            self.put(self.side, w + 8 + (part.len() + i * NAME) as u64, &t);
                        }
                    }
                    let p = pass.take().unwrap_or_default();
                    if !p.is_empty() { sweep(); ON_THE_WAY.lock().unwrap().push((self.clone(), w + need, p)); }
                    l.bytes.fetch_add(part.len() as u64, SeqCst);
                    l.w.store(w + need, SeqCst);
                    l.lock.store(0, SeqCst);
                    unsafe { SetEvent(self.news[self.side].0); }
                    break;
                }
                l.lock.store(0, SeqCst);
                if quick { return if done > 0 { Ok(done as u64) } else { Err(EAGAIN) }; }
                if stop() { return if done > 0 { Ok(done as u64) } else { Err(EINTR) }; }
                self.pause(1 - self.side);
            }
            done += part.len();
            if done >= b.len() { return Ok(done as u64); }
        }
    }
    pub fn recv(&self, b: &mut [u8], peek: bool, all: bool, quick: bool, ms: u64, stop: impl Fn() -> bool) -> R<(u64, Vec<Pass>)> {
        let lane = 1 - self.side;
        let l = &self.h().lanes[lane];
        let start = Instant::now();
        let (mut done, mut got) = (0usize, vec![]);
        loop {
            Local::lock(l);
            let mut r = l.r.load(SeqCst);
            while l.w.load(SeqCst) != r {
                let mut n = [0u8; 8];
                unsafe { self.get(lane, r, &mut n); }
                let (len, names) = (u32::from_le_bytes(n[..4].try_into().unwrap()) as usize, u32::from_le_bytes(n[4..].try_into().unwrap()) as usize);
                let taken = l.taken.load(SeqCst) as usize;
                if taken == 0 && names > 0 && done > 0 { break; }
                if done == b.len() && !(b.is_empty() && len == 0) { break; }
                let k = (len - taken).min(b.len() - done);
                unsafe { self.get(lane, r + 8 + taken as u64, &mut b[done..done + k]); }
                done += k;
                if peek { break; }
                if taken == 0 {
                    for i in 0..names {
                        let mut t = [0u8; NAME];
                        unsafe { self.get(lane, r + 8 + (len + i * NAME) as u64, &mut t); }
                        let t = String::from_utf8_lossy(&t).trim_end_matches('\0').to_string();
                        match Pass::open(&t) { Some(p) => got.push(p), None => crate::log!("local socket: \"{t}\" could not be opened (error {})", unsafe { GetLastError() }) }
                    }
                }
                let whole = taken + k == len || self.kind != 1;
                l.bytes.fetch_sub(if whole { len - taken } else { k } as u64, SeqCst);
                if whole {
                    r += (8 + len + names * NAME).next_multiple_of(8) as u64;
                    l.taken.store(0, SeqCst);
                    l.r.store(r, SeqCst);
                } else { l.taken.store((taken + k) as u64, SeqCst); }
                if self.kind != 1 || !got.is_empty() { l.lock.store(0, SeqCst); unsafe { SetEvent(self.news[lane].0); } return Ok((done as u64, got)); }
            }
            l.lock.store(0, SeqCst);
            if done > 0 && (peek || !all || done == b.len()) || b.is_empty() { unsafe { SetEvent(self.news[lane].0); } return Ok((done as u64, got)); }
            if self.ended() { return Ok((done as u64, got)); }
            if quick { return if done > 0 { Ok((done as u64, got)) } else { Err(EAGAIN) }; }
            if stop() { return if done > 0 { Ok((done as u64, got)) } else { Err(EINTR) }; }
            if ms != 0 && start.elapsed() >= Duration::from_millis(ms) { return if done > 0 { Ok((done as u64, got)) } else { Err(EAGAIN) }; }
            self.pause(lane);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn read(s: &Arc<Local>, n: usize) -> (Vec<u8>, Vec<Pass>) { let mut b = vec![0; n]; let (k, p) = s.recv(&mut b, false, false, false, 2000, || false).unwrap(); b.truncate(k as usize); (b, p) }
    #[test]
    fn stream_and_hangup() {
        let (a, b) = Local::pair(1).unwrap();
        a.send(b"hello ", vec![], false, || false).unwrap();
        a.send(b"world", vec![], false, || false).unwrap();
        assert_eq!(b.waiting(), 11);
        assert_eq!(read(&b, 4).0, b"hell");
        assert_eq!(read(&b, 100).0, b"o world");
        assert_eq!(b.recv(&mut [0; 4], false, false, true, 0, || false).err(), Some(EAGAIN));
        drop(a);
        assert!(b.ended());
        assert_eq!(read(&b, 4).0, b"");
        assert_eq!(b.send(b"x", vec![], false, || false).err(), Some(EPIPE));
    }
    #[test]
    fn more_than_fits_and_datagrams() {
        let (a, b) = Local::pair(1).unwrap();
        let sent: Vec<u8> = (0..3_000_000u32).map(|i| (i * 7 >> 3) as u8).collect();
        let copy = sent.clone();
        let t = std::thread::spawn(move || a.send(&copy, vec![], false, || false).unwrap());
        let mut got = vec![0; sent.len()];
        assert_eq!(b.recv(&mut got, false, true, false, 0, || false).unwrap().0, sent.len() as u64);
        assert_eq!(t.join().unwrap(), sent.len() as u64);
        assert!(got == sent);
        let (a, b) = Local::pair(5).unwrap();
        a.send(b"one", vec![], false, || false).unwrap();
        a.send(b"two", vec![], false, || false).unwrap();
        assert_eq!(read(&b, 100).0, b"one");
        assert_eq!(read(&b, 2).0, b"tw");
        assert_eq!(b.waiting(), 0);
    }
    #[test]
    fn descriptors() {
        let (a, b) = Local::pair(1).unwrap();
        let (c, d) = Local::pair(1).unwrap();
        let m = Shm::new("/test-memory");
        m.resize(0x5000).unwrap();
        a.send(b"plain", vec![], false, || false).unwrap();
        a.send(b"with", vec![Pass::Sock(d.clone()), Pass::Shm(m.clone())], false, || false).unwrap();
        drop((d, m));
        std::thread::sleep(Duration::from_millis(300));
        assert!(!c.peer_gone());
        assert_eq!(read(&b, 100).0, b"plain");
        let (t, p) = read(&b, 100);
        assert_eq!(t, b"with");
        let [Pass::Sock(d), Pass::Shm(m)] = p.as_slice() else { panic!("descriptors missing") };
        assert_eq!(m.size(), 0x5000);
        c.send(b"through", vec![], false, || false).unwrap();
        assert_eq!(read(d, 100).0, b"through");
    }
}
