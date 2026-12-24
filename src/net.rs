use std::sync::Mutex;

#[derive(Clone, Default, PartialEq)]
pub struct Link { pub ip: String, pub mask: String, pub gateway: String, pub dns: [String; 2] }

#[link(name = "iphlpapi", kind = "raw-dylib")]
extern "system" {
    fn GetAdaptersInfo(buf: *mut u8, len: *mut u32) -> u32;
    fn GetNetworkParams(buf: *mut u8, len: *mut u32) -> u32;
}
fn fetch(f: unsafe extern "system" fn(*mut u8, *mut u32) -> u32) -> Vec<u64> {
    let mut len = 0x4000u32;
    for _ in 0..3 {
        let mut b = vec![0u64; len as usize / 8 + 1];
        match unsafe { f(b.as_mut_ptr() as *mut u8, &mut len) } { 0 => return b, 111 => continue, _ => break }
    }
    vec![]
}
unsafe fn addresses(mut p: *const u8) -> Vec<(String, String)> {
    let text = |p: *const u8| std::slice::from_raw_parts(p, 16).iter().take_while(|c| **c != 0).map(|c| *c as char).collect::<String>();
    let mut l = vec![];
    while !p.is_null() && l.len() < 16 { l.push((text(p.add(8)), text(p.add(24)))); p = *(p as *const *const u8); }
    l
}
fn look() -> Option<Link> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("8.8.8.8:53").ok()?;
    let ip = s.local_addr().ok()?.ip().to_string();
    let mut link = Link { ip: ip.clone(), mask: "255.255.255.0".into(), ..Default::default() };
    unsafe {
        let b = fetch(GetAdaptersInfo);
        let mut p = if b.is_empty() { std::ptr::null() } else { b.as_ptr() as *const u8 };
        while !p.is_null() {
            if let Some(a) = addresses(p.add(440)).into_iter().find(|a| a.0 == ip) {
                link.mask = a.1;
                link.gateway = addresses(p.add(488)).into_iter().next().map(|g| g.0).unwrap_or_default();
            }
            p = *(p as *const *const u8);
        }
        let b = fetch(GetNetworkParams);
        if !b.is_empty() { for (i, a) in addresses((b.as_ptr() as *const u8).add(272)).into_iter().filter(|a| a.0.contains('.')).take(2).enumerate() { link.dns[i] = a.0; } }
    }
    if link.dns[0].is_empty() { link.dns[0] = link.gateway.clone(); }
    Some(link)
}
pub fn link() -> Option<Link> {
    static LAST: Mutex<Option<(std::time::Instant, Option<Link>)>> = Mutex::new(None);
    let mut g = LAST.lock().unwrap();
    if let Some((t, l)) = &*g { if t.elapsed().as_secs() < 5 { return l.clone(); } }
    let l = look();
    if g.as_ref().map(|x| &x.1) != Some(&l) {
        match &l { Some(l) => crate::log!("network: connected, address {} (mask {}, gateway {}, DNS {} {})", l.ip, l.mask, l.gateway, l.dns[0], l.dns[1]), None => crate::log!("network: the PC is offline") }
    }
    *g = Some((std::time::Instant::now(), l.clone()));
    l
}
pub fn info(code: u32) -> Option<Vec<u8>> {
    let l = link()?;
    let text = |s: &str| { let mut b = s.as_bytes().to_vec(); b.push(0); b };
    Some(match code {
        1 => vec![0; 4],
        2 => vec![0x02, 0x4f, 0x52, 0x42, 0x49, 0x54],
        3 => 1500u32.to_le_bytes().to_vec(),
        4 => 1u32.to_le_bytes().to_vec(),
        11 => vec![0; 4],
        12 | 13 | 20 => vec![0],
        14 => text(&l.ip), 15 => text(&l.mask), 16 => text(&l.gateway), 17 => text(&l.dns[0]),
        18 => text(if l.dns[1].is_empty() { "0.0.0.0" } else { &l.dns[1] }),
        19 | 21 => vec![0; 4],
        _ => return None,
    })
}

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[repr(C)]
struct PollFd { s: usize, events: i16, revents: i16 }
#[link(name = "ws2_32", kind = "raw-dylib")]
extern "system" {
    fn WSAStartup(v: u16, data: *mut u8) -> i32;
    fn WSAGetLastError() -> i32;
    fn WSAPoll(p: *mut PollFd, n: u32, ms: i32) -> i32;
    fn socket(af: i32, ty: i32, proto: i32) -> usize;
    fn closesocket(s: usize) -> i32;
    fn ioctlsocket(s: usize, cmd: i32, v: *mut u32) -> i32;
    fn connect(s: usize, a: *const u8, n: i32) -> i32;
    fn bind(s: usize, a: *const u8, n: i32) -> i32;
    fn listen(s: usize, n: i32) -> i32;
    fn accept(s: usize, a: *mut u8, n: *mut i32) -> usize;
    fn getsockname(s: usize, a: *mut u8, n: *mut i32) -> i32;
    fn getpeername(s: usize, a: *mut u8, n: *mut i32) -> i32;
    fn setsockopt(s: usize, level: i32, o: i32, v: *const u8, n: i32) -> i32;
    fn getsockopt(s: usize, level: i32, o: i32, v: *mut u8, n: *mut i32) -> i32;
    fn sendto(s: usize, b: *const u8, n: i32, f: i32, a: *const u8, an: i32) -> i32;
    fn recvfrom(s: usize, b: *mut u8, n: i32, f: i32, a: *mut u8, an: *mut i32) -> i32;
    fn shutdown(s: usize, how: i32) -> i32;
}
const IN: i16 = 0x100 | 0x200;
const OUT: i16 = 0x10;
const ERR: i16 = 1 | 2;
const EAGAIN: u32 = 35;
const EINPROGRESS: u32 = 36;
const EINTR: u32 = 4;
const EFAULT: u32 = 14;
const EINVAL: u32 = 22;
type R<T = u64> = Result<T, u32>;

fn number(e: i32) -> u32 { if (10001..10100).contains(&e) { (e - 10000) as u32 } else { 5 } }
fn last() -> u32 { number(unsafe { WSAGetLastError() }) }

pub struct Sock {
    s: usize, stream: bool, nb: AtomicBool, recv_ms: AtomicU64, send_ms: AtomicU64, aborted: AtomicU32,
    lookup: AtomicBool,
    asks: Mutex<Option<(std::sync::Weak<Sock>, Option<Instant>)>>,
    peer: Mutex<Vec<u8>>,
    pub local: Option<Arc<Local>>,
}
impl Drop for Sock { fn drop(&mut self) { if self.local.is_none() { unsafe { closesocket(self.s); } } } }
use crate::local::{Local, Pass};

fn to_host(a: &[u8]) -> R<Vec<u8>> {
    if a.len() < 2 { return Err(EINVAL); }
    let fam = if a[1] == 28 { 23 } else { a[1] };
    let n = if fam == 23 { 28 } else { 16 };
    let mut b = vec![0u8; n];
    let k = a.len().min(n);
    b[2..k].copy_from_slice(&a[2..k]);
    b[0] = fam;
    if fam != 23 { b[8..].fill(0); }
    Ok(b)
}
fn to_guest(a: &[u8]) -> Vec<u8> {
    let mut b = a.to_vec();
    if b.len() >= 2 { b[1] = if a[0] == 23 { 28 } else { a[0] }; b[0] = a.len() as u8; }
    b
}
fn name(a: &[u8]) -> String {
    match a.first() {
        Some(2) if a.len() >= 8 => format!("{}.{}.{}.{}:{}", a[4], a[5], a[6], a[7], u16::from_be_bytes([a[2], a[3]])),
        Some(23) if a.len() >= 24 => format!("[{}]:{}", std::net::Ipv6Addr::from(<[u8; 16]>::try_from(&a[8..24]).unwrap()), u16::from_be_bytes([a[2], a[3]])),
        _ => "?".into(),
    }
}
fn question(q: &[u8]) -> Option<String> {
    let (mut i, mut l) = (12, vec![]);
    loop {
        let n = *q.get(i)? as usize;
        i += 1;
        if n == 0 { return Some(l.join(".")); }
        l.push(String::from_utf8_lossy(q.get(i..i + n)?).to_lowercase());
        i += n;
    }
}

impl Sock {
    pub fn new(domain: u64, ty: u64, proto: u64) -> R<Arc<Sock>> {
        static START: std::sync::Once = std::sync::Once::new();
        START.call_once(|| unsafe { let mut d = [0u8; 512]; WSAStartup(0x202, d.as_mut_ptr()); });
        let af = match domain { 2 => 2, 28 => 23, _ => return Err(47) };
        let lookup = ty & 0xff == 12;
        let (ty, proto) = match ty as u32 & 0xff { 1 => (1, proto as i32), 2 => (2, proto as i32), 6 | 12 => (2, 0), 10 => (1, 0), _ => return Err(43) };
        let s = unsafe { socket(af, ty, if proto == 6 || proto == 17 { proto } else { 0 }) };
        if s == usize::MAX { return Err(last()); }
        let s = Sock::wrap(s, ty == 1);
        s.lookup.store(lookup, Relaxed);
        Ok(s)
    }
    fn wrap(s: usize, stream: bool) -> Arc<Sock> {
        let mut on = 1u32;
        unsafe { ioctlsocket(s, 0x8004_667e_u32 as i32, &mut on); }
        if !stream { let off = 0u32; let mut n = 0u32; unsafe { ioctl_reset(s, &off, &mut n); } }
        Arc::new(Sock { s, stream, nb: AtomicBool::new(false), lookup: AtomicBool::new(false), asks: Mutex::default(), recv_ms: AtomicU64::new(0), send_ms: AtomicU64::new(0), aborted: AtomicU32::new(0), peer: Mutex::default(), local: None })
    }
    pub fn of(l: Arc<Local>) -> Arc<Sock> {
        Arc::new(Sock { s: usize::MAX, stream: l.kind == 1, nb: AtomicBool::new(false), lookup: AtomicBool::new(false), asks: Mutex::default(), recv_ms: AtomicU64::new(0), send_ms: AtomicU64::new(0), aborted: AtomicU32::new(0), peer: Mutex::default(), local: Some(l) })
    }
    pub fn send_with(&self, b: &[u8], flags: u64, pass: Vec<Pass>) -> R {
        let Some(l) = &self.local else { return self.send(b, flags, None) };
        let aborts = self.aborted.load(Relaxed);
        l.send(b, pass, self.nonblocking() || flags & 0x80 != 0, || self.aborted.load(Relaxed) != aborts)
    }
    pub fn recv_with(&self, b: &mut [u8], flags: u64) -> R<(u64, Vec<Pass>)> {
        let Some(l) = &self.local else { return self.recv(b, flags).map(|r| (r.0, vec![])) };
        let aborts = self.aborted.load(Relaxed);
        l.recv(b, flags & 2 != 0, flags & 0x40 != 0, self.nonblocking() || flags & 0x80 != 0, self.recv_ms.load(Relaxed), || self.aborted.load(Relaxed) != aborts)
    }
    pub fn set_nonblocking(&self, on: bool) { self.nb.store(on, Relaxed); }
    pub fn nonblocking(&self) -> bool { self.nb.load(Relaxed) }
    pub fn abort(&self) { self.aborted.fetch_add(1, Relaxed); }
    pub fn ask_through(&self, s: &Arc<Sock>, us: i32) {
        *self.asks.lock().unwrap() = Some((Arc::downgrade(s), (us >= 0).then(|| Instant::now() + Duration::from_micros(us as u64))));
    }
    pub fn lookup_state(&self) -> Option<u32> {
        if !self.lookup.load(Relaxed) { return None; }
        if self.aborted.load(Relaxed) > 0 { return Some(167); }
        let g = self.asks.lock().unwrap();
        let (s, t) = g.as_ref()?;
        if s.upgrade().is_some_and(|s| s.ready().0) { return Some(165); }
        t.is_some_and(|t| Instant::now() >= t).then_some(166)
    }
    pub fn waiting(&self) -> u32 {
        if let Some(l) = &self.local { return l.waiting(); }
        if self.lookup.load(Relaxed) { return self.asks.lock().unwrap().as_ref().and_then(|a| a.0.upgrade()).map_or(0, |s| s.waiting()); }
        let mut n = 0u32;
        unsafe { ioctlsocket(self.s, 0x4004_667f, &mut n); }
        n
    }
    pub fn ready(&self) -> (bool, bool, bool) {
        if let Some(l) = &self.local { return l.ready(); }
        if self.lookup.load(Relaxed) {
            return (self.lookup_state().is_some(), false, false);
        }
        let mut p = PollFd { s: self.s, events: IN | OUT, revents: 0 };
        unsafe { WSAPoll(&mut p, 1, 0); }
        let bad = p.revents & ERR != 0;
        (p.revents & IN != 0 || bad, p.revents & OUT != 0 || bad, bad)
    }
    fn wait(&self, events: i16, ms: u64) -> R<()> {
        let (start, aborts) = (Instant::now(), self.aborted.load(Relaxed));
        loop {
            let mut p = PollFd { s: self.s, events, revents: 0 };
            if unsafe { WSAPoll(&mut p, 1, 20) } > 0 { return Ok(()); }
            if self.aborted.load(Relaxed) != aborts { return Err(EINTR); }
            if ms != 0 && start.elapsed() >= Duration::from_millis(ms) { return Err(EAGAIN); }
        }
    }
    pub fn connect(&self, a: &[u8]) -> R {
        if self.local.is_some() { return Err(56); }
        let h = to_host(a)?;
        crate::log!("network: connect to {}{}", name(&h), if self.stream { "" } else { " (datagrams)" });
        *self.peer.lock().unwrap() = h.clone();
        if unsafe { connect(self.s, h.as_ptr(), h.len() as i32) } == 0 { return Ok(0); }
        match last() {
            35 => {}
            e => return Err(e),
        }
        if self.nonblocking() { return Err(EINPROGRESS); }
        self.wait(OUT, 0)?;
        match self.error() { 0 => Ok(0), e => Err(e) }
    }
    fn error(&self) -> u32 {
        if self.local.is_some() { return 0; }
        let (mut v, mut n) = (0i32, 4);
        unsafe { getsockopt(self.s, 0xffff, 0x1007, &mut v as *mut i32 as *mut u8, &mut n); }
        if v == 0 { 0 } else { number(v) }
    }
    pub fn bind(&self, a: &[u8]) -> R { let h = to_host(a)?; if unsafe { bind(self.s, h.as_ptr(), h.len() as i32) } == 0 { Ok(0) } else { Err(last()) } }
    pub fn listen(&self, n: i32) -> R { if unsafe { listen(self.s, n) } == 0 { Ok(0) } else { Err(last()) } }
    pub fn accept(&self) -> R<(Arc<Sock>, Vec<u8>)> {
        loop {
            let (mut a, mut n) = ([0u8; 128], 128);
            let s = unsafe { accept(self.s, a.as_mut_ptr(), &mut n) };
            if s != usize::MAX { return Ok((Sock::wrap(s, true), to_guest(&a[..n as usize]))); }
            match last() { 35 if !self.nonblocking() => self.wait(IN, self.recv_ms.load(Relaxed))?, e => return Err(e) }
        }
    }
    pub fn address(&self, peer: bool) -> R<Vec<u8>> {
        if self.local.is_some() { return Ok(vec![2, 1]); }
        let (mut a, mut n) = ([0u8; 128], 128);
        if unsafe { if peer { getpeername(self.s, a.as_mut_ptr(), &mut n) } else { getsockname(self.s, a.as_mut_ptr(), &mut n) } } != 0 {
            let e = last();
            if peer || e != EINVAL { return Err(e); }
            a[0] = 2; n = 16;
        }
        Ok(to_guest(&a[..n as usize]))
    }
    pub fn ended(&self) -> bool { if let Some(l) = &self.local { return l.ended(); } let mut b = [0u8; 1]; self.stream && unsafe { recvfrom(self.s, b.as_mut_ptr(), 1, 2, std::ptr::null_mut(), std::ptr::null_mut()) } == 0 }
    pub fn shutdown(&self, how: i32) -> R { if let Some(l) = &self.local { l.shutdown(how); return Ok(0); } if unsafe { shutdown(self.s, how) } == 0 { Ok(0) } else { Err(last()) } }
    pub fn send(&self, b: &[u8], flags: u64, to: Option<&[u8]>) -> R {
        if self.local.is_some() { return self.send_with(b, flags, vec![]); }
        let h = to.map(to_host).transpose()?;
        if !self.stream {
            let to = h.clone().unwrap_or_else(|| self.peer.lock().unwrap().clone());
            if to.get(2..4) == Some(&[0, 53]) {
                if let Some(host) = question(b) {
                    static SEEN: Mutex<std::collections::BTreeSet<String>> = Mutex::new(std::collections::BTreeSet::new());
                    if SEEN.lock().unwrap().insert(host.clone()) { crate::log!("network: looking up {host}"); }
                }
            }
        }
        let f = (flags & 1) as i32 | (flags & 4) as i32;
        let quick = self.nonblocking() || flags & 0x80 != 0;
        let mut done = 0;
        loop {
            let left = &b[done..];
            let r = unsafe { sendto(self.s, left.as_ptr(), left.len().min(1 << 30) as i32, f, h.as_ref().map_or(std::ptr::null(), |a| a.as_ptr()), h.as_ref().map_or(0, |a| a.len() as i32)) };
            if r >= 0 {
                done += r as usize;
                if done >= b.len() || !self.stream || quick { return Ok(done as u64); }
                continue;
            }
            match last() {
                35 if !quick => if let Err(e) = self.wait(OUT, self.send_ms.load(Relaxed)) { return if done > 0 { Ok(done as u64) } else { Err(e) }; },
                _ if done > 0 => return Ok(done as u64),
                58 => return Err(32),
                e => return Err(e),
            }
        }
    }
    pub fn recv(&self, b: &mut [u8], flags: u64) -> R<(u64, Vec<u8>)> {
        if self.local.is_some() { return self.recv_with(b, flags).map(|r| (r.0, vec![])); }
        let f = (flags & 3) as i32;
        let quick = self.nonblocking() || flags & 0x80 != 0;
        let mut done = 0;
        loop {
            let (mut a, mut n) = ([0u8; 128], 128);
            let room = &mut b[done..];
            let r = unsafe { recvfrom(self.s, room.as_mut_ptr(), room.len().min(1 << 30) as i32, f, a.as_mut_ptr(), &mut n) };
            if r >= 0 {
                done += r as usize;
                if r > 0 && flags & 0x42 == 0x40 && self.stream && done < b.len() && !quick { continue; }
                return Ok((done as u64, if self.stream { vec![] } else { to_guest(&a[..(n as usize).min(128)]) }));
            }
            match last() {
                40 => return Ok((room.len() as u64, to_guest(&a[..(n as usize).min(128)]))),
                35 if !quick => if let Err(e) = self.wait(IN, self.recv_ms.load(Relaxed)) { return if done > 0 { Ok((done as u64, vec![])) } else { Err(e) }; },
                _ if done > 0 => return Ok((done as u64, vec![])),
                58 => return Ok((0, vec![])),
                e => return Err(e),
            }
        }
    }
    pub fn set_option(&self, level: i32, o: i32, v: &[u8]) -> R {
        let int = |i: usize| v.get(i..i + 4).map_or(0, |b| i32::from_le_bytes(b.try_into().unwrap()));
        match (level, o) {
            (0xffff, 0x1200) => { self.set_nonblocking(int(0) != 0); Ok(0) }
            (0xffff, 0x1005 | 0x1006) => {
                let us = if v.len() >= 16 { u64::from_le_bytes(v[..8].try_into().unwrap()).saturating_mul(1_000_000).saturating_add(u64::from_le_bytes(v[8..16].try_into().unwrap())) } else { int(0) as u32 as u64 };
                (if o == 0x1006 { &self.recv_ms } else { &self.send_ms }).store(us.div_ceil(1000), Relaxed);
                Ok(0)
            }
            _ if self.local.is_some() => Ok(0),
            (0xffff, 0x80) => { let l = [int(0) as u16, int(4) as u16]; unsafe { setsockopt(self.s, level, o, l.as_ptr() as *const u8, 4); } Ok(0) }
            (0xffff, 4 | 8 | 0x20 | 0x1001 | 0x1002) | (6, 1) | (0, 3 | 4 | 9..=13) | (41, _) => {
                if unsafe { setsockopt(self.s, level, o, v.as_ptr(), v.len() as i32) } == 0 || level == 41 { Ok(0) } else { Err(last()) }
            }
            _ => { crate::log!("network: socket option {level:#x}/{o:#x} = {} ignored", int(0)); Ok(0) }
        }
    }
    pub fn option(&self, level: i32, o: i32) -> Vec<u8> {
        let v = match (level, o) {
            (0xffff, 0x1007) => self.error() as i32,
            (0xffff, 0x1200) => self.nonblocking() as i32,
            (0xffff, 0x1006) => (self.recv_ms.load(Relaxed) * 1000) as i32,
            (0xffff, 0x1005) => (self.send_ms.load(Relaxed) * 1000) as i32,
            (_, 0x1008) if self.local.is_some() => self.local.as_ref().map_or(1, |l| l.kind as i32),
            _ if self.local.is_some() => 0x8000,
            (_, 0x1008) if self.lookup.load(Relaxed) => 12,
            _ => { let (mut v, mut n) = (0i32, 4); unsafe { getsockopt(self.s, level, o, &mut v as *mut i32 as *mut u8, &mut n); } v }
        };
        v.to_le_bytes().to_vec()
    }
}
#[link(name = "ws2_32", kind = "raw-dylib")]
extern "system" { fn WSAIoctl(s: usize, code: u32, i: *const u32, n: u32, o: *mut u8, on: u32, got: *mut u32, ov: *mut u8, cb: *mut u8) -> i32; }
unsafe fn ioctl_reset(s: usize, off: &u32, got: &mut u32) { WSAIoctl(s, 0x9800_000c, off, 4, std::ptr::null_mut(), 0, got, std::ptr::null_mut(), std::ptr::null_mut()); }

pub unsafe fn select(n: u64, sets: [u64; 3], until: Option<Instant>, sock: impl Fn(i32) -> Option<Arc<Sock>>) -> R {
    let n = n.min(1024);
    let bytes = (n.div_ceil(64) * 8) as usize;
    let mut want = [vec![], vec![], vec![]];
    for i in 0..3 { if sets[i] != 0 { if !crate::mem::readable(sets[i], bytes as u64) { return Err(EFAULT); } want[i] = std::slice::from_raw_parts(sets[i] as *const u8, bytes).to_vec(); } }
    let list: Vec<(usize, bool, bool, bool, Option<Arc<Sock>>)> = (0..n as usize).filter_map(|d| {
        let b = |s: &Vec<u8>| s.get(d / 8).is_some_and(|x| x >> (d % 8) & 1 != 0);
        let (r, w, e) = (b(&want[0]), b(&want[1]), b(&want[2]));
        (r || w || e).then(|| (d, r, w, e, sock(d as i32)))
    }).collect();
    loop {
        let mut got = [vec![0u8; bytes], vec![0u8; bytes], vec![0u8; bytes]];
        let mut k = 0;
        for (d, r, w, e, s) in &list {
            let (cr, cw, ce) = s.as_ref().map_or((true, true, false), |s| s.ready());
            for (i, on) in [r & cr, w & cw, e & ce].into_iter().enumerate() { if on { got[i][d / 8] |= 1 << (d % 8); k += 1; } }
        }
        if k > 0 || until.is_some_and(|t| Instant::now() >= t) {
            for i in 0..3 { if sets[i] != 0 { std::ptr::copy_nonoverlapping(got[i].as_ptr(), sets[i] as *mut u8, bytes); } }
            return Ok(k);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}
pub unsafe fn poll(at: u64, n: u64, ms: i32, sock: impl Fn(i32) -> Option<Arc<Sock>>) -> R {
    if n > 4096 || !crate::mem::readable(at, n * 8) { return Err(EFAULT); }
    let until = (ms >= 0).then(|| Instant::now() + Duration::from_millis(ms as u64));
    let list: Vec<_> = (0..n).map(|i| { let p = (at + i * 8) as *mut i32; (p, sock(*p)) }).collect();
    loop {
        let mut k = 0;
        for (p, s) in &list {
            let want = *((*p as u64 + 4) as *const u16);
            let (r, w, e) = s.as_ref().map_or((true, true, false), |s| s.ready());
            let got = if **p < 0 { 0 } else { want & (if r { 0x43 } else { 0 } | if w { 4 } else { 0 }) & !2 | if e { 0x10 } else { 0 } };
            *((*p as u64 + 6) as *mut u16) = got;
            k += (got != 0) as u64;
        }
        if k > 0 || until.is_some_and(|t| Instant::now() >= t) { return Ok(k); }
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn address(ip: [u8; 4], port: u16) -> Vec<u8> { let mut a = vec![16, 2, (port >> 8) as u8, port as u8]; a.extend(ip); a.resize(16, 0); a }
    #[test]
    fn loopback() {
        let l = Sock::new(2, 1, 0).unwrap();
        l.bind(&address([127, 0, 0, 1], 0)).unwrap();
        l.listen(4).unwrap();
        let at = l.address(false).unwrap();
        assert_eq!(at[..2], [16, 2]);
        let c = Sock::new(2, 1, 6).unwrap();
        c.set_nonblocking(true);
        assert_eq!(c.connect(&at), Err(EINPROGRESS));
        let (s, from) = l.accept().unwrap();
        assert_eq!(from[4..8], [127, 0, 0, 1]);
        while !c.ready().1 {}
        assert_eq!(c.option(0xffff, 0x1007), [0; 4]);
        let mut b = [0u8; 16];
        assert_eq!(c.recv(&mut b, 0), Err(EAGAIN));
        s.send(b"hello", 0, None).unwrap();
        while !c.ready().0 {}
        assert_eq!(c.waiting(), 5);
        assert_eq!(c.recv(&mut b, 2).unwrap().0, 5);
        assert_eq!(c.recv(&mut b, 0).unwrap().0, 5);
        assert_eq!(&b[..5], b"hello");
        s.set_option(0xffff, 0x1006, &50_000u32.to_le_bytes()).unwrap();
        assert_eq!(s.recv(&mut b, 0), Err(EAGAIN));
        s.set_option(0xffff, 0x1006, &0u32.to_le_bytes()).unwrap();
        let t = { let s = s.clone(); std::thread::spawn(move || s.recv(&mut [0u8; 4], 0).err()) };
        std::thread::sleep(Duration::from_millis(100));
        s.abort();
        assert_eq!(t.join().unwrap(), Some(EINTR));
        drop(c);
        assert_eq!(s.recv(&mut b, 0).unwrap().0, 0);
        assert!(s.ended());
    }
    #[test]
    fn a_web_page() {
        let dns: std::net::Ipv4Addr = link().unwrap().dns[0].parse().unwrap();
        let u = Sock::new(2, 2, 17).unwrap();
        u.connect(&address(dns.octets(), 53)).unwrap();
        u.set_option(0xffff, 0x1006, &5_000_000u32.to_le_bytes()).unwrap();
        u.send(b"\x12\x34\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x07example\x03com\x00\x00\x01\x00\x01", 0, None).unwrap();
        let mut b = [0u8; 2048];
        let n = u.recv(&mut b, 0).unwrap().0 as usize;
        let ip: [u8; 4] = b[n.min(41)..].get(..4).unwrap().try_into().unwrap();
        let c = Sock::new(2, 1, 6).unwrap();
        c.connect(&address(ip, 80)).unwrap();
        c.send(b"GET / HTTP/1.0\r\nHost: example.com\r\n\r\n", 0, None).unwrap();
        let mut page = vec![];
        loop { let n = c.recv(&mut b, 0).unwrap().0 as usize; if n == 0 { break; } page.extend_from_slice(&b[..n]); }
        let page = String::from_utf8_lossy(&page);
        assert!(page.starts_with("HTTP/1.") && page.contains("Example Domain"), "{page}");
    }
}
