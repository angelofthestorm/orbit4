use crate::win::*;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::time::{Duration, Instant};

const FRAMES: usize = 256;
const PORTS: usize = 26;
const QUEUE: usize = 8;
const RESERVE: usize = 1024;
pub static RECORD: AtomicBool = AtomicBool::new(false);

pub static MUTE: AtomicBool = AtomicBool::new(false);
pub static QUIET: AtomicBool = AtomicBool::new(false);
pub static NO_MUSIC: AtomicBool = AtomicBool::new(false);
const MUSIC: usize = 8;

struct Speaker { out: *mut c_void, event: *mut c_void, data: Vec<[i16; FRAMES * 2]>, heads: Vec<[u64; 6]>, next: usize }
impl Speaker {
    fn open() -> Option<Self> {
        let format: [u16; 9] = [1, 2, 48000, 0, (192000u32 & 0xffff) as u16, 2, 4, 16, 0];
        unsafe {
            let event = CreateEventW(std::ptr::null(), 0, 0, std::ptr::null());
            let mut out = std::ptr::null_mut();
            let e = waveOutOpen(&mut out, u32::MAX, format.as_ptr() as _, event as usize, 0, 0x5_0000);
            if e != 0 { crate::log!("sound: no output device (error {e})"); return None; }
            let mut s = Speaker { out, event, data: vec![[0; FRAMES * 2]; QUEUE], heads: vec![[0; 6]; QUEUE], next: 0 };
            for i in 0..QUEUE {
                s.heads[i][0] = s.data[i].as_ptr() as u64;
                s.heads[i][1] = (FRAMES * 4) as u64;
                waveOutPrepareHeader(out, s.heads[i].as_mut_ptr() as _, 48);
            }
            Some(s)
        }
    }
    fn room(&mut self) -> bool {
        let full = |s: &Self| unsafe { std::ptr::read_volatile((s.heads[s.next].as_ptr() as *const u32).add(6)) & 0x10 != 0 };
        if full(self) { unsafe { WaitForSingleObject(self.event, 1); } }
        !full(self)
    }
    fn play(&mut self, block: &[i16; FRAMES * 2]) -> bool {
        self.data[self.next] = *block;
        let ok = unsafe { waveOutWrite(self.out, self.heads[self.next].as_mut_ptr() as _, 48) == 0 };
        self.next = (self.next + 1) % QUEUE;
        ok
    }
}
#[derive(Clone)]
struct Port { queue: VecDeque<[f32; 2]>, playing: bool, fed: Instant, format: (u32, usize), gaps: u32 }

pub fn serve(played: impl Fn(u64) -> bool) {
    unsafe { timeBeginPeriod(1); }
    let mut speaker = if MUTE.load(SeqCst) { None } else { Speaker::open() };
    let mut ports = vec![Port { queue: VecDeque::new(), playing: false, fed: Instant::now(), format: (u32::MAX, 0), gaps: 0 }; PORTS];
    let mut kept: Vec<u8> = vec![];
    let (mut due, mut last, mut tick, mut heard, mut turn) = (Instant::now(), Instant::now(), 0u64, false, Instant::now());
    loop {
        if turn.elapsed() > Duration::from_millis(500) { last = Instant::now(); }
        turn = Instant::now();
        collect(&mut ports);
        if !played((1 << PORTS) - 1) { return; }
        match &mut speaker {
            Some(s) => {
                if !s.room() {
                    if last.elapsed() < Duration::from_secs(2) { continue; }
                    crate::log!("sound: the output device stopped");
                    speaker = None;
                    due = Instant::now();
                    continue;
                }
                last = Instant::now();
            }
            None => {
                if Instant::now() < due { std::thread::sleep(Duration::from_millis(1)); continue; }
                due += Duration::from_nanos(5_333_333);
            }
        }
        let mut block = [0i16; FRAMES * 2];
        let mut sum = [[0f32; 2]; FRAMES];
        for (n, p) in ports.iter_mut().enumerate() {
            let late = p.fed.elapsed() > Duration::from_millis(60);
            if p.queue.len() >= RESERVE || late { p.playing = true; }
            if !p.playing { continue; }
            let level = if n == MUSIC && NO_MUSIC.load(SeqCst) { 0.0 } else { 1.0 };
            for s in &mut sum { if let Some(v) = p.queue.pop_front() { s[0] += v[0] * level; s[1] += v[1] * level; } else { p.playing = false; } }
            if !p.playing && !late { p.gaps += 1; if p.gaps.is_power_of_two() { crate::log!("sound: port {n} ran dry ({} times)", p.gaps); } }
        }
        if !QUIET.load(SeqCst) { for i in 0..FRAMES { for k in 0..2 { block[i * 2 + k] = (sum[i][k].clamp(-1.0, 1.0) * 32767.0) as i16; } } }
        if !heard && block.iter().any(|s| *s != 0) { heard = true; crate::log!("sound: first audible samples"); }
        if RECORD.load(SeqCst) {
            kept.extend(block.iter().flat_map(|s| s.to_le_bytes()));
            if tick % 1875 == 1874 { save(&kept); }
        }
        tick += 1;
        if speaker.as_mut().is_some_and(|s| !s.play(&block)) { speaker = None; due = Instant::now(); }
    }
}
fn collect(ports: &mut [Port]) {
    let Some((at, n)) = crate::kernel::shared("/shm_1000_C") else { return };
    for (port, p) in ports.iter_mut().enumerate().take((n as usize - 0x20) / 0x250) {
        let c = at + 0x20 + port as u64 * 0x250;
        let int = |o: u64| unsafe { ((c + o) as *const u32).read_volatile() };
        let pending = unsafe { &*(c as *const AtomicU64) };
        if pending.load(SeqCst) == 0 || p.queue.len() >= RESERVE + FRAMES { continue; }
        let (size, frames) = (int(8) as usize, int(0x60) as usize);
        if let Some((data, room)) = crate::kernel::shared(&format!("/shm_1000_{port:X}_A")) {
            let float = int(0x2c) == 1;
            let channels = (size / if float { 4 } else { 2 }).clamp(1, 8);
            if p.format != (int(0x2c), size) { p.format = (int(0x2c), size); crate::log!("sound: port {port} plays {channels} channels, {} samples, {frames} at a time, volume {}", if float { "float" } else { "16-bit" }, f32::from_bits(int(0xc))); }
            if size != 0 && size * frames <= room as usize {
                for f in 0..frames {
                    let sample = |ch: usize| unsafe {
                        let p = data as usize + f * size;
                        let v = if float { ((p + ch * 4) as *const f32).read_unaligned() } else { ((p + ch * 2) as *const i16).read_unaligned() as f32 / 32768.0 };
                        v * f32::from_bits(int(0xc + ch as u64 * 4))
                    };
                    p.queue.push_back(match channels {
                        1 => [sample(0); 2],
                        8 => { let m = 0.7 * sample(2); [sample(0) + m + 0.7 * (sample(4) + sample(6)), sample(1) + m + 0.7 * (sample(5) + sample(7))] }
                        _ => [sample(0), sample(1)],
                    });
                }
                p.fed = Instant::now();
            }
        }
        pending.store(0, SeqCst);
    }
}
fn save(data: &[u8]) {
    let mut b = b"RIFF".to_vec();
    b.extend((data.len() as u32 + 36).to_le_bytes());
    b.extend(b"WAVEfmt \x10\0\0\0\x01\0\x02\0");
    for v in [48000u32, 192000, 4 | 16 << 16] { b.extend(v.to_le_bytes()); }
    b.extend(b"data");
    b.extend((data.len() as u32).to_le_bytes());
    b.extend(data);
    let _ = std::fs::write("runtime/sound.wav", b);
}
