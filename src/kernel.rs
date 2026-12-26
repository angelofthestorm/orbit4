use crate::{cpu::{self, Frame}, fs, linker, mem, nid, sync};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const MAIN_TID: u32 = 100001;
pub static TRACE: AtomicBool = AtomicBool::new(false);
thread_local! { pub static TID: Cell<u32> = const { Cell::new(0) }; }
static LOG: Mutex<Option<std::fs::File>> = Mutex::new(None);
static COUNTS: Mutex<BTreeMap<String, u64>> = Mutex::new(BTreeMap::new());
static MAIN_STACK: OnceLock<(u64, u64)> = OnceLock::new();
static NEXT_TID: AtomicU32 = AtomicU32::new(MAIN_TID + 1);

pub fn log_line(s: &str) {
    static WRITER: std::sync::Once = std::sync::Once::new();
    WRITER.call_once(|| { std::thread::spawn(|| loop {
        { let mut q = LINES.lock().unwrap_or_else(|e| e.into_inner()); while q.is_empty() { q = LINES_IN.wait(q).unwrap_or_else(|e| e.into_inner()); } }
        log_flush();
    }); });
    let mut q = LINES.lock().unwrap_or_else(|e| e.into_inner());
    q.extend_from_slice(s.as_bytes());
    q.push(b'\n');
    drop(q);
    LINES_IN.notify_one();
}
static LINES: Mutex<Vec<u8>> = Mutex::new(Vec::new());
static LINES_IN: std::sync::Condvar = std::sync::Condvar::new();
pub fn log_flush() {
    let mut l = LOG.lock().unwrap_or_else(|e| e.into_inner());
    let lines = std::mem::take(&mut *LINES.lock().unwrap_or_else(|e| e.into_inner()));
    if lines.is_empty() { return; }
    let f = l.get_or_insert_with(|| {
        let _ = std::fs::create_dir_all("runtime");
        std::fs::File::create(crate::shell::file("orbit4.log")).expect("log file")
    });
    let _ = f.write_all(&lines);
    let _ = std::io::stderr().write_all(&lines);
}
static DOING: Mutex<BTreeMap<u32, ([u64; 5], bool, u64)>> = Mutex::new(BTreeMap::new());
pub fn watch() {
    let Some(every) = std::env::var("ORBIT4_WATCH").ok().and_then(|v| v.parse::<u64>().ok()) else { return };
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(every));
        let d = DOING.lock().unwrap().clone();
        let s: Vec<String> = d.iter().filter(|(t, _)| **t == MAIN_TID || **t == 100015).map(|(t, (w, inside, _))| format!("[{t}] {} {}({:x}, {:x})", if *inside { "in" } else { "after" }, name(w[0] as u32), w[1], w[2])).collect();
        log_line(&format!("watch: {} handovers; {}", crate::sync::HANDOVERS.load(Relaxed), s.join("; ")));
    });
}
pub fn finish(code: i32) -> ! {
    crate::shell::close();
    crate::window::save(&crate::shell::file("screen.bmp"));
    if TRACE.load(Relaxed) || std::env::var_os("ORBIT4_LINKS").is_some() { unsafe { crate::managed::links("app.exe.sprx", 0x138_e530, "runtime/links.txt"); } }
    let d = std::mem::take(&mut *DOING.lock().unwrap_or_else(|e| e.into_inner()));
    log_line("\n-- threads --");
    for (t, (w, inside, bp)) in d {
        let what = format!("{}({:x}, {:x}, {:x}) <- {}", name(w[0] as u32), w[1], w[2], w[3], linker::describe(w[4]));
        let stack = mem::query(bp, false).map(|(_, r)| r.name).filter(|n| !n.is_empty() && n != "anon").map(|n| format!(" \"{n}\"")).unwrap_or_default();
        log_line(&format!("[{t}]{stack} {} {what}", if inside { "waiting in" } else { "running since" }));
        if inside && w[0] == 454 && mem::readable(w[1] & !7, 48) {
            let at = (w[1] & !7) - 16;
            if mem::readable(at, 48) { log_line(&format!("     lock memory at {at:#x}: {:x?}", unsafe { std::slice::from_raw_parts(at as *const u32, 12) })); }
        }
        if inside { unsafe { cpu::backtrace(bp) } }
        if !inside {
            for _ in 0..5 {
                if let Some((ip, bp)) = crate::threads::sample(t) { log_line(&format!("     now at {}", linker::describe(ip))); unsafe { cpu::backtrace(bp) } }
                std::thread::sleep(Duration::from_millis(30));
            }
        }
    }
    let c = std::mem::take(&mut *COUNTS.lock().unwrap_or_else(|e| e.into_inner()));
    if !c.is_empty() {
        log_line("\n-- not implemented yet, by number of calls --");
        let mut v: Vec<_> = c.into_iter().collect();
        v.sort_by_key(|x| std::cmp::Reverse(x.1));
        for (k, n) in v.iter().take(60) { log_line(&format!("{n:>7}  {k}")); }
    }
    log_flush();
    std::process::exit(code)
}
pub fn set_main_stack(a: u64, n: u64) { let _ = MAIN_STACK.set((a, n)); }

type R = Result<u64, u32>;
const ENOENT: u32 = 2;
const ESRCH: u32 = 3;
const EIO: u32 = 5;
const EBADF: u32 = 9;
const ENOMEM: u32 = 12;
const EFAULT: u32 = 14;
const EINVAL: u32 = 22;
const ENOSYS: u32 = 78;

pub enum Node { Console, File(std::fs::File), Dir(Vec<(String, bool)>, usize), Dev(String), Shm(String), Shared(std::sync::Arc<Shm>), Queue, Socket { peer: String, sent: Vec<u8>, reply: Vec<u8> }, Net(std::sync::Arc<crate::net::Sock>) }
static FDS: Mutex<BTreeMap<i32, (Node, String)>> = Mutex::new(BTreeMap::new());
use crate::local::{Local, Pass, Shm};
pub fn give(text: &str) -> Option<()> {
    let Pass::Sock(l) = Pass::open(text)? else { return None };
    let fd = new_fd(Node::Net(crate::net::Sock::of(l)), "socket to the parent");
    log_line(&format!("descriptor {fd} is {text}"));
    Some(())
}
pub fn pair_end(fd: i32) -> Option<std::sync::Arc<Local>> { net(fd)?.local.clone() }
unsafe fn passed(at: u64, n: u64) -> Result<Vec<Pass>, u32> {
    let (mut o, mut out) = (0, vec![]);
    while at != 0 && o + 12 <= n {
        let len = g32(at + o)? as u64;
        if len < 12 { break; }
        if g32(at + o + 4)? == 0xffff && g32(at + o + 8)? == 1 {
            for i in 0..(len - 16) / 4 {
                let fd = g32(at + o + 16 + i * 4)? as i32;
                let t = FDS.lock().unwrap();
                match t.get(&fd) {
                    Some((Node::Net(s), _)) if s.local.is_some() => out.push(Pass::Sock(s.local.clone().unwrap())),
                    Some((Node::Shared(m), _)) => out.push(Pass::Shm(m.clone())),
                    Some((_, name)) => { log_line(&format!("descriptor {fd} ({name}) cannot be handed to another process")); return Err(EINVAL); }
                    None => return Err(EBADF),
                }
            }
        }
        o += len.next_multiple_of(8);
    }
    Ok(out)
}
fn new_fd(n: Node, p: &str) -> u64 {
    let mut t = FDS.lock().unwrap();
    if t.is_empty() { for i in 0..3 { t.insert(i, (Node::Console, "console".into())); } }
    let fd = (0..).find(|i| !t.contains_key(i)).unwrap();
    t.insert(fd, (n, p.into()));
    fd as u64
}

fn net(fd: i32) -> Option<std::sync::Arc<crate::net::Sock>> { match FDS.lock().unwrap().get(&fd) { Some((Node::Net(s), _)) => Some(s.clone()), _ => None } }
fn close(fd: i32) -> R {
    let old = FDS.lock().unwrap().remove(&fd).ok_or(EBADF)?;
    if let Node::Net(s) = &old.0 { s.abort(); KNOTES.lock().unwrap().retain(|k| k.ident != fd as u64 || !matches!(k.filter, -1 | -2)); }
    Ok(0)
}
unsafe fn give_address(a: &[u8], at: u64, len: u64) -> Result<(), u32> {
    if at == 0 || len == 0 { return Ok(()); }
    let n = (g32(len)? as usize).min(a.len());
    buf(at, n as u64)?.copy_from_slice(&a[..n]);
    w32(len, a.len() as u32)
}
unsafe fn pieces(at: u64, n: u64) -> Result<Vec<(u64, u64)>, u32> { (0..n.min(1024)).map(|i| Ok((g64(at + i * 16)?, g64(at + i * 16 + 8)?))).collect() }
unsafe fn gather(l: &[(u64, u64)]) -> Result<Vec<u8>, u32> { let mut v = vec![]; for (p, n) in l { v.extend_from_slice(buf(*p, *n)?); } Ok(v) }
unsafe fn scatter(l: &[(u64, u64)], mut b: &[u8]) -> Result<(), u32> {
    for (p, n) in l { let k = (*n as usize).min(b.len()); buf(*p, k as u64)?.copy_from_slice(&b[..k]); b = &b[k..]; }
    Ok(())
}
fn ok(a: u64, n: u64) -> bool { mem::readable(a, n) }
unsafe fn w32(a: u64, v: u32) -> Result<(), u32> { if !ok(a, 4) { return Err(EFAULT); } (a as *mut u32).write_unaligned(v); Ok(()) }
unsafe fn w64(a: u64, v: u64) -> Result<(), u32> { if !ok(a, 8) { return Err(EFAULT); } (a as *mut u64).write_unaligned(v); Ok(()) }
unsafe fn g32(a: u64) -> Result<u32, u32> { if ok(a, 4) { Ok((a as *const u32).read_unaligned()) } else { Err(EFAULT) } }
unsafe fn g64(a: u64) -> Result<u64, u32> { if ok(a, 8) { Ok((a as *const u64).read_unaligned()) } else { Err(EFAULT) } }
unsafe fn buf<'a>(a: u64, n: u64) -> Result<&'a mut [u8], u32> {
    if n == 0 { return Ok(&mut []); }
    if !ok(a, n) { return Err(EFAULT); }
    Ok(std::slice::from_raw_parts_mut(a as *mut u8, n as usize))
}

#[no_mangle]
unsafe extern "C" fn orbit_dispatch(f: &mut Frame) {
    crate::threads::enter(f);
    dispatch(f);
    crate::threads::leave();
}
unsafe fn dispatch(f: &mut Frame) {
    let n = f.rax as u32;
    if n & linker::UNRESOLVED != 0 {
        let (nid, lib, from) = linker::WORLD.read().unwrap().unresolved[(n & !linker::UNRESOLVED) as usize].clone();
        note(format!("import {lib}::{nid} used by {from}"), f);
        f.rax = 0;
        return;
    }
    let tid = TID.with(|t| t.get());
    if n & crate::videoout::HOOK != 0 {
        DOING.lock().unwrap().insert(tid, ([n as u64, f.rdi, f.rsi, f.rdx, f.caller()], true, f.rbp));
        f.rax = crate::videoout::call(n & 0xffff, f);
        if let Some((sp, a, b)) = crate::entry::detour() { (f.rsp, f.rdi, f.rsi) = (sp, a, b); }
        if let Some(d) = DOING.lock().unwrap().get_mut(&tid) { d.1 = false; }
        return;
    }
    DOING.lock().unwrap().insert(tid, ([n as u64, f.rdi, f.rsi, f.rdx, f.caller()], true, f.rbp));
    let r = syscall(n, f);
    if let Some(d) = DOING.lock().unwrap().get_mut(&tid) { d.1 = false; }
    static MEMTRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *MEMTRACE.get_or_init(|| std::env::var_os("ORBIT4_MEMTRACE").is_some()) && matches!(n, 477 | 73 | 588 | 628 | 654 | 655 | 657 | 74) {
        let a: Vec<String> = (0..6).map(|i| format!("{:x}", f.arg(i))).collect();
        let res = match &r { Ok(v) => format!("{v:#x}"), Err(e) => format!("error {e}") };
        let extra = if n == 588 { format!(" \"{}\"", mem::cstr(f.arg(2))) } else { String::new() };
        log_line(&format!("mem trace [{}] {}({}) = {res}{extra} <- {}", TID.with(|t| t.get()), name(n), a.join(", "), linker::describe(f.caller())));
    }
    if TRACE.load(Relaxed) && !matches!(n, 608 | 340 | 587 | 557 | 20 | 591) {
        let a: Vec<String> = (0..6).map(|i| format!("{:x}", f.arg(i))).collect();
        let res = match &r { Ok(v) => format!("{v:#x}"), Err(e) => format!("error {e}") };
        log_line(&format!("[{}] {}({}) = {res} <- {}", TID.with(|t| t.get()), name(n), a.join(", "), linker::describe(f.caller())));
    }
    match r { Ok(v) => { f.rax = v; f.err = 0; } Err(e) => { f.rax = e as u64; f.err = 1; } }
}
fn note(k: String, f: &Frame) {
    let first = { let mut c = COUNTS.lock().unwrap(); let e = c.entry(k.clone()).or_insert(0); *e += 1; *e == 1 };
    if first {
        let a: Vec<String> = (0..6).map(|i| format!("{:x}", f.arg(i))).collect();
        log_line(&format!("?? {k} ({}) from {}", a.join(", "), linker::describe(f.caller())));
    }
}

fn name(n: u32) -> String {
    if n & crate::videoout::HOOK != 0 { return crate::videoout::FUNCS.get((n & 0xffff) as usize).map_or("?", |f| f.1).to_string(); }
    let s = match n {
        1 => "exit", 3 => "read", 4 => "write", 5 => "open", 6 => "close", 20 => "getpid", 54 => "ioctl", 73 => "munmap", 74 => "mprotect",
        116 => "gettimeofday", 165 => "sysarch", 188 => "stat", 189 => "fstat", 202 => "sysctl", 232 => "clock_gettime", 234 => "clock_getres",
        240 => "nanosleep", 120 => "readv", 121 => "writev", 476 => "pwrite", 272 => "getdents", 331 => "sched_yield", 340 => "sigprocmask", 416 => "sigaction", 417 => "sigreturn", 362 => "kqueue", 363 => "kevent",
        431 => "thr_exit", 432 => "thr_self", 433 => "thr_kill", 454 => "umtx_op", 455 => "thr_new", 464 => "thr_set_name", 466 => "rtprio_thread",
        477 => "mmap", 478 => "lseek", 482 => "shm_open", 487 => "cpuset_getaffinity", 488 => "cpuset_setaffinity", 532 => "regmgr_call",
        538 => "evf_create", 540 => "evf_open", 542 => "evf_wait", 544 => "evf_set", 548 => "batch_map", 549 => "osem_create", 557 => "namedobj_create", 558 => "namedobj_delete",
        572 => "virtual_query", 585 => "is_in_sandbox", 586 => "dmem_container", 587 => "get_authinfo", 588 => "mname", 591 => "dynlib_dlsym",
        592 => "dynlib_get_list", 593 => "dynlib_get_info", 594 => "dynlib_load_prx", 598 => "dynlib_get_proc_param", 599 => "dynlib_process_needed_and_relocate",
        601 => "mdbg_service", 602 => "randomized_path", 604 => "dl_get_metadata", 606 => "is_development_mode", 607 => "get_self_auth_info",
        608 => "dynlib_get_info_ex", 610 => "budget_get_ptype", 612 => "get_proc_type_info", 616 => "thr_get_name", 622 => "ipmimgr_call",
        628 => "mmap_dmem", 629 => "physhm_open", 646 => "get_kernel_mem_statistics", 661 => "aio_submit", 662 => "aio_multi_delete", 663 => "aio_multi_wait", 664 => "aio_multi_poll", 666 => "aio_multi_cancel", 669 => "aio_submit_cmd", 647 => "get_sdk_compiled_version", 649 => "dynlib_get_obj_member",
        _ => return format!("syscall_{n}"),
    };
    s.into()
}

unsafe fn syscall(n: u32, f: &mut Frame) -> R {
    if n != 622 && crate::ipmi::tracing() { log_line(&format!("sys trace: {n} ({:#x}, {:#x}, {:#x}) from {}", f.rdi, f.rsi, f.rdx, if mem::readable(f.rbp + 8, 8) { linker::describe(*((f.rbp + 8) as *const u64)) } else { "?".into() })); }
    let a = |i| f.arg(i);
    match n {
        1 => { log_line(&format!("guest process exit({})", a(0) as i32)); cpu::backtrace(f.rbp); finish(0) }
        3 => read(a(0) as i32, buf(a(1), a(2))?, None),
        475 => read(a(0) as i32, buf(a(1), a(2))?, Some(a(3))),
        476 => pwrite(a(0) as i32, buf(a(1), a(2))?, a(3)),
        120 | 121 if net(a(0) as i32).is_some() => {
            let (s, l) = (net(a(0) as i32).ok_or(EBADF)?, pieces(a(1), a(2))?);
            if n == 121 { return s.send(&gather(&l)?, 0, None); }
            let mut b = vec![0; l.iter().map(|x| x.1 as usize).sum::<usize>().min(1 << 26)];
            let k = s.recv(&mut b, 0)?.0;
            scatter(&l, &b[..k as usize])?;
            Ok(k)
        }
        27 | 28 => {
            let (s, m) = (net(a(0) as i32).ok_or(if FDS.lock().unwrap().contains_key(&(a(0) as i32)) { 38u32 } else { EBADF })?, a(1));
            let l = pieces(g64(m + 16)?, g32(m + 24)? as u64)?;
            if n == 28 {
                let to = if g64(m)? != 0 { Some(buf(g64(m)?, g32(m + 8)? as u64)?.to_vec()) } else { None };
                if s.local.is_some() { return s.send_with(&gather(&l)?, a(2), passed(g64(m + 32)?, g32(m + 40)? as u64)?); }
                return s.send(&gather(&l)?, a(2), to.as_deref());
            }
            let mut b = vec![0; l.iter().map(|x| x.1 as usize).sum::<usize>().min(1 << 26)];
            if s.local.is_some() {
                let (k, got) = s.recv_with(&mut b, a(2))?;
                scatter(&l, &b[..k as usize])?;
                let (at, room) = (g64(m + 32)?, g32(m + 40)? as usize);
                let fds: Vec<u32> = got.into_iter().map(|p| match p {
                    Pass::Sock(l) => new_fd(Node::Net(crate::net::Sock::of(l)), "received socket"),
                    Pass::Shm(o) => { let n = o.name.clone(); new_fd(Node::Shared(o), &n) }
                } as u32).collect();
                let fit = if at == 0 { 0 } else { fds.len().min(room.saturating_sub(16) / 4) };
                for fd in &fds[fit..] { let _ = close(*fd as i32); }
                let len = if fit > 0 { 16 + fit * 4 } else { 0 };
                if fit > 0 {
                    w32(at, len as u32)?; w32(at + 4, 0xffff)?; w32(at + 8, 1)?; w32(at + 12, 0)?;
                    for (i, fd) in fds[..fit].iter().enumerate() { w32(at + 16 + i as u64 * 4, *fd)?; }
                }
                w32(m + 40, len as u32)?; w32(m + 44, if fit < fds.len() { 0x20 } else { 0 })?;
                return Ok(k);
            }
            let (k, from) = s.recv(&mut b, a(2))?;
            scatter(&l, &b[..k as usize])?;
            if g64(m)? != 0 { give_address(&from, g64(m)?, m + 8)?; }
            w32(m + 40, 0)?; w32(m + 44, 0)?;
            Ok(k)
        }
        42 => {
            let (x, y) = Local::pair(1)?;
            let r = new_fd(Node::Net(crate::net::Sock::of(x)), "pipe");
            f.rdx = new_fd(Node::Net(crate::net::Sock::of(y)), "pipe");
            Ok(r)
        }
        135 => {
            let (x, y) = Local::pair(match a(1) as u32 & 0xff { 2 => 2, 5 => 5, _ => 1 })?;
            let f = [x, y].map(|l| { let s = crate::net::Sock::of(l); if a(1) & 0x2000_0000 != 0 { s.set_nonblocking(true); } new_fd(Node::Net(s), "socket pair") });
            w32(a(3), f[0] as u32)?; w32(a(3) + 4, f[1] as u32)?;
            Ok(0)
        }
        29 => { let (k, from) = net(a(0) as i32).ok_or(EBADF)?.recv(buf(a(1), a(2))?, a(3))?; give_address(&from, a(4), a(5))?; Ok(k) }
        133 => { let to = if a(4) != 0 && a(5) != 0 { Some(buf(a(4), a(5) & 0xff)?.to_vec()) } else { None }; net(a(0) as i32).ok_or(EBADF)?.send(buf(a(1), a(2))?, a(3), to.as_deref()) }
        30 => {
            let (s, from) = net(a(0) as i32).ok_or(EBADF)?.accept()?;
            give_address(&from, a(1), a(2))?;
            Ok(new_fd(Node::Net(s), "accepted socket"))
        }
        31 | 32 if net(a(0) as i32).is_some() => { give_address(&net(a(0) as i32).ok_or(EBADF)?.address(n == 31)?, a(1), a(2))?; Ok(0) }
        104 if net(a(0) as i32).is_some() => net(a(0) as i32).ok_or(EBADF)?.bind(buf(a(1), a(2) & 0xff)?),
        106 if net(a(0) as i32).is_some() => net(a(0) as i32).ok_or(EBADF)?.listen(a(1) as i32),
        134 if net(a(0) as i32).is_some() => net(a(0) as i32).ok_or(EBADF)?.shutdown(a(1) as i32),
        105 if net(a(0) as i32).is_some() => net(a(0) as i32).ok_or(EBADF)?.set_option(a(1) as i32, a(2) as i32, buf(a(3), a(4) & 0xffff)?),
        118 if net(a(0) as i32).is_some() => {
            let (v, room) = (net(a(0) as i32).ok_or(EBADF)?.option(a(1) as i32, a(2) as i32), g32(a(4))? as usize);
            let k = v.len().min(room);
            buf(a(3), k as u64)?.copy_from_slice(&v[..k]);
            w32(a(4), k as u32)?;
            Ok(0)
        }
        101 | 102 => { if let Some(s) = net(a(0) as i32) { s.abort(); } Ok(0) }
        93 => {
            let until = if a(4) == 0 { None } else { Some(Instant::now() + Duration::from_secs(g64(a(4))?.min(1 << 32)) + Duration::from_micros(g64(a(4) + 8)?)) };
            crate::net::select(a(0), [a(1), a(2), a(3)], until, net)
        }
        209 => crate::net::poll(a(0), a(1), a(2) as i32, net),
        120 | 121 => {
            let mut total = 0;
            for i in 0..a(2).min(1024) {
                let (p, n) = (g64(a(1) + i * 16)?, g64(a(1) + i * 16 + 8)?);
                if n == 0 { continue; }
                let got = if n_is_read(f.rax) { read(a(0) as i32, buf(p, n)?, None)? } else { write(a(0) as i32, buf(p, n)?)? };
                total += got;
                if got < n { break; }
            }
            Ok(total)
        }
        4 => { let b = buf(a(1), a(2))?; unsafe { printed_at(b, f.rbp) }; write(a(0) as i32, b) }
        5 => {
            let p = mem::cstr(a(0));
            if p.ends_with("-corrupt") || (p.ends_with("db-err") && a(1) & 3 != 0) { log_line(&format!("damage report {p}")); cpu::backtrace(f.rbp); crate::managed::strings(f.rsp); }
            open(&p, a(1))
        }
        6 => close(a(0) as i32),
        20 => Ok(crate::shell::pid() as u64),
        37 if crate::shell::stop_helper(a(0) as u32) => Ok(0),
        24 | 25 | 43 | 47 | 253 => Ok(0),
        73 if SHM.lock().unwrap().values().any(|(at, n)| a(0) >= *at && a(0) < at + n) => Ok(0),
        73 => if mem::unmap(a(0), a(1)) { Ok(0) } else { Err(EINVAL) },
        74 => if mem::protect(a(0), a(1), a(2) as u32) { Ok(0) } else { Err(EINVAL) },
        75 | 203 | 204 | 324 | 325 => Ok(0),
        116 => {
            let d = clock(0);
            if a(0) != 0 { w64(a(0), d.as_secs())?; w64(a(0) + 8, d.subsec_micros() as u64)?; }
            Ok(0)
        }
        165 => match a(0) {
            129 => { cpu::set_fsbase(g64(a(1))?); Ok(0) }
            128 => { w64(a(1), cpu::fsbase())?; Ok(0) }
            o => { note(format!("sysarch op {o}"), f); Ok(0) }
        },
        188 | 190 => stat(&mem::cstr(a(0)), a(1)),
        189 => fstat(a(0) as i32, a(1)),
        202 => sysctl(f),
        232 => { let d = clock(a(0) as u32); w64(a(1), d.as_secs())?; w64(a(1) + 8, d.subsec_nanos() as u64)?; Ok(0) }
        234 => { if a(1) != 0 { w64(a(1), 0)?; w64(a(1) + 8, 100)?; } Ok(0) }
        240 => { std::thread::sleep(Duration::from_secs(g64(a(0))?) + Duration::from_nanos(g64(a(0) + 8)?)); Ok(0) }
        331 => { std::thread::yield_now(); Ok(0) }
        340 => { if a(2) != 0 { buf(a(2), 16)?.fill(0); } Ok(0) }
        416 => {
            let new = if a(1) != 0 { Some(g64(a(1))?) } else { None };
            if a(2) != 0 { buf(a(2), 32)?.fill(0); }
            let old = crate::signal::set(a(0) as usize, new);
            if a(2) != 0 { w64(a(2), old)?; }
            Ok(0)
        }
        417 => crate::signal::restore(a(0)),
        431 => {
            if a(0) != 0 { w64(a(0), 1)?; let _ = sync::umtx(a(0), 3, i32::MAX as u64, 0, 0, 0); }
            DOING.lock().unwrap().remove(&TID.with(|t| t.get()));
            crate::threads::remove(TID.with(|t| t.get()));
            crate::win::ExitThread(0)
        }
        332 => Ok(767),
        333 => Ok(256),
        58 => Err(EINVAL),
        432 => { w64(a(0), TID.with(|t| t.get()) as u64)?; Ok(0) }
        455 => thr_new(a(0)),
        632 => crate::threads::suspend(a(0) as u32),
        633 => crate::threads::resume(a(0) as u32),
        634 => crate::threads::get_context(a(0) as u32, buf(a(1), 0x500)?),
        466 => {
            static PRIO: Mutex<BTreeMap<u64, u32>> = Mutex::new(BTreeMap::new());
            let t = if a(1) == 0 { TID.with(|t| t.get()) as u64 } else { a(1) };
            if a(0) == 1 { PRIO.lock().unwrap().insert(t, g32(a(2))?); }
            else { let v = PRIO.lock().unwrap().get(&t).copied().unwrap_or(700 << 16 | 10); w32(a(2), v)?; }
            Ok(0)
        }
        638 | 639 => {
            let i = if n == 638 { 1 } else { 2 };
            if a(i) != 0 { w64(a(i), a(0))?; }
            if a(i + 1) != 0 { w64(a(i + 1), a(0))?; w64(a(i + 1) + 8, 0)?; }
            Ok(0)
        }
        464 | 488 | 15 => Ok(0),
        117 => { buf(a(1), 144)?.fill(0); Ok(0) }
        487 => { let b = buf(a(4), a(3))?; b.fill(0); if let Some(x) = b.first_mut() { *x = 0x7f; } Ok(0) }
        454 => sync::umtx(a(0), a(1) as u32, a(2), a(3), a(4), TID.with(|t| t.get())),
        538 => sync::create(&mem::cstr(a(0)), sync::Kind::Flag(a(2))),
        539 | 541 | 550 | 552 => sync::delete(a(0) as u32),
        540 => sync::open(&mem::cstr(a(0)), true),
        542 | 543 => sync::evf_wait(a(0) as u32, a(1), a(2) as u32, a(3), a(4), n == 543),
        544 => {
            if sync::name_of(a(0) as u32).as_deref() == Some("SceSystemStateMgrStatus") { crate::shell::power(a(1)); }
            sync::evf_change(a(0) as u32, |b| b | a(1))
        }
        545 => sync::evf_change(a(0) as u32, |b| b & a(1)),
        546 => sync::evf_change(a(0) as u32, |_| a(1)),
        549 => sync::create(&mem::cstr(a(0)), sync::Kind::Sem { count: a(2) as i32 as i64, max: a(3) as i32 as i64 }),
        551 => sync::open(&mem::cstr(a(0)), false),
        553 | 554 => sync::sem_wait(a(0) as u32, a(1) as i32 as i64, a(2), n == 554),
        555 => sync::sem_signal(a(0) as u32, a(1) as i32 as i64),
        557 => { static N: AtomicU32 = AtomicU32::new(1); Ok(N.fetch_add(1, Relaxed) as u64) }
        558 => Ok(0),
        572 => virtual_query(a(0), a(1), a(2), a(3)),
        585 => Ok(0),
        587 => {
            let b = buf(a(1), 136)?;
            b.fill(0);
            b[..8].copy_from_slice(&0x3800_0000_0000_000Fu64.to_le_bytes());
            b[8..40].fill(0xff);
            Ok(0)
        }
        586 => Ok(1),
        612 => { if ok(a(0), 4) { w32(a(0), 0)?; } Ok(0) }
        610 => Ok(0),
        622 if a(0) == 0x212 && unsafe { mem::readable(a(3), 4) && *(a(3) as *const u32) != 0 } => {
            log_line("ipmi: a connection is refused from:");
            unsafe { crate::cpu::backtrace(f.rbp) };
            crate::ipmi::call(a(0) as u32, a(1) as u32, a(2), a(3), a(4), linker::describe(*((f.rbp + 8) as *const u64)))
        }
        622 => crate::ipmi::call(a(0) as u32, a(1) as u32, a(2), a(3), a(4), linker::describe(*((f.rbp + 8) as *const u64))),
        601 => {
            if a(0) == 3 { log_line(&format!("guest raised fatal error {:#x}", a(1) as u32)); cpu::backtrace(f.rbp); crate::managed::exceptions(f.rsp); }
            if a(0) == 14 { if !mem::readable(a(1), 4) { return Err(EFAULT); } *(a(1) as *mut u32) = 0; }
            if a(0) == 8 { loop { std::thread::sleep(std::time::Duration::from_secs(3600)); } }
            Ok(0)
        }
        532 => {
            let k = format!("registry op {:#x} key {:#x}", a(0), a(1));
            if !COUNTS.lock().unwrap().contains_key(&k) && a(0) % 2 == 1 && ok(a(3), a(4).min(64)) { log_line(&format!("   {k}: {}", crate::ipmi::hex(buf(a(3), a(4).min(64))?))); }
            note(k, f);
            let key = a(1) as u32;
            match a(0) {
                1 | 3 | 5 => if let Ok(b) = buf(a(3), a(4).min(0x1_0000)) { crate::registry::set(key, b); },
                2 | 4 | 6 => if let Ok(b) = buf(a(3), if a(0) == 2 { 4 } else { a(4) }) { crate::registry::get(key, b); },
                0x19 => if let Ok(b) = buf(a(3), 16) { if b[..8] == 0x1235_6328_ecf5_617bu64.to_le_bytes() { crate::registry::get(0x0202_0000, &mut b[12..16]); } },
                _ => {}
            }
            if ok(a(2), 4) { w32(a(2), 0)?; }
            Ok(0)
        }
        547 => {
            let Some((s, r)) = mem::query(a(0), false) else { return Err(13) };
            if a(1) != 0 { w64(a(1), s)?; }
            if a(2) != 0 { w64(a(2), r.end)?; }
            if a(3) != 0 { w32(a(3), r.prot)?; }
            Ok(0)
        }
        548 => {
            let mut r = Ok(0);
            let mut done = 0;
            for i in 0..a(3) {
                let e = a(2) + i * 32;
                let (at, off, len, prot, op) = (g64(e)?, g64(e + 8)?, g64(e + 16)?, g32(e + 24)? & 0xff, g32(e + 28)?);
                if std::env::var_os("ORBIT4_MEMTRACE").is_some() { log_line(&format!("mem trace batch_map flags {:#x}: op {op} at {at:#x} phys {off:#x} len {len:#x} prot {prot:#x}", a(1))); }
                let one = match op {
                    0 => { let r = map_dmem(at, len, prot, a(1), off); if r.is_ok() { set_kind(off, len, g32(e + 24)? >> 8 & 0xff); } crate::cpu::watch_rearm(at, len); r }
                    1 => if mem::unmap(at, len) { Ok(0) } else { Err(EINVAL) },
                    2 | 4 => if mem::protect(at, len, prot) { if op == 4 { retype(at, len, g32(e + 24)? >> 8 & 0xff); } Ok(0) } else { Err(EINVAL) },
                    3 => mem::map(at, len, prot, 0, a(1) & 0x10 != 0, "flexible").ok_or(ENOMEM),
                    _ => Err(EINVAL),
                };
                if let Err(x) = one { r = Err(x); break; }
                done += 1;
            }
            if a(4) != 0 { w32(a(4), done)?; }
            r
        }
        628 => { let r = map_dmem(a(0), a(1), a(3) as u32, a(4), a(5)); if r.is_ok() && a(2) as i32 >= 0 { set_kind(a(5), a(1), a(2) as u32); } r }
        379 => if mem::protect(a(0), a(1), a(3) as u32) { retype(a(0), a(1), a(2) as u32); Ok(0) } else { Err(EINVAL) },
        661 | 669 => aio_submit(if n == 661 { 1 } else { a(0) }, if n == 661 { a(0) } else { a(1) }, if n == 661 { a(1) } else { a(2) }, if n == 661 { a(3) } else { a(4) }),
        662 | 663 | 664 | 666 => {
            if a(2) != 0 { for i in 0..a(1).min(4096) { w32(a(2) + i * 4, if n == 662 { 0 } else { 3 })?; } }
            Ok(0)
        }
        653 => Ok(new_fd(Node::Dev("blockpool".into()), "blockpool")),
        654 => { let r = pool_commit(a(0), a(1), a(3) as u32); if r.is_err() { note("memory pool commit refused".into(), f); } r }
        655 => if mem::decommit(a(0), a(1)) { Ok(0) } else { Err(EINVAL) },
        657 => {
            let mut done = 0;
            let mut r = Ok(0);
            for i in 0..a(1) {
                let e = a(0) + i * 32;
                let (op, x, y, z) = (g32(e)?, g64(e + 8)?, g64(e + 16)?, g64(e + 24)?);
                let one = match op {
                    1 => pool_commit(x, y, z as u32),
                    2 => if mem::decommit(x, y) { Ok(0) } else { Err(EINVAL) },
                    3 => if mem::protect(x, y, pool_prot(z as u32)) { Ok(0) } else { Err(EINVAL) },
                    4 => if mem::protect(x, y, pool_prot((z >> 32) as u32)) { Ok(0) } else { Err(EINVAL) },
                    _ => { log_line(&format!("memory pool batch op {op} ({x:#x}, {y:#x}, {z:#x}) not done")); Err(EINVAL) }
                };
                if let Err(x) = one { r = Err(x); break; }
                done += 1;
            }
            if a(2) != 0 { w32(a(2), done)?; }
            r
        }
        602 => { if ok(a(1), 8) { buf(a(1), 8)?.copy_from_slice(b"system\0\0"); } if ok(a(2), 8) { w64(a(2), 7)?; } Ok(0) }
        41 | 90 => {
            let mut t = FDS.lock().unwrap();
            let (n1, p) = t.get(&(a(0) as i32)).ok_or(EBADF)?;
            let c = match n1 {
                Node::File(h) => Node::File(h.try_clone().map_err(|_| EIO)?), Node::Dev(d) => Node::Dev(d.clone()),
                Node::Shm(d) => Node::Shm(d.clone()), Node::Shared(d) => Node::Shared(d.clone()), Node::Dir(l, i) => Node::Dir(l.clone(), *i), Node::Queue => Node::Queue, Node::Socket { .. } => return Err(EINVAL), Node::Net(s) => Node::Net(s.clone()), Node::Console => Node::Console };
            let p = p.clone();
            let to = if n == 41 { (0..).find(|i| !t.contains_key(i)).unwrap() } else { a(1) as i32 };
            t.insert(to, (c, p));
            Ok(to as u64)
        }
        12 => {
            let p = mem::cstr(a(0));
            if !fs::resolve(&p).is_some_and(|h| h.is_dir()) { return Err(ENOENT); }
            *fs::CWD.lock().unwrap() = p;
            Ok(0)
        }
        326 => {
            let c = fs::CWD.lock().unwrap().clone() + "\0";
            if (a(1) as usize) < c.len() { return Err(34); }
            buf(a(0), c.len() as u64)?.copy_from_slice(c.as_bytes());
            Ok(0)
        }
        33 => { let p = mem::cstr(a(0)); fs::resolve(&p).map(|_| 0).ok_or_else(|| { log_line(&format!("access {p} -> not found")); ENOENT }) }
        39 => Ok(1),
        92 if matches!(a(1), 3 | 4) && net(a(0) as i32).is_some() => {
            let s = net(a(0) as i32).ok_or(EBADF)?;
            if a(1) == 4 { s.set_nonblocking(a(2) & 4 != 0); return Ok(0); }
            Ok(2 | if s.nonblocking() { 4 } else { 0 })
        }
        92 if a(1) == 11 => { buf(a(2) + 20, 2)?.copy_from_slice(&2u16.to_le_bytes()); Ok(0) }
        92 => match a(1) { 0 => Err(EINVAL), _ => Ok(0) },
        136 => { let d = fs::writable(&mem::cstr(a(0))).ok_or(EINVAL)?; if d.exists() { return Err(17); } std::fs::create_dir_all(d).map(|_| 0).map_err(|_| EIO) }
        10 => { let t = fs::writable(&mem::cstr(a(0))).ok_or(EINVAL)?; std::fs::remove_file(t).map(|_| 0).map_err(|_| ENOENT) }
        137 => { let t = fs::writable(&mem::cstr(a(0))).ok_or(EINVAL)?; std::fs::remove_dir(t).map(|_| 0).map_err(|_| ENOENT) }
        128 => {
            let (x, y) = (fs::writable(&mem::cstr(a(0))).ok_or(EINVAL)?, fs::writable(&mem::cstr(a(1))).ok_or(EINVAL)?);
            std::fs::rename(x, y).map(|_| 0).map_err(|_| ENOENT)
        }
        95 => Ok(0),
        194 => {
            let v = match a(0) { 8 => 256, 3 => 0x200_0000, _ => i64::MAX as u64 };
            w64(a(1), v)?;
            w64(a(1) + 8, v)?;
            Ok(0)
        }
        195 => Ok(0),
        272 | 196 => getdents(a(0) as i32, a(1), a(2)),
        54 => ioctl(f),
        99 if a(1) as u32 == 0x2000_0024 && a(3) >= 12 => {
            let b = buf(a(2), 12)?;
            let v = |i: usize| i32::from_le_bytes(b[i..i + 4].try_into().unwrap());
            net(v(0)).ok_or(EBADF)?.ask_through(&net(v(4)).ok_or(EBADF)?, v(8));
            Ok(0)
        }
        99 if a(1) as u32 == 2 && a(3) >= 8 => {
            let b = buf(a(2), a(3))?;
            b.fill(0);
            if let Some(l) = crate::net::link() { for (i, d) in l.dns.iter().enumerate() { if let Ok(v) = d.parse::<std::net::Ipv4Addr>() { b[i * 4..i * 4 + 4].copy_from_slice(&v.octets()); } } }
            Ok(0)
        }
        99 => { if a(3) < 4096 && ok(a(2), a(3)) { note(format!("netcontrol op {:#x}", a(1)), f); } Ok(0) }
        113 | 97 if matches!(a((n == 113) as usize), 2 | 28) => {
            let (i, name) = if n == 113 { (1, mem::cstr(a(0))) } else { (0, String::new()) };
            Ok(new_fd(Node::Net(crate::net::Sock::new(a(i), a(i + 1), a(i + 2))?), &format!("socket:{name}")))
        }
        113 => Ok(new_fd(Node::Dev("socket".into()), &format!("socket:{}", mem::cstr(a(0))))),
        97 => Ok(new_fd(Node::Socket { peer: String::new(), sent: vec![], reply: vec![] }, "socket")),
        98 if net(a(0) as i32).is_some() => net(a(0) as i32).ok_or(EBADF)?.connect(buf(a(1), a(2) & 0xff)?),
        98 => {
            let p = if *buf(a(1), 2)?.get(1).unwrap_or(&0) == 1 { mem::cstr(a(1) + 2) } else { "internet".into() };
            log_line(&format!("connect to \"{p}\""));
            if !p.contains("GnmCompositor") { return Err(61); }
            match FDS.lock().unwrap().get_mut(&(a(0) as i32)) { Some((Node::Socket { peer, .. }, _)) => { *peer = p; Ok(0) } _ => Err(EBADF) }
        }
        105 | 118 => Ok(0),
        114 => close(a(0) as i32),
        362 | 141 => Ok(new_fd(Node::Queue, "kqueue")),
        363 => kevent(f),
        396 | 397 => {
            if n == 396 { fs::resolve(&mem::cstr(a(0))).ok_or(ENOENT)?; } else if !FDS.lock().unwrap().contains_key(&(a(0) as i32)) { return Err(EBADF); }
            let b = buf(a(1), 472)?;
            b.fill(0);
            b[..4].copy_from_slice(&0x2003_0518u32.to_le_bytes());
            for (o, v) in [(16, 0x4000u64), (24, 0x1_0000), (32, crate::ipmi::DISK >> 14), (40, crate::ipmi::DISK >> 14), (48, crate::ipmi::DISK >> 14), (56, 0x10_0000), (64, 0xf_0000)] { b[o..o + 8].copy_from_slice(&v.to_le_bytes()); }
            Ok(0)
        }
        480 => ftruncate(a(0) as i32, a(1)),
        482 | 629 => {
            let n = mem::cstr(a(0));
            log_line(&format!("shared memory \"{n}\" flags {:#x}", a(1)));
            if n.is_empty() {
                static N: AtomicU32 = AtomicU32::new(0);
                let n = format!("anonymous-{}-{}", std::process::id(), N.fetch_add(1, Relaxed));
                return Ok(new_fd(Node::Shared(Shm::new(&n)), &n));
            }
            if n.contains("WK") || n.contains("NK") {
                if a(1) & 0x200 != 0 { return Ok(new_fd(Node::Shared(Shm::new(&n)), &n)); }
                return Shm::open(&n, 0).map(|o| new_fd(Node::Shared(o), &n)).ok_or(ENOENT);
            }
            SHM.lock().unwrap().entry(n.clone()).or_insert((0, if a(1) & 0x200 == 0 { 0x10000 } else { 0 }));
            Ok(new_fd(Node::Shm(n.clone()), &n))
        }
        483 | 630 => Ok(0),
        533 => {
            static N: AtomicU32 = AtomicU32::new(0);
            let at = mem::code_place(a(1)).ok_or(ENOMEM)?;
            let n = format!("code-{at:x}-{}-{}", std::process::id(), N.fetch_add(1, Relaxed));
            log_line(&format!("memory for compiled code \"{}\": {n}, {:#x} bytes", mem::cstr(a(0)), a(1)));
            let o = Shm::new(&n);
            o.resize(a(1))?;
            Ok(new_fd(Node::Shared(o), &n))
        }
        534 => {
            let o = match FDS.lock().unwrap().get(&(a(0) as i32)) { Some((Node::Shared(o), _)) if o.code_address().is_some() => o.clone(), Some(_) => return Err(EINVAL), None => return Err(EBADF) };
            let n = o.name.clone();
            Ok(new_fd(Node::Shared(o), &n))
        }
        477 => { let r = mmap(f); if let Ok(at) = r { crate::cpu::watch_rearm(at, f.arg(1)); } r }
        478 => lseek(a(0) as i32, a(1) as i64, a(2)),
        588 => { mem::set_name(a(0), a(1), &mem::cstr(a(2))); Ok(0) }
        591 => dlsym(a(0) as u32, &mem::cstr(a(1)), a(2)),
        592 => {
            let mut ids = linker::start_order();
            let w = linker::WORLD.read().unwrap();
            let later: &[&str] = match w.mods[0].name.trim_end_matches(".self") {
                "orbis-jsc-compiler" => &["libSceJitBridge.", "libSceJscCompiler.", "libSceOrbisCompat."],
                "LoginMgrWebProcess" | "SecureWebProcess" => &["libSceWebKit2Secure."],
                _ => &[],
            };
            ids.retain(|id| !w.mods.iter().any(|m| m.id == *id && later.iter().any(|n| m.name.starts_with(n))));
            drop(w);
            if (a(1) as usize) < ids.len() { return Err(ENOMEM); }
            for (i, id) in ids.iter().enumerate() { w32(a(0) + i as u64 * 4, *id)?; }
            w64(a(2), ids.len() as u64)?;
            Ok(0)
        }
        593 => get_info(a(0) as u32, a(1)),
        594 => {
            let p = mem::cstr(a(0));
            match linker::load_prx(&p) {
                Ok(id) => { log_line(&format!("load_prx {p} -> {id}")); w32(a(2), id)?; Ok(0) }
                Err(e) => { log_line(&format!("load_prx {p}: {e}")); Err(ENOENT) }
            }
        }
        598 => { let p = linker::WORLD.read().unwrap().mods[0].proc_param; w64(a(0), p.0)?; w64(a(1), p.1)?; Ok(0) }
        596 | 599 | 605 => Ok(0),
        608 => get_info_ex(a(0) as u32, a(2)),
        649 => obj_member(a(0) as u32, a(1), a(2)),
        _ => { note(name(n), f); Err(ENOSYS) }
    }
}

pub fn clock(id: u32) -> Duration {
    static T0: OnceLock<Instant> = OnceLock::new();
    match id {
        0 | 9 | 10 | 13 | 16..=19 => SystemTime::now().duration_since(UNIX_EPOCH).unwrap(),
        _ => T0.get_or_init(Instant::now).elapsed() + Duration::from_secs(60),
    }
}

static SHM: Mutex<BTreeMap<String, (u64, u64)>> = Mutex::new(BTreeMap::new());
pub fn shared(name: &str) -> Option<(u64, u64)> { SHM.lock().unwrap().get(name).copied().filter(|e| e.0 != 0) }
fn ftruncate(fd: i32, n: u64) -> R {
    match FDS.lock().unwrap().get(&fd) {
        Some((Node::Shared(o), _)) => { let o = o.clone(); o.resize(n) }
        Some((Node::Shm(s), _)) => { if let Some(e) = SHM.lock().unwrap().get_mut(s) { if e.0 == 0 { e.1 = n; } } Ok(0) }
        Some((Node::File(h), _)) => h.set_len(n).map(|_| 0).map_err(|_| EINVAL),
        _ => Err(EBADF),
    }
}
unsafe fn ioctl(f: &Frame) -> R {
    let (fd, cmd, p) = (f.arg(0) as i32, f.arg(1) as u32, f.arg(2));
    let name = FDS.lock().unwrap().get(&fd).map(|(_, n)| n.clone()).ok_or(EBADF)?;
    let size = (cmd >> 16 & 0x1fff) as u64;
    let data = if size > 0 && ok(p, size) { crate::ipmi::hex(buf(p, size)?) } else { String::new() };
    if cmd == 0x2000_7401 || cmd == 0x2000_6601 { return Ok(0); }
    if cmd == 0x4018_8009 {
        let o = match FDS.lock().unwrap().get(&fd) { Some((Node::Shared(o), _)) => o.clone(), _ => return Err(EINVAL) };
        w64(p, o.code_address().ok_or(EINVAL)?)?;
        w64(p + 8, o.size())?;
        w32(p + 16, 7)?;
        return Ok(0);
    }
    if let Some(s) = net(fd) {
        if cmd == 0x8004_667e { s.set_nonblocking(g32(p)? != 0); return Ok(0); }
        if cmd == 0x4004_667f { w32(p, s.waiting())?; return Ok(0); }
    }
    if cmd == 0x8008_66b7 || cmd == 0x8010_66b8 {
        let mut t = FDS.lock().unwrap();
        let Some((Node::File(h), _)) = t.get_mut(&fd) else { return Err(25) };
        if cmd == 0x8010_66b8 {
            let want = g64(p)?;
            use std::os::windows::io::AsRawHandle;
            let mut got = 0u32;
            crate::win::DeviceIoControl(h.as_raw_handle(), 0x900c4, std::ptr::null(), 0, std::ptr::null_mut(), 0, &mut got, std::ptr::null_mut());
            if h.metadata().map_err(|_| EIO)?.len() < want { h.set_len(want).map_err(|_| 28u32)?; }
            log_line(&format!("{name}: {want:#x} bytes reserved"));
        }
        return Ok(0);
    }
    if name.starts_with("/dev/dmem") {
        match cmd {
            0x4008_800a => { w64(p, DMEM_SIZE)?; return Ok(0); }
            0xc028_8001 | 0xc028_8011 => {
                let (lo, hi, len, al) = (g64(p)?, g64(p + 8)?, mem::up(g64(p + 16)?, mem::PAGE), g64(p + 24)?.max(mem::PAGE));
                let hi = if hi == 0 { DMEM_SIZE } else { hi.min(DMEM_SIZE) };
                let mut g = DMEM.lock().unwrap();
                let mut at = mem::up(lo, al);
                for (s, b) in g.iter() { if s + b.len <= at { continue; } if *s >= at + len { break; } at = mem::up(s + b.len, al); }
                if len == 0 || at + len > hi { return Err(35); }
                g.insert(at, Block { len, va: 0 });
                set_kind(at, len, g32(p + 32)?);
                w64(p, at)?;
                log_line(&format!("direct memory {at:#x} + {len:#x}, type {}", g32(p + 32)?));
                return Ok(0);
            }
            0x8010_8002 => {
                let (a, e) = (g64(p)?, g64(p)? + mem::up(g64(p + 8)?, mem::PAGE));
                let mut g = DMEM.lock().unwrap();
                let hit: Vec<u64> = g.range(..e).filter(|(s, b)| *s + b.len > a).map(|(s, _)| *s).collect();
                for s in hit {
                    let b = g.remove(&s).unwrap();
                    if s < a { g.insert(s, Block { len: a - s, ..b.clone() }); }
                    if s + b.len > e { g.insert(e, Block { len: s + b.len - e, va: if b.va != 0 { b.va + (e - s) } else { 0 }, ..b }); }
                }
                return Ok(0);
            }
            _ => {}
        }
    }
    if name == "/dev/hid" { if let Some(v) = crate::pad::ioctl(cmd, p) { return Ok(v); } }
    if name == "/dev/gc" && cmd == 0xc008_811b {
        static PAGE: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
        let at = *PAGE.get_or_init(|| mem::map(0, 0x4000, 3, 0, false, "gc shared page").unwrap_or(0));
        w64(p, at)?;
        return Ok(0);
    }
    if name == "/dev/bt" && cmd == 0x2004_6205 { BT_EVENTS.lock().unwrap().push_back([2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]); bt_wake(fd); }
    if name == "/dev/ajm" && crate::ajm::ioctl(cmd, p).is_some() { return Ok(0); }
    let k = format!("ioctl {cmd:#x} on {name}");
    if !COUNTS.lock().unwrap().contains_key(&k) { log_line(&format!("   {k}: {data}")); }
    note(k, f);
    Ok(0)
}
const DMEM_SIZE: u64 = 0x1_8000_0000;
#[derive(Clone)]
struct Block { len: u64, va: u64 }
static KINDS: Mutex<BTreeMap<u64, (u64, u32)>> = Mutex::new(BTreeMap::new());
fn set_kind(at: u64, len: u64, kind: u32) {
    if len == 0 { return; }
    let (mut m, end) = (KINDS.lock().unwrap(), at + len);
    let over: Vec<(u64, (u64, u32))> = m.range(..end).filter(|(_, k)| k.0 > at).map(|(s, k)| (*s, *k)).collect();
    for (s, (e, k)) in over {
        m.remove(&s);
        if s < at { m.insert(s, (at, k)); }
        if e > end { m.insert(end, (e, k)); }
    }
    m.insert(at, (end, kind));
}
fn retype(at: u64, len: u64, kind: u32) {
    let mut a = at;
    while a < at + len {
        let Some((s, r)) = mem::query(a, false) else { return };
        let end = r.end.min(at + len);
        if let Some(p) = r.phys { set_kind(p + (a - s), end - a, kind); }
        a = end;
    }
}
static DMEM: Mutex<BTreeMap<u64, Block>> = Mutex::new(BTreeMap::new());
pub fn alloc_dmem(len: u64) -> Option<u64> {
    let mut g = DMEM.lock().unwrap();
    let mut at = 0;
    for (s, b) in g.iter() { if *s >= at + len { break; } at = mem::up(s + b.len, len); }
    if at + len > DMEM_SIZE { return None; }
    g.insert(at, Block { len, va: 0 });
    set_kind(at, len, 3);
    Some(at)
}
fn pool_prot(p: u32) -> u32 { if p & 2 != 0 { p | 1 } else { p } }
fn pool_commit(at: u64, len: u64, prot: u32) -> R {
    if !mem::in_arena(at, len) { log_line(&format!("memory pool commit {at:#x}+{len:#x}: outside guest memory")); return Err(EINVAL); }
    let prot = pool_prot(prot);
    if mem::protect(at, len, prot | 3) && mem::protect(at, len, prot) { mem::set_name(at, len, "pool"); Ok(0) } else { Err(ENOMEM) }
}
unsafe fn map_dmem(hint: u64, len: u64, prot: u32, flags: u64, phys: u64) -> R {
    let align = match (flags >> 24) & 0x1f { 0 => 0, n => 1u64 << n };
    let fixed = flags & 0x10 != 0;
    let mut g = DMEM.lock().unwrap();
    let whole = g.get(&phys).is_some_and(|b| b.len == mem::up(len, mem::PAGE));
    if let Some((s, b)) = g.range(..=phys).next_back() {
        if b.va != 0 && phys < s + b.len {
            if !fixed { return Ok(b.va + phys - s); }
            log_line(&format!("direct memory {phys:#x} mapped twice: the copies will not share contents"));
        }
    }
    let at = mem::map(hint, len, prot | 0x10, align, fixed, "direct").ok_or(ENOMEM)?;
    if whole { let b = g.get_mut(&phys).unwrap(); b.va = at; }
    mem::set_phys(at, phys);
    if std::env::var_os("ORBIT4_DMAP").is_some() { log_line(&format!("dmap phys {phys:#x} + {len:#x} -> {at:#x}{}", if whole { "" } else { " (part)" })); }
    Ok(at)
}
#[derive(Clone)]
struct Knote { fd: i32, ident: u64, filter: i16, flags: u16, fflags: u32, data: u64, udata: u64, fired: bool, last: u64 }
static KNOTES: Mutex<Vec<Knote>> = Mutex::new(vec![]);
static KCHANGED: std::sync::Condvar = std::sync::Condvar::new();
static BT_EVENTS: Mutex<std::collections::VecDeque<[u8; 16]>> = Mutex::new(std::collections::VecDeque::new());
fn bt_wake(fd: i32) {
    let n = BT_EVENTS.lock().unwrap().len() as u64;
    let mut g = KNOTES.lock().unwrap();
    for k in g.iter_mut().filter(|k| k.ident == fd as u64 && k.filter == -1) { k.fired = n > 0; k.data = n * 16; }
    KCHANGED.notify_all();
}
pub fn start_vblank() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| { std::thread::spawn(vblank); });
}
pub fn add_event(fd: i32, ident: u64, filter: i16, udata: u64) {
    if filter == -13 { start_vblank(); }
    let mut g = KNOTES.lock().unwrap();
    g.retain(|k| !(k.fd == fd && k.ident == ident && k.filter == filter));
    g.push(Knote { fd, ident, filter, flags: 0x20, fflags: 0, data: 0, udata, fired: false, last: 0 });
}
pub fn remove_event(fd: i32, ident: u64, filter: i16) { KNOTES.lock().unwrap().retain(|k| !(k.fd == fd && k.ident == ident && k.filter == filter)); }
pub fn fire_events(filter: i16, ident: u64, data: u64) {
    let mut g = KNOTES.lock().unwrap();
    let mut any = false;
    for k in g.iter_mut().filter(|k| k.filter == filter && k.ident == ident) { k.fired = true; k.data = data; any = true; }
    if any { KCHANGED.notify_all(); }
}
pub static VBLANKS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
fn vblank() {
    let (start, mut n) = (Instant::now(), 0u64);
    loop {
        n += 1;
        let at = Duration::from_nanos(n * 16_683_333);
        if let Some(d) = at.checked_sub(start.elapsed()) { std::thread::sleep(d); }
        VBLANKS.store(n, Relaxed);
        let game_video = crate::videoout::is_open();
        let mut g = KNOTES.lock().unwrap();
        for k in g.iter_mut().filter(|k| k.filter == -13 && k.ident != 0x51000100000000 && !(game_video && k.ident == crate::videoout::FLIP_EVENT)) { k.fired = true; k.data = (n & 0xf) << 12; }
        KCHANGED.notify_all();
    }
}
unsafe fn kevent(f: &Frame) -> R {
    let (fd, ch, nch, ev, nev, to) = (f.arg(0) as i32, f.arg(1), f.arg(2), f.arg(3), f.arg(4), f.arg(5));
    let mut g = KNOTES.lock().unwrap();
    for i in 0..nch {
        let b = buf(ch + i * 32, 32)?;
        let q = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        let k = Knote { fd, ident: q(0), filter: i16::from_le_bytes([b[8], b[9]]), flags: u16::from_le_bytes([b[10], b[11]]),
            fflags: u32::from_le_bytes(b[12..16].try_into().unwrap()), data: q(16), udata: q(24), fired: false, last: 0 };
        let at = g.iter().position(|x| x.fd == fd && x.ident == k.ident && x.filter == k.filter);
        if k.flags & 2 != 0 {
            match at { Some(i) => { g.remove(i); } None if nev == 0 => return Err(ENOENT), None => {} }
            continue;
        }
        let trigger = k.filter == -11 && k.fflags & 0x0100_0000 != 0;
        match at {
            Some(i) => { if trigger { g[i].fired = true; g[i].udata = k.udata; g[i].data = k.data; } else { g[i] = k; } }
            None => {
                if k.filter != -11 { log_line(&format!("event queue {fd}: watching filter {} on {:#x}", k.filter, k.ident)); }
                let bt = k.filter == -1 && FDS.lock().unwrap().get(&(k.ident as i32)).is_some_and(|n| n.1 == "/dev/bt") && !BT_EVENTS.lock().unwrap().is_empty();
                g.push(Knote { fired: trigger || bt, ..k });
                if k.filter == -13 { start_vblank(); }
            }
        }
        KCHANGED.notify_all();
    }
    if nev == 0 { return Ok(0); }
    let until = if to == 0 { None } else { Some(Instant::now() + Duration::from_secs(g64(to)?.min(1 << 32)) + Duration::from_nanos(g64(to + 8)?)) };
    loop {
        let mut sockets = false;
        for k in g.iter_mut().filter(|k| k.fd == fd && matches!(k.filter, -1 | -2)) {
            let Some(s) = net(k.ident as i32) else { continue };
            sockets = true;
            let (r, w, bad) = s.ready();
            let on = if k.filter == -1 { r } else { w };
            k.data = if k.filter == -1 { s.waiting() as u64 } else { 0x8000 };
            let state = if on { 1 | k.data << 1 | (bad as u64) << 40 } else { 0 };
            k.flags = k.flags & !0x8000 | if bad || (k.filter == -1 && r && k.data == 0 && s.ended()) { 0x8000 } else { 0 };
            k.fired = on && (k.flags & 0x20 == 0 || state != k.last) && k.flags & 8 == 0;
            k.last = state;
            if let Some(e) = s.lookup_state() { k.flags |= 0x4000; k.fflags = e; }
        }
        let mut n = 0;
        for k in g.iter_mut().filter(|k| k.fd == fd && k.fired) {
            if n == nev { break; }
            let b = buf(ev + n * 32, 32)?;
            b[..8].copy_from_slice(&k.ident.to_le_bytes());
            b[8..10].copy_from_slice(&k.filter.to_le_bytes());
            b[10..12].copy_from_slice(&k.flags.to_le_bytes());
            b[12..16].copy_from_slice(&(k.fflags & 0xff_ffff).to_le_bytes());
            b[16..24].copy_from_slice(&k.data.to_le_bytes());
            b[24..32].copy_from_slice(&k.udata.to_le_bytes());
            if k.flags & 0x20 != 0 || k.filter == -13 { k.fired = false; }
            n += 1;
        }
        if n > 0 {
            let mut left = n;
            g.retain(|k| { let told = k.fd == fd && (k.fired || matches!(k.filter, -1 | -2) && k.last != 0) && left > 0; if told { left -= 1; } !(told && k.flags & 0x10 != 0 && matches!(k.filter, -1 | -2)) });
            return Ok(n);
        }
        if sockets {
            let now = Instant::now();
            if until.is_some_and(|t| now >= t) { return Ok(0); }
            g = KCHANGED.wait_timeout(g, until.map_or(Duration::from_millis(5), |t| (t - now).min(Duration::from_millis(5)))).unwrap().0;
            continue;
        }
        g = match until {
            None => KCHANGED.wait(g).unwrap(),
            Some(t) => { let now = Instant::now(); if now >= t { return Ok(0); } KCHANGED.wait_timeout(g, t - now).unwrap().0 }
        };
    }
}

fn fill(h: &mut std::fs::File, b: &mut [u8]) -> R {
    let mut n = 0;
    while n < b.len() { match h.read(&mut b[n..]) { Ok(0) => break, Ok(k) => n += k, Err(_) => return Err(EIO) } }
    Ok(n as u64)
}
fn read(fd: i32, b: &mut [u8], at: Option<u64>) -> R {
    if let Some(s) = net(fd) { return s.recv(b, 0).map(|x| x.0); }
    let mut t = FDS.lock().unwrap();
    if std::env::var_os("ORBIT4_TRACE_RCO").is_some() {
        if let Some((Node::File(h), name)) = t.get_mut(&fd) { if name.contains("QuickMenu") { let p = h.stream_position().unwrap_or(0); log_line(&format!("rco read {name} at {at:?} pos {p:#x} len {:#x}", b.len())); } }
    }
    match &mut t.get_mut(&fd).ok_or(EBADF)?.0 {
        Node::File(h) => {
            let Some(p) = at else { return fill(h, b) };
            let old = h.stream_position().map_err(|_| EIO)?;
            h.seek(SeekFrom::Start(p)).map_err(|_| EIO)?;
            let r = fill(h, b);
            let _ = h.seek(SeekFrom::Start(old));
            r
        }
        Node::Dev(d) if d.ends_with("random") => { random(b); Ok(b.len() as u64) }
        Node::Dev(d) if d == "bt" => {
            let e = BT_EVENTS.lock().unwrap().pop_front();
            drop(t);
            bt_wake(fd);
            let Some(e) = e else { return Err(35) };
            let n = b.len().min(16); b[..n].copy_from_slice(&e[..n]); Ok(n as u64)
        }
        Node::Socket { reply, .. } => { let n = reply.len().min(b.len()); b[..n].copy_from_slice(&reply[..n]); reply.drain(..n); Ok(n as u64) }
        _ => Ok(0),
    }
}
fn write(fd: i32, b: &[u8]) -> R {
    if let Some(s) = net(fd) { return s.send(b, 0, None); }
    let mut t = FDS.lock().unwrap();
    match t.get_mut(&fd) {
        Some((Node::File(h), _)) => h.write(b).map(|n| n as u64).map_err(|_| EIO),
        Some((Node::Console | Node::Dev(_), _)) => { print_guest(b); Ok(b.len() as u64) }
        Some((Node::Socket { sent, reply, .. }, _)) => {
            sent.extend_from_slice(b);
            if let Some(r) = crate::compositor::request(sent) { *reply = r; sent.clear(); }
            Ok(b.len() as u64)
        }
        None if (1..3).contains(&fd) => { print_guest(b); Ok(b.len() as u64) }
        _ => Err(EBADF),
    }
}
fn n_is_read(n: u64) -> bool { n == 120 }
static AIO_ID: AtomicU32 = AtomicU32::new(1);
unsafe fn aio_submit(cmd: u64, reqs: u64, count: u64, ids: u64) -> R {
    let count = count.min(4096);
    for i in 0..count {
        let q = reqs + i * 40;
        let (at, len, p, res, fd) = (g64(q)?, g64(q + 8)?, g64(q + 16)?, g64(q + 24)?, g32(q + 32)? as i32);
        let r = match buf(p, len) {
            Ok(b) => if cmd & 0xfff == 2 { pwrite(fd, b, at) } else { read(fd, b, Some(at)) },
            Err(e) => Err(e),
        };
        if res != 0 {
            w64(res, match r { Ok(v) => v, Err(e) => (0x8002_0000u32 | e) as i32 as i64 as u64 })?;
            w32(res + 8, 3)?;
        }
        if ids != 0 && (cmd & 0x1000 == 0 || i == 0) { w32(ids + if cmd & 0x1000 == 0 { i * 4 } else { 0 }, AIO_ID.fetch_add(1, Relaxed))?; }
    }
    Ok(0)
}
fn pwrite(fd: i32, b: &[u8], at: u64) -> R {
    let mut t = FDS.lock().unwrap();
    match t.get_mut(&fd) {
        Some((Node::File(h), _)) => {
            let old = h.stream_position().map_err(|_| EIO)?;
            h.seek(SeekFrom::Start(at)).map_err(|_| EIO)?;
            let r = h.write_all(b).map(|_| b.len() as u64).map_err(|_| EIO);
            let _ = h.seek(SeekFrom::Start(old));
            r
        }
        Some(_) => { drop(t); write(fd, b) }
        None => Err(EBADF),
    }
}
fn print_guest(b: &[u8]) { for l in String::from_utf8_lossy(b).lines() { log_line(&format!("PS4> {l}")); } }
unsafe fn printed_at(b: &[u8], bp: u64) {
    static WHERE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    if let Some(w) = WHERE.get_or_init(|| std::env::var("ORBIT4_WHERE").ok()) { if String::from_utf8_lossy(b).contains(w.as_str()) { cpu::backtrace(bp); } }
}
fn random(b: &mut [u8]) {
    use std::hash::{BuildHasher, Hasher};
    for c in b.chunks_mut(8) {
        let v = std::collections::hash_map::RandomState::new().build_hasher().finish().to_le_bytes();
        c.copy_from_slice(&v[..c.len()]);
    }
}
fn open(p: &str, flags: u64) -> R {
    let r = open2(p, flags);
    if p != "/dev/usbctl" { log_line(&format!("open {p} -> {}", match r { Ok(v) => format!("fd {v}"), Err(e) => format!("error {e}") })); }
    r
}
fn open2(p: &str, flags: u64) -> R {
    if let Some(d) = p.strip_prefix("/dev/") {
        return match d {
            "console" | "stdout" | "stderr" | "stdin" | "null" | "deci_stdin" | "deci_stdout" | "deci_stderr" | "deci_tty6" => Ok(new_fd(Node::Console, p)),
            _ => Ok(new_fd(Node::Dev(d.into()), p)),
        };
    }
    let (create, trunc) = (flags & 0x200 != 0, flags & 0x400 != 0);
    if flags & 3 != 0 || create {
        let t = fs::writable(p).ok_or(EINVAL)?;
        if !t.exists() {
            match fs::resolve(p) {
                Some(src) if src.is_file() => {
                    if let Some(d) = t.parent() { let _ = std::fs::create_dir_all(d); }
                    if !trunc { std::fs::copy(src, &t).map_err(|_| EIO)?; }
                }
                _ if !create => return Err(ENOENT),
                _ => if let Some(d) = t.parent() { let _ = std::fs::create_dir_all(d); },
            }
        }
        let h = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(trunc).open(t).map_err(|_| ENOENT)?;
        return Ok(new_fd(Node::File(h), p));
    }
    let h = fs::resolve(p).ok_or(ENOENT)?;
    if h.is_dir() {
        let mut l: Vec<(String, bool)> = vec![(".".into(), true), ("..".into(), true)];
        l.extend(std::fs::read_dir(h).map_err(|_| ENOENT)?.flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), e.path().is_dir())));
        return Ok(new_fd(Node::Dir(l, 0), p));
    }
    Ok(new_fd(Node::File(std::fs::File::open(h).map_err(|_| ENOENT)?), p))
}
fn lseek(fd: i32, off: i64, whence: u64) -> R {
    let mut t = FDS.lock().unwrap();
    let to = match whence { 0 => SeekFrom::Start(off as u64), 1 => SeekFrom::Current(off), 2 => SeekFrom::End(off), _ => return Err(EINVAL) };
    match &mut t.get_mut(&fd).ok_or(EBADF)?.0 { Node::File(h) => h.seek(to).map_err(|_| EINVAL), _ => Err(29) }
}
unsafe fn getdents(fd: i32, at: u64, n: u64) -> R {
    let out = buf(at, n)?;
    let mut t = FDS.lock().unwrap();
    let Node::Dir(l, i) = &mut t.get_mut(&fd).ok_or(EBADF)?.0 else { return Err(EINVAL) };
    let mut o = 0;
    while *i < l.len() {
        let (name, dir) = &l[*i];
        let len = name.len().min(255);
        let rec = (8 + len + 1).div_ceil(4) * 4;
        if o + rec > out.len() { break; }
        let r = &mut out[o..o + rec];
        r.fill(0);
        r[..4].copy_from_slice(&(*i as u32 + 1).to_le_bytes());
        r[4..6].copy_from_slice(&(rec as u16).to_le_bytes());
        r[6] = if *dir { 4 } else { 8 };
        r[7] = len as u8;
        r[8..8 + len].copy_from_slice(&name.as_bytes()[..len]);
        o += rec;
        *i += 1;
    }
    Ok(o as u64)
}
fn identity(f: &std::fs::File) -> (u32, u64) {
    use std::os::windows::io::AsRawHandle;
    let mut i = [0u32; 13];
    if unsafe { crate::win::GetFileInformationByHandle(f.as_raw_handle() as _, i.as_mut_ptr()) } == 0 { return (1, 1_700_000_000); }
    let t = (i[6] as u64) << 32 | i[5] as u64;
    ((i[12] ^ i[11].rotate_left(7)).max(1), (t / 10_000_000).saturating_sub(11_644_473_600))
}
unsafe fn put_stat(at: u64, dir: bool, dev: bool, size: u64, (ino, time): (u32, u64)) -> R {
    let b = buf(at, 120)?;
    b.fill(0);
    let mode: u16 = if dir { 0o040777 } else if dev { 0o020666 } else { 0o100777 };
    b[0..4].copy_from_slice(&1u32.to_le_bytes());
    b[4..8].copy_from_slice(&ino.to_le_bytes());
    b[8..10].copy_from_slice(&mode.to_le_bytes());
    b[10] = 1;
    for o in [24, 40, 56, 104] { b[o..o + 8].copy_from_slice(&time.to_le_bytes()); }
    b[72..80].copy_from_slice(&size.to_le_bytes());
    b[80..88].copy_from_slice(&size.div_ceil(512).to_le_bytes());
    b[88..92].copy_from_slice(&0x4000u32.to_le_bytes());
    Ok(0)
}
unsafe fn stat(p: &str, at: u64) -> R {
    if p.starts_with("/dev/") { return put_stat(at, false, true, 0, (1, 1_700_000_000)); }
    match fs::resolve(p).and_then(|h| h.metadata().ok()) {
        Some(m) => {
            use std::os::windows::fs::OpenOptionsExt;
            let id = fs::resolve(p).and_then(|h| std::fs::OpenOptions::new().access_mode(0).custom_flags(0x0200_0000).open(h).ok()).map_or((1, 1_700_000_000), |f| identity(&f));
            put_stat(at, m.is_dir(), false, if m.is_dir() { 512 } else { m.len() }, id)
        }
        None => { log_line(&format!("stat {p} -> not found")); Err(ENOENT) }
    }
}
unsafe fn fstat(fd: i32, at: u64) -> R {
    let mut id = (1, 1_700_000_000);
    let (d, v, s) = match &FDS.lock().unwrap().get(&fd).ok_or(EBADF)?.0 {
        Node::File(h) => { id = identity(h); (false, false, h.metadata().map_err(|_| EIO)?.len()) }
        Node::Dir(..) => (true, false, 512),
        Node::Shared(o) => (false, false, o.size()),
        Node::Shm(n) => (false, false, SHM.lock().unwrap().get(n).map_or(0, |e| e.1)),
        _ => (false, true, 0),
    };
    put_stat(at, d, v, s, id)
}

unsafe fn mmap(f: &Frame) -> R {
    let (hint, len, prot, flags, fd, off) = (f.arg(0), f.arg(1), f.arg(2) as u32, f.arg(3), f.arg(4) as i32, f.arg(5));
    let align = match (flags >> 24) & 0x1f { 0 => 0, n => 1u64 << n };
    let fixed = flags & 0x10 != 0;
    let p = if flags & 0x100 != 0 { 0 } else { prot };
    if flags & 0x1000 != 0 || fd < 0 { return mem::map(hint, len, p, align, fixed, "anon").ok_or(ENOMEM); }
    let shm = match FDS.lock().unwrap().get(&fd) {
        None => return Err(EBADF),
        Some((Node::Shared(o), n)) => {
            if let Some(at) = o.code_address() {
                if off != 0 || hint != at || len > mem::up(o.size(), mem::PAGE) { log_line(&format!("compiled code \"{n}\": unsupported mapping ({hint:#x}, {off:#x}+{len:#x} of {:#x})", o.size())); return Err(EINVAL); }
                return mem::map_code(o, at, prot).ok_or(ENOMEM);
            }
            if fixed || off + len > mem::up(o.size(), mem::PAGE) { log_line(&format!("shared memory \"{n}\": unsupported mapping (fixed {fixed}, {off:#x}+{len:#x} of {:#x})", o.size())); return Err(EINVAL); }
            return mem::map_shared(o, prot).map(|at| at + off).ok_or(ENOMEM);
        }
        Some((Node::Shm(n), _)) => Some(n.clone()),
        Some((Node::Dev(d), _)) if d == "blockpool" => {
            if fixed && mem::query(hint, true).is_some_and(|(s, r)| s < hint + len && r.end > hint) {
                log_line(&format!("memory pool at {hint:#x}+{len:#x} would cover mapped memory: refused"));
                return Err(ENOMEM);
            }
            return mem::map(hint, len, 0, align, fixed, "pool").ok_or(ENOMEM);
        }
        _ => None };
    if let Some(n) = shm {
        let mut t = SHM.lock().unwrap();
        let e = t.get_mut(&n).ok_or(ENOENT)?;
        if e.0 == 0 {
            e.1 = mem::up(e.1.max(off + len), mem::PAGE);
            e.0 = mem::map(0, e.1, 3, align, false, &n).ok_or(ENOMEM)?;
        }
        if fixed || off + len > mem::up(e.1, mem::PAGE) { log_line(&format!("shared memory \"{n}\": unsupported mapping (fixed {fixed}, {off:#x}+{len:#x} of {:#x})", e.1)); return Err(EINVAL); }
        return Ok(e.0 + off);
    }
    let at = mem::map(hint, len, p | 3, align, fixed, "file").ok_or(ENOMEM)?;
    match FDS.lock().unwrap().get_mut(&fd) {
        Some((Node::File(h), _)) => {
            let old = h.stream_position().map_err(|_| EIO)?;
            h.seek(SeekFrom::Start(off)).map_err(|_| EINVAL)?;
            let r = fill(h, std::slice::from_raw_parts_mut(at as *mut u8, len as usize));
            let _ = h.seek(SeekFrom::Start(old));
            r?;
        }
        Some((_, name)) => note(format!("mmap of {name}"), f),
        None => {}
    }
    Ok(at)
}

unsafe fn virtual_query(addr: u64, flags: u64, out: u64, size: u64) -> R {
    let (s, r) = mem::query(addr, flags & 1 != 0).ok_or(13u32)?;
    let mut b = [0u8; 72];
    b[..8].copy_from_slice(&s.to_le_bytes());
    b[8..16].copy_from_slice(&r.end.to_le_bytes());
    b[24..28].copy_from_slice(&r.prot.to_le_bytes());
    if let Some(phys) = r.phys {
        b[16..24].copy_from_slice(&phys.to_le_bytes());
        let here = phys + addr.max(s) - s;
        let (from, to, kind) = KINDS.lock().unwrap().range(..=here).next_back().filter(|(_, k)| here < k.0).map_or((phys, phys + (r.end - s), 0), |(f, k)| (*f, k.0, k.1));
        let (start, end) = (s + from.saturating_sub(phys), (s + (to - phys)).min(r.end));
        b[..8].copy_from_slice(&start.to_le_bytes());
        b[8..16].copy_from_slice(&end.to_le_bytes());
        b[16..24].copy_from_slice(&(phys + (start - s)).to_le_bytes());
        b[28..32].copy_from_slice(&kind.to_le_bytes());
        b[32] = 0x12;
    } else {
        b[32] = if r.prot != 0 { 0x11 } else { 0 };
    }
    let n = r.name.len().min(31);
    b[33..33 + n].copy_from_slice(&r.name.as_bytes()[..n]);
    let n = size.min(72);
    buf(out, n)?.copy_from_slice(&b[..n as usize]);
    Ok(0)
}

static OIDS: Mutex<Vec<String>> = Mutex::new(vec![]);
unsafe fn sysctl(f: &Frame) -> R {
    let (mib, n, old, oldlen, new, newlen) = (f.arg(0), f.arg(1), f.arg(2), f.arg(3), f.arg(4), f.arg(5));
    let m: Vec<u32> = (0..n.min(12)).map(|i| g32(mib + i * 4)).collect::<Result<_, _>>()?;
    let key = match m[..] {
        [0, 3] => {
            let s = String::from_utf8_lossy(buf(new, newlen)?).trim_end_matches('\0').to_string();
            let mut o = OIDS.lock().unwrap();
            let i = o.iter().position(|x| *x == s).unwrap_or_else(|| { o.push(s); o.len() - 1 });
            w32(old, 0x7fff_0000)?;
            w32(old + 4, i as u32)?;
            w64(oldlen, 8)?;
            return Ok(0);
        }
        [0x7fff_0000, i, ..] => OIDS.lock().unwrap().get(i as usize).cloned().ok_or(ENOENT)?,
        [1, 33] => "kern.usrstack".into(),
        [1, 21] => "kern.boottime".into(),
        [1, 37] => "kern.arandom".into(),
        [6, 7] | [9, 20] => "hw.pagesize".into(),
        [6, 3] => "hw.ncpu".into(),
        [1, 24] => "kern.osreldate".into(),
        [1, 14, 35, _] => "kern.proc.appinfo".into(),
        [1, 14, 44, _] => "kern.proc.44".into(),
        [1, 14, 42, ..] if old == 0 => return Ok(0),
        _ => format!("mib {m:?}"),
    };
    let int = |v: u32| v.to_le_bytes().to_vec();
    let long = |v: u64| v.to_le_bytes().to_vec();
    let st = MAIN_STACK.get().copied().unwrap_or((0, 0));
    let v = match key.as_str() {
        "kern.usrstack" => long(st.0 + st.1),
        "kern.arandom" | "kern.rng_pseudo" => { let mut b = vec![0; if oldlen != 0 { g64(oldlen)?.min(256) as usize } else { 0 }]; random(&mut b); b }
        "hw.pagesize" => int(0x4000),
        "kern.boottime" => { let t = clock(0).as_secs() - clock(4).as_secs(); [t.to_le_bytes(), [0; 8]].concat() }
        "hw.ncpu" | "kern.smp.cpus" => int(7),
        "kern.sdk_version" => { let p = linker::WORLD.read().unwrap().mods[0].proc_param.0; int(if p != 0 { g32(p + 16)? } else { 0x1202_0011 }) }
        "machdep.system_ex_version" => int(0x1202_0000),
        "kern.osreldate" => int(900_000),
        "kern.cpumode" => int(5),
        "vm.budgets.mlock_total" | "vm.budgets.mlock_avail" => long(0x1_0000_0000),
        "kern.sched.cpusetsize" | "kern.smp.maxcpus" => int(8),
        "machdep.tsc_freq" => long(tsc_freq()),
        "kern.proc.ptc" => long(1),
        "machdep.openpsid_for_sys" | "machdep.openpsid" | "machdep.idps" => b"\0\0\0\x01ORBIT4-EMU\0\x01".to_vec(),
        "machdep.curr_manumode" | "machdep.rcmgr_utoken_store_mode" | "kern.backup_restore_mode" => int(0),
        "kern.proc.44" => vec![0; if oldlen != 0 { g64(oldlen)?.min(64) as usize } else { 4 }],
        "kern.proc.appinfo" if m.get(3).is_some_and(|p| *p == crate::shell::GAME_PID as i32 as _) => {
            let mut b = vec![0u8; 72];
            b[..4].copy_from_slice(&crate::shell::GAME_APP.to_le_bytes());
            let t = crate::shell::running_title().unwrap_or_default();
            if t.len() == 9 { b[0x10..0x19].copy_from_slice(t.as_bytes()); }
            b
        }
        "kern.proc.appinfo" => {
            let mut b = vec![0u8; 72];
            b[0] = 1;
            let app = fs::ROOTS.get().map(|r| r.app0.clone()).unwrap_or_default();
            let t = app.rsplit('/').next().unwrap_or("");
            if t.len() == 9 { b[0x10..0x19].copy_from_slice(t.as_bytes()); }
            if t.starts_with("NPXS") { b[0] = 0; }
            b
        }
        _ => { note(format!("sysctl {key}"), f); return Err(ENOENT); }
    };
    if oldlen != 0 {
        if old != 0 {
            if g64(oldlen)? < v.len() as u64 { return Err(ENOMEM); }
            buf(old, v.len() as u64)?.copy_from_slice(&v);
        }
        w64(oldlen, v.len() as u64)?;
    }
    Ok(0)
}
fn tsc_freq() -> u64 {
    static F: OnceLock<u64> = OnceLock::new();
    *F.get_or_init(|| unsafe {
        let (t, c) = (Instant::now(), std::arch::x86_64::_rdtsc());
        std::thread::sleep(Duration::from_millis(50));
        ((std::arch::x86_64::_rdtsc() - c) as f64 / t.elapsed().as_secs_f64()) as u64
    })
}

unsafe fn thr_new(p: u64) -> R {
    let q = |i: u64| g64(p + i * 8);
    let (func, arg, sb, ss, tls, child, parent) = (q(0)?, q(1)?, q(2)?, q(3)?, q(4)?, q(6)?, q(7)?);
    let tid = NEXT_TID.fetch_add(1, Relaxed);
    if child != 0 { w64(child, tid as u64)?; }
    if parent != 0 { w64(parent, tid as u64)?; }
    log_line(&format!("new thread {tid} at {}", linker::describe(func)));
    let sp = ((sb + ss) & !15) - 8;
    if cpu::spawn(cpu::Start { entry: func, rdi: arg, rsi: 0, sp, fs: tls, tid }).is_null() { return Err(35); }
    Ok(0)
}

fn module<T>(id: u32, g: impl FnOnce(&linker::Module) -> T) -> Result<T, u32> {
    linker::WORLD.read().unwrap().mods.iter().find(|m| m.id == id).map(g).ok_or(ESRCH)
}
unsafe fn dlsym(id: u32, s: &str, out: u64) -> R {
    let n = nid::nid(s);
    let v = module(id, |m| m.export(&n).or_else(|| m.export(s)))?;
    log_line(&format!("dlsym {s} in {} -> {}", module(id, |m| m.name.clone()).unwrap_or_default(), v.map_or("missing".into(), linker::describe)));
    w64(out, v.ok_or(ESRCH)?)?;
    Ok(0)
}
fn put_name(m: &linker::Module, b: &mut [u8]) {
    let n = m.name.len().min(255);
    b[8..8 + n].copy_from_slice(&m.name.as_bytes()[..n]);
}
fn put_segs(m: &linker::Module, b: &mut [u8], o: usize) {
    for (i, (a, n, p)) in m.segs.iter().take(4).enumerate() {
        let o = o + i * 16;
        b[o..o + 8].copy_from_slice(&a.to_le_bytes());
        b[o + 8..o + 12].copy_from_slice(&n.to_le_bytes());
        b[o + 12..o + 16].copy_from_slice(&p.to_le_bytes());
    }
}
unsafe fn get_info(id: u32, at: u64) -> R {
    let b = buf(at, 0x160)?;
    module(id, |m| {
    b[8..].fill(0);
    put_name(m, b);
    put_segs(m, b, 0x108);
    b[0x148..0x14c].copy_from_slice(&(m.segs.len().min(4) as u32).to_le_bytes());
    b[0x14c..0x160].copy_from_slice(&m.fingerprint);
    })?;
    Ok(0)
}
unsafe fn get_info_ex(id: u32, at: u64) -> R {
    let b = buf(at, 0x1a8)?;
    module(id, |m| {
    b[8..].fill(0);
    put_name(m, b);
    for (o, v) in [(0x108, m.id), (0x10c, m.tls_index), (0x118, m.tls_filesz as u32), (0x11c, m.tls_memsz as u32), (0x120, m.tls_offset as u32),
        (0x124, m.tls_align as u32), (0x158, m.eh_hdr.1 as u32), (0x1a0, m.segs.len().min(4) as u32), (0x1a4, 1)] {
        b[o..o + 4].copy_from_slice(&v.to_le_bytes());
    }
    for (o, v) in [(0x110, m.tls_addr), (0x128, m.init), (0x130, m.fini), (0x148, m.eh_hdr.0)] { b[o..o + 8].copy_from_slice(&v.to_le_bytes()); }
    put_segs(m, b, 0x160);
    })?;
    Ok(0)
}
unsafe fn obj_member(id: u32, what: u64, out: u64) -> R {
    let v = module(id, |m| match what {
        1 => Some(m.init), 2 => Some(m.fini), 3 => Some(m.eh_hdr.0), 4 => Some(m.eh_hdr.1), 8 => Some(m.module_param.0), _ => None,
    })?;
    let Some(v) = v else { log_line(&format!("dynlib_get_obj_member index {what} unknown")); return Err(EINVAL) };
    w64(out, v)?;
    Ok(0)
}
