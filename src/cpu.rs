use std::collections::BTreeMap;
use crate::{linker, win::*};
use std::arch::global_asm;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

#[repr(C)]
pub struct Frame {
    pub rax: u64, pub rdi: u64, pub rsi: u64, pub rdx: u64, pub rcx: u64, pub r8: u64, pub r9: u64, pub err: u64,
    pub rbx: u64, pub rbp: u64, pub r12: u64, pub r13: u64, pub r14: u64, pub r15: u64, pub rsp: u64, pub r10: u64,
}
impl Frame {
    pub fn arg(&self, i: usize) -> u64 {
        match i { 0 => self.rdi, 1 => self.rsi, 2 => self.rdx, 3 => self.rcx, 4 => self.r8, 5 => self.r9,
            _ => unsafe { *((self.rsp + 16 + (i as u64 - 6) * 8) as *const u64) } }
    }
    pub fn caller(&self) -> u64 { unsafe { *((self.rsp + 8) as *const u64) } }
}

global_asm!(r#"
.globl orbit_syscall
orbit_syscall:
    xchg rsp, r11
    sub rsp, 128
    mov [rsp], rax
    mov [rsp+8], rdi
    mov [rsp+16], rsi
    mov [rsp+24], rdx
    mov [rsp+32], rcx
    mov [rsp+40], r8
    mov [rsp+48], r9
    mov qword ptr [rsp+56], 0
    mov [rsp+64], rbx
    mov [rsp+72], rbp
    mov [rsp+80], r12
    mov [rsp+88], r13
    mov [rsp+96], r14
    mov [rsp+104], r15
    mov [rsp+112], r11
    mov [rsp+120], r10
    cld
    mov rcx, rsp
    sub rsp, 32
    call orbit_dispatch
    add rsp, 32
    mov rax, [rsp]
    mov rdi, [rsp+8]
    mov rsi, [rsp+16]
    mov rdx, [rsp+24]
    mov r8, [rsp+40]
    mov r9, [rsp+48]
    mov r10, [rsp+120]
    bt dword ptr [rsp+56], 0
    mov rsp, [rsp+112]
    ret

.globl orbit_enter
orbit_enter:
    mov rax, rcx
    mov r10, [rsp+40]
    mov rdi, rdx
    mov rsi, r8
    and rsp, -16
    mov gs:[r10], rsp
    mov rsp, r9
    xor ebp, ebp
    jmp rax
"#);
extern "C" {
    pub fn orbit_syscall();
    fn orbit_enter(entry: u64, rdi: u64, rsi: u64, sp: u64, slot: u64) -> !;
}

struct Slots { fs: u32, host: u32 }
static SLOTS: OnceLock<Slots> = OnceLock::new();
fn teb(i: u32) -> u32 { 0x1480 + i * 8 }
pub fn fs_slot() -> u32 { teb(SLOTS.get().unwrap().fs) }
pub fn host_slot() -> u32 { teb(SLOTS.get().unwrap().host) }
pub fn set_fsbase(v: u64) { unsafe { TlsSetValue(SLOTS.get().unwrap().fs, v as _); } }
pub fn fsbase() -> u64 { unsafe { TlsGetValue(SLOTS.get().unwrap().fs) as u64 } }

pub fn init() {
    unsafe {
        let s = Slots { fs: TlsAlloc(), host: TlsAlloc() };
        assert!(s.fs < 64 && s.host < 64, "no direct TLS slots left");
        let _ = SLOTS.set(s);
        AddVectoredExceptionHandler(1, on_exception);
        watch_from_env();
    }
}

pub struct Start { pub entry: u64, pub rdi: u64, pub rsi: u64, pub sp: u64, pub fs: u64, pub tid: u32 }
unsafe extern "system" fn thread_main(p: *mut std::ffi::c_void) -> u32 {
    let s = Box::from_raw(p as *mut Start);
    crate::kernel::TID.with(|t| t.set(s.tid));
    crate::threads::begin(s.tid);
    set_fsbase(s.fs);
    std::arch::asm!("mov qword ptr gs:[8], {}", "mov qword ptr gs:[16], {}", in(reg) u64::MAX >> 17, in(reg) 0u64);
    let Start { entry, rdi, rsi, sp, .. } = *s;
    orbit_enter(entry, rdi, rsi, sp, host_slot() as u64)
}
pub fn spawn(s: Start) -> *mut std::ffi::c_void {
    let tid = s.tid;
    unsafe {
        let h = CreateThread(std::ptr::null_mut(), 0x10_0000, thread_main, Box::into_raw(Box::new(s)) as _, 4, std::ptr::null_mut());
        if !h.is_null() { crate::threads::add(tid, h as u64); ResumeThread(h); }
        h
    }
}

pub static CATCH: AtomicU32 = AtomicU32::new(0);
static CAUGHT: std::sync::Mutex<BTreeMap<u64, u8>> = std::sync::Mutex::new(BTreeMap::new());
pub static CATCH_IN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
pub unsafe fn plant(name: &str, text: u64, len: u64) {
    let v = CATCH.load(Ordering::Relaxed);
    if v == 0 || CATCH_IN.get().is_some_and(|m| m != name) { return; }
    for i in text..text + len.saturating_sub(5) {
        let b = *(i as *const u8);
        let w = ((i + 1) as *const u32).read_unaligned();
        if (0xb8..0xc0).contains(&b) && (w == v || (v & 0xff == 0xff && w >> 8 == v >> 8)) {
            let at = if i > text && *((i - 1) as *const u8) == 0x41 { i - 1 } else { i };
            CAUGHT.lock().unwrap().insert(at, *(at as *const u8));
            *(at as *mut u8) = 0xCC;
        }
    }
}
pub unsafe fn plant_at(name: &str, base: u64) {
    let Ok(v) = std::env::var("ORBIT4_BREAK") else { return };
    for w in v.split(',') {
        let Some((n, o)) = w.split_once("+0x") else { continue };
        if n != name { continue; }
        let Ok(o) = u64::from_str_radix(o, 16) else { continue };
        let at = base + o;
        crate::mem::protect(at, 1, 7);
        BREAKS.lock().unwrap().insert(at, 0);
        CAUGHT.lock().unwrap().insert(at, *(at as *const u8));
        *(at as *mut u8) = 0xCC;
    }
}
static BREAKS: std::sync::Mutex<BTreeMap<u64, u32>> = std::sync::Mutex::new(BTreeMap::new());
static WATCH: std::sync::Mutex<Option<(u64, u64)>> = std::sync::Mutex::new(None);
static WATCH_HITS: std::sync::Mutex<BTreeMap<u64, (u32, u64, u64)>> = std::sync::Mutex::new(BTreeMap::new());
static WATCH_LINES: std::sync::Mutex<BTreeMap<u64, std::collections::BTreeSet<u64>>> = std::sync::Mutex::new(BTreeMap::new());
pub fn watch_rearm(at: u64, len: u64) {
    let w = *WATCH.lock().unwrap();
    if let Some((s, e)) = w { let (a, b) = (at.max(s), (at + len).min(e)); if a < b { watch_pages(a, b, 2); } }
}
pub fn watch_from_env() {
    let Ok(t) = std::env::var("ORBIT4_WATCH") else { return };
    let v: Vec<u64> = t.split_whitespace().filter_map(|x| u64::from_str_radix(x.trim_start_matches("0x"), 16).ok()).collect();
    if v.len() == 2 { *WATCH.lock().unwrap() = Some((v[0], v[1])); crate::log!("watch {:#x}-{:#x} from the start", v[0], v[1]); }
}
thread_local! { static WATCH_PAGE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) }; }
fn watch_prot() -> u32 { if std::env::var_os("ORBIT4_WATCH_READS").is_some() { 1 } else { 2 } }
fn watch_pages(s: u64, e: u64, prot: u32) -> u32 {
    let mut n = 0;
    let mut a = s & !0xfff;
    while a < e {
        let mut info = [0u64; 6];
        unsafe {
            if VirtualQuery(a as _, &mut info, 48) == 0 { break; }
            let (base, size, state, p) = (info[0], info[3], info[4] as u32, (info[4] >> 32) as u32);
            let end = (base + size).min(e);
            if state == 0x1000 && (p == 4 || p == 2 || p == 1) { let mut old = 0; if VirtualProtect(a as _, (end - a) as usize, prot, &mut old) != 0 { n += 1; } }
            a = end.max(a + 0x1000);
        }
    }
    n
}
pub fn watch_toggle() {
    let mut w = WATCH.lock().unwrap();
    if let Some((s, e)) = w.take() {
        watch_pages(s, e, 4);
        let hits = std::mem::take(&mut *WATCH_HITS.lock().unwrap());
        crate::log!("watch {s:#x}-{e:#x} off: {} writers", hits.len());
        for (rip, (n, first, last)) in hits { crate::log!("watch: {n} writes by {} (first {first:#x}, last {last:#x})", linker::describe(rip)); }
        let lines = std::mem::take(&mut *WATCH_LINES.lock().unwrap());
        let mut out = String::new();
        for (l, w) in lines { out += &format!("{:#x} {}\n", l << 8, w.iter().map(|r| linker::describe(*r)).collect::<Vec<_>>().join(" ")); }
        let _ = std::fs::write("runtime/watch-pages.txt", out);
        return;
    }
    let t = std::fs::read_to_string("runtime/watch.txt").unwrap_or_default();
    let v: Vec<u64> = t.split_whitespace().filter_map(|x| u64::from_str_radix(x.trim_start_matches("0x"), 16).ok()).collect();
    if v.len() < 2 { crate::log!("watch: runtime/watch.txt needs \"start end\""); return; }
    *w = Some((v[0], v[1]));
    crate::log!("watch {:#x}-{:#x} on ({} ranges read-only)", v[0], v[1], watch_pages(v[0], v[1], watch_prot()));
}
static TRAPS: AtomicU32 = AtomicU32::new(0);
unsafe extern "system" fn on_exception(e: *mut ExceptionPointers) -> i32 {
    let r = &*(*e).record;
    let c = (*e).context;
    let reg = |o: usize| *(c.add(o) as *const u64);
    let rip = reg(0xf8);
    if r.code == 0xC0000005 && r.params[0] <= 1 {
        let a = r.params[1];
        let on = WATCH.lock().map_or(None, |w| *w).is_some_and(|(s, e)| a >= s && a < e);
        if on {
            if let Ok(mut h) = WATCH_HITS.lock() { let x = h.entry(rip).or_insert((0, a, a)); x.0 += 1; x.2 = a; }
            if let Ok(mut l) = WATCH_LINES.lock() { l.entry(a >> 8).or_default().insert(rip); }
            static CALLERS: std::sync::Mutex<std::collections::BTreeSet<u64>> = std::sync::Mutex::new(std::collections::BTreeSet::new());
            let rsp = reg(0x98);
            if crate::mem::readable(rsp, 8) {
                let ret = *(rsp as *const u64);
                if CALLERS.lock().unwrap().insert(rip ^ ret.rotate_left(17)) { crate::log!("watch: copy at {} into {a:#x}, [rsp] {}", linker::describe(rip), linker::describe(ret)); backtrace(reg(0xa0)); }
            }
            let page = a & !0xfff;
            let mut old = 0;
            VirtualProtect(page as _, 0x1000, 4, &mut old);
            WATCH_PAGE.with(|p| p.set(page));
            *(c.add(0x44) as *mut u32) |= 0x100;
            return -1;
        }
    }
    if r.code == 0x80000004 {
        let page = WATCH_PAGE.with(|p| p.replace(0));
        if page != 0 {
            let mut old = 0;
            if WATCH.lock().map_or(None, |w| *w).is_some() { VirtualProtect(page as _, 0x1000, watch_prot(), &mut old); }
            if BREAKS.lock().unwrap().is_empty() { return -1; }
        }
    }
    if crate::signal::restoring(r.code, c) { return -1; }
    if linker::find_addr(rip).is_none() && !matches!(r.code, 0xC0000005 | 0xC000001D) { return 0; }
    if r.code == 0x80000003 {
        let hit = CAUGHT.lock().unwrap().get(&rip).copied();
        let repeat = BREAKS.lock().unwrap().contains_key(&rip);
        if let (Some(b), true) = (hit, repeat) {
            let want = std::env::var("ORBIT4_BREAK_RSI32").ok().and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok());
            let skip = want.is_some_and(|w| !crate::mem::readable(reg(0xa8), 4) || *(reg(0xa8) as *const u32) != w);
            let range: Option<(u64, u64)> = std::env::var("ORBIT4_BREAK_SRC").ok().and_then(|v| { let x: Vec<u64> = v.split_whitespace().filter_map(|t| u64::from_str_radix(t.trim_start_matches("0x"), 16).ok()).collect(); (x.len() == 2).then(|| (x[0], x[1])) });
            let skip = skip || range.is_some_and(|(lo, hi)| !(reg(0xa8) >= lo && reg(0xa8) < hi) || (reg(0xb0) >= lo && reg(0xb0) < hi));
            let n = if skip { u32::MAX } else { let mut g = BREAKS.lock().unwrap(); let n = g.get_mut(&rip).unwrap(); *n += 1; *n };
            if std::env::var_os("ORBIT4_BREAK_IMAGE").is_some() {
                let q = |a: u64| if crate::mem::readable(a, 8) { *(a as *const u64) } else { 0 };
                let (dec, out) = (reg(0xd8), q(q(reg(0xe8))));
                let src = q(dec + 16);
                crate::log!("image: result {:#x} decoder {} stream {} from {:#x}+{:#x} ({:016x} {:016x}) to {out:#x} ({:016x} {:016x})", reg(0x78) as u32, linker::describe(q(q(q(dec + 8)) + 16)), linker::describe(q(q(src))), q(src + 8), q(src + 16), q(q(src + 8)), q(q(src + 8) + 8), q(out), q(out + 8));
                if q(out) == 0xffff_ffff_0000_0217 || q(out) == 0x7d7d_7d7d_7d7d_7d7d { backtrace(reg(0xa0)); }
            } else
            if n <= std::env::var("ORBIT4_BREAK_MAX").ok().and_then(|v| v.parse().ok()).unwrap_or(40) {
                crate::log!("** break {} #{n}: rax {:#x} rcx {:#x} rdx {:#x} rsi {:#x} rdi {:#x} r8 {:#x} rbx {:#x} r13 {:#x}", linker::describe(rip), reg(0x78), reg(0x80), reg(0x88), reg(0xa8), reg(0xb0), reg(0xb8), reg(0x90), reg(0xe0));
                for (n, o) in [("rax", 0x78), ("rdi", 0xb0), ("rsi", 0xa8), ("rdx", 0x88), ("rcx", 0x80), ("r14", 0xe8), ("r15", 0xf0)] {
                    if let Some(s) = crate::managed::string(reg(o)) { crate::log!("   {n} = \"{s}\""); }
                }
                if let Some(o) = std::env::var("ORBIT4_PEEK").ok().and_then(|o| u64::from_str_radix(o.trim_start_matches("0x"), 16).ok()) {
                    let a = reg(0xe0).wrapping_add(o);
                    if crate::mem::readable(a, 8) { crate::log!("   [r13+{o:#x}] = {:#x}", *(a as *const u64)); }
                }
                backtrace(reg(0xa0));
            }
            crate::mem::protect(rip, 1, 7);
            *(rip as *mut u8) = b;
            *(c.add(0x44) as *mut u32) |= 0x100;
            return -1;
        }
        if let Some(b) = hit {
            crate::log!("** error {:#x} set at {}, [rsp] {}", ((rip + 1 + (b == 0x41) as u64) as *const u32).read_unaligned(), linker::describe(rip), linker::describe(*(reg(0x98) as *const u64)));
            backtrace(reg(0xa0));
            crate::mem::protect(rip, 1, 7);
            *(rip as *mut u8) = b;
            return -1;
        }
    }
    if r.code == 0x80000004 {
        let b = BREAKS.lock().unwrap();
        if !b.is_empty() { for at in b.keys() { if *(*at as *const u8) != 0xCC { crate::mem::protect(*at, 1, 7); *(*at as *mut u8) = 0xCC; } } return -1; }
    }
    if r.code == 0xC0000005 && crate::mem::readable(rip, 12) && *(rip as *const u16) == 0x44CD {
        let n = TRAPS.fetch_add(1, Ordering::Relaxed);
        let code = if *((rip + 7) as *const u8) == 0xB9 { *((rip + 8) as *const u32) } else { 0 };
        crate::log!("!! guest assertion (int 44h) code {code:#x} at {}", linker::describe(rip));
        backtrace(reg(0xa0));
        if n < 40 { *(c.add(0xf8) as *mut u64) = rip + 2; return -1; }
    }
    if crate::signal::deliver(r.code, if r.code == 0xC0000005 { r.params[1] } else { rip }, c) { return -1; }
    let what = match r.code { 0xC0000005 => "access violation", 0xC000001D => "illegal instruction", 0x80000003 => "breakpoint",
        0xC0000094 => "divide by zero", 0xC00000FD => "stack overflow", _ => "exception" };
    crate::log!("\n== CRASH: {what} ({:#x}) at {}", r.code, linker::describe(rip));
    {
        let (mut m, mut name) = (std::ptr::null_mut(), [0u16; 260]);
        if crate::win::GetModuleHandleExW(4 | 2, rip as *const u16, &mut m) != 0 {
            let n = crate::win::GetModuleFileNameW(m, name.as_mut_ptr(), 260) as usize;
            crate::log!("   in {} at +{:#x}", String::from_utf16_lossy(&name[..n]), rip - m as u64);
        }
    }
    if r.code == 0xC0000005 {
        crate::log!("   {} address {:#x}", match r.params[0] { 0 => "reading", 1 => "writing", _ => "executing" }, r.params[1]);
    }
    let names = ["rax","rcx","rdx","rbx","rsp","rbp","rsi","rdi","r8","r9","r10","r11","r12","r13","r14","r15"];
    for row in 0..4 {
        let l: Vec<String> = (0..4).map(|i| { let k = row * 4 + i; format!("{:>3}={:016x}", names[k], reg(0x78 + k * 8)) }).collect();
        crate::log!("   {}", l.join(" "));
    }
    if crate::mem::readable(rip, 16) {
        let b: Vec<String> = (0..16).map(|i| format!("{:02x}", *((rip + i) as *const u8))).collect();
        crate::log!("   code {}", b.join(" "));
    }
    let sp = reg(0x98);
    if crate::mem::readable(sp, 8) { crate::log!("   [rsp] {}", linker::describe(*(sp as *const u64))); }
    backtrace(reg(0xa0));
    crate::kernel::finish(3)
}
pub unsafe fn backtrace(mut bp: u64) {
    for _ in 0..14 {
        if bp == 0 || bp % 8 != 0 || !crate::mem::readable(bp, 16) { break; }
        let ret = *((bp + 8) as *const u64);
        if ret == 0 { break; }
        crate::log!("     from {}", linker::describe(ret));
        let n = *(bp as *const u64);
        if n <= bp { break; }
        bp = n;
    }
}
