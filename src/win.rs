#![allow(non_snake_case)]
use std::ffi::c_void;
pub const MEM_COMMIT: u32 = 0x1000;
pub const MEM_RESERVE: u32 = 0x2000;
pub const MEM_DECOMMIT: u32 = 0x4000;
pub const MEM_WRITE_WATCH: u32 = 0x20_0000;
pub type ThreadProc = unsafe extern "system" fn(*mut c_void) -> u32;
pub type VectoredHandler = unsafe extern "system" fn(*mut ExceptionPointers) -> i32;
#[repr(C)]
pub struct ExceptionRecord {
    pub code: u32, pub flags: u32, pub next: *mut ExceptionRecord, pub address: u64,
    pub nparams: u32, pub params: [u64; 15],
}
#[repr(C)]
pub struct ExceptionPointers { pub record: *mut ExceptionRecord, pub context: *mut u8 }
#[link(name = "kernel32")]
extern "system" {
    pub fn GetModuleHandleExW(flags: u32, name: *const u16, module: *mut *mut c_void) -> i32;
    pub fn GetModuleFileNameW(module: *mut c_void, name: *mut u16, size: u32) -> u32;
    pub fn DeviceIoControl(h: *mut c_void, code: u32, inp: *const c_void, inn: u32, out: *mut c_void, outn: u32, got: *mut u32, ov: *mut c_void) -> i32;
    pub fn VirtualAlloc(addr: *mut c_void, size: usize, kind: u32, prot: u32) -> *mut c_void;
    pub fn VirtualFree(addr: *mut c_void, size: usize, kind: u32) -> i32;
    pub fn VirtualQuery(addr: *const c_void, info: *mut [u64; 6], size: usize) -> usize;
    pub fn VirtualProtect(addr: *const c_void, size: usize, new: u32, old: *mut u32) -> i32;
    pub fn AddVectoredExceptionHandler(first: u32, h: VectoredHandler) -> *mut c_void;
    pub fn GetWriteWatch(flags: u32, base: *mut c_void, size: usize, found: *mut u64, count: *mut usize, page: *mut u32) -> u32;
    pub fn TlsAlloc() -> u32;
    pub fn TlsSetValue(i: u32, v: *mut c_void) -> i32;
    pub fn TlsGetValue(i: u32) -> *mut c_void;
    pub fn CreateThread(sa: *mut c_void, stack: usize, f: ThreadProc, arg: *mut c_void, flags: u32, id: *mut u32) -> *mut c_void;
    pub fn GetFileInformationByHandle(h: *mut c_void, info: *mut u32) -> i32;
    pub fn SuspendThread(h: *mut c_void) -> u32;
    pub fn ResumeThread(h: *mut c_void) -> u32;
    pub fn GetThreadContext(h: *mut c_void, c: *mut u8) -> i32;
    pub fn ExitThread(code: u32) -> !;
    pub fn CreateEventW(sec: *const c_void, manual: i32, set: i32, name: *const u16) -> *mut c_void;
    pub fn WaitForSingleObject(h: *mut c_void, ms: u32) -> u32;
    pub fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
    pub fn CloseHandle(h: *mut c_void) -> i32;
    pub fn TerminateProcess(h: *mut c_void, code: u32) -> i32;
    pub fn SetHandleInformation(h: *mut c_void, mask: u32, flags: u32) -> i32;
    pub fn GetLastError() -> u32;
    pub fn GetCurrentProcess() -> *mut c_void;
    pub fn ReadProcessMemory(process: *mut c_void, from: *const c_void, to: *mut c_void, n: usize, got: *mut usize) -> i32;
    pub fn FlushInstructionCache(p: *mut c_void, a: *const c_void, n: usize) -> i32;
}
#[repr(C)]
pub struct WndClassW {
    pub style: u32, pub proc: unsafe extern "system" fn(*mut c_void, u32, usize, isize) -> isize, pub extra: [i32; 2], pub instance: *mut c_void,
    pub icon: *mut c_void, pub cursor: *mut c_void, pub brush: *mut c_void, pub menu: *const u16, pub name: *const u16,
}
#[link(name = "user32")]
extern "system" {
    pub fn RegisterClassW(c: *const WndClassW) -> u16;
    pub fn CreateWindowExW(ex: u32, class: *const u16, title: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: *mut c_void, menu: *mut c_void, inst: *mut c_void, p: *mut c_void) -> *mut c_void;
    pub fn DefWindowProcW(h: *mut c_void, m: u32, w: usize, l: isize) -> isize;
    pub fn GetMessageW(m: *mut c_void, h: *mut c_void, a: u32, b: u32) -> i32;
    pub fn TranslateMessage(m: *const c_void) -> i32;
    pub fn DispatchMessageW(m: *const c_void) -> isize;
    pub fn LoadCursorW(i: *mut c_void, n: *const u16) -> *mut c_void;
    pub fn LoadIconW(i: *mut c_void, n: *const u16) -> *mut c_void;
    pub fn RegisterRawInputDevices(d: *const c_void, n: u32, size: u32) -> i32;
    pub fn GetRawInputData(h: *mut c_void, what: u32, data: *mut c_void, size: *mut u32, header: u32) -> u32;
    pub fn GetRawInputDeviceInfoW(h: *mut c_void, what: u32, data: *mut c_void, size: *mut u32) -> u32;
    pub fn ShowWindow(h: *mut c_void, c: i32) -> i32;
    pub fn SetForegroundWindow(h: *mut c_void) -> i32;
    pub fn SetTimer(h: *mut c_void, id: usize, ms: u32, f: *mut c_void) -> usize;
    pub fn SetWindowTextW(h: *mut c_void, t: *const u16) -> i32;
    pub fn InvalidateRect(h: *mut c_void, r: *mut c_void, erase: i32) -> i32;
    pub fn AdjustWindowRect(r: *mut i32, style: u32, menu: i32) -> i32;
    pub fn GetClientRect(h: *mut c_void, r: *mut i32) -> i32;
    pub fn BeginPaint(h: *mut c_void, p: *mut c_void) -> *mut c_void;
    pub fn EndPaint(h: *mut c_void, p: *const c_void) -> i32;
}
#[link(name = "gdi32")]
extern "system" {
    pub fn SetStretchBltMode(dc: *mut c_void, m: i32) -> i32;
    pub fn StretchDIBits(dc: *mut c_void, x: i32, y: i32, w: i32, h: i32, sx: i32, sy: i32, sw: i32, sh: i32, bits: *const c_void, info: *const c_void, usage: u32, op: u32) -> i32;
}
#[link(name = "kernel32")]
extern "system" { pub fn GetModuleHandleW(n: *const u16) -> *mut c_void; }
#[link(name = "xinput1_4", kind = "raw-dylib")]
extern "system" { #[link_ordinal(100)] pub fn XInputGetStateEx(i: u32, s: *mut u8) -> u32; }
#[link(name = "winmm")]
extern "system" {
    pub fn timeBeginPeriod(ms: u32) -> u32;
    pub fn waveOutOpen(out: *mut *mut c_void, device: u32, format: *const c_void, callback: usize, user: usize, flags: u32) -> u32;
    pub fn waveOutPrepareHeader(out: *mut c_void, head: *mut c_void, size: u32) -> u32;
    pub fn waveOutWrite(out: *mut c_void, head: *mut c_void, size: u32) -> u32;
}
