use crate::mem;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

type R = Result<u64, u32>;
const EPERM: u32 = 1;
const ESRCH: u32 = 3;
const EDEADLK: u32 = 11;
const EFAULT: u32 = 14;
const EBUSY: u32 = 16;
const EINVAL: u32 = 22;
const ETIMEDOUT: u32 = 60;

pub static HANDOVERS: AtomicU64 = AtomicU64::new(0);
struct Waiter { woken: AtomicBool, thread: Thread, tid: u32 }
type Queues = HashMap<(u64, u8), VecDeque<Arc<Waiter>>>;
static QUEUES: Mutex<Option<Queues>> = Mutex::new(None);

fn wait(key: (u64, u8), until: Option<Instant>, sleep: impl FnOnce(&mut Queues) -> bool) -> R {
    let w = Arc::new(Waiter { woken: AtomicBool::new(false), thread: thread::current(), tid: crate::kernel::TID.with(|t| t.get()) });
    {
        let mut g = QUEUES.lock().unwrap();
        let q = g.get_or_insert_with(HashMap::new);
        q.entry(key).or_default().push_back(w.clone());
        if !sleep(q) { q.get_mut(&key).unwrap().retain(|x| !Arc::ptr_eq(x, &w)); return Ok(0); }
    }
    while !w.woken.load(SeqCst) {
        match until {
            None => thread::park(),
            Some(t) => {
                let now = Instant::now();
                if now >= t {
                    let mut g = QUEUES.lock().unwrap();
                    if w.woken.load(SeqCst) { return Ok(0); }
                    if let Some(q) = g.as_mut().unwrap().get_mut(&key) { q.retain(|x| !Arc::ptr_eq(x, &w)); }
                    return Err(ETIMEDOUT);
                }
                thread::park_timeout(t - now);
            }
        }
    }
    Ok(0)
}
fn wake_in(q: &mut Queues, key: (u64, u8), n: u64) -> usize {
    let Some(l) = q.get_mut(&key) else { return 0 };
    for _ in 0..n {
        let Some(w) = l.pop_front() else { break };
        w.woken.store(true, SeqCst);
        w.thread.unpark();
    }
    let left = l.len();
    if left == 0 { q.remove(&key); }
    left
}
pub fn start_kicker() {
    let Some(secs) = std::env::var("ORBIT4_KICK").ok().and_then(|v| v.parse::<u64>().ok()) else { return };
    thread::spawn(move || loop {
        thread::sleep(std::time::Duration::from_secs(secs));
        let mut g = QUEUES.lock().unwrap();
        let q = g.get_or_insert_with(HashMap::new);
        let keys: Vec<(u64, u8)> = q.keys().filter(|k| k.1 == COND).copied().collect();
        let mut n = 0;
        for k in keys { n += q.get(&k).map_or(0, |l| l.len()); wake_in(q, k, u64::MAX); unsafe { at32(k.0).store(0, SeqCst); } }
        crate::log!("kick: woke {n} condition waiters");
    });
}
fn wake(key: (u64, u8), n: u64, after: impl FnOnce(usize)) {
    let mut g = QUEUES.lock().unwrap();
    let left = wake_in(g.get_or_insert_with(HashMap::new), key, n);
    after(left);
}

unsafe fn at32<'a>(a: u64) -> &'a AtomicU32 { &*(a as *const AtomicU32) }
unsafe fn hand_over(q: &mut Queues, m: u64) {
    let o = at32(m);
    let Some(l) = q.get_mut(&(m, MUTEX)) else { return };
    let Some(w) = l.front().cloned() else { return };
    let rest = l.len() > 1;
    loop {
        let v = o.load(SeqCst);
        if v & !CONTESTED != 0 {
            if o.compare_exchange(v, v | CONTESTED, SeqCst, SeqCst).is_ok() { return; }
            continue;
        }
        let to = if w.tid == 0 { if rest { CONTESTED } else { 0 } } else { w.tid | if rest { CONTESTED } else { 0 } };
        if o.compare_exchange(v, to, SeqCst, SeqCst).is_ok() { break; }
    }
    if w.tid != 0 { HANDOVERS.fetch_add(1, SeqCst); }
    wake_in(q, (m, MUTEX), 1);
}
unsafe fn timespec(p: u64) -> Result<Option<Duration>, u32> {
    if p == 0 { return Ok(None); }
    if !mem::readable(p, 16) { return Err(EFAULT); }
    let (s, n) = (*(p as *const i64), *((p + 8) as *const i64));
    Ok(Some(Duration::from_secs(s.clamp(0, 1 << 40) as u64) + Duration::from_nanos(n.max(0) as u64)))
}

const CONTESTED: u32 = 0x8000_0000;
const MUTEX: u8 = 1;
const COND: u8 = 2;
const WORD: u8 = 0;
const READERS: u8 = 3;
const WRITERS: u8 = 4;
const SEM: u8 = 5;

unsafe fn mutex_lock(m: u64, tid: u32, until: Option<Instant>, try_only: bool, wait_only: bool) -> R {
    let o = at32(m);
    loop {
        let v = o.load(SeqCst);
        if v & !CONTESTED == 0 {
            if wait_only { return Ok(0); }
            if o.compare_exchange(v, tid | v, SeqCst, SeqCst).is_ok() { return Ok(0); }
            continue;
        }
        if v & !CONTESTED == tid { return Err(EDEADLK); }
        if try_only { return Err(EBUSY); }
        wait((m, MUTEX), until, |_| {
            let v = o.load(SeqCst);
            v & !CONTESTED != 0 && o.compare_exchange(v, v | CONTESTED, SeqCst, SeqCst).is_ok()
        })?;
        if o.load(SeqCst) & !CONTESTED == tid { return Ok(0); }
    }
}
unsafe fn mutex_unlock(q: &mut Queues, m: u64, tid: u32) -> R {
    let o = at32(m);
    if o.load(SeqCst) & !CONTESTED != tid { return Err(EPERM); }
    o.store(0, SeqCst);
    hand_over(q, m);
    Ok(0)
}

const W_OWNER: u32 = 0x8000_0000;
const W_WAIT: u32 = 0x4000_0000;
const R_WAIT: u32 = 0x2000_0000;

pub unsafe fn umtx(obj: u64, op: u32, val: u64, a1: u64, a2: u64, tid: u32) -> R {
    if !mem::readable(obj, 8) { return Err(EFAULT); }
    let rel = |p| timespec(p).map(|d| d.map(|d| Instant::now() + d));
    match op {
        2 => { let t = rel(a2)?; wait((obj, WORD), t, |_| (*(obj as *const AtomicU64)).load(SeqCst) == val) }
        11 | 15 => { let t = rel(a2)?; wait((obj, WORD), t, |_| at32(obj).load(SeqCst) == val as u32) }
        3 | 16 => { wake((obj, WORD), val.min(i32::MAX as u64), |_| {}); Ok(0) }
        21 => {
            for i in 0..val {
                if !mem::readable(obj + i * 8, 8) { return Err(EFAULT); }
                wake((*((obj + i * 8) as *const u64), WORD), i32::MAX as u64, |_| {});
            }
            Ok(0)
        }
        4 => mutex_lock(obj, tid, None, true, false),
        5 => mutex_lock(obj, tid, rel(a2)?, false, false),
        17 => mutex_lock(obj, tid, rel(a2)?, false, true),
        6 => mutex_unlock(QUEUES.lock().unwrap().get_or_insert_with(HashMap::new), obj, tid),
        18 => {
            if at32(obj).load(SeqCst) & !CONTESTED == 0 {
                wake((obj, MUTEX), 1, |left| if left == 0 { let _ = at32(obj).compare_exchange(CONTESTED, 0, SeqCst, SeqCst); });
            }
            Ok(0)
        }
        22 | 23 => {
            let mut g = QUEUES.lock().unwrap();
            let q = g.get_or_insert_with(HashMap::new);
            if at32(obj).load(SeqCst) & !CONTESTED == 0 { let _ = at32(obj).compare_exchange(CONTESTED, 0, SeqCst, SeqCst); hand_over(q, obj); }
            else {
                let left = wake_in(q, (obj, MUTEX), 1);
                if left > 0 { at32(obj).fetch_or(CONTESTED, SeqCst); }
            }
            Ok(0)
        }
        8 => {
            let until = match timespec(a2)? {
                None => None,
                Some(d) if val & 2 != 0 => {
                    let clk = if val & 4 != 0 { at32(obj + 8).load(SeqCst) } else { 0 };
                    Some(Instant::now() + d.saturating_sub(crate::kernel::clock(clk)))
                }
                Some(d) => Some(Instant::now() + d),
            };
            let mut unlock = Ok(0);
            let r = wait((obj, COND), until, |q| {
                at32(obj).store(1, SeqCst);
                unlock = mutex_unlock(q, a1, tid);
                unlock.is_ok()
            });
            unlock.and(r)
        }
        9 => { wake((obj, COND), 1, |left| if left == 0 { at32(obj).store(0, SeqCst) }); Ok(0) }
        10 => { wake((obj, COND), u64::MAX, |_| at32(obj).store(0, SeqCst)); Ok(0) }
        12 => {
            let (s, t) = (at32(obj), rel(a2)?);
            let prefer_reader = (val as u32 | at32(obj + 4).load(SeqCst)) & 2 != 0;
            let block = if prefer_reader { W_OWNER } else { W_OWNER | W_WAIT };
            loop {
                let v = s.load(SeqCst);
                if v & block == 0 {
                    if s.compare_exchange(v, v + 1, SeqCst, SeqCst).is_ok() { return Ok(0); }
                    continue;
                }
                at32(obj + 8).fetch_add(1, SeqCst);
                let r = wait((obj, READERS), t, |_| { let v = s.load(SeqCst); v & block != 0 && s.compare_exchange(v, v | R_WAIT, SeqCst, SeqCst).is_ok() });
                if at32(obj + 8).fetch_sub(1, SeqCst) == 1 { s.fetch_and(!R_WAIT, SeqCst); }
                r?;
            }
        }
        13 => {
            let (s, t) = (at32(obj), rel(a2)?);
            loop {
                let v = s.load(SeqCst);
                if v & !(W_WAIT | R_WAIT) == 0 {
                    if s.compare_exchange(v, v | W_OWNER, SeqCst, SeqCst).is_ok() { return Ok(0); }
                    continue;
                }
                at32(obj + 12).fetch_add(1, SeqCst);
                let r = wait((obj, WRITERS), t, |_| { let v = s.load(SeqCst); v & !(W_WAIT | R_WAIT) != 0 && s.compare_exchange(v, v | W_WAIT, SeqCst, SeqCst).is_ok() });
                if at32(obj + 12).fetch_sub(1, SeqCst) == 1 { s.fetch_and(!W_WAIT, SeqCst); }
                r?;
            }
        }
        14 => {
            let s = at32(obj);
            loop {
                let v = s.load(SeqCst);
                let n = if v & W_OWNER != 0 { v & !W_OWNER } else if v & 0x1fff_ffff != 0 { v - 1 } else { return Err(EPERM) };
                if s.compare_exchange(v, n, SeqCst, SeqCst).is_err() { continue; }
                if n & 0x1fff_ffff == 0 {
                    let mut g = QUEUES.lock().unwrap();
                    let q = g.get_or_insert_with(HashMap::new);
                    if q.contains_key(&(obj, WRITERS)) { wake_in(q, (obj, WRITERS), 1); } else { wake_in(q, (obj, READERS), u64::MAX); }
                }
                return Ok(0);
            }
        }
        19 => {
            let until = rel(a2)?;
            wait((obj, SEM), until, |_| { at32(obj).store(1, SeqCst); at32(obj + 4).load(SeqCst) == 0 })
        }
        20 => { wake((obj, SEM), 1, |left| if left == 0 { at32(obj).store(0, SeqCst) }); Ok(0) }
        _ => { crate::log!("umtx operation {op} not implemented"); Err(EINVAL) }
    }
}

pub enum Kind { Flag(u64), Sem { count: i64, max: i64 } }
struct Obj { name: String, kind: Kind }
static OBJS: Mutex<(BTreeMap<u32, Obj>, u32)> = Mutex::new((BTreeMap::new(), 0));
static CHANGED: Condvar = Condvar::new();

pub fn create(name: &str, kind: Kind) -> R {
    let mut g = OBJS.lock().unwrap();
    g.1 += 1;
    let id = g.1;
    g.0.insert(id, Obj { name: name.into(), kind });
    Ok(id as u64)
}
pub fn open(name: &str, flag: bool) -> R {
    if let Some((i, _)) = OBJS.lock().unwrap().0.iter().find(|(_, o)| o.name == name && matches!(o.kind, Kind::Flag(_)) == flag) { return Ok(*i as u64); }
    let bits = match name {
        "SceBootStatusFlags" => u64::MAX,
        "SceAvSettingEvf" => !0 << 32,
        "SceSystemStateMgrInfo" => 1 << 32 | 1000,
        "SceShellCoreUtilAppFocus" | "SceShellCoreUtilCtrlFocus" => crate::fs::title().is_some() as u64,
        _ => 0,
    };
    static TOLD: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    if TOLD.lock().unwrap().insert(name.into()) { crate::log!("opening {} \"{name}\", normally made by another process: created with {bits:#x}", if flag { "event flag" } else { "semaphore" }); }
    if flag && name.starts_with("sceAudioOutMix") {
        let id = create(name, Kind::Flag(0))? as u32;
        thread::spawn(move || crate::sound::serve(|bits| evf_change(id, |b| b | bits).is_ok()));
        return Ok(id as u64);
    }
    create(name, if flag { Kind::Flag(bits) } else { Kind::Sem { count: name.starts_with("SceLncSuspendBlock") as i64, max: 1 << 30 } })
}
pub fn raise(name: &str, bits: u64) {
    for o in OBJS.lock().unwrap().0.values_mut().filter(|o| o.name.starts_with(name)) { if let Kind::Flag(v) = &mut o.kind { *v |= bits; } }
    CHANGED.notify_all();
}
pub fn preset(name: &str, bits: u64) {
    if let Ok(id) = open(name, true) { let _ = evf_change(id as u32, |_| bits); }
}
pub fn count(name: &str) {
    for o in OBJS.lock().unwrap().0.values_mut().filter(|o| o.name.starts_with(name)) { if let Kind::Sem { count, .. } = &mut o.kind { *count += 1; } }
    CHANGED.notify_all();
}
pub fn delete(id: u32) -> R { let r = OBJS.lock().unwrap().0.remove(&id).map(|_| 0).ok_or(ESRCH); CHANGED.notify_all(); r }

unsafe fn micros(p: u64) -> Option<Instant> {
    if p == 0 || !mem::readable(p, 4) { None } else { Some(Instant::now() + Duration::from_micros(*(p as *const u32) as u64)) }
}
fn block<T>(id: u32, until: Option<Instant>, try_only: bool, mut take: impl FnMut(&mut Kind) -> Option<T>) -> Result<T, u32> {
    let mut g = OBJS.lock().unwrap();
    loop {
        if let Some(v) = take(&mut g.0.get_mut(&id).ok_or(ESRCH)?.kind) { return Ok(v); }
        if try_only { return Err(EBUSY); }
        g = match until {
            None => CHANGED.wait(g).unwrap(),
            Some(t) => {
                let now = Instant::now();
                if now >= t { return Err(ETIMEDOUT); }
                CHANGED.wait_timeout(g, t - now).unwrap().0
            }
        };
    }
}
pub unsafe fn evf_wait(id: u32, pat: u64, mode: u32, out: u64, timeout: u64, try_only: bool) -> R {
    let r = block(id, micros(timeout), try_only, |k| {
        let Kind::Flag(b) = k else { return None };
        let hit = if mode & 1 != 0 { *b & pat == pat } else { *b & pat != 0 };
        if !hit { return None; }
        let old = *b;
        if mode & 0x10 != 0 { *b = 0; } else if mode & 0x20 != 0 { *b &= !pat; }
        Some(old)
    });
    if let Ok(v) = r { if out != 0 && mem::readable(out, 8) { *(out as *mut u64) = v; } }
    r.map(|_| 0)
}
pub fn name_of(id: u32) -> Option<String> { OBJS.lock().unwrap().0.get(&id).map(|o| o.name.clone()) }
pub fn evf_change(id: u32, g: impl Fn(u64) -> u64) -> R {
    let mut o = OBJS.lock().unwrap();
    if let Some(Obj { kind: Kind::Flag(b), name }) = o.0.get_mut(&id) {
        *b = g(*b);
        if g(!0) & 4 == 0 && name.strip_prefix("SceShellCoreUtil").is_some_and(|n| u32::from_str_radix(n, 16).is_ok()) { crate::shell::hide_splash(); }
    } else { return Err(ESRCH); }
    CHANGED.notify_all();
    Ok(0)
}
pub unsafe fn sem_wait(id: u32, need: i64, timeout: u64, try_only: bool) -> R {
    block(id, micros(timeout), try_only, |k| match k { Kind::Sem { count, .. } if *count >= need => { *count -= need; Some(0) } _ => None })
}
pub fn sem_signal(id: u32, n: i64) -> R {
    let mut o = OBJS.lock().unwrap();
    let Some(Obj { kind: Kind::Sem { count, max }, .. }) = o.0.get_mut(&id) else { return Err(ESRCH) };
    if *count + n > *max { return Err(EINVAL); }
    *count += n;
    CHANGED.notify_all();
    Ok(0)
}
