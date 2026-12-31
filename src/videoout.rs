use crate::cpu::Frame;
use crate::{entry, gpu, kernel, log, mem, savedata};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

pub const HOOK: u32 = 0x2000_0000;
type Fun = unsafe fn(&Frame) -> u64;

pub static FUNCS: &[(&str, &str, Fun)] = &[
    ("libSceVideoOut", "sceVideoOutOpen", open),
    ("libSceVideoOut", "sceVideoOutClose", zero),
    ("libSceVideoOut", "sceVideoOutRegisterBuffers", register_buffers),
    ("libSceVideoOut", "sceVideoOutUnregisterBuffers", zero),
    ("libSceVideoOut", "sceVideoOutSetBufferAttribute", set_buffer_attribute),
    ("libSceVideoOut", "sceVideoOutSetFlipRate", set_flip_rate),
    ("libSceVideoOut", "sceVideoOutGetFlipStatus", flip_status),
    ("libSceVideoOut", "sceVideoOutGetResolutionStatus", resolution_status),
    ("libSceVideoOut", "sceVideoOutIsFlipPending", is_flip_pending),
    ("libSceVideoOut", "sceVideoOutSubmitFlip", submit_flip),
    ("libSceVideoOut", "sceVideoOutSubmitEopFlip", submit_flip),
    ("libSceVideoOut", "sceVideoOutGetBufferLabelAddress", label_address),
    ("libSceVideoOut", "sceVideoOutAddFlipEvent", add_flip_event),
    ("libSceVideoOut", "sceVideoOutDeleteFlipEvent", delete_flip_event),
    ("libSceVideoOut", "sceVideoOutAddVblankEvent", add_vblank_event),
    ("libSceVideoOut", "sceVideoOutWaitVblank", wait_vblank),
    ("libSceVideoOut", "sceVideoOutCursorEnable", zero),
    ("libSceVideoOut", "sceVideoOutCursorDisable", zero),
    ("libSceVideoOut", "sceVideoOutCursorSetPosition", zero),
    ("libSceVideoOut", "sceVideoOutSetWindowModeMargins", zero),
    ("libSceVideoOut", "sceVideoOutAdjustColor_", zero),
    ("libSceVideoOut", "sceVideoOutConfigureOutputMode_", zero),
    ("libSceVideoOut", "sceVideoOutGetDeviceCapabilityInfo_", device_capability),
    ("libSceVideoOut", "sceVideoOutConfigureOutputMode", zero),
    ("libSceVideoOut", "sceVideoOutGetVblankStatus", vblank_status),
    ("libSceVideoOut", "sceVideoOutGetDeviceCapabilityInfo", device_capability),
    ("libSceVideoOut", "sceVideoOutColorSettingsSetGamma_", zero),
    ("libSceGnmDriver", "sceGnmSubmitCommandBuffers", submit),
    ("libSceGnmDriver", "sceGnmSubmitCommandBuffersForWorkload", submit_workload),
    ("libSceGnmDriver", "sceGnmSubmitAndFlipCommandBuffers", submit_and_flip),
    ("libSceGnmDriver", "sceGnmSubmitAndFlipCommandBuffersForWorkload", submit_and_flip_workload),
    ("libSceGnmDriver", "sceGnmSubmitDone", zero),
    ("libSceGnmDriver", "sceGnmRequestFlipAndSubmitDone", zero),
    ("libSceGnmDriver", "sceGnmRequestFlipAndSubmitDoneForWorkload", zero),
    ("libSceGnmDriver", "sceGnmAreSubmitsAllowed", one),
    ("libSceGnmDriver", "sceGnmFlushGarlic", zero),
    ("libSceGnmDriver", "sceGnmAddEqEvent", add_eq_event),
    ("libSceGnmDriver", "sceGnmDeleteEqEvent", delete_eq_event),
    ("libSceGnmDriver", "sceGnmGetEqEventType", event_data),
    ("libSceGnmDriver", "sceGnmMapComputeQueue", map_compute_queue),
    ("libSceGnmDriver", "sceGnmMapComputeQueueWithPriority", map_compute_queue),
    ("libSceGnmDriver", "sceGnmUnmapComputeQueue", zero),
    ("libSceGnmDriver", "sceGnmDingDong", ding_dong),
    ("libSceGnmDriver", "sceGnmDingDongForWorkload", ding_dong_workload),
    ("libSceGnmDriver", "sceGnmGetGpuCoreClockFrequency", clock_frequency),
    ("libSceGnmDriver", "sceGnmDriverCaptureInProgress", zero),
    ("libSceGnmDriver", "sceGnmDriverTraceInProgress", zero),
    ("libSceGnmDriver", "sceGnmIsUserPaEnabled", zero),
    ("libSceSaveData", "sceSaveDataInitialize", savedata::initialize),
    ("libSceSaveData", "sceSaveDataInitialize2", savedata::initialize),
    ("libSceSaveData", "sceSaveDataInitialize3", savedata::initialize),
    ("libSceSaveData", "sceSaveDataTerminate", zero),
    ("libSceSaveData", "sceSaveDataMount", savedata::mount1),
    ("libSceSaveData", "sceSaveDataMount2", savedata::mount2),
    ("libSceSaveData", "sceSaveDataUmount", savedata::umount),
    ("libSceSaveData", "sceSaveDataUmountWithBackup", savedata::umount),
    ("libSceSaveData", "sceSaveDataGetMountInfo", savedata::mount_info),
    ("libSceSaveData", "sceSaveDataSetParam", savedata::set_param),
    ("libSceSaveData", "sceSaveDataGetParam", savedata::get_param),
    ("libSceSaveData", "sceSaveDataSaveIcon", savedata::save_icon),
    ("libSceSaveData", "sceSaveDataLoadIcon", savedata::load_icon),
    ("libSceSaveData", "sceSaveDataDirNameSearch", savedata::dir_name_search),
    ("libSceSaveData", "sceSaveDataDelete", savedata::delete),
    ("libSceSaveData", "sceSaveDataCheckBackupData", savedata::not_found),
    ("libSceSaveData", "sceSaveDataRestoreBackupData", savedata::not_found),
    ("libSceSaveData", "sceSaveDataTransferringMount", savedata::not_found),
    ("libSceSaveData", "sceSaveDataGetEventResult", savedata::not_found),
    ("libSceAppContent", "sceAppContentDownloadDataGetAvailableSpaceKb", savedata::download_space),
    ("libSceAppContent", "sceAppContentTemporaryDataGetAvailableSpaceKb", savedata::temporary_space),
    ("libSceAppContent", "sceAppContentTemporaryDataMount2", savedata::temporary_mount),
    ("libSceAppContent", "sceAppContentTemporaryDataUnmount", zero),
    ("libSceSystemService", "sceSystemServiceParamGetInt", system_param),
    ("libSceImeDialog", "sceImeDialogInit", entry::dialog_init),
    ("libSceImeDialog", "sceImeDialogGetStatus", entry::dialog_status),
    ("libSceImeDialog", "sceImeDialogGetResult", entry::dialog_result),
    ("libSceImeDialog", "sceImeDialogAbort", entry::dialog_abort),
    ("libSceImeDialog", "sceImeDialogTerm", entry::dialog_term),
    ("libSceIme", "sceImeOpen", entry::ime_open),
    ("libSceIme", "sceImeClose", entry::ime_close),
    ("libSceIme", "sceImeUpdate", entry::ime_update),
    ("libSceIme", "sceImeSetText", entry::ime_set_text),
    ("libSceIme", "sceImeSetCaret", entry::ime_set_caret),
];

pub unsafe fn call(i: u32, f: &Frame) -> u64 {
    let Some((_, name, fun)) = FUNCS.get(i as usize) else { return 0 };
    static SEEN: Mutex<Vec<u32>> = Mutex::new(vec![]);
    if { let mut s = SEEN.lock().unwrap(); let new = !s.contains(&i); if new { s.push(i); } new } {
        log!("video: first call to {name} ({:x}, {:x}, {:x}, {:x}, {:x}, {:x})", f.arg(0), f.arg(1), f.arg(2), f.arg(3), f.arg(4), f.arg(5));
    }
    fun(f)
}

unsafe fn zero(_: &Frame) -> u64 { 0 }
unsafe fn device_capability(f: &Frame) -> u64 { if crate::mem::writable_bytes(f.arg(1), 8) { (f.arg(1) as *mut u64).write_unaligned(0); } 0 }
unsafe fn system_param(f: &Frame) -> u64 {
    let mut lang = [0u8; 4];
    crate::registry::get(0x0202_0000, &mut lang);
    let v: i32 = match f.arg(0) {
        1 => i32::from_le_bytes(lang),
        2 => 2,
        3 => 0,
        4 | 5 | 7 => 0,
        1000 => 1,
        _ => return 0x80a1_0003,
    };
    w32(f.arg(1), v as u32);
    0
}
unsafe fn one(_: &Frame) -> u64 { 1 }
unsafe fn w32(at: u64, v: u32) { if mem::writable(at, 4) { (at as *mut u32).write_unaligned(v); } }
unsafe fn w64(at: u64, v: u64) { if mem::writable(at, 8) { (at as *mut u64).write_unaligned(v); } }
unsafe fn r32(at: u64) -> u32 { if mem::readable(at, 4) { (at as *const u32).read_unaligned() } else { 0 } }
unsafe fn r64(at: u64) -> u64 { if mem::readable(at, 8) { (at as *const u64).read_unaligned() } else { 0 } }

#[derive(Clone, Copy, Default, Debug)]
struct Attr { format: u32, tiling: u32, w: u32, h: u32, pitch: u32 }
#[derive(Default)]
struct Port { buffers: [Option<(u64, Attr)>; 16], labels: u64, count: u64, flip_arg: i64, current: i32, submitted: u64, rate: u32, pending: std::collections::VecDeque<(i32, i64)> }
static PORT: Mutex<Option<Port>> = Mutex::new(None);
const HANDLE: u64 = 1;
const FRAME: Duration = Duration::from_nanos(16_683_333);

unsafe fn open(f: &Frame) -> u64 {
    let mut p = PORT.lock().unwrap();
    if p.is_none() {
        let labels = mem::map(0, 0x1000, 3, 0, false, "video out labels").unwrap_or(0);
        *p = Some(Port { labels, current: -1, ..Default::default() });
    }
    log!("video: output opened for user {:#x}, bus {}", f.arg(0), f.arg(1));
    HANDLE
}
fn attr(at: u64) -> Attr {
    unsafe { Attr { format: r32(at), tiling: r32(at + 4), w: r32(at + 12), h: r32(at + 16), pitch: r32(at + 20) } }
}
unsafe fn register_buffers(f: &Frame) -> u64 {
    let (start, list, n, a) = (f.arg(1) as usize, f.arg(2), f.arg(3) as usize, attr(f.arg(4)));
    let mut g = PORT.lock().unwrap();
    let Some(p) = g.as_mut() else { return 0x8029_0001 };
    for i in 0..n.min(16) {
        let at = r64(list + i as u64 * 8);
        if start + i < 16 { p.buffers[start + i] = Some((at, a)); }
        log!("video: display buffer {} at {at:#x}: {}x{} pitch {} format {:#x} tiling {}", start + i, a.w, a.h, a.pitch, a.format, a.tiling);
    }
    0
}
unsafe fn set_buffer_attribute(f: &Frame) -> u64 {
    let at = f.arg(0);
    for (i, v) in [f.arg(1), f.arg(2), f.arg(3), f.arg(4), f.arg(5), f.arg(6), 0, 0, 0, 0].iter().enumerate() { w32(at + i as u64 * 4, *v as u32); }
    0
}
pub fn is_open() -> bool { PORT.lock().unwrap().is_some() }
unsafe fn vblank_status(f: &Frame) -> u64 {
    let at = f.arg(1);
    if !mem::writable_bytes(at, 0x28) { return 0x8029_0002; }
    let now = gpu::clock();
    w64(at, kernel::VBLANKS.load(std::sync::atomic::Ordering::Relaxed));
    w64(at + 8, now / 100);
    w64(at + 16, std::arch::x86_64::_rdtsc());
    w64(at + 24, 0);
    *((at + 32) as *mut u8) = 0;
    0
}
unsafe fn set_flip_rate(f: &Frame) -> u64 {
    if let Some(p) = PORT.lock().unwrap().as_mut() { p.rate = f.arg(1) as u32; }
    0
}
unsafe fn flip_status(f: &Frame) -> u64 {
    let g = PORT.lock().unwrap();
    let Some(p) = g.as_ref() else { return 0x8029_000b };
    let at = f.arg(1);
    let now = gpu::clock();
    w64(at, p.count);
    w64(at + 8, now / 100);
    w64(at + 16, now);
    w64(at + 24, p.flip_arg as u64);
    w64(at + 32, p.submitted);
    w64(at + 40, 0);
    w32(at + 48, 0);
    w32(at + 52, p.pending.len() as u32);
    w32(at + 56, p.current as u32);
    w32(at + 60, 0);
    0
}
unsafe fn resolution_status(f: &Frame) -> u64 {
    let at = f.arg(1);
    for (i, v) in [1920u32, 1080, 1920, 1080].iter().enumerate() { w32(at + i as u64 * 4, *v); }
    w64(at + 16, 3);
    w32(at + 24, 50f32.to_bits());
    w32(at + 28, 0);
    for o in [32, 36, 40] { w32(at + o, 0); }
    0
}
unsafe fn label_address(f: &Frame) -> u64 {
    let l = PORT.lock().unwrap().as_ref().map_or(0, |p| p.labels);
    w64(f.arg(1), l);
    16
}
pub const FLIP_EVENT: u64 = 6 << 48;
pub const VBLANK_EVENT: u64 = 7 << 48;
unsafe fn add_flip_event(f: &Frame) -> u64 { kernel::add_event(f.arg(0) as i32, FLIP_EVENT, -13, f.arg(2)); 0 }
unsafe fn delete_flip_event(f: &Frame) -> u64 { kernel::remove_event(f.arg(0) as i32, FLIP_EVENT, -13); 0 }
unsafe fn add_vblank_event(f: &Frame) -> u64 { kernel::add_event(f.arg(0) as i32, VBLANK_EVENT, -13, f.arg(2)); 0 }
unsafe fn is_flip_pending(_: &Frame) -> u64 { PORT.lock().unwrap().as_ref().map_or(0, |p| p.pending.len() as u64) }
unsafe fn wait_vblank(_: &Frame) -> u64 { std::thread::sleep(FRAME); 0 }
unsafe fn submit_flip(f: &Frame) -> u64 { request_flip(f.arg(1) as i32); queue(Job::Draw(vec![], Some((f.arg(1) as i32, f.arg(2) as u32, f.arg(3) as i64)))); 0 }

pub static FLIPS: AtomicU64 = AtomicU64::new(0);
static FLIPPED: std::sync::Condvar = std::sync::Condvar::new();
unsafe fn request_flip(index: i32) {
    if let Some(p) = PORT.lock().unwrap().as_mut() {
        p.submitted = gpu::clock();
        let _ = index;
    }
}
unsafe fn flip(index: i32, _mode: u32, arg: i64) {
    let mut g = PORT.lock().unwrap();
    if g.is_none() { return; }
    while g.as_ref().unwrap().pending.len() >= 2 { g = FLIPPED.wait(g).unwrap(); }
    let p = g.as_mut().unwrap();
    p.pending.push_back((index, arg));
    if (0..16).contains(&index) { w64(p.labels + index as u64 * 8, 1); }
    drop(g);
    static DISPLAY: std::sync::Once = std::sync::Once::new();
    DISPLAY.call_once(|| { std::thread::spawn(display); });
}
fn display() {
    let start = Instant::now();
    let mut tick = 0u64;
    loop {
        tick += 1;
        if let Some(d) = (FRAME * tick as u32).checked_sub(start.elapsed()) { std::thread::sleep(d); }
        let mut g = PORT.lock().unwrap();
        let Some(p) = g.as_mut() else { continue };
        if tick % (p.rate as u64 + 1) != 0 { continue; }
        let Some((index, arg)) = p.pending.pop_front() else { continue };
        let buffer = if index >= 0 { p.buffers.get(index as usize).copied().flatten() } else { None };
        drop(g);
        let n = FLIPS.fetch_add(1, Relaxed) + 1;
        if let Some((at, a)) = buffer { unsafe { present(at, a, n); } }
        crate::window::FRAMES.store(n, Relaxed);
        if n % 60 == 0 { static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None); let mut l = LAST.lock().unwrap(); let now = std::time::Instant::now(); crate::raster::report(60, l.map_or(Duration::from_secs(1), |t| now - t)); *l = Some(now); }
        if n % 600 == 0 && gpu::tallying() { gpu::summary(600); }
        let mut g = PORT.lock().unwrap();
        let p = g.as_mut().unwrap();
        p.count += 1;
        let count = p.count;
        p.flip_arg = arg;
        p.current = index;
        if (0..16).contains(&index) { unsafe { w64(p.labels + index as u64 * 8, 0); } }
        drop(g);
        FLIPPED.notify_all();
        kernel::fire_events(-13, FLIP_EVENT, (arg as u64) << 16 | (count & 0xf) << 12);
    }
}

pub static ROLL: AtomicU64 = AtomicU64::new(0);
unsafe fn roll(at: u64, n: u64, ten: bool) {
    static KEPT: Mutex<Vec<u8>> = Mutex::new(Vec::new());
    if ROLL.load(Relaxed) == 0 { return; }
    let mut k = KEPT.lock().unwrap();
    if let Some((w, v)) = crate::raster::card::glance(at) {
        for x in [n as u32, gpu::clock() as u32 / 100_000, w as u32, v.len() as u32, ten as u32] { k.extend(x.to_le_bytes()); }
        for p in v { k.extend(p.to_le_bytes()); }
    }
    if ROLL.fetch_sub(1, Relaxed) == 1 { let _ = std::fs::write(crate::shell::file("roll.bin"), &*k); k.clear(); }
}
unsafe fn present(at: u64, a: Attr, n: u64) {
    if n % 300 == 0 { if let Some(peek) = std::env::var("ORBIT4_PEEK").ok().and_then(|v| u64::from_str_radix(v.trim_start_matches("0x"), 16).ok()) {
        let t = crate::raster::card::tiling_of(peek).unwrap_or(10);
        crate::raster::card::settle(peek, 1920 * 1088 * 4);
        if mem::readable(peek, 1920 * 1088 * 4) {
            let mut rows = vec![0u32; 1920 * 1080];
            crate::texture::copy(t, peek, 1920, 4, 1920, 1080, rows.as_mut_ptr() as *mut u8, 1920 * 4, false);
            let lit = rows.iter().filter(|p| **p & 0xff_ffff != 0).count();
            let mut f = format!("P6 1920 1080 255\n").into_bytes();
            for p in &rows { f.extend_from_slice(&[*p as u8, (*p >> 8) as u8, (*p >> 16) as u8]); }
            let _ = std::fs::write("runtime/peek.ppm", f);
            log!("video: peek {peek:#x} tiling {t}: {lit} of {} pixels not black", rows.len());
        }
    } }
    if n <= 3 || n % 300 == 0 { log!("video: flip {n} shows {at:#x} ({}x{}, format {:#x})", a.w, a.h, a.format); }
    let red_low = a.format == 0x8000_2200 || a.format & 0xffff == 0x2200;
    let ten = a.format >> 24 == 0x88;
    let sel = if red_low { 0xfac } else { 0xf2e };
    let tiling = crate::raster::card::tiling_of(at).unwrap_or(if a.tiling == 0 { 10 } else { 8 });
    let pitch = a.pitch.max(a.w);
    let on_card = std::env::var_os("ORBIT4_TEN_CPU").map_or(true, |_| !ten) && crate::raster::card::present_image(at, a.w, a.h, pitch, tiling, sel, if ten { 9 } else { 10 });
    if on_card { roll(at, n, ten); }
    if crate::shaders::curious() {
        let bright = |p: &u32| if ten { [p >> 20 & 0x3ff, p >> 10 & 0x3ff, p & 0x3ff].iter().any(|c| *c > 64) } else { [p >> 16 & 0xff, p >> 8 & 0xff, p & 0xff].iter().any(|c| *c > 16) };
        crate::shaders::lit(crate::raster::card::glance(at).is_none_or(|(_, v)| v.iter().filter(|p| bright(p)).count() * 200 > v.len()));
    }
    if !on_card || crate::window::wanted() {
        crate::raster::card::settle(at, pitch as u64 * a.h as u64 * 4);
        if !mem::readable(at, pitch as u64 * a.h as u64 * 4) { return; }
        let mut rows = vec![0u32; (pitch * a.h) as usize];
        crate::texture::copy(tiling, at, pitch as u64, 4, a.w as u64, a.h as u64, rows.as_mut_ptr() as *mut u8, pitch as usize * 4, false);
        if n <= 3 || n % 300 == 0 {
            let (mut sum, mut lit) = ([0u64; 4], 0);
            for &p in rows.iter().step_by(97) { for c in 0..4 { sum[c] += (p >> (c * 8) & 0xff) as u64; } if p & 0xff_ffff != 0 { lit += 1; } }
            let k = (rows.len() / 97).max(1) as u64;
            log!("video: flip {n} picture: mean bytes {:?}, {lit} of {k} samples not black", sum.map(|v| v / k));
        }
        let px: Vec<u32> = rows.chunks(pitch as usize).flat_map(|r| r[..a.w as usize].iter())
            .map(|&p| if ten { (p >> 22 & 0xff) << 16 | (p >> 12 & 0xff) << 8 | (p >> 2 & 0xff) } else if red_low { p >> 16 & 0xff | p & 0xff00 | (p & 0xff) << 16 } else { p & 0xff_ffff }).collect();
        crate::window::show_pixels(&px, a.w as usize, a.h as usize, !on_card);
    }
}

#[allow(clippy::type_complexity)]
enum Job { Draw(Vec<((u64, u64), Option<(u64, u64)>)>, Option<(i32, u32, i64)>), Ring(u64, u64) }
#[derive(Default)]
struct Lane { jobs: std::collections::VecDeque<(u64, (u64, Vec<(u64, u32)>), Job)>, pushed: u64, done: u64, stalled: bool }
static JOBS: Mutex<std::collections::BTreeMap<u64, Lane>> = Mutex::new(std::collections::BTreeMap::new());
thread_local! { static LANE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) }; }
pub fn stalled(on: bool) {
    if QUEUES.lock().unwrap().is_empty() { return; }
    if let Some(l) = JOBS.lock().unwrap().get_mut(&LANE.with(|l| l.get())) { l.stalled = on; }
    JOB_ROOM.notify_all();
}
static JOB_READY: std::sync::Condvar = std::sync::Condvar::new();
static JOB_ROOM: std::sync::Condvar = std::sync::Condvar::new();
thread_local! { pub static TURN: std::cell::Cell<u64> = const { std::cell::Cell::new(u64::MAX) }; }
pub static HANDED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
const RUN_AHEAD: [&str; 1] = ["CUSA11518"];
pub fn ahead() -> bool {
    static AHEAD: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AHEAD.get_or_init(|| std::env::var_os("ORBIT4_ASYNC").is_some() || crate::fs::title().is_some_and(|t| RUN_AHEAD.contains(&t.as_str())))
}
unsafe fn handed_with(j: &Job) -> (u64, Vec<(u64, u32)>) {
    let (now, mut out) = (gpu::clock(), vec![]);
    let mut q = QUEUES.lock().unwrap();
    if q.is_empty() { return (now, out); }
    match j {
        Job::Draw(l, _) => { drop(q); for (d, _) in l { gpu::waited_for(d.0, d.1, 0, &mut out); } }
        Job::Ring(id, end) => if let Some(x) = q.get_mut(id.wrapping_sub(1) as usize).filter(|x| x.dwords > 0) {
            let (ring, dwords, from, end) = (x.ring, x.dwords, x.told, end % x.dwords);
            x.told = end;
            drop(q);
            if end >= from { gpu::waited_for(ring + from * 4, end - from, 0, &mut out); }
            else { gpu::waited_for(ring + from * 4, dwords - from, 0, &mut out); gpu::waited_for(ring, end, 0, &mut out); }
        }
    }
    (now, out)
}
fn queue(j: Job) {
    let turn = HANDED.fetch_add(1, std::sync::atomic::Ordering::Release) + 1;
    static WATCH: std::sync::Once = std::sync::Once::new();
    WATCH.call_once(|| { std::thread::spawn(watch); });
    let id = match &j { Job::Ring(id, _) => *id, _ => 0 };
    let handed = unsafe { handed_with(&j) };
    let mut q = JOBS.lock().unwrap();
    q.entry(id).or_insert_with(|| { std::thread::spawn(move || gpu_thread(id)); Lane::default() });
    while q[&id].jobs.len() >= 16 { q = JOB_ROOM.wait(q).unwrap(); }
    let lane = q.get_mut(&id).unwrap();
    lane.jobs.push_back((turn, handed, j));
    lane.pushed += 1;
    let mine = lane.pushed;
    if mine <= 12 && std::env::var_os("ORBIT4_FRAME").is_some() {
        match q[&id].jobs.back() { Some((_, _, Job::Draw(l, f))) => {
            crate::log!("gpu job {mine}: {} buffers {:x?}, flip {f:?}", l.len(), l);
            for &((at, n), _) in l.iter().filter(|x| x.0 .1 <= 0x60) { crate::log!("   {:x?}", (0..n).map(|i| unsafe { r32(at + i * 4) }).collect::<Vec<_>>()); }
        } Some((_, _, Job::Ring(id, end))) => crate::log!("gpu job {mine}: ring {id} to {end:#x}"), None => {} }
    }
    JOB_READY.notify_all();
    if !ahead() { while q[&id].done < mine && !q[&id].stalled { q = JOB_ROOM.wait(q).unwrap(); } }
}
fn watch() {
    use std::sync::atomic::Ordering::SeqCst;
    let (mut last, mut still) = (0, 0);
    loop {
        std::thread::sleep(std::time::Duration::from_secs(1));
        let n = FLIPS.load(SeqCst);
        still = if n == last { still + 1 } else { 0 };
        last = n;
        if n < 300 || still != 10 { continue; }
        log!("video: no new picture for ten seconds after flip {n}: jobs done, handed over and stalled by queue {:?}, at packet {:#x}", JOBS.lock().unwrap().iter().map(|(i, l)| (*i, l.done, l.pushed, l.stalled)).collect::<Vec<_>>(), gpu::PACKET.load(SeqCst));
        crate::threads::report();
        crate::threads::report_running();
    }
}
thread_local! { static AFTER: std::cell::RefCell<Vec<(u64, u64)>> = const { std::cell::RefCell::new(vec![]) }; }
pub fn coming() -> Vec<(u64, u64)> {
    let mut v = AFTER.with(|a| a.borrow().clone());
    if let Some(l) = JOBS.lock().unwrap().get(&LANE.with(|l| l.get())) { for (_, _, j) in &l.jobs { if let Job::Draw(list, _) = j { v.extend(list.iter().map(|l| l.0)); } } }
    v
}
fn gpu_thread(id: u64) {
    LANE.with(|l| l.set(id));
    crate::heap::keep();
    gpu::MAY_WAIT.with(|w| w.set(true));
    loop {
        let (turn, handed, j) = { let mut q = JOBS.lock().unwrap(); loop { if let Some(j) = q.get_mut(&id).unwrap().jobs.pop_front() { break j; } q = JOB_READY.wait(q).unwrap(); } };
        JOB_ROOM.notify_all();
        TURN.with(|t| t.set(turn));
        gpu::DUE.with(|d| d.set(d.get().max(handed.0)));
        gpu::HANDED_WITH.with(|h| *h.borrow_mut() = handed);
        unsafe {
            match j {
                Job::Draw(list, flip_to) => {
                    for (i, (dcb, ccb)) in list.iter().enumerate() {
                        AFTER.with(|a| { let mut a = a.borrow_mut(); a.clear(); a.extend(list[i + 1..].iter().map(|l| l.0)); });
                        gpu::run_pair(*dcb, *ccb);
                    }
                    if let Some((i, m, a)) = flip_to { flip(i, m, a); }
                }
                Job::Ring(id, end) => ring(id, end),
            }
        }
        JOBS.lock().unwrap().get_mut(&id).unwrap().done += 1;
        JOB_ROOM.notify_all();
    }
}
unsafe fn buffers(count: u64, dcb: u64, sizes: u64, ccb: u64, csizes: u64) -> Vec<((u64, u64), Option<(u64, u64)>)> {
    (0..count.min(64)).map(|i| {
        let c = if ccb != 0 && csizes != 0 { (r64(ccb + i * 8), r32(csizes + i * 4) as u64 / 4) } else { (0, 0) };
        ((r64(dcb + i * 8), r32(sizes + i * 4) as u64 / 4), (c.0 != 0 && c.1 != 0).then_some(c))
    }).filter(|x| x.0 .0 != 0 && x.0 .1 != 0).collect()
}
unsafe fn trace_submit(what: &str, f: &Frame) {
    if std::env::var_os("ORBIT4_FRAME").is_none() { return; }
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    if N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 12 { log!("gnm {what} ({:x}, {:x}, {:x}, {:x}, {:x}, {:x})", f.arg(0), f.arg(1), f.arg(2), f.arg(3), f.arg(4), f.arg(5)); }
}
unsafe fn submit(f: &Frame) -> u64 { trace_submit("submit", f); queue(Job::Draw(buffers(f.arg(0), f.arg(1), f.arg(2), f.arg(3), f.arg(4)), None)); 0 }
unsafe fn submit_workload(f: &Frame) -> u64 { trace_submit("submit_workload", f); queue(Job::Draw(buffers(f.arg(1), f.arg(2), f.arg(3), f.arg(4), f.arg(5)), None)); 0 }
unsafe fn submit_and_flip(f: &Frame) -> u64 { trace_submit("submit_and_flip", f);
    request_flip(f.arg(6) as i32);
    queue(Job::Draw(buffers(f.arg(0), f.arg(1), f.arg(2), f.arg(3), f.arg(4)), Some((f.arg(6) as i32, f.arg(7) as u32, f.arg(8) as i64))));
    0
}
unsafe fn submit_and_flip_workload(f: &Frame) -> u64 { trace_submit("submit_and_flip_workload", f);
    request_flip(f.arg(7) as i32);
    queue(Job::Draw(buffers(f.arg(1), f.arg(2), f.arg(3), f.arg(4), f.arg(5)), Some((f.arg(7) as i32, f.arg(8) as u32, f.arg(9) as i64))));
    0
}
pub const EOP: u64 = 0x40;
unsafe fn add_eq_event(f: &Frame) -> u64 { kernel::add_event(f.arg(0) as i32, f.arg(1), -14, f.arg(2)); 0 }
unsafe fn delete_eq_event(f: &Frame) -> u64 { kernel::remove_event(f.arg(0) as i32, f.arg(1), -14); 0 }
unsafe fn event_data(f: &Frame) -> u64 { r64(f.arg(0) + 16) }
pub fn end_of_pipe() { kernel::fire_events(-14, EOP, EOP); }
unsafe fn clock_frequency(_: &Frame) -> u64 { 800_000_000 }

struct Queue { ring: u64, dwords: u64, read_ptr: u64, done: u64, told: u64 }
static QUEUES: Mutex<Vec<Queue>> = Mutex::new(vec![]);
unsafe fn map_compute_queue(f: &Frame) -> u64 {
    let mut q = QUEUES.lock().unwrap();
    q.push(Queue { ring: f.arg(2), dwords: f.arg(3), read_ptr: f.arg(4), done: 0, told: 0 });
    log!("video: compute queue {} (pipe {}, queue {}) ring {:#x}, {} dwords", q.len(), f.arg(0), f.arg(1), f.arg(2), f.arg(3));
    q.len() as u64
}
unsafe fn ding_dong(f: &Frame) -> u64 { queue(Job::Ring(f.arg(0), f.arg(1))); 0 }
unsafe fn ding_dong_workload(f: &Frame) -> u64 { queue(Job::Ring(f.arg(1), f.arg(2))); 0 }
unsafe fn ring(id: u64, end: u64) {
    let (ring, dwords, rp, from) = {
        let q = QUEUES.lock().unwrap();
        let Some(x) = q.get(id.wrapping_sub(1) as usize) else { return };
        (x.ring, x.dwords, x.read_ptr, x.done)
    };
    if dwords == 0 { return; }
    let end = end % dwords;
    if end >= from { gpu::run_on(id, ring + from * 4, end - from); } else { gpu::run_on(id, ring + from * 4, dwords - from); gpu::run_on(id, ring, end); }
    if let Some(x) = QUEUES.lock().unwrap().get_mut(id as usize - 1) { x.done = end; }
    w32(rp, end as u32);
}
