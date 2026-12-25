use crate::{kernel, log, mem, sync};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::*};
use std::thread;
use std::time::{Duration, Instant};

const CONTROL: &str = "/OrbitCompositor";
const BLOCK: u64 = 0x20_0000;
const SHARED: u64 = 0x400_0000;
const FRAME: Duration = Duration::from_nanos(16_683_333);
static STARTED: AtomicU32 = AtomicU32::new(0);

pub fn request(b: &[u8]) -> Option<Vec<u8>> {
    let g = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    if b.len() < 16 || b.len() < 16 + g(8) as usize { return None; }
    if g(4) == 0x4000 { return Some(memory_reply(b, mem::arena() + 0x8_4000_0000, 0, SHARED)?); }
    if g(4) != 0 {
        log!("compositor: request {:#x} {}", g(4), crate::ipmi::hex(&b[16..]));
        let n = if g(4) == 0x2000 { 0x40 } else { 0 };
        let mut r = vec![0u8; 16 + n];
        r[0..8].copy_from_slice(&b[0..8]);
        r[8..12].copy_from_slice(&(n as u32).to_le_bytes());
        return Some(r);
    }
    if g(8) < 12 { return None; }
    let (order, system, video) = (g(16), g(20) as u64, g(24) as u64);
    log!("compositor: client connects (order {order}, system memory {system:#x}, video memory {video:#x})");
    if STARTED.swap(1, SeqCst) == 0 { let _ = thread::Builder::new().stack_size(0x100_0000).spawn(|| unsafe { serve() }); }
    memory_reply(b, mem::arena() + 0x8_0000_0000, system, video)
}
fn memory_reply(b: &[u8], sys_at: u64, system: u64, video: u64) -> Option<Vec<u8>> {
    let mut r = vec![0u8; 16 + 0x10b8];
    r[0..8].copy_from_slice(&b[0..8]);
    r[8..12].copy_from_slice(&0x10b8u32.to_le_bytes());
    let vid_at = sys_at + 0x2000_0000;
    let mut put = |o: usize, v: &[u8]| r[16 + o..16 + o + v.len()].copy_from_slice(v);
    put(0, &sys_at.to_le_bytes());
    put(8, &vid_at.to_le_bytes());
    for (size, count_at, list_at) in [(system, 0x10, 0xb8), (video, 0x14, 0x8b8)] {
        let n = size.div_ceil(BLOCK).min(256);
        put(count_at, &(n as u32).to_le_bytes());
        for i in 0..n { put(list_at + i as usize * 8, &kernel::alloc_dmem(BLOCK)?.to_le_bytes()); }
    }
    put(0x1c, &0u16.to_le_bytes());
    put(0x34, format!("{CONTROL}\0").as_bytes());
    put(0x30, &0x33u32.to_le_bytes());
    Some(r)
}

static LAST_SHOWN: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
static STALLS: std::sync::Mutex<std::collections::BTreeMap<String, u32>> = std::sync::Mutex::new(std::collections::BTreeMap::new());
unsafe fn serve() {
    let at = loop {
        if let Some((a, _)) = kernel::shared(CONTROL) { break a; }
        thread::sleep(Duration::from_millis(1));
    };
    *((at + 0x28) as *mut u16) = 1920;
    *((at + 0x2a) as *mut u16) = 1080;
    let Some(screens) = mem::map(0, 2 * 0x80_0000, 3, 0x1_0000, false, "display buffers") else { return };
    let (system, video) = (mem::arena() + 0x8_0000_0000, mem::arena() + 0x8_2000_0000);
    let mut next = Instant::now() + FRAME;
    let mut seen = BTreeSet::new();
    let mut frames = 0u64;
    let mut since = Instant::now();
    thread::spawn(|| loop {
        thread::sleep(Duration::from_millis(10));
        let gap = LAST_SHOWN.lock().unwrap().map_or(Duration::ZERO, |t| t.elapsed());
        if gap < Duration::from_millis(40) { continue; }
        if let Some(w) = crate::threads::whereabouts(100001) { *STALLS.lock().unwrap().entry(w).or_insert(0) += 1; }
    });
    let (mut last, mut shown) = (0u64, Instant::now());
    let mut job = (0u64, 0u64);
    loop {
        (*((at + 0x10) as *const AtomicU64)).store(crate::gpu::clock(), Relaxed);
        let read = &*(at as *const AtomicU32);
        let i = read.load(SeqCst) as u64 & 0xff;
        let slot = &*((at + 0x50 + i * 8) as *const AtomicU64);
        let cmd = slot.load(SeqCst);
        if cmd == 0 {
            if last != 0 && crate::shell::game_screen() != 0 && shown.elapsed() >= FRAME {
                shown = Instant::now();
                crate::raster::card::present(last, crate::window::wanted());
                crate::window::FRAMES.fetch_add(1, Relaxed);
            }
            thread::sleep(Duration::from_micros(200));
            continue;
        }
        let (op, arg) = (cmd as u8, cmd >> 8);
        let data = at + 0x850 + arg;
        let mut used = 0;
        match op {
            2 => {
                used = 0x18;
                let (p, n) = (*(data as *const u64), *((data + 16) as *const u32) as u64);
                if frames < 4 && mem::readable(p, n.max(1)) {
                    let _ = std::fs::write(format!("runtime/gpu/frame{frames:05}_{i:03}.bin"), std::slice::from_raw_parts(p as *const u8, n as usize));
                }
                let (ce, cn) = (*((data + 8) as *const u64), *((data + 20) as *const u32));
                if cn > 0 && std::env::var_os("ORBIT4_TRACE_COMP").is_some() { static N: AtomicU32 = AtomicU32::new(0); if N.fetch_add(1, Relaxed) < 20 { log!("compositor: constant commands {ce:#x} {cn:#x}"); } }
                job = (p, n);
                crate::gpu::run(p, n / 4);
            }
            4 => {
                used = 0x24;
                (*((at + 0x2c + (*(data as *const u8) & 7) as u64 * 4) as *const AtomicU32)).store(0, SeqCst);
            }
            0xb => {
                let (list, n) = (system + (arg & 0xff_ffff_ffff), arg >> 40);
                if n > 0 && mem::readable(list, n * 16) { for k in 0..n { patch(list + k * 16, [system, video], screens + (frames & 1) * 0x80_0000, screens + (frames & 1 ^ 1) * 0x80_0000); } }
            }
            0x14 => {
                frames += 1;
                let picture = screens + (frames & 1 ^ 1) * 0x80_0000;
                if crate::splash::ON.load(Relaxed) {
                    if frames % 10 == 0 {
                        crate::raster::card::fetch(picture);
                        if mem::readable(picture, 1920 * 1080 * 4) && (0..1920 * 1080).step_by(997).any(|i| *((picture + i * 4) as *const u32) & 0xf0f0f0 != 0) { crate::splash::READY.store(true, Relaxed); }
                    }
                } else if crate::keyhost::waiting() && frames % 10 == 0 && { crate::raster::card::fetch(picture); mem::readable(picture, 1920 * 1080 * 4) && (0..1920 * 1080).step_by(997).any(|i| *((picture + i * 4) as *const u32) & 0xf0f0f0 != 0) } {
                    crate::keyhost::seen();
                } else if !crate::raster::card::present(picture, crate::window::wanted()) { crate::window::show(picture); }
                crate::raster::WORST.fetch_max(shown.elapsed().as_micros() as u64, Relaxed);
                *LAST_SHOWN.lock().unwrap() = Some(Instant::now());
                (last, shown) = (picture, Instant::now());
                crate::window::FRAMES.fetch_add(1, Relaxed);
                if frames % 300 == 0 && crate::shell::game_screen() != 0 && mem::readable(picture, 1920 * 1080 * 4) {
                    let (mut clear, mut part, mut n) = (0, 0, 0);
                    for i in (0..1920 * 1080).step_by(101) { let a = *((picture + i * 4) as *const u32) >> 24; n += 1; if a == 0 { clear += 1 } else if a < 255 { part += 1 } }
                    log!("compositor: the menu's picture is {}% clear, {}% partly, over the game", clear * 100 / n, part * 100 / n);
                }
                let now = Instant::now();
                if frames % 60 == 0 {
                    crate::raster::report(60, since.elapsed()); since = now;
                    let mut st: Vec<(String, u32)> = std::mem::take(&mut *STALLS.lock().unwrap()).into_iter().collect();
                    st.sort_by_key(|e| std::cmp::Reverse(e.1));
                    for (w, n) in st.iter().take(6) { log!("   stalled {} ms in {w}", n * 10); }
                }
                if next > now { thread::sleep(next - now); } else if now - next > FRAME { next = now; }
                next += FRAME;
            }
            6 => {
                signal("SceCompositorEventflag", 1);
            }
            8 => signal("SceCompositorEventflag", 1 << 32),
            0x15 => {
                if std::env::var_os("ORBIT4_POSTDUMP").is_some() {
                    static N: AtomicU32 = AtomicU32::new(0);
                    let (k, (p, n)) = (N.fetch_add(1, Relaxed), job);
                    if k < 200 { log!("compositor: job {k} at {p:#x}, {n:#x} bytes, signal {arg:#x}"); }
                    if k < 200 && mem::readable(p, n.max(1)) { let _ = std::fs::write(format!("runtime/gpu/job{k:03}.bin"), std::slice::from_raw_parts(p as *const u8, n as usize)); }
                }
                signal("SceCompositorMultiEVF_0", 1 << (arg & 15))
            }
            0xa if std::env::var_os("ORBIT4_TRACE_COMP").is_some() => log!("compositor: 0xa {}", crate::ipmi::hex(std::slice::from_raw_parts(data as *const u8, 0x40))),
            _ => {}
        }
        if seen.insert(op) || (op != 1 && frames < 3) {
            let d = if used > 0 { crate::ipmi::hex(std::slice::from_raw_parts(data as *const u8, used)) } else { String::new() };
            log!("compositor: frame {frames}, command {op:#x} arg {arg:#x} {d}");
        }
        if used > 0 { (*((at + 8) as *const AtomicU64)).store(arg + used as u64, SeqCst); }
        slot.store(0, SeqCst);
        read.store((i as u32 + 1) & 0xff, SeqCst);
    }
}
unsafe fn patch(entry: u64, areas: [u64; 2], now: u64, before: u64) {
    let (kind, value) = (*(entry as *const u8), *((entry + 8) as *const u64));
    let at = areas[(kind >> 7) as usize] + *((entry + 4) as *const u32) as u64;
    let write = |o: u64, v: &[u32]| if mem::writable(at + o, v.len() as u64 * 4) { for (i, v) in v.iter().enumerate() { ((at + o + i as u64 * 4) as *mut u32).write_unaligned(*v); } };
    let picture = |which: u64| -> [u32; 8] {
        let b = if which & 0xffff == 0x82 { before } else { now };
        [(b >> 8) as u32, (b >> 40) as u32 | 10 << 20, 1919 | 1079 << 14, 0xfac | 8 << 20 | 9 << 28, 1919 << 13, 0, 0, 0]
    };
    match kind & 0x7f {
        0 => write(0, &[0xc00b_6900, 0x318 + (value as u32 & 7) * 15, (now >> 8) as u32, 1920 / 8 - 1, 1920 * 1080 / 64 - 1, 0, 10 << 2, 8, 0, 0, 0, 0, 0, 0xc000_1000, 0]),
        1 => write(0, &picture(value >> 32)),
        10 => write(0, &picture(0)[..1]),
        11 => write(0, &picture(0)[..2]),
        8 => write(8, &[((now + (value & 0xffff_ffff)) >> 8) as u32]),
        _ => {}
    }
    static SEEN: AtomicU32 = AtomicU32::new(0);
    if SEEN.fetch_or(1 << (kind & 31), Relaxed) >> (kind & 31) & 1 == 0 { log!("compositor: patch type {kind:#x} at {at:#x} value {value:#x}"); }
}
fn signal(name: &str, bits: u64) {
    if let Ok(id) = sync::open(name, true) { let _ = sync::evf_change(id as u32, |b| b | bits); }
}
