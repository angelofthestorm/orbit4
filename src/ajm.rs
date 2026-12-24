use crate::{atrac9::Decoder, mem};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::Mutex;

struct Instance { codec: u32, flags: u64, config: Vec<u8>, decoder: Option<Decoder>, skip: usize, skipped: usize, total: u64, done: u64 }
static INSTANCES: Mutex<BTreeMap<u32, Instance>> = Mutex::new(BTreeMap::new());
static NEXT: AtomicU32 = AtomicU32::new(1);
static TOLD: Mutex<BTreeSet<u64>> = Mutex::new(BTreeSet::new());

unsafe fn int(p: u64) -> u32 { (p as *const u32).read_unaligned() }
unsafe fn long(p: u64) -> u64 { (p as *const u64).read_unaligned() }
unsafe fn set(p: u64, v: u32) { if mem::readable(p, 4) { (p as *mut u32).write_unaligned(v); } }

pub unsafe fn ioctl(cmd: u32, p: u64) -> Option<()> {
    if !mem::readable(p, 0x28) { return None; }
    match cmd {
        0xc028_8905 => {
            let codec = int(p + 0x10);
            let id = codec << 14 | (NEXT.fetch_add(1, Relaxed) & 0x3fff);
            INSTANCES.lock().unwrap().insert(id, Instance { codec, flags: long(p + 8), config: vec![], decoder: None, skip: 0, skipped: 0, total: 0, done: 0 });
            crate::log!("sound: decoder {id} for codec {codec}{}, flags {:#x}", if codec == 1 { " (ATRAC9)" } else { ", which is not written yet: silent" }, long(p + 8));
            set(p + 0x14, id);
        }
        0xc028_8906 => { INSTANCES.lock().unwrap().remove(&int(p + 8)); }
        0xc028_8907 => { batch(long(p + 8), int(p + 0x10) as u64); set(p + 0x20, NEXT.fetch_add(1, Relaxed)); }
        0xc028_8908 | 0xc028_8903 | 0xc028_8909 | 0xc028_890a | 0xc028_890b => {}
        _ => return None,
    }
    set(p, 0);
    Some(())
}
unsafe fn batch(start: u64, len: u64) {
    if !mem::readable(start, len) { return; }
    let mut at = start;
    while at + 8 <= start + len {
        let (head, end) = (int(at), (at + 8 + int(at + 4) as u64).min(start + len));
        let id = head >> 6 & 0xf_ffff;
        if head & 0xf != 0 { at = if head & 0xf == 7 { end } else { at + 0x10 }; continue; }
        let mut q = at + 8;
        let (mut flags, mut ins, mut outs, mut ask, mut answer) = (0u64, vec![], vec![], (0, 0), (0, 0));
        while q + 8 <= end {
            let (k, n) = (int(q), int(q + 4) as u64);
            match k & 0xf {
                3 | 4 => { flags = ((k >> 6) as u64) << 32 | n; q += 8; continue; }
                7 => { q += 8 + n; continue; }
                _ => {}
            }
            let part = (long(q + 8), n);
            match k & 0x1f { 1 => ins.push(part), 2 => ask = part, 0x11 => outs.push(part), 0x12 => answer = part, _ => {} }
            q += 0x10;
        }
        job(id, flags, &ins, &outs, ask, answer);
        at = end;
    }
}
unsafe fn job(id: u32, flags: u64, ins: &[(u64, u64)], outs: &[(u64, u64)], ask: (u64, u64), answer: (u64, u64)) {
    let mut all = INSTANCES.lock().unwrap();
    let Some(i) = all.get_mut(&id) else { return };
    if TOLD.lock().unwrap().insert(flags) {
        let a: Vec<u8> = if mem::readable(ask.0, ask.1) { std::slice::from_raw_parts(ask.0 as *const u8, ask.1.min(32) as usize).into() } else { vec![] };
        crate::log!("sound: job {flags:#x} for decoder {id}: in {:?}, out {:?}, settings {a:x?}, answer {} bytes", ins.iter().map(|p| p.1).collect::<Vec<_>>(), outs.iter().map(|p| p.1).collect::<Vec<_>>(), answer.1);
    }
    let has = |bit: u32| flags >> bit & 1 != 0;
    let mut result = 0u32;
    if has(14) && mem::readable(ask.0, 4) && ask.1 >= 4 {
        i.config = std::slice::from_raw_parts(ask.0 as *const u8, 4).into();
        i.decoder = if i.codec == 1 { Decoder::new(&i.config) } else { None };
        if i.decoder.is_none() { result |= 4; }
        (i.skip, i.skipped, i.total, i.done) = (0, 0, 0, 0);
    } else if has(13) {
        if i.codec == 1 { i.decoder = Decoder::new(&i.config); }
        (i.skipped, i.done) = (0, 0);
    }
    if has(45) && ask.1 >= 8 && !has(14) && mem::readable(ask.0, 8) {
        (i.total, i.skip) = (int(ask.0) as u64, (int(ask.0 + 4) & 0xffff) as usize);
        (i.skipped, i.done) = (0, 0);
    }
    let room: u64 = outs.iter().map(|o| o.1).sum();
    let (mut used, mut written, mut frames) = (0usize, 0u64, 0u32);
    if !ins.is_empty() {
        let mut data = vec![];
        for (p, n) in ins { if mem::readable(*p, *n) { data.extend_from_slice(std::slice::from_raw_parts(*p as *const u8, *n as usize)); } }
        let mut pcm = vec![];
        if let Some(d) = &mut i.decoder {
            let width = match i.flags >> 7 & 7 { 0 => 2, _ => 4 };
            let mut samples = vec![];
            loop {
                if used >= data.len() { break; }
                if pcm.len() as u64 + (d.frame_samples * d.channels * width) as u64 > room { if frames == 0 { result |= 0x10; } break; }
                samples.clear();
                let Some(n) = d.frame(&data[used..], &mut samples) else { result |= if data.len() - used < d.left { 8 } else { 2 }; break };
                used += n;
                frames += 1;
                let drop = (i.skip - i.skipped).min(d.frame_samples);
                i.skipped += drop;
                let mut keep = d.frame_samples - drop;
                if i.total != 0 { keep = keep.min((i.total.saturating_sub(i.done)) as usize); }
                i.done += keep as u64;
                for v in &samples[drop * d.channels..(drop + keep) * d.channels] {
                    match i.flags >> 7 & 7 {
                        0 => pcm.extend(((v * 32768.0).round().clamp(-32768.0, 32767.0) as i16).to_le_bytes()),
                        1 => pcm.extend(((v * 2147483648.0) as i32).to_le_bytes()),
                        _ => pcm.extend(v.to_le_bytes()),
                    }
                }
                if !has(12) { break; }
            }
        } else { result |= 1; }
        let mut left = &pcm[..];
        for (p, n) in outs {
            let n = (*n as usize).min(left.len());
            if mem::readable(*p, n as u64) { std::ptr::copy_nonoverlapping(left.as_ptr(), *p as *mut u8, n); }
            left = &left[n..];
        }
        written = pcm.len() as u64;
    }
    let mut a: Vec<u32> = vec![result, 0];
    if has(47) { a.extend([used as u32, written as u32, i.done as u32, (i.done >> 32) as u32]); }
    if has(46) { if let Some(d) = &i.decoder { a.extend([d.channels as u32, [0, 4, 3, 7, 0x33, 0x37, 0x3f, 0, 0x63f][d.channels.min(8)], d.rate, (i.flags >> 7 & 7) as u32, (d.frame_bytes * 8) as u32 * (d.rate / d.frame_samples as u32), 0]); } else { a.extend([0; 6]); } }
    if has(45) { a.extend([i.total as u32, i.skip as u32 | (i.skipped as u32) << 16]); }
    if has(12) { a.extend([frames, 0]); }
    if has(11) { if let Some(d) = &i.decoder { a.extend([(d.frame_bytes * d.frames) as u32, d.frames as u32, d.left as u32, d.frame_samples as u32]); } else { a.extend([0; 4]); } }
    for (k, v) in a.iter().enumerate() { if (k as u64 + 1) * 4 <= answer.1 { set(answer.0 + k as u64 * 4, *v); } }
}
