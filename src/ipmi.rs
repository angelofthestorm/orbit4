use crate::mem;
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex};

struct Packet { kind: u32, client: u32, data: Vec<u8>, answer: Arc<Answer> }
#[derive(Default)]
struct Answer { got: Mutex<Option<(u32, Vec<Vec<u8>>)>>, ready: Condvar, given: std::sync::atomic::AtomicBool }
impl Answer {
    fn give(&self, status: u32, data: Vec<Vec<u8>>) {
        self.given.store(true, std::sync::atomic::Ordering::Relaxed);
        *self.got.lock().unwrap() = Some((status, data));
        self.ready.notify_all();
    }
    fn wait(&self) -> Option<(u32, Vec<Vec<u8>>)> {
        let g = self.got.lock().unwrap();
        let (mut g, _) = self.ready.wait_timeout_while(g, std::time::Duration::from_secs(5), |a| a.is_none()).unwrap();
        g.take()
    }
}
struct Server { name: String, handler: u64, queue: VecDeque<Packet>, current: Option<(Packet, u64, u64)>, stopped: bool }
struct Local { servers: BTreeMap<u32, Server>, sessions: BTreeMap<u32, (u32, u64)>, data: BTreeMap<u32, u64>, next: u32 }
static LOCAL: Mutex<Local> = Mutex::new(Local { servers: BTreeMap::new(), sessions: BTreeMap::new(), data: BTreeMap::new(), next: 0x4000_0000 });
static ARRIVED: Condvar = Condvar::new();
static RESULTS: Mutex<BTreeMap<(u32, u32), Option<(u32, Vec<Vec<u8>>)>>> = Mutex::new(BTreeMap::new());
static FINISHED: Condvar = Condvar::new();
static FLAGS: Mutex<BTreeMap<(u32, u32), u64>> = Mutex::new(BTreeMap::new());
fn wait_flag(kid: u32, flag: u32, pattern: u64, mode: u32, limit: Option<u64>) -> Option<u64> {
    let start = std::time::Instant::now();
    let mut r = RESULTS.lock().unwrap();
    loop {
        if r.iter().any(|(k, v)| k.0 == kid && v.is_some()) { return Some(pattern); }
        {
            let mut f = FLAGS.lock().unwrap();
            let bits = f.get(&(kid, flag)).copied().unwrap_or(0);
            if if mode & 1 != 0 { bits & pattern == pattern && pattern != 0 } else { bits & pattern != 0 } {
                if mode & 0x10 != 0 { f.insert((kid, flag), 0); } else if mode & 0x20 != 0 { f.insert((kid, flag), bits & !pattern); }
                return Some(bits);
            }
        }
        let left = match limit { Some(us) => std::time::Duration::from_micros(us).saturating_sub(start.elapsed()), None => std::time::Duration::from_secs(3600) };
        if left.is_zero() { return None; }
        r = FINISHED.wait_timeout(r, left).unwrap().0;
    }
}
static REQUESTS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
fn once(key: String) -> bool { static SEEN: Mutex<Option<HashSet<String>>> = Mutex::new(None); SEEN.lock().unwrap().get_or_insert_with(HashSet::new).insert(key) }
fn local_server(service: &str) -> Option<u32> { LOCAL.lock().unwrap().servers.iter().find(|(_, s)| s.name == service).map(|(k, _)| *k) }
fn post(server: u32, kind: u32, client: u32, data: Vec<u8>) -> Arc<Answer> {
    let answer = Arc::new(Answer::default());
    if let Some(s) = LOCAL.lock().unwrap().servers.get_mut(&server) { s.queue.push_back(Packet { kind, client, data, answer: answer.clone() }); }
    ARRIVED.notify_all();
    answer
}

struct Client { service: String, done: bool, messages: VecDeque<Vec<u8>> }
struct State { clients: BTreeMap<u32, Client>, next: u32, seen: Option<HashSet<(String, u32, u32)>> }
static STATE: Mutex<State> = Mutex::new(State { clients: BTreeMap::new(), next: 0x10, seen: None });

fn count(w: u64) -> u64 { (w as u32 as u64).min(10) }
unsafe fn word(p: u64, i: u64) -> u64 { if mem::readable(p + i * 8, 8) { ((p + i * 8) as *const u64).read_unaligned() } else { 0 } }
unsafe fn bytes(p: u64, n: u64) -> Option<&'static [u8]> {
    if n > 0 && n < 1 << 24 && mem::readable(p, n) { Some(std::slice::from_raw_parts(p as *const u8, n as usize)) } else { None }
}
pub fn hex(b: &[u8]) -> String {
    let h: Vec<String> = b.iter().take(64).map(|x| format!("{x:02x}")).collect();
    let t: String = b.iter().take(64).map(|&c| if (32..127).contains(&c) { c as char } else { '.' }).collect();
    format!("{} |{t}|{}", h.join(""), if b.len() > 64 { " ..." } else { "" })
}
unsafe fn find_name(p: u64, depth: u32) -> Option<String> {
    for i in 0..8 {
        let w = word(p, i);
        let s = mem::cstr(w);
        if s.len() > 3 && s.starts_with("Sce") && s.bytes().all(|c| c.is_ascii_graphic()) { return Some(s); }
        if depth > 0 && w > 0x1_0000 { if let Some(s) = find_name(w, depth - 1) { return Some(s); } }
    }
    let s = mem::cstr(p);
    (s.len() > 3 && s.starts_with("Sce") && s.bytes().all(|c| c.is_ascii_graphic())).then_some(s)
}

static LAUNCHED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
fn hex_short(b: &[u8]) -> String { b.iter().map(|x| format!("{x:02x}")).collect() }
pub fn send(service: &str, m: Vec<u8>) {
    for c in STATE.lock().unwrap().clients.values_mut().filter(|c| c.service == service) { c.messages.push_back(m.clone()); }
}
static NET_LOG: Mutex<std::collections::BTreeSet<(u32, Vec<String>)>> = Mutex::new(std::collections::BTreeSet::new());
static NET: Mutex<BTreeMap<(u32, u32), u32>> = Mutex::new(BTreeMap::new());
const NET_EVENTS: [u32; 5] = [0, 1 << 3, 1, 1 << 1, 1 << 2];
pub const DISK: u64 = 407_000_000_000;
const SAVED: &[u8] = b"/mnt/savedlist\0";
pub unsafe fn call(op: u32, kid: u32, result: u64, params: u64, size: u64, from: String) -> Result<u64, u32> {
    if TRACE.lock().unwrap().is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(300)) {
        crate::log!("ipmi trace: op {op:#x} kid {kid:#x} from {from}: {}", bytes(params, size.min(64)).map(hex).unwrap_or_default());
    }
    if op == 0x400 && !crate::keyhost::serves() && crate::entry::ours() { REFUSED.lock().unwrap().insert(kid); }
    if crate::keyhost::serves() && matches!(op, 0x400 | 0x320 | 0x241 | 0x243 | 0x490 | 0x491) {
        let service = STATE.lock().unwrap().clients.get(&kid).map(|c| c.service.clone()).unwrap_or_default();
        if REMOTE.contains(&service.as_str()) && !REFUSED.lock().unwrap().contains(&kid) {
            if once(format!("remote op {op:x}")) { crate::log!("ipmi: op {op:#x} on the menu's {service} ({kid:#x})"); }
            if op != 0x400 { return remote_call(op, kid, result, params, &service); }
            let data = bytes(word(params, 0), word(params, 1).min(0x1000)).map(|b| b.to_vec()).unwrap_or_default();
            let a = crate::shell::ask(&format!("c {kid:x} {service} {}", blob(&data)));
            let status = u32::from_str_radix(a.trim(), 16).unwrap_or(0x8002_0003);
            crate::log!("ipmi: the menu's {service} answered the connection of {kid:#x}: {status:#x}");
            if status == 0 {
                crate::keyhost::connected(kid);
                let st = word(params, 2);
                if mem::readable(st, 4) { (st as *mut u32).write_unaligned(0); }
                if mem::readable(result, 4) { *(result as *mut u32) = 0; }
                return Ok(0);
            }
            REFUSED.lock().unwrap().insert(kid);
        }
    }
    if matches!(op, 0x490 | 0x491) {
        let service = STATE.lock().unwrap().clients.get(&kid).map(|c| c.service.clone()).unwrap_or_default();
        if local_server(&service).is_some() {
            let (flag, pattern, mode, out, to) = (word(params, 0) as u32, word(params, 1), word(params, 2) as u32, word(params, 3), word(params, 4));
            let limit = if op == 0x491 { Some(0) } else if mem::readable(to, 4) { Some(*(to as *const u32) as u64) } else { None };
            let found = wait_flag(kid, flag, pattern, mode, limit);
            let ok = found.is_some();
            if let (Some(f), true) = (found, mem::readable(out, 8)) { (out as *mut u64).write_unaligned(f); }
            if mem::readable(result, 4) { *(result as *mut u32) = if ok { 0 } else if op == 0x491 { 0x8002_0010 } else { 0x8002_003C }; }
            return Ok(0);
        }
    }
    if op == 0x490 {
        static ASKED: Mutex<std::collections::BTreeSet<(u32, u64, u64)>> = Mutex::new(std::collections::BTreeSet::new());
        if ASKED.lock().unwrap().insert((kid, word(params, 0), word(params, 1))) { crate::log!("ipmi: wait on client {kid:#x}, flag {:#x}, pattern {:#x}", word(params, 0), word(params, 1)); }
        if STATE.lock().unwrap().clients.get_mut(&kid).is_some_and(|c| std::mem::take(&mut c.done)) {
            let (pattern, out) = (word(params, 1), word(params, 3));
            if mem::readable(out, 8) { (out as *mut u64).write_unaligned(pattern); }
            if mem::readable(result, 4) { *(result as *mut u32) = 0; }
            return Ok(0);
        }
        let (srv, to) = (STATE.lock().unwrap().clients.get(&kid).map(|c| c.service.clone()).unwrap_or_default(), word(params, 4));
        let limit = if mem::readable(to, 4) { Some(*(to as *const u32) as u64) } else { None };
        let first = STATE.lock().unwrap().seen.get_or_insert_with(HashSet::new).insert((srv.clone(), op, 0));
        if first { crate::log!("ipmi: {from} waits for an event from {srv} ({limit:?} us)"); }
        match limit { Some(us) => std::thread::sleep(std::time::Duration::from_micros(us)), None => loop { std::thread::park(); } }
        if mem::readable(result, 4) { *(result as *mut u32) = 0x8002_003C; }
        return Ok(0);
    }
    if op == 0x202 {
        if let Some(s) = LOCAL.lock().unwrap().servers.get_mut(&kid) { s.stopped = true; crate::log!("ipmi: server {kid:#x} ({}) is stopped", s.name); }
        ARRIVED.notify_all();
        if mem::readable(result, 4) { *(result as *mut u32) = 0; }
        return Ok(0);
    }
    if op == 0x201 {
        let (buf, room, info) = (word(params, 0), word(params, 1), word(params, 2));
        let mut g = LOCAL.lock().unwrap();
        if let Some((p, _, _)) = g.servers.get_mut(&kid).and_then(|s| s.current.take()) {
            if p.kind == 0x41 && !p.answer.given.load(std::sync::atomic::Ordering::Relaxed) {
                crate::log!("ipmi: server {kid:#x} left a call from {:#x} unanswered", p.client);
                p.answer.give(0x8002_0003, vec![]);
            }
        }
        loop {
            if let Some(p) = g.servers.get_mut(&kid).and_then(|s| s.queue.pop_front()) {
                let handler = g.servers[&kid].handler;
                let n = p.data.len() as u64;
                if once(format!("packet {kid} {}", p.kind)) { crate::log!("ipmi: server {kid:#x} receives packet {:#x} from {:#x}, {n} bytes into {room:#x} of room", p.kind, p.client); }
                if n <= room && mem::readable(buf, n.max(1)) { std::ptr::copy_nonoverlapping(p.data.as_ptr(), buf as *mut u8, n as usize); }
                if mem::readable(info, 24) {
                    (info as *mut u64).write_unaligned(n);
                    ((info + 8) as *mut u32).write_unaligned(p.kind);
                    ((info + 12) as *mut u32).write_unaligned(p.client);
                    ((info + 16) as *mut u64).write_unaligned(handler);
                }
                if let Some(s) = g.servers.get_mut(&kid) { s.current = Some((p, buf, n)); }
                if mem::readable(result, 4) { *(result as *mut u32) = 0; }
                return Ok(0);
            }
            if word(params, 3) != 0 || g.servers.get(&kid).map_or(true, |s| s.stopped) { if mem::readable(result, 4) { *(result as *mut u32) = 0x8002_0023; } return Ok(0); }
            g = ARRIVED.wait(g).unwrap();
        }
    }
    if op == 4 {
        let object = word(params, 0);
        let mut g = LOCAL.lock().unwrap();
        let client = g.servers.values().find_map(|s| s.current.as_ref().filter(|c| c.0.kind == 1).map(|c| c.0.client));
        g.next += 1;
        let id = g.next;
        if let Some(c) = client { g.sessions.insert(c, (id, object)); }
        g.data.insert(id, word(word(params, 1), 1));
        crate::log!("ipmi: session {id:#x} for client {client:x?}, object {object:#x}");
        if mem::readable(result, 4) { *(result as *mut u32) = id; }
        return Ok(0);
    }
    if op == 0x302 && kid >= 0x4000_0000 {
        let out = word(params, 0);
        if mem::readable(out, 4) { (out as *mut u32).write_unaligned(session_pid(kid)); }
        if mem::readable(result, 4) { *(result as *mut u32) = 0; }
        return Ok(0);
    }
    if (0x463..=0x469).contains(&op) && kid >= 0x4000_0000 {
        let out = word(params, 0);
        let v = match op { 0x468 => LOCAL.lock().unwrap().data.get(&kid).copied().unwrap_or(0), 0x463 => session_pid(kid) as u64, _ => 0 };
        if once(format!("session {op}")) { crate::log!("ipmi: session {kid:#x} asked {op:#x} from {from}: {v:#x}"); }
        let n = if matches!(op, 0x463 | 0x464 | 0x469) { 4 } else { 8 };
        if mem::readable(out, n) { std::ptr::copy_nonoverlapping(v.to_le_bytes().as_ptr(), out as *mut u8, n as usize); }
        if mem::readable(result, 4) { *(result as *mut u32) = 0; }
        return Ok(0);
    }
    if op == 0x222 {
        let mut g = LOCAL.lock().unwrap();
        for s in g.servers.values_mut() {
            if s.current.as_ref().is_some_and(|c| c.0.client == kid && c.0.kind == 3) { let c = s.current.take().unwrap(); c.0.answer.give(0, vec![]); }
        }
        let gone = g.sessions.remove(&kid);
        crate::log!("ipmi: the server let client {kid:#x} go (session {:x?})", gone.map(|s| s.0));
        if mem::readable(result, 4) { *(result as *mut u32) = 0; }
        return Ok(0);
    }
    if op == 0x212 {
        let status = if mem::readable(params, 4) { *(params as *const u32) } else { 0 };
        crate::log!("ipmi: connection of {kid:#x} answered {status:#x} by {from}"); dump_clients();
        let mut g = LOCAL.lock().unwrap();
        for s in g.servers.values_mut() {
            if s.current.as_ref().is_some_and(|c| c.0.client == kid && c.0.kind == 1) { let c = s.current.take().unwrap(); c.0.answer.give(status, vec![]); }
        }
        if mem::readable(result, 4) { *(result as *mut u32) = 0; }
        return Ok(0);
    }
    if op == 0x232 {
        let (status, n, list) = (word(params, 0) as u32, (word(params, 0) >> 32).min(10), word(params, 1));
        let outs: Vec<Vec<u8>> = (0..n).map(|i| bytes(word(list, i * 2), word(list, i * 2 + 1)).map(|b| b.to_vec()).unwrap_or_default()).collect();
        let mut g = LOCAL.lock().unwrap();
        let client = g.sessions.iter().find(|s| s.1 .0 == kid).map(|s| *s.0);
        for s in g.servers.values_mut() {
            if let Some(c) = s.current.as_ref().filter(|c| Some(c.0.client) == client && c.0.kind == 0x41) { c.0.answer.give(status, outs.clone()); }
        }
        if mem::readable(result, 4) { *(result as *mut u32) = 0; }
        return Ok(0);
    }
    if op == 0x242 {
        let (method, request, status, n, list) = (word(params, 0) as u32, (word(params, 0) >> 32) as u32, word(params, 1) as u32, ((word(params, 1) >> 32) as u32 as u64).min(10), word(params, 2));
        let outs: Vec<Vec<u8>> = (0..n).map(|i| bytes(word(list, i * 2), word(list, i * 2 + 1)).map(|b| b.to_vec()).unwrap_or_default()).collect();
        let client = LOCAL.lock().unwrap().sessions.iter().find(|s| s.1 .0 == kid).map(|s| *s.0).unwrap_or(0);
        { crate::log!("ipmi: method {method:#x} request {request} of session {kid:#x} answered {status:#x}, outputs {:?}", outs.iter().map(|o| o.len()).collect::<Vec<_>>()); }
        match RESULTS.lock().unwrap().get_mut(&(client, request)) {
            Some(e) => *e = Some((status, outs)),
            None => crate::log!("ipmi: answer to request {request} (method {method:#x}) for session {kid:#x}, client {client:#x}, which is not pending"),
        }
        FINISHED.notify_all();
        if mem::readable(result, 4) { *(result as *mut u32) = 0; }
        return Ok(0);
    }
    if op == 0x493 && kid >= 0x4000_0000 {
        let (flag, pattern) = (word(params, 0) as u32, word(params, 1));
        let client = LOCAL.lock().unwrap().sessions.iter().find(|s| s.1 .0 == kid).map(|s| *s.0).unwrap_or(0);
        { crate::log!("ipmi: session {kid:#x} sets flag {flag} of client {client:#x} to {pattern:#x}"); }
        let r = RESULTS.lock().unwrap();
        *FLAGS.lock().unwrap().entry((client, flag)).or_insert(0) |= pattern;
        drop(r);
        FINISHED.notify_all();
        if mem::readable(result, 4) { *(result as *mut u32) = 0; }
        return Ok(0);
    }
    if op == 0x444 { if mem::readable(result, 4) { *(result as *mut u32) = 0; } return Ok(0); }
    let service = STATE.lock().unwrap().clients.get(&kid).map(|c| c.service.clone()).unwrap_or_default();
    if local_server(&service).is_some() && matches!(op, 0x241 | 0x320) && !LOCAL.lock().unwrap().sessions.contains_key(&kid) {
        if once(format!("sessionless {kid}")) { crate::log!("ipmi: {from} calls {service} on client {kid:#x}, which is not connected"); }
        if mem::readable(result, 4) { *(result as *mut u32) = 0x8002_0003; }
        return Ok(0);
    }
    if let Some(server) = local_server(&service).filter(|_| matches!(op, 0x241 | 0x243)) {
        if op == 0x241 {
            let (method, ins, inl, rid) = (word(params, 0) as u32, word(params, 2) as u32 as u64, word(params, 3), word(params, 4));
            let request = REQUESTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let session = LOCAL.lock().unwrap().sessions.get(&kid).map_or(0, |s| s.1);
            let mut d = vec![];
            d.extend(session.to_le_bytes()); d.extend(method.to_le_bytes()); d.extend(request.to_le_bytes()); d.extend((ins.min(10) as u32).to_le_bytes());
            for i in 0..ins.min(10) { let b = bytes(word(inl, i * 2), word(inl, i * 2 + 1)).unwrap_or(&[]); d.extend((b.len() as u32).to_le_bytes()); d.extend(b); }
            RESULTS.lock().unwrap().insert((kid, request), None);
            if mem::readable(rid, 4) { (rid as *mut u32).write_unaligned(request); }
            crate::log!("ipmi: client {kid:#x} starts method {method:#x} of its own {service} (request {request})");
            post(server, 0x43, kid, d);
            if mem::readable(result, 4) { *(result as *mut u32) = 0; }
            return Ok(0);
        }
        let (request, ret, outs, outl) = ((word(params, 0) >> 32) as u32, word(params, 1), word(params, 2) as u32 as u64, word(params, 3));
        let mut r = RESULTS.lock().unwrap();
        let Some(Some((status, data))) = r.get(&(kid, request)).cloned() else {
            let pending = r.contains_key(&(kid, request));
            if !pending && once(format!("unknown request {kid} {request}")) { crate::log!("ipmi: {from} asks for the answer to request {request} of {kid:#x}, which is not pending"); }
            if mem::readable(result, 4) { *(result as *mut u32) = if pending { 0x8002_0023 } else { 0x8002_0002 }; }
            return Ok(0);
        };
        r.remove(&(kid, request));
        drop(r);
        for (i, d) in data.iter().enumerate().take(outs.min(10) as usize) {
            let (p, n) = (word(outl, i as u64 * 3), word(outl, i as u64 * 3 + 1) as usize);
            let m = n.min(d.len());
            if m > 0 && mem::readable(p, m as u64) { std::ptr::copy_nonoverlapping(d.as_ptr(), p as *mut u8, m); }
            let w = outl + i as u64 * 24 + 16;
            if mem::readable(w, 8) { (w as *mut u64).write_unaligned(m as u64); }
        }
        if mem::readable(ret, 4) { (ret as *mut u32).write_unaligned(status); }
        if mem::readable(result, 4) { *(result as *mut u32) = 0; }
        return Ok(0);
    }
    if let Some(server) = local_server(&service).filter(|_| matches!(op, 0x400 | 0x320)) {
        if op == 0x400 {
            let mut c = vec![0u8; 0x154];
            let put = |c: &mut Vec<u8>, at: usize, v: u64, n: usize| c[at..at + n].copy_from_slice(&v.to_le_bytes()[..n]);
            put(&mut c, 0, 1000, 4);
            put(&mut c, 8, 1, 4); put(&mut c, 0x10, 0x10000, 8); put(&mut c, 0x18, 0x10000, 8);
            put(&mut c, 0x20, 1, 4); put(&mut c, 0x28, 0x10000, 8); put(&mut c, 0x30, 0x10000, 8);
            if let Some(b) = bytes(word(params, 0), word(params, 1).min(0x1000)) {
                put(&mut c, 0x150, b.len() as u64, 4);
                c.extend_from_slice(b);
            }
            let answer = post(server, 1, kid, c);
            let status = answer.wait().map_or(0x8002_0003, |a| a.0);
            crate::log!("ipmi: {from} connected to its own {service} ({kid:#x}): {status:#x}");
            let st = word(params, 2);
            if mem::readable(st, 4) { (st as *mut u32).write_unaligned(status); }
            if mem::readable(result, 4) { *(result as *mut u32) = 0; }
            return Ok(0);
        }
        let (method, ins, outs) = (word(params, 0) as u32, (word(params, 0) >> 32).min(10), count(word(params, 1)));
        let (inl, outl, ret) = (word(params, 2), word(params, 3), word(params, 4));
        let session = LOCAL.lock().unwrap().sessions.get(&kid).map_or(0, |s| s.1);
        let mut d = vec![];
        d.extend(session.to_le_bytes()); d.extend(kid.to_le_bytes()); d.extend(method.to_le_bytes());
        d.extend((ins as u32).to_le_bytes()); d.extend((outs as u32).to_le_bytes());
        for i in 0..ins { let b = bytes(word(inl, i * 2), word(inl, i * 2 + 1)).unwrap_or(&[]); d.extend((b.len() as u32).to_le_bytes()); d.extend(b); }
        for i in 0..outs { d.extend((word(outl, i * 3 + 1) as u32).to_le_bytes()); }
        let first = once(format!("call {service} {method}"));
        if first { crate::log!("ipmi: {from} calls method {method:#x} of its own {service}, {ins} inputs, {outs} outputs"); }
        let answer = post(server, 0x41, kid, d).wait();
        let (status, data) = answer.unwrap_or((0x8002_0003, vec![]));
        if first || status != 0 { crate::log!("ipmi: method {method:#x} of {service} answered {status:#x}, outputs {:?}", data.iter().map(|d| d.len()).collect::<Vec<_>>()); }
        for (i, d) in data.iter().enumerate().take(outs as usize) {
            let (p, n) = (word(outl, i as u64 * 3), word(outl, i as u64 * 3 + 1) as usize);
            let m = n.min(d.len());
            if m > 0 && mem::readable(p, m as u64) { std::ptr::copy_nonoverlapping(d.as_ptr(), p as *mut u8, m); }
            let w = outl + i as u64 * 24 + 16;
            if mem::readable(w, 8) { (w as *mut u64).write_unaligned(m as u64); }
        }
        if mem::readable(ret, 4) { (ret as *mut u32).write_unaligned(status); }
        if mem::readable(result, 4) { *(result as *mut u32) = 0; }
        return Ok(0);
    }
    let mut g = STATE.lock().unwrap();
    let mut out = 0u32;
    match op {
        0 | 2 => {
            g.next += 1;
            let id = g.next;
            out = id;
            let name = find_name(params, 1).unwrap_or(format!("service{id:x}"));
            crate::log!("ipmi {} {name} = {id:#x}", if op == 0 { "create server" } else { "create client for" });
            let messages = if name == "SceUserService" { crate::user::greeting().into() } else { VecDeque::new() };
            if op == 0 {
                let cfg = word(params, 2);
                LOCAL.lock().unwrap().servers.insert(id, Server { name: name.clone(), handler: word(cfg, 6), queue: VecDeque::new(), current: None, stopped: false });
                let h = word(cfg, 6);
                crate::log!("ipmi: server {name} settings {}", bytes(cfg, 0x60).map(hex).unwrap_or_default());
                let vt = word(h, 0);
                let m: Vec<String> = (0..8).map(|i| crate::linker::describe(word(vt, i))).collect();
                crate::log!("ipmi: server {name} handler {h:#x}, methods {}", m.join(", "));
                for i in 0..12 { let w = word(cfg, i); if w > 0x1_0000 { crate::log!("     cfg[{i}] {w:#x} = {}", crate::linker::describe(w)); } }
            }
            g.clients.insert(id, Client { service: name, done: false, messages });
        }
        1 | 3 => {
            if crate::keyhost::serves()
                && g.clients.get(&kid).is_some_and(|c| REMOTE.contains(&c.service.as_str()))
                && !REFUSED.lock().unwrap().contains(&kid)
            {
                crate::log!("ipmi: the game closes its connection {kid:#x} to the menu");
                let q = format!("d {kid:x}");
                std::thread::spawn(move || { crate::shell::ask(&q); crate::keyhost::left(kid); });
            }
            if let Some(server) = g.clients.get(&kid).and_then(|c| local_server(&c.service)) {
                let left = LOCAL.lock().unwrap().sessions.get(&kid).copied();
                if let Some((session, _)) = left {
                    crate::log!("ipmi: client {kid:#x} leaves its session {session:#x}");
                    post(server, 3, kid, leaving(kid, left.map_or(0, |l| l.1)));
                    RESULTS.lock().unwrap().retain(|k, _| k.0 != kid);
                }
            }
            g.clients.remove(&kid);
        }
        0x46b => {}
        0x310 => { let st = word(params, 0); if mem::readable(st, 4) { (st as *mut u32).write_unaligned(0); } }
        _ => {
            if (op == 0x241 || op == 0x320) && service == "SceLncService" {
                let (n, list) = if op == 0x241 { (count(word(params, 2)), word(params, 3)) } else { (word(params, 0) >> 32, word(params, 2)) };
                let ins: Vec<String> = (0..n.min(4)).map(|i| bytes(word(list, i * 2), word(list, i * 2 + 1).min(16)).map(hex_short).unwrap_or_default()).collect();
                crate::log!("launcher: {} {:#x} [{}]", if op == 0x241 { "async" } else { "call" }, word(params, 0) as u32, ins.join(", "));
            }
            if op == 0x241 && service == "SceLncService" && matches!(word(params, 0) as u32, 0x30025 | 0x30027) {
                if let Some(a) = bytes(word(word(params, 3), 0), 4) {
                    let app = u32::from_le_bytes(a.try_into().unwrap());
                    if word(params, 0) as u32 == 0x30025 { crate::shell::app_focus(app) } else { crate::shell::controller_focus(app) }
                }
            }
            if op == 0x241 && service == "SceLncService" && matches!(word(params, 0) as u32, 0x30002 | 0x30008 | 0x30029 | 0x3002b) {
                if let Some(a) = bytes(word(word(params, 3), 0), 4) {
                    let app = u32::from_le_bytes(a.try_into().unwrap());
                    let r = match word(params, 0) as u32 { 0x30029 => crate::shell::suspend(app), 0x3002b => crate::shell::resume(app), _ => crate::shell::close_app(app) };
                    LAUNCHED.store(r, std::sync::atomic::Ordering::Relaxed);
                }
            }
            if op == 0x241 && service == "SceLncService" && word(params, 0) as u32 == 0x30000 {
                let inl = word(params, 3);
                if let Some(t) = bytes(word(inl, 2), word(inl, 3).min(16)) {
                    let title = String::from_utf8_lossy(t).trim_end_matches('\0').to_string();
                    let app = crate::shell::launch(&title);
                    crate::log!("launcher: start {title} -> app {app:#x}");
                    LAUNCHED.store(app, std::sync::atomic::Ordering::Relaxed);
                }
            }
            if op == 0x241 && service == "SceLncService" && word(params, 0) as u32 == 0x30004 {
                let inl = word(params, 3);
                let part = |i: u64| bytes(word(inl, i * 2), word(inl, i * 2 + 1).min(0x1000)).unwrap_or(&[]);
                let path = String::from_utf8_lossy(part(1)).trim_end_matches('\0').to_string();
                let args: Vec<String> = if part(2).is_empty() { vec![] } else { String::from_utf8_lossy(part(2)).trim_end_matches('\0').split('\0').map(String::from).collect() };
                crate::log!("launcher: start beside this program: {path} {args:?} with {}", hex(part(3)));
                let fd = part(3).get(8..12).map_or(-1, |b| i32::from_le_bytes(b.try_into().unwrap()));
                LAUNCHED.store(crate::shell::start_helper(&path, &args, fd), std::sync::atomic::Ordering::Relaxed);
            }
            if op == 0x241 {
                static REQUEST: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
                let id = word(params, 4);
                if mem::readable(id, 4) { (id as *mut u32).write_unaligned(REQUEST.fetch_add(1, std::sync::atomic::Ordering::Relaxed)); }
                if let Some(c) = g.clients.get_mut(&kid) { c.done = true; }
            }
            if op == 0x243 {
                let ret = word(params, 1);
                let v = if service == "SceLncService" && matches!(word(params, 0) as u32, 0x30001 | 0x30003 | 0x30005 | 0x30009 | 0x3002a | 0x3002c) { LAUNCHED.swap(0, std::sync::atomic::Ordering::Relaxed) } else { 0 };
                if mem::readable(ret, 4) { (ret as *mut u32).write_unaligned(v); }
                let found = word(word(params, 3), 0);
                if service == "SceUpdateService" && word(params, 0) as u32 == 0x3_0020 && mem::readable(found, 4) { (found as *mut u32).write_unaligned(0); }
            }
            if op == 0x252 {
                let (p, size, room) = (word(params, 1), word(params, 2), word(params, 3));
                if let Some(m) = g.clients.get_mut(&kid).and_then(|c| c.messages.pop_front()) {
                    if room >= m.len() as u64 && mem::readable(p, m.len() as u64) { std::ptr::copy_nonoverlapping(m.as_ptr(), p as *mut u8, m.len()); }
                    if mem::readable(size, 8) { (size as *mut u64).write_unaligned(m.len() as u64); }
                    if mem::readable(result, 4) { *(result as *mut u32) = 0; }
                    return Ok(0);
                }
            }
            if op == 0x252 || op == 0x251 { out = 0x8002_0023; }
            if op == 0x491 {
                let (which, pattern, at) = (word(params, 0) as u32, word(params, 1) as u32, word(params, 3));
                let mut net = NET.lock().unwrap();
                let set = net.entry((kid, which)).or_default();
                if service == "SceNetCtl" && *set & pattern != 0 && mem::readable(at, 8) {
                    (at as *mut u64).write_unaligned(*set as u64);
                    *set &= !pattern;
                } else { out = 0x8002_0010; }
            }
            if op == 0x400 {
                let st = word(params, 2);
                if mem::readable(st, 4) { (st as *mut u32).write_unaligned(0); }
            }
            if op == 0x320 {
                let (outs, list, ret) = (word(params, 1) as u32 as u64, word(params, 3), word(params, 4));
                for i in 0..outs.min(16) {
                    let (p, n) = (word(list, i * 3), word(list, i * 3 + 1));
                    if service == "SceAutoMounterIpc" && n > 8 { continue; }
                    let n = if service == "SceNpMgrIpc" && word(params, 0) as u32 == 0x24 { n.min(0x100) } else { n };
                    if service == "ScePlayGo" && word(params, 0) as u32 == 0x3000e && n == 2000 { continue; }
                    if n < 1 << 20 && mem::readable(p, n.max(1)) { std::ptr::write_bytes(p as *mut u8, 0, n as usize); }
                }
                let mut verdict = 0;
                let mut after = None;
                if service == "SceLncService" && word(params, 0) as u32 == 0x30013 && outs >= 1 && word(list, 1) >= 12 {
                    let app = crate::fs::ROOTS.get().map(|r| r.app0.clone()).unwrap_or_default();
                    let title = app.rsplit('/').next().unwrap_or("");
                    if !title.starts_with("NPXS") && crate::shell::helper().is_none() && mem::readable(word(list, 0), 12) {
                        let id = if crate::shell::GAME.load(std::sync::atomic::Ordering::Relaxed) { crate::shell::GAME_APP } else { 1 };
                        let o = word(list, 0) as *mut u32;
                        o.write_unaligned(id);
                        o.add(2).write_unaligned(5);
                    }
                }
                if service == "SceLncService" && word(params, 0) as u32 == 0x3001b && outs >= 1 {
                    let app = bytes(word(word(params, 2), 0), 4).map(|b| u32::from_le_bytes(b[..4].try_into().unwrap()));
                    match crate::shell::running_title().filter(|_| app == Some(crate::shell::GAME_APP)) {
                        Some(t) => { let (at, n) = (word(list, 0), t.len().min(15)); if word(list, 1) >= 16 && mem::readable(at, 16) { std::ptr::copy_nonoverlapping(t.as_ptr(), at as *mut u8, n); } }
                        None => verdict = 0x8094_0004,
                    }
                }
                if service == "SceLncService" && word(params, 0) as u32 == 0x3002f && outs >= 2 {
                    if let Some(b) = crate::shell::open_apps() {
                        let (at, room, count) = (word(list, 0), word(list, 1), word(list, 3));
                        if room >= b.len() as u64 && mem::readable(at, b.len() as u64) && mem::readable(count, 4) {
                            std::ptr::copy_nonoverlapping(b.as_ptr(), at as *mut u8, b.len());
                            (count as *mut u32).write_unaligned(1);
                        }
                    }
                }
                if service == "SceUserService" || service == "SceMbusIpc" {
                    let input: Vec<&[u8]> = (0..(word(params, 0) >> 32).min(16)).map(|i| bytes(word(word(params, 2), i * 2), word(word(params, 2), i * 2 + 1)).unwrap_or(&[])).collect();
                    let mut out: Vec<&mut [u8]> = (0..outs.min(16)).filter_map(|i| bytes(word(list, i * 3), word(list, i * 3 + 1))).map(|b| std::slice::from_raw_parts_mut(b.as_ptr() as *mut u8, b.len())).collect();
                    let method = word(params, 0) as u32;
                    let answer = if service == "SceUserService" { crate::user::call(method, &input, &mut out) } else { crate::pad::mbus(method, &input, &mut out) };
                    if let Some(a) = answer { (verdict, after) = a; }
                }
                if let (Some(e), Some(c)) = (after, g.clients.get_mut(&kid)) {
                    c.messages.push_back(e);
                    if service == "SceUserService" { crate::sync::raise("SceUserServiceGetEvent_", 1); crate::sync::raise("SceNpMgrEvf", 1); }
                }
                if service == "SceSaveData" {
                    let method = word(params, 0) as u32;
                    if method == 0x1234_0000 { if let Some(c) = g.clients.get_mut(&kid) { c.done = true; } }
                    let command = word(word(params, 2), 2) + 4;
                    let p = word(list, 0);
                    if method == 0x1234_0001 && mem::readable(command, 4) && *(command as *const u32) == 12 && mem::readable(p, 16) {
                        std::ptr::copy_nonoverlapping(SAVED.as_ptr(), p as *mut u8, SAVED.len());
                    }
                    let input: Vec<String> = (0..(word(params, 0) >> 32).min(4)).map(|i| { let (p, n) = (word(word(params, 2), i * 2), word(word(params, 2), i * 2 + 1)); format!("{n} bytes {}", bytes(p, n).map(hex).unwrap_or_default()) }).collect();
                    let room: Vec<u64> = (0..outs.min(8)).map(|i| word(list, i * 3 + 1)).collect();
                    crate::log!("save data {:#x}: {input:?}, answers {room:?}", word(params, 0) as u32);
                }
                if service == "SceNetCtl" {
                    let method = word(params, 0) as u32;
                    let input: Vec<String> = (0..(word(params, 0) >> 32).min(4)).map(|i| bytes(word(word(params, 2), i * 2), word(word(params, 2), i * 2 + 1)).map(hex).unwrap_or_default()).collect();
                    let room: Vec<u64> = (0..outs.min(8)).map(|i| word(list, i * 3 + 1)).collect();
                    if NET_LOG.lock().unwrap().insert((method, input.clone())) { crate::log!("network service {method:#x}: {input:?}, answers {room:?}"); }
                    let number = || { let p = word(word(params, 2), 0); if mem::readable(p, 4) { *(p as *const u32) as usize } else { 0 } };
                    let mut net = NET.lock().unwrap();
                    match method {
                        0x20014 => { let b = NET_EVENTS.get(number()).copied().unwrap_or(0); for (_, v) in net.iter_mut().filter(|(k, _)| k.0 == kid) { *v &= !b; } }
                        0x2000d => for k in 0..4 { *net.entry((kid, k)).or_default() |= NET_EVENTS[3]; },
                        0x2000a..=0x2000c => for k in 0..4 { *net.entry((kid, k)).or_default() |= NET_EVENTS[2] | if crate::net::link().is_some() { 1 << 5 } else { 0 }; },
                        0x20002 | 0x20003 if number() == 2 => { let p = word(list, 0); if mem::readable(p, 4) { (p as *mut u32).write_unaligned(if crate::net::link().is_some() { 0 } else { 0x8041_2115 }); } }
                        0x20004 | 0x20009 => { let p = word(list, 0); if mem::readable(p, 4) { (p as *mut u32).write_unaligned(if crate::net::link().is_some() { 3 } else { 0 }); } }
                        0x20005 => if let Some(b) = crate::net::info(number() as u32) {
                            let p = word(list, 0);
                            if room[0] >= b.len() as u64 && mem::readable(p, b.len() as u64) { std::ptr::copy_nonoverlapping(b.as_ptr(), p as *mut u8, b.len()); }
                        },
                        0x20019 | 0x2001a => { let p = word(list, 0); if room.first().is_some_and(|n| *n >= 16) && mem::readable(p, 16) && crate::net::link().is_some() { ((p + 4) as *mut u64).write_unaligned(1 | 2 << 32); } }
                        _ => {}
                    }
                }
                if service == "SceUpdateService" && word(params, 0) as u32 == 0x3_0031 {
                    let (p, room) = (word(list, 0), word(list, 1));
                    let url = b"http://fus01.ps4.update.playstation.net/update/ps4/list/us/ps4-updatelist.xml\0";
                    if room >= url.len() as u64 && mem::readable(p, url.len() as u64) { std::ptr::copy_nonoverlapping(url.as_ptr(), p as *mut u8, url.len()); }
                }
                if service == "SceUpdateService" && word(params, 0) as u32 == 0x3_001c && mem::readable(word(list, 0), 8) { (word(list, 0) as *mut u64).write_unaligned(1); }
                if service == "SceNpMgrIpc" {
                    let p = word(list, 0);
                    match word(params, 0) as u32 {
                        0 => if mem::readable(p, 32) { std::ptr::copy_nonoverlapping(b"SceNpMgrEvf\0".as_ptr(), p as *mut u8, 12); },
                        0xe => if mem::readable(p, 4) { (p as *mut u32).write_unaligned(1); },
                        0x24 => {
                            let users = crate::user::online();
                            let count = word(list, 3);
                            if mem::readable(p, 0x100) && mem::readable(count, 4) {
                                for (i, u) in users.iter().take(4).enumerate() {
                                    let e = p + i as u64 * 0x40;
                                    (e as *mut i32).write_unaligned(*u);
                                    ((e + 0x30) as *mut u32).write_unaligned(1);
                                }
                                (count as *mut u32).write_unaligned(users.len().min(4) as u32);
                            }
                        }
                        _ => {}
                    }
                }
                if service == "SceAppInst" && word(params, 0) as u32 == 0x20028 {
                    let question = word(word(params, 2), 0);
                    if mem::readable(question, 1) { crate::log!("install service asked for \"{}\"", mem::cstr(question)); }
                    let (p, n) = (word(list, 0), word(list, 1));
                    if n > 1 && mem::readable(p, 2) { *(p as *mut u8) = b'0'; }
                }
                if service == "SceShellCoreUtil" && matches!(word(params, 0) as u32, 0x38..=0x3a) {
                    for i in 0..outs.min(2) {
                        let p = word(list, i * 3);
                        if mem::readable(p, 8) { (p as *mut u64).write_unaligned(DISK); }
                    }
                }
                if service == "SceAppInst" && matches!(word(params, 0) as u32, 0x2003c | 0x2003d) {
                    static READY: [std::sync::atomic::AtomicBool; 2] = [const { std::sync::atomic::AtomicBool::new(false) }; 2];
                    use std::sync::atomic::Ordering::Relaxed;
                    let kind = word(params, 0) & 1;
                    let ready = &READY[kind as usize];
                    let command = word(word(params, 2), 0) + [4, 16][kind as usize];
                    match if mem::readable(command, 4) { *(command as *const u32) } else { 0 } {
                        1 => ready.store(true, Relaxed),
                        2 | 3 => ready.store(false, Relaxed),
                        _ => {}
                    }
                    let state = word(list, 6);
                    if outs > 2 && mem::readable(state, 4) { (state as *mut u32).write_unaligned(if ready.load(Relaxed) { 3 } else { 1 }); }
                }
                if service == "ScePlayGo" && outs >= 1 {
                    let (p, room) = (word(list, 0), word(list, 1));
                    let parts = || {
                        crate::fs::resolve("/app0/sce_sys/playgo-chunk.dat").and_then(|f| std::fs::read(f).ok()).filter(|b| b.len() > 12 && b.starts_with(b"plgo")).map_or(0, |b| u16::from_le_bytes([b[10], b[11]]) as u32)
                    };
                    match word(params, 0) as u32 {
                        0x30000 if mem::readable(p, 4) => (p as *mut u32).write_unaligned(1),
                        0x3000f if mem::readable(p, 4) => (p as *mut u32).write_unaligned(parts()),
                        0x30005 if mem::readable(p, 8) => (p as *mut u64).write_unaligned(!0),
                        0x30008 if room <= 1000 && mem::readable(p, room.max(1)) => std::ptr::write_bytes(p as *mut u8, 3, room as usize),
                        0x3000e if outs >= 2 => {
                            let (ask, count) = (word(word(params, 2), 0), word(list, 3));
                            let most = if mem::readable(ask, 8) { *((ask + 4) as *const u32) } else { 0 };
                            let n = parts().min(most).min(1000);
                            if mem::readable(p, n as u64 * 2) && mem::readable(count, 4) {
                                for i in 0..n { ((p + i as u64 * 2) as *mut u16).write_unaligned(i as u16); }
                                (count as *mut u32).write_unaligned(n);
                            }
                        }
                        0x3000d if room >= 16 && mem::readable(p, 16) => (p as *mut [u64; 2]).write_unaligned([1 << 30; 2]),
                        _ => {}
                    }
                }
                if matches!(service.as_str(), "SceDataTransfer" | "SceBackupRestoreUtil") { verdict = 0x8002_0023; }
                if service == "SceLncService" && word(params, 0) as u32 == 0x30030 { verdict = 0x8094_0004; }
                if mem::readable(ret, 4) { (ret as *mut u32).write_unaligned(verdict); }
            }
            let sel = word(params, 0) as u32;
            if kid >= 0x4000_0000 && kid < 0x7000_0000 { crate::log!("ipmi: unhandled op {op:#x} on session {kid:#x} from {from}, {size} bytes"); }
            if g.seen.get_or_insert_with(HashSet::new).insert((service.clone(), op, sel)) {
                crate::log!("ipmi op {op:#x} on {service} ({kid:#x}) from {from}");
                let private = kid >= 0x4000_0000 || ["Np", "Ime", "Auth", "Login", "Account"].iter().any(|n| service.contains(n));
                if private { crate::log!("     {size} bytes, not shown"); }
                if let Some(b) = bytes(params, size).filter(|_| !private) { crate::log!("     params {}", hex(b)); }
                for i in 0..if private { 0 } else { size / 8 } {
                    let p = word(params, i);
                    if p > 0x1_0000 { if let Some(b) = bytes(p, 48) { crate::log!("     [{i}] -> {}", hex(b)); } }
                }
            }
        }
    }
    if mem::readable(result, 4) { *(result as *mut u32) = out; }
    Ok(0)
}

static TRACE: Mutex<Option<std::time::Instant>> = Mutex::new(None);
unsafe fn dump_clients() {
    let h = LOCAL.lock().unwrap().servers.values().find(|s| s.name == "SceImeService").map(|s| s.handler).unwrap_or(0);
    if h == 0 { return; }
    let this = h - 0x28;
    let (mut e, end) = (word(this, 7), word(this, 8));
    crate::log!("ipmi: keyboard server {this:#x}: groups {e:#x}..{end:#x}");
    let mut n = 0;
    while e < end && n < 16 {
        let (a, b) = (word(e, 3), word(e, 4));
        let mut vals = vec![];
        let mut p = a;
        while p < b && vals.len() < 16 { vals.push(format!("{:#x}", word(p, 0))); p += 8; }
        crate::log!("     group {n} at {e:#x}: {}", vals.join(", "));
        e += 0x30; n += 1;
    }
}
pub fn tracing() -> bool { TRACE.lock().unwrap().is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(300)) }
fn leaving(client: u32, object: u64) -> Vec<u8> {
    unsafe { dump_clients(); }
    crate::log!("ipmi: telling the server client {client:#x} left (its session object {object:#x})");
    *TRACE.lock().unwrap() = Some(std::time::Instant::now());
    let mut c = vec![0u8; 0x154];
    c[..8].copy_from_slice(&object.to_le_bytes());
    c
}
fn session_pid(session: u32) -> u32 {
    let g = LOCAL.lock().unwrap();
    if g.sessions.iter().any(|(c, s)| s.0 == session && *c >= 0x7000_0000) { crate::shell::GAME_PID } else { 1000 }
}
const REMOTE: &[&str] = &["SceImeService"];
static REFUSED: Mutex<std::collections::BTreeSet<u32>> = Mutex::new(std::collections::BTreeSet::new());
fn blob(b: &[u8]) -> String { if b.is_empty() { ".".into() } else { hex_short(b) } }
fn unblob(s: &str) -> Vec<u8> { (0..s.len() / 2).filter_map(|i| u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()).collect() }
fn blobs(l: &[Vec<u8>]) -> String { if l.is_empty() { "-".into() } else { l.iter().map(|b| blob(b)).collect::<Vec<_>>().join(",") } }
fn unblobs(s: &str) -> Vec<Vec<u8>> { if s == "-" { vec![] } else { s.split(',').map(unblob).collect() } }
unsafe fn put_outputs(data: &[Vec<u8>], outs: u64, outl: u64) {
    for (i, d) in data.iter().enumerate().take(outs.min(10) as usize) {
        let (p, n) = (word(outl, i as u64 * 3), word(outl, i as u64 * 3 + 1) as usize);
        let m = n.min(d.len());
        if m > 0 && mem::readable(p, m as u64) { std::ptr::copy_nonoverlapping(d.as_ptr(), p as *mut u8, m); }
        let w = outl + i as u64 * 24 + 16;
        if mem::readable(w, 8) { (w as *mut u64).write_unaligned(m as u64); }
    }
}
unsafe fn remote_call(op: u32, kid: u32, result: u64, params: u64, service: &str) -> Result<u64, u32> {
    let set = |r: u32| if mem::readable(result, 4) { *(result as *mut u32) = r; };
    let ins = |n: u64, l: u64| -> Vec<Vec<u8>> { (0..n.min(10)).map(|i| bytes(word(l, i * 2), word(l, i * 2 + 1)).map(|b| b.to_vec()).unwrap_or_default()).collect() };
    match op {
        0x400 => {
            let data = bytes(word(params, 0), word(params, 1).min(0x1000)).map(|b| b.to_vec()).unwrap_or_default();
            let a = crate::shell::ask(&format!("c {kid:x} {service} {}", blob(&data)));
            let status = u32::from_str_radix(a.trim(), 16).unwrap_or(0x8002_0003);
            crate::log!("ipmi: connected to the menu's {service} ({kid:#x}): {status:#x}");
            let st = word(params, 2);
            if mem::readable(st, 4) { (st as *mut u32).write_unaligned(status); }
            set(0);
        }
        0x320 => {
            let (method, n, outs) = (word(params, 0) as u32, word(params, 0) >> 32, count(word(params, 1)));
            let (inl, outl, ret) = (word(params, 2), word(params, 3), word(params, 4));
            let rooms: Vec<String> = (0..outs).map(|i| format!("{:x}", word(outl, i * 3 + 1) as u32)).collect();
            let a = crate::shell::ask(&format!("s {kid:x} {method:x} {} {}", blobs(&ins(n, inl)), if rooms.is_empty() { "-".into() } else { rooms.join(",") }));
            let w: Vec<&str> = a.split_whitespace().collect();
            let status = w.first().and_then(|x| u32::from_str_radix(x, 16).ok()).unwrap_or(0x8002_0003);
            if once(format!("remote call {method}")) || status != 0 { crate::log!("ipmi: method {method:#x} of the menu's {service} answered {status:#x}"); }
            put_outputs(&unblobs(w.get(1).unwrap_or(&"-")), outs, outl);
            crate::keyhost::called(kid, method, Some(status));
            if mem::readable(ret, 4) { (ret as *mut u32).write_unaligned(status); }
            set(0);
        }
        0x241 => {
            let (method, n, inl, rid) = (word(params, 0) as u32, word(params, 2) as u32 as u64, word(params, 3), word(params, 4));
            let a = crate::shell::ask(&format!("a {kid:x} {method:x} {}", blobs(&ins(n, inl))));
            let request = u32::from_str_radix(a.trim(), 16).unwrap_or(0);
            crate::keyhost::called(kid, method, None);
            if once(format!("remote start {method}")) { crate::log!("ipmi: starts method {method:#x} of the menu's {service}"); }
            if mem::readable(rid, 4) { (rid as *mut u32).write_unaligned(request); }
            set(0);
        }
        0x243 => {
            let (request, ret, outs, outl) = ((word(params, 0) >> 32) as u32, word(params, 1), word(params, 2) as u32 as u64, word(params, 3));
            let a = crate::shell::ask(&format!("r {kid:x} {request:x}"));
            let w: Vec<&str> = a.split_whitespace().collect();
            let Some(status) = w.first().and_then(|x| u32::from_str_radix(x, 16).ok()) else { set(0x8002_0023); return Ok(0) };
            put_outputs(&unblobs(w.get(1).unwrap_or(&"-")), outs, outl);
            if mem::readable(ret, 4) { (ret as *mut u32).write_unaligned(status); }
            set(0);
        }
        _ => {
            let (flag, pattern, mode, out, to) = (word(params, 0) as u32, word(params, 1), word(params, 2) as u32, word(params, 3), word(params, 4));
            let limit = if op == 0x491 { Some(0) } else if mem::readable(to, 4) { Some(*(to as *const u32) as u64) } else { None };
            let start = std::time::Instant::now();
            let found = loop {
                let left = limit.map(|us| us.saturating_sub(start.elapsed().as_micros() as u64));
                let step = left.unwrap_or(500_000).min(500_000);
                let a = crate::shell::ask(&format!("w {kid:x} {step:x} {flag:x} {pattern:x} {mode:x}"));
                if let Some(f) = a.trim().strip_prefix("1 ") { break u64::from_str_radix(f, 16).ok(); }
                if left.is_some_and(|l| l <= step) { break None; }
            };
            let ok = found.is_some();
            if let (Some(f), true) = (found, mem::readable(out, 8)) { (out as *mut u64).write_unaligned(f); }
            set(if ok { 0 } else if op == 0x491 { 0x8002_0010 } else { 0x8002_003C });
        }
    }
    Ok(0)
}
fn as_player(mut b: Vec<u8>) -> Vec<u8> {
    let (first, player) = (crate::user::USER.to_le_bytes(), crate::shell::player().to_le_bytes());
    for c in b.chunks_exact_mut(4) { if *c == first { c.copy_from_slice(&player); } }
    b
}
pub fn serve_remote(q: &str) -> String {
    let w: Vec<&str> = q.split_whitespace().collect();
    let n = |i: usize| w.get(i).and_then(|x| u32::from_str_radix(x, 16).ok()).unwrap_or(0);
    let kid = 0x7000_0000 | n(1);
    let service = STATE.lock().unwrap().clients.get(&kid).map(|c| c.service.clone());
    match (w.first().copied(), service) {
        (Some("c"), _) => {
            let name = w.get(2).copied().unwrap_or("");
            let Some(server) = local_server(name).filter(|_| REMOTE.contains(&name)) else { return "80020003".into() };
            STATE.lock().unwrap().clients.insert(kid, Client { service: name.into(), done: false, messages: VecDeque::new() });
            let mut c = vec![0u8; 0x154];
            let put = |c: &mut Vec<u8>, at: usize, v: u64, n: usize| c[at..at + n].copy_from_slice(&v.to_le_bytes()[..n]);
            put(&mut c, 0, crate::shell::GAME_PID as u64, 4);
            put(&mut c, 8, 1, 4); put(&mut c, 0x10, 0x10000, 8); put(&mut c, 0x18, 0x10000, 8);
            put(&mut c, 0x20, 1, 4); put(&mut c, 0x28, 0x10000, 8); put(&mut c, 0x30, 0x10000, 8);
            let extra = as_player(unblob(w.get(3).unwrap_or(&"")));
            put(&mut c, 0x150, extra.len() as u64, 4);
            c.extend_from_slice(&extra);
            let status = post(server, 1, kid, c).wait().map_or(0x8002_0003, |a| a.0);
            crate::log!("ipmi: the game connected to {name} ({kid:#x}): {status:#x}");
            format!("{status:x}")
        }
        (Some(k), Some(service)) => {
            let Some(server) = local_server(&service) else { return String::new() };
            let session = LOCAL.lock().unwrap().sessions.get(&kid).map_or(0, |s| s.1);
            match k {
                "s" => {
                    let (method, ins) = (n(2), unblobs(w.get(3).unwrap_or(&"-")));
                    let rooms: Vec<u32> = w.get(4).filter(|r| **r != "-").map(|r| r.split(',').map(|x| u32::from_str_radix(x, 16).unwrap_or(0)).collect()).unwrap_or_default();
                    let mut d = vec![];
                    d.extend(session.to_le_bytes()); d.extend(kid.to_le_bytes()); d.extend(method.to_le_bytes());
                    d.extend((ins.len() as u32).to_le_bytes()); d.extend((rooms.len() as u32).to_le_bytes());
                    for b in &ins { d.extend((b.len() as u32).to_le_bytes()); d.extend(b); }
                    for r in &rooms { d.extend(r.to_le_bytes()); }
                    if once(format!("game call {method}")) { crate::log!("ipmi: the game calls method {method:#x} of {service}"); }
                    let (status, outs) = post(server, 0x41, kid, d).wait().unwrap_or((0x8002_0003, vec![]));
                    if method == 2 { crate::shell::keyboard(if status == 1 { kid } else { 0 }); }
                    format!("{status:x} {}", blobs(&outs))
                }
                "a" => {
                    let (method, ins) = (n(2), unblobs(w.get(3).unwrap_or(&"-")));
                    let request = REQUESTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let mut d = vec![];
                    d.extend(session.to_le_bytes()); d.extend(method.to_le_bytes()); d.extend(request.to_le_bytes()); d.extend((ins.len() as u32).to_le_bytes());
                    for b in &ins { d.extend((b.len() as u32).to_le_bytes()); d.extend(b); }
                    RESULTS.lock().unwrap().insert((kid, request), None);
                    if method == 4 { crate::shell::keyboard(kid); }
                    if once(format!("game start {method}")) { crate::log!("ipmi: the game starts method {method:#x} of {service}"); }
                    post(server, 0x43, kid, d);
                    format!("{request:x}")
                }
                "r" => {
                    let mut r = RESULTS.lock().unwrap();
                    match r.get(&(kid, n(2))).cloned() {
                        Some(Some((status, outs))) => { r.remove(&(kid, n(2))); format!("{status:x} {}", blobs(&outs)) }
                        _ => String::new(),
                    }
                }
                "d" => {
                    let session = LOCAL.lock().unwrap().sessions.get(&kid).map(|s| s.0).unwrap_or(0);
                    RESULTS.lock().unwrap().retain(|k, _| k.0 != kid);
                    crate::log!("ipmi: the game left {service} ({kid:#x}, session {session:#x})");
                    let object = LOCAL.lock().unwrap().sessions.get(&kid).map_or(0, |s| s.1);
                    post(server, 3, kid, leaving(kid, object));
                    STATE.lock().unwrap().clients.remove(&kid);
                    crate::shell::keyboard_left(kid);
                    "0".into()
                }
                "w" => {
                    let pattern = w.get(4).and_then(|x| u64::from_str_radix(x, 16).ok()).unwrap_or(0);
                    match wait_flag(kid, n(3), pattern, n(5), Some(n(2) as u64)) { Some(f) => format!("1 {f:x}"), None => "0".into() }
                }
                _ => String::new(),
            }
        }
        _ => "80020003".into(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn counts_ignore_the_unused_half() {
        assert_eq!(super::count(1), 1);
        assert_eq!(super::count(0x9029_c190_0000_0001), 1);
        assert_eq!(super::count(0xffff_ffff_0000_0000), 0);
        assert_eq!(super::count(11), 10);
    }
}
