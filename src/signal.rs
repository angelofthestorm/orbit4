use std::{collections::BTreeSet, sync::{Mutex, atomic::{AtomicU64, Ordering}}};
use crate::{linker, mem};

const ILL: usize = 4;
const FPE: usize = 8;
const SEGV: usize = 11;
const REGS: u64 = 0x40;
const FPU: u64 = REGS + 0x100;
const SIZE: u64 = 0x500;
const RESTORE: u64 = 0x4f52_4249_5434_5349;

static HANDLERS: [AtomicU64; 33] = [const { AtomicU64::new(0) }; 33];
static SEEN: Mutex<BTreeSet<u64>> = Mutex::new(BTreeSet::new());

pub fn set(sig: usize, handler: Option<u64>) -> u64 {
    let Some(h) = HANDLERS.get(sig) else { return 0 };
    match handler { Some(v) => h.swap(v, Ordering::SeqCst), None => h.load(Ordering::SeqCst) }
}

const MAP: [(u64, usize); 18] = [(0x08, 0xb0), (0x10, 0xa8), (0x18, 0x88), (0x20, 0x80), (0x28, 0xb8), (0x30, 0xc0), (0x38, 0x78), (0x40, 0x90),
    (0x48, 0xa0), (0x50, 0xc8), (0x58, 0xd0), (0x60, 0xd8), (0x68, 0xe0), (0x70, 0xe8), (0x78, 0xf0), (0xa0, 0xf8), (0xb8, 0x98), (0xb0, 0x44)];

unsafe fn reg(c: *mut u8, o: usize) -> *mut u64 { c.add(o) as *mut u64 }

pub unsafe fn deliver(code: u32, address: u64, c: *mut u8) -> bool {
    let rip = *reg(c, 0xf8);
    let (sig, why) = match code { 0xC0000005 => (SEGV, 1), 0xC0000094 => (FPE, 2), 0xC000001D => (ILL, 1), _ => return false };
    let handler = HANDLERS[sig].load(Ordering::SeqCst);
    let place = linker::describe(rip);
    if handler < 2 || !(place.contains(".dll.sprx") || place.contains(".exe.sprx")) { return false; }
    let here = &sig as *const usize as u64;
    let top = if *reg(c, 0x98) > here && *reg(c, 0x98) - here < 0x10_0000 { here - 0x4000 } else { *reg(c, 0x98) - 128 };
    let uc = (top - SIZE) & !63;
    let info = uc - 0x50;
    let sp = info - 8;
    if !mem::writable(sp, SIZE + 0x58) { return false; }
    if SEEN.lock().unwrap().insert(rip) { crate::log!("signal {sig} for C# code at {place}, address {address:#x}"); if std::env::var_os("ORBIT4_CSTACK").is_some() { crate::cpu::backtrace(*reg(c, 0xa0)); } }
    std::ptr::write_bytes(sp as *mut u8, 0, (SIZE + 0x58) as usize);
    for (to, from) in MAP {
        let v = if from == 0x44 { *(c.add(from) as *const u32) as u64 } else { *reg(c, from) };
        *((uc + REGS + to) as *mut u64) = v;
    }
    let w = |o: u64, v: u64| *((uc + REGS + o) as *mut u64) = v;
    w(0x80, match sig { SEGV => 12, FPE => 18, _ => 1 });
    w(0x88, address);
    w(0xa8, 0x43);
    w(0xc0, 0x3b);
    w(0xc8, 0x480);
    w(0x440, crate::cpu::fsbase());
    std::ptr::copy_nonoverlapping(c.add(0x100), (uc + FPU) as *mut u8, 512);
    *(info as *mut u32) = sig as u32;
    *((info + 8) as *mut u32) = why;
    *((info + 0x18) as *mut u64) = address;
    for (o, v) in [(0xb0, sig as u64), (0xa8, info), (0x88, uc), (0x80, address), (0x98, sp), (0xf8, handler)] { *reg(c, o) = v; }
    *(c.add(0x44) as *mut u32) &= !0x400;
    true
}

pub fn restore(uc: u64) -> ! {
    unsafe { std::arch::asm!("ud2", in("rcx") RESTORE, in("rdx") uc, options(noreturn)) }
}
pub unsafe fn restoring(code: u32, c: *mut u8) -> bool {
    if code != 0xC000001D || *reg(c, 0x80) != RESTORE { return false; }
    let uc = *reg(c, 0x88);
    for (from, to) in MAP {
        let v = *((uc + REGS + from) as *const u64);
        if to == 0x44 { *(c.add(to) as *mut u32) = v as u32 } else { *reg(c, to) = v }
    }
    let fpu = c.add(0x100);
    std::ptr::copy_nonoverlapping((uc + FPU) as *const u8, fpu, 512);
    *(c.add(0x34) as *mut u32) = *(fpu.add(24) as *const u32);
    true
}
