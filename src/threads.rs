use crate::{cpu::Frame, win::*};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex};

#[derive(PartialEq, Clone, Copy)]
enum Pause { No, Suspended, AtExit }
struct State { frame: u64, pause: Pause }
pub struct Thread { handle: u64, state: Mutex<State>, resumed: Condvar }
static ALL: Mutex<BTreeMap<u32, Arc<Thread>>> = Mutex::new(BTreeMap::new());
thread_local! { static ME: RefCell<Option<Arc<Thread>>> = const { RefCell::new(None) }; }
const ESRCH: u32 = 3;

pub fn add(tid: u32, handle: u64) {
    ALL.lock().unwrap().insert(tid, Arc::new(Thread { handle, state: Mutex::new(State { frame: 0, pause: Pause::No }), resumed: Condvar::new() }));
}
pub fn begin(tid: u32) { let t = ALL.lock().unwrap().get(&tid).cloned(); ME.with(|m| *m.borrow_mut() = t); }
pub fn remove(tid: u32) { ALL.lock().unwrap().remove(&tid); }

pub fn enter(f: &Frame) { ME.with(|m| if let Some(t) = &*m.borrow() { t.state.lock().unwrap().frame = f as *const Frame as u64; }) }
pub fn leave() {
    ME.with(|m| if let Some(t) = &*m.borrow() {
        let mut s = t.state.lock().unwrap();
        while s.pause != Pause::No { s = t.resumed.wait(s).unwrap(); }
        s.frame = 0;
    })
}

pub fn report() {
    let all: Vec<(u32, u64)> = ALL.lock().unwrap().iter().map(|(t, x)| (*t, x.state.lock().unwrap().frame)).collect();
    for (tid, f) in all {
        if f == 0 { continue; }
        let f = unsafe { &*(f as *const Frame) };
        crate::log!("thread {tid}: call {} ({:#x}, {:#x}, {:#x}) from {}", f.rax, f.rdi, f.rsi, f.rdx, crate::linker::describe(f.caller()));
        unsafe { crate::cpu::backtrace(f.rbp) };
    }
}

pub fn report_running() {
    let all: Vec<u32> = ALL.lock().unwrap().iter().filter(|(_, x)| x.state.lock().unwrap().frame == 0).map(|(t, _)| *t).collect();
    for tid in all { if let Some(w) = whereabouts(tid) { crate::log!("thread {tid}: running {w}"); } }
}

#[repr(C, align(16))]
struct Context([u8; 0x4d0]);
unsafe fn context(h: u64) -> Option<Context> {
    let mut c = Context([0; 0x4d0]);
    c.0[0x30..0x34].copy_from_slice(&0x10_0003u32.to_le_bytes());
    (GetThreadContext(h as _, c.0.as_mut_ptr()) != 0).then_some(c)
}
fn at(c: &Context, o: usize) -> u64 { u64::from_le_bytes(c.0[o..o + 8].try_into().unwrap()) }

pub fn suspend(tid: u32) -> Result<u64, u32> {
    let t = ALL.lock().unwrap().get(&tid).cloned().ok_or(ESRCH)?;
    loop {
        {
            let mut s = t.state.lock().unwrap();
            if s.pause != Pause::No { return Ok(0); }
            if s.frame != 0 { s.pause = Pause::AtExit; return Ok(0); }
            unsafe {
                if SuspendThread(t.handle as _) == u32::MAX { return Err(ESRCH); }
                if context(t.handle).is_some_and(|c| crate::mem::in_arena(at(&c, 0xf8), 1)) { s.pause = Pause::Suspended; return Ok(0); }
                ResumeThread(t.handle as _);
            }
        }
        std::thread::yield_now();
    }
}
pub fn whereabouts(tid: u32) -> Option<String> {
    let frame = { let t = ALL.lock().unwrap().get(&tid).cloned()?; let f = t.state.lock().unwrap().frame; f };
    if frame != 0 {
        let f = unsafe { &*(frame as *const Frame) };
        return Some(format!("system call {} from {}", f.rax, crate::linker::describe(f.caller())));
    }
    let (rip, rbp) = sample(tid)?;
    let up = if crate::mem::readable(rbp + 8, 8) { crate::linker::describe(unsafe { *((rbp + 8) as *const u64) }) } else { "?".into() };
    Some(format!("{} < {up}", crate::linker::describe(rip)))
}
pub fn sample(tid: u32) -> Option<(u64, u64)> {
    let t = ALL.lock().unwrap().get(&tid).cloned()?;
    unsafe {
        if SuspendThread(t.handle as _) == u32::MAX { return None; }
        let r = context(t.handle).map(|c| (at(&c, 0xf8), at(&c, 0x78 + 5 * 8)));
        ResumeThread(t.handle as _);
        r
    }
}
pub fn resume(tid: u32) -> Result<u64, u32> {
    let t = ALL.lock().unwrap().get(&tid).cloned().ok_or(ESRCH)?;
    let mut s = t.state.lock().unwrap();
    if s.pause == Pause::Suspended { unsafe { ResumeThread(t.handle as _); } }
    s.pause = Pause::No;
    t.resumed.notify_all();
    Ok(0)
}
pub unsafe fn get_context(tid: u32, out: &mut [u8]) -> Result<u64, u32> {
    let t = ALL.lock().unwrap().get(&tid).cloned().ok_or(ESRCH)?;
    let s = t.state.lock().unwrap();
    out.fill(0);
    let mut put = |o: usize, v: u64| out[o..o + 8].copy_from_slice(&v.to_le_bytes());
    let (regs, rip, rsp) = if s.frame != 0 {
        let f = &*(s.frame as *const Frame);
        ([f.rdi, f.rsi, f.rdx, f.rcx, f.r8, f.r9, f.rax, f.rbx, f.rbp, f.r10, 0, f.r12, f.r13, f.r14, f.r15], *(f.rsp as *const u64), f.rsp)
    } else {
        let c = context(t.handle).ok_or(ESRCH)?;
        let g = |i: usize| at(&c, 0x78 + i * 8);
        ([g(7), g(6), g(2), g(1), g(8), g(9), g(0), g(3), g(5), g(10), g(11), g(12), g(13), g(14), g(15)], at(&c, 0xf8), g(4))
    };
    for (i, v) in regs.iter().enumerate() { put(0x48 + i * 8, *v); }
    put(0xe0, rip);
    put(0xf8, rsp);
    Ok(0)
}
