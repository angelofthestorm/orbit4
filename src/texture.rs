use super::gcn::Guest;
use std::arch::x86_64::*;

pub fn half(h: u32) -> f32 {
    let (s, e, m) = ((h >> 15 & 1) << 31, h >> 10 & 31, h & 0x3ff);
    match e {
        0 => { let v = m as f32 * (1.0 / 16_777_216.0); if s != 0 { -v } else { v } }
        31 => f32::from_bits(s | 0x7f80_0000 | m << 13),
        _ => f32::from_bits(s | (e + 112) << 23 | m << 13),
    }
}
pub fn to_half(f: f32) -> u32 {
    let b = f.to_bits();
    let (s, e, m) = (b >> 16 & 0x8000, (b >> 23 & 255) as i32 - 112, b & 0x7f_ffff);
    if b >> 23 & 255 == 255 { return s | 0x7c00 | if m != 0 { 0x200 } else { 0 }; }
    if e >= 31 { return s | 0x7bff; }
    if e <= 0 { return if e < -10 { s } else { s | (m | 0x80_0000) >> (14 - e) }; }
    s | (e as u32) << 10 | m >> 13
}
pub fn from_srgb(c: f32) -> f32 { if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) } }
pub fn to_srgb(c: f32) -> f32 { if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 } }
fn srgb8() -> &'static [f32; 256] {
    static T: std::sync::OnceLock<[f32; 256]> = std::sync::OnceLock::new();
    T.get_or_init(|| std::array::from_fn(|i| from_srgb(i as f32 / 255.0)))
}
fn bits(dfmt: u32) -> &'static [u32] {
    match dfmt {
        1 => &[8], 2 => &[16], 3 => &[8, 8], 4 => &[32], 5 => &[16, 16], 6 => &[11, 11, 10], 7 => &[10, 11, 11],
        8 => &[2, 10, 10, 10], 9 => &[10, 10, 10, 2], 10 => &[8, 8, 8, 8], 11 => &[32, 32], 12 => &[16, 16, 16, 16],
        13 => &[32, 32, 32], 14 => &[32, 32, 32, 32], 16 => &[5, 6, 5], 17 => &[5, 5, 5, 1], 18 => &[1, 5, 5, 5], 19 => &[4, 4, 4, 4],
        _ => &[],
    }
}
pub fn size(dfmt: u32) -> u64 { match dfmt { 35 | 38 => 8, 36 | 37 | 39 | 40 | 41 => 16, _ => bits(dfmt).iter().sum::<u32>() as u64 / 8 } }
pub fn known(dfmt: u32) -> bool { size(dfmt) > 0 && dfmt != 40 }

fn small_float(v: u32, n: u32) -> f32 { half(v << (15 - n)) }

pub unsafe fn fetch(p: *const u8, dfmt: u32, nfmt: u32) -> [u32; 4] {
    if dfmt == 10 && (nfmt == 0 || nfmt == 9) {
        let v = (p as *const u32).read_unaligned();
        let f = |i: u32| (v >> i & 255) as f32 * (1.0 / 255.0);
        if nfmt == 0 { return [f(0).to_bits(), f(8).to_bits(), f(16).to_bits(), f(24).to_bits()]; }
        let t = srgb8();
        return [t[(v & 255) as usize].to_bits(), t[(v >> 8 & 255) as usize].to_bits(), t[(v >> 16 & 255) as usize].to_bits(), f(24).to_bits()];
    }
    let integer = matches!(nfmt, 4 | 5);
    let mut out = [0, 0, 0, if integer { 1 } else { 1f32.to_bits() }];
    let mut at = 0;
    for (i, &n) in bits(dfmt).iter().enumerate() {
        let q = p.add(at as usize / 8);
        let raw = match n {
            32 => (q as *const u32).read_unaligned(),
            16 => (q as *const u16).read_unaligned() as u32,
            8 => *q as u32,
            _ => if size(dfmt) == 4 { (p as *const u32).read_unaligned() >> at & ((1 << n) - 1) } else { (p as *const u16).read_unaligned() as u32 >> at & ((1 << n) - 1) },
        };
        at += n;
        let signed = ((raw << (32 - n)) as i32) >> (32 - n);
        let max = ((1u64 << n) - 1) as f32;
        out[i] = match nfmt {
            0 => (raw as f32 / max).to_bits(),
            1 => (signed as f32 / (max as i64 / 2) as f32).max(-1.0).to_bits(),
            2 => (raw as f32).to_bits(),
            3 => (signed as f32).to_bits(),
            4 => raw,
            5 => signed as u32,
            9 => if i < 3 { from_srgb(raw as f32 / max).to_bits() } else { (raw as f32 / max).to_bits() },
            _ => match n { 32 => raw, 16 => half(raw).to_bits(), _ => small_float(raw, n).to_bits() },
        };
    }
    out
}
pub unsafe fn store(p: *mut u8, dfmt: u32, nfmt: u32, c: [f32; 4]) {
    let mut at = 0;
    let mut word = 0u64;
    let packed = size(dfmt) <= 4;
    for (i, &n) in bits(dfmt).iter().enumerate() {
        let max = ((1u64 << n) - 1) as f32;
        let f = c[i];
        let raw = match nfmt {
            0 => (f.clamp(0.0, 1.0) * max + 0.5) as u32,
            6 | 9 => { let v = f.clamp(0.0, 1.0); ((if i < 3 { to_srgb(v) } else { v }) * max + 0.5) as u32 }
            1 => ((f.clamp(-1.0, 1.0) * (max as i64 / 2) as f32).round() as i32) as u32 & max as u32,
            4 => f.to_bits().min(max as u32),
            5 => f.to_bits() & max as u32,
            _ => match n { 32 => f.to_bits(), 16 => to_half(f), _ => to_half(f.max(0.0)) >> (15 - n) },
        };
        if packed { word |= (raw as u64) << at; } else if n == 32 { (p.add(at as usize / 8) as *mut u32).write_unaligned(raw); } else { (p.add(at as usize / 8) as *mut u16).write_unaligned(raw as u16); }
        at += n;
    }
    if packed { std::ptr::copy_nonoverlapping(&word as *const u64 as *const u8, p, size(dfmt) as usize); }
}

pub fn offset(tiling: u32, x: u64, y: u64, pitch: u64, bytes: u64) -> u64 {
    if linear(tiling) { return (y * pitch + x) * bytes; }
    if macro2d(tiling) { return macro_offset(tiling, x, y, pitch, bytes); }
    let b = |v: u64, i: u64| v >> i & 1;
    let (p, _) = (b(x, 0), 0);
    let e = match (tiling, bytes) {
        (9..=12, 1) => p | b(x, 1) << 1 | b(x, 2) << 2 | b(y, 1) << 3 | b(y, 0) << 4 | b(y, 2) << 5,
        (9..=12, 2) => p | b(x, 1) << 1 | b(x, 2) << 2 | b(y, 0) << 3 | b(y, 1) << 4 | b(y, 2) << 5,
        (9..=12, 4) => p | b(x, 1) << 1 | b(y, 0) << 2 | b(x, 2) << 3 | b(y, 1) << 4 | b(y, 2) << 5,
        (9..=12, 8) => p | b(y, 0) << 1 | b(x, 1) << 2 | b(x, 2) << 3 | b(y, 1) << 4 | b(y, 2) << 5,
        _ => p | b(y, 0) << 1 | b(x, 1) << 2 | b(y, 1) << 3 | b(x, 2) << 4 | b(y, 2) << 5,
    };
    ((y / 8 * (pitch / 8) + x / 8) * 64 + e) * bytes
}
pub fn linear(tiling: u32) -> bool { matches!(tiling, 8 | 31) }
pub fn macro_tiled(tiling: u32) -> bool { !linear(tiling) && !matches!(tiling, 5 | 9 | 13 | 19) && !macro2d(tiling) }
pub fn macro2d(tiling: u32) -> bool { matches!(tiling, 10 | 14) }
fn bank_height(bytes: u64) -> u64 { (4 / bytes.max(1)).max(1) }
fn bank_bits(bytes: u64) -> u64 { if bytes >= 16 { 3 } else { 4 } }
fn aspect(bytes: u64) -> u64 { match bytes { 0 | 1 => 4, 2..=8 => 2, _ => 1 } }
pub fn macro_size(bytes: u64) -> (u64, u64) { (8 * 8 * aspect(bytes), (8 * bank_height(bytes) << bank_bits(bytes)) / aspect(bytes)) }
pub fn padded(tiling: u32, bytes: u64, rows: u64) -> u64 { if linear(tiling) { rows } else if macro2d(tiling) { rows.next_multiple_of(macro_size(bytes).1) } else { rows.next_multiple_of(8) } }
pub fn fit(tiling: u32, bytes: u64, pitch: u64, rows: u64) -> u32 {
    let (mw, mh) = macro_size(bytes);
    if macro2d(tiling) && (pitch < mw || rows < mh) { if tiling == 10 { 9 } else { 13 } } else { tiling }
}
fn macro_offset(tiling: u32, x: u64, y: u64, pitch: u64, bytes: u64) -> u64 {
    let (start, spread) = macro_tile(x, y, pitch, bytes);
    macro_place(start + offset(if tiling == 10 { 9 } else { 13 }, x & 7, y & 7, 8, bytes), spread, bank_bits(bytes))
}
#[inline]
fn macro_tile(x: u64, y: u64, pitch: u64, bytes: u64) -> (u64, u64) {
    let b = |v: u64, i: u64| v >> i & 1;
    let (mw, mh) = macro_size(bytes);
    let bh = bank_height(bytes);
    let tile = (y / mh) * pitch.div_ceil(mw) + x / mw;
    let start = ((tile * mw * mh * bytes) >> (3 + bank_bits(bytes))) + (y / 8 % bh) * 64 * bytes;
    let pipe = (b(x, 3) ^ b(y, 3) ^ b(x, 4)) | (b(x, 4) ^ b(y, 4)) << 1 | (b(x, 5) ^ b(y, 5)) << 2;
    let (tx, ty) = (x / 64, y / (8 * bh));
    if bank_bits(bytes) == 3 {
        let bank = (b(tx, 0) ^ b(ty, 2)) | (b(tx, 1) ^ b(ty, 1) ^ b(ty, 2)) << 1 | (b(tx, 2) ^ b(ty, 0)) << 2;
        return (start, bank << 11 | pipe << 8);
    }
    let bank = (b(tx, 0) ^ b(ty, 3)) | (b(tx, 1) ^ b(ty, 2) ^ b(ty, 3)) << 1 | (b(tx, 2) ^ b(ty, 1)) << 2 | (b(tx, 3) ^ b(ty, 0)) << 3;
    (start, bank << 11 | pipe << 8)
}
#[inline(always)]
fn macro_place(total: u64, spread: u64, banks: u64) -> u64 { (total & !255) << (3 + banks) | spread | (total & 255) }

#[allow(clippy::too_many_arguments)]
pub unsafe fn copy(tiling: u32, at: u64, pitch: u64, bytes: u64, w: u64, h: u64, rows: *mut u8, row: usize, back: bool) {
    const BANDS: u64 = 6;
    let band = h.div_ceil(BANDS).next_multiple_of(8);
    if w * h * bytes < 1 << 20 || band >= h { return copy_rows(tiling, at, pitch, bytes, w, 0..h, rows, row, back); }
    let to = rows as usize;
    std::thread::scope(|s| {
        for y in (band..h).step_by(band as usize) { s.spawn(move || copy_rows(tiling, at, pitch, bytes, w, y..(y + band).min(h), to as *mut u8, row, back)); }
        copy_rows(tiling, at, pitch, bytes, w, 0..band, rows, row, back);
    });
}
#[allow(clippy::too_many_arguments)]
unsafe fn copy_rows(tiling: u32, at: u64, pitch: u64, bytes: u64, w: u64, part: std::ops::Range<u64>, rows: *mut u8, row: usize, back: bool) {
    let n = bytes as usize;
    if linear(tiling) {
        for y in part {
            let (a, b) = ((at + y * pitch * bytes) as *mut u8, rows.add(y as usize * row));
            if back { std::ptr::copy_nonoverlapping(b, a, w as usize * n) } else { std::ptr::copy_nonoverlapping(a, b, w as usize * n) }
        }
        return;
    }
    if macro2d(tiling) {
        let (micro, banks) = (if tiling == 10 { 9 } else { 13 }, bank_bits(bytes));
        let (xs, ys): ([u64; 8], [u64; 8]) = (std::array::from_fn(|i| offset(micro, i as u64, 0, 8, bytes)), std::array::from_fn(|i| offset(micro, 0, i as u64, 8, bytes)));
        macro_rules! run { ($t:ty) => { for ty in part.clone().step_by(8) { for tx in (0..w).step_by(8) {
            let (start, spread) = macro_tile(tx, ty, pitch, bytes);
            for y in ty..(ty + 8).min(part.end) {
                let to = rows.add(y as usize * row) as *mut $t;
                for x in tx..(tx + 8).min(w) {
                    let a = (at + macro_place(start + xs[x as usize & 7] + ys[y as usize & 7], spread, banks)) as *mut $t;
                    let b = to.add(x as usize);
                    if back { a.write_unaligned(b.read_unaligned()) } else { b.write_unaligned(a.read_unaligned()) }
                }
            }
        } } } }
        match n { 1 => run!(u8), 2 => run!(u16), 4 => run!(u32), 8 => run!(u64), _ => run!(u128) }
        return;
    }
    let (xs, ys): ([u64; 8], [u64; 8]) = (std::array::from_fn(|i| offset(tiling, i as u64, 0, 8, bytes)), std::array::from_fn(|i| offset(tiling, 0, i as u64, 8, bytes)));
    macro_rules! run { ($t:ty) => { for y in part {
        let (line, to) = (at + (y / 8 * (pitch / 8)) * 64 * bytes + ys[y as usize & 7], rows.add(y as usize * row) as *mut $t);
        for x in 0..w {
            let a = (line + (x / 8) * 64 * bytes + xs[x as usize & 7]) as *mut $t;
            if back { a.write_unaligned(to.add(x as usize).read_unaligned()); } else { to.add(x as usize).write_unaligned(a.read_unaligned()); }
        }
    } } }
    match n { 1 => run!(u8), 2 => run!(u16), 4 => run!(u32), 8 => run!(u64), _ => run!(u128) }
}
pub fn footprint(img: &Image, h: u32, pitch: u64) -> u64 {
    let rows = h.div_ceil(if img.dfmt >= 35 { 4 } else { 1 }) as u64;
    let tiling = fit(img.tiling, size(img.dfmt), pitch, rows);
    pitch * size(img.dfmt) * padded(tiling, size(img.dfmt), rows)
}
pub unsafe fn unpack(img: &Image, tiling: u32, at: u64, w: u32, h: u32, pitch: u64) -> Vec<u32> {
    let mut out = vec![0u32; (w * h) as usize];
    for by in 0..h.div_ceil(4) { for bx in 0..w.div_ceil(4) {
        let b = block((at + offset(tiling, bx as u64, by as u64, pitch, size(img.dfmt))) as *const u8, img.dfmt);
        for i in 0..16 { let (x, y) = (bx * 4 + i % 4, by * 4 + i / 4); if x < w && y < h { out[(y * w + x) as usize] = b[i as usize]; } }
    } }
    out
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Hash)]
pub struct Image { pub base: u64, pub dfmt: u32, pub nfmt: u32, pub w: u32, pub h: u32, pub sel: u32, pub first: u32, pub last: u32, pub tiling: u32, pub kind: u32, pub depth: u32, pub pitch: u32, pub layer: u32, pub pow2: bool }
impl Image {
    pub fn new(t: &[u32; 8]) -> Image {
        Image {
            base: (t[0] as u64 | (t[1] as u64 & 0x3f) << 32) << 8, dfmt: t[1] >> 20 & 63, nfmt: t[1] >> 26 & 15, w: (t[2] & 0x3fff) + 1, h: (t[2] >> 14 & 0x3fff) + 1,
            sel: t[3] & 0xfff, first: t[3] >> 12 & 15, last: t[3] >> 16 & 15, tiling: t[3] >> 20 & 31, kind: t[3] >> 28, pow2: t[3] >> 25 & 1 == 1,
            depth: (t[4] & 0x1fff) + 1, pitch: (t[4] >> 13 & 0x3fff) + 1, layer: t[5] & 0x1fff,
        }
    }
    pub fn tiling_at(&self, level: u32) -> u32 {
        if level == 0 { return self.tiling; }
        let (_, _, h, pitch) = self.level(level, 0);
        fit(self.tiling, size(self.dfmt), pitch, h.div_ceil(if self.dfmt >= 35 { 4 } else { 1 }) as u64)
    }
    pub fn level(&self, level: u32, layer: u32) -> (u64, u32, u32, u64) {
        let block = if self.dfmt >= 35 { 4 } else { 1 };
        let bytes = size(self.dfmt);
        let mut at = self.base;
        let layers = if self.kind == 11 { (self.depth.max(1)) * 6 } else { self.depth.max(1) } as u64;
        let layers = if self.pow2 && matches!(self.kind, 11 | 13) { layers.next_power_of_two() } else { layers };
        for l in 0.. {
            let (w, h) = ((self.w >> l).max(1), (self.h >> l).max(1));
            let pad = |v: u32| if self.pow2 { v.next_power_of_two() } else { v };
            let (pw, ph) = (if l == 0 { self.pitch.max(self.w) } else { pad((self.pitch >> l).max(1)) }.div_ceil(block) as u64, pad(h).div_ceil(block) as u64);
            let (pw, ph) = match if l == 0 { self.tiling } else { fit(self.tiling, bytes, pw, ph) } {
                t if linear(t) => (pw.next_multiple_of((64 / bytes.max(1)).max(8)), ph),
                t if macro2d(t) => { let (mw, mh) = macro_size(bytes); (pw.next_multiple_of(mw), ph.next_multiple_of(mh)) }
                _ => (pw.next_multiple_of(8), ph.next_multiple_of(8)),
            };
            let slice = (pw * ph * bytes).next_multiple_of(256);
            if l == level { return (at + slice * layer as u64, w, h, pw); }
            at += slice * layers;
        }
        unreachable!()
    }
    fn swizzle(&self, c: [u32; 4]) -> [u32; 4] {
        if self.sel == 0xfac { return c; }
        let one = if matches!(self.nfmt, 4 | 5) { 1 } else { 1f32.to_bits() };
        std::array::from_fn(|i| match self.sel >> (i * 3) & 7 { 0 => 0, 1 => one, n @ 4..=7 => c[n as usize - 4], _ => 0 })
    }
}
pub struct Level { at: u64, pub w: u32, pub h: u32, pitch: u64, img: Image, ok: bool, wok: bool, flat: bool, bytes: u64, xs: [u16; 8], ys: [u16; 8], how: How }
#[derive(Clone, Copy, PartialEq)]
enum How { Bytes4, Srgb4, Byte1, Half4, Float4, Block, Other }
impl Level {
    pub fn new(g: &mut Guest, img: &Image, level: u32, layer: u32) -> Level {
        let level = level.clamp(img.first, img.last.max(img.first));
        let (at, w, h, pitch) = img.level(level, layer);
        let block = if img.dfmt >= 35 { 4 } else { 1 };
        let img = &Image { tiling: img.tiling_at(level), ..*img };
        let rows = if linear(img.tiling) { h.div_ceil(block) as u64 } else if macro2d(img.tiling) { (h.div_ceil(block) as u64).next_multiple_of(macro_size(size(img.dfmt)).1) } else { h.div_ceil(block).next_multiple_of(8) as u64 };
        let bytes = size(img.dfmt);
        let how = match (img.dfmt, img.nfmt) { (10, 0) => How::Bytes4, (10, 9) => How::Srgb4, (1, 0) => How::Byte1, (12, 7) => How::Half4, (14, 7) => How::Float4, (35.., 0) => How::Block, _ => How::Other };
        let part = |x: u64, y: u64| if linear(img.tiling) || macro2d(img.tiling) { 0 } else { offset(img.tiling, x, y, 8, bytes) as u16 };
        Level { at, w, h, pitch, img: *img, ok: known(img.dfmt) && g.ok(at, pitch * rows * bytes), wok: g.writable(at, pitch * rows * bytes), flat: linear(img.tiling), bytes, xs: std::array::from_fn(|i| part(i as u64, 0)), ys: std::array::from_fn(|i| part(0, i as u64)), how }
    }
    pub unsafe fn texel(&self, g: &mut Guest, x: u32, y: u32) -> [u32; 4] {
        if !self.ok || x >= self.w || y >= self.h { return [0; 4]; }
        let i = &self.img;
        let n = size(i.dfmt);
        if i.dfmt < 35 { return fetch((self.at + offset(i.tiling, x as u64, y as u64, self.pitch, n)) as *const u8, i.dfmt, i.nfmt); }
        let p = self.at + offset(i.tiling, x as u64 / 4, y as u64 / 4, self.pitch, n);
        let slot = &mut g.blocks[(p / 8 % 512) as usize];
        if slot.0 != p { *slot = (p, block(p as *const u8, i.dfmt)); g.decoded = true; }
        let v = slot.1[(y as usize % 4) * 4 + x as usize % 4];
        let t = srgb8();
        let f = |b: u32| v >> b & 255;
        if i.nfmt == 1 { return [0, 8, 16, 24].map(|b| ((f(b) as u8 as i8) as f32 / 127.0).max(-1.0).to_bits()); }
        let c = |b: u32| if i.nfmt == 9 { t[f(b) as usize] } else { f(b) as f32 / 255.0 }.to_bits();
        [c(0), c(8), c(16), (f(24) as f32 / 255.0).to_bits()]
    }
    #[inline(always)]
    fn place(&self, x: u32, y: u32) -> u64 {
        if self.flat { return self.at + (y as u64 * self.pitch + x as u64) * self.bytes; }
        if macro2d(self.img.tiling) { return self.at + macro_offset(self.img.tiling, x as u64, y as u64, self.pitch, self.bytes); }
        let tile = (y as u64 >> 3) * (self.pitch >> 3) + (x as u64 >> 3);
        self.at + tile * 64 * self.bytes + self.xs[x as usize & 7] as u64 + self.ys[y as usize & 7] as u64
    }
    #[inline]
    #[target_feature(enable = "avx2,fma,f16c")]
    unsafe fn quick(&self, g: &mut Guest, x: u32, y: u32) -> __m128 {
        let bytes4 = |v: u32| _mm_mul_ps(_mm_cvtepi32_ps(_mm_cvtepu8_epi32(_mm_cvtsi32_si128(v as i32))), _mm_set1_ps(1.0 / 255.0));
        match self.how {
            How::Bytes4 => bytes4((self.place(x, y) as *const u32).read_unaligned()),
            How::Srgb4 => { let v = (self.place(x, y) as *const u32).read_unaligned(); let t = srgb8(); _mm_setr_ps(t[(v & 255) as usize], t[(v >> 8 & 255) as usize], t[(v >> 16 & 255) as usize], (v >> 24) as f32 * (1.0 / 255.0)) }
            How::Byte1 => _mm_setr_ps(*(self.place(x, y) as *const u8) as f32 * (1.0 / 255.0), 0.0, 0.0, 1.0),
            How::Half4 => _mm_cvtph_ps(_mm_loadl_epi64(self.place(x, y) as *const __m128i)),
            How::Float4 => _mm_loadu_ps(self.place(x, y) as *const f32),
            How::Block => {
                let p = self.place(x / 4, y / 4);
                let slot = &mut g.blocks[(p / 8 % 512) as usize];
                if slot.0 != p { *slot = (p, block(p as *const u8, self.img.dfmt)); g.decoded = true; }
                bytes4(slot.1[(y as usize % 4) * 4 + x as usize % 4])
            }
            How::Other => { let t = self.texel(g, x, y); _mm_loadu_ps(t.as_ptr() as *const f32) }
        }
    }
    pub unsafe fn put(&self, x: u32, y: u32, c: [u32; 4]) {
        let i = &self.img;
        if !self.ok || x >= self.w || y >= self.h || i.dfmt >= 35 { return; }
        let p = (self.at + offset(i.tiling, x as u64, y as u64, self.pitch, self.bytes)) as *mut u8;
        if !self.wok && !crate::mem::writable_bytes(p as u64, self.bytes) { return; }
        let m: [u32; 4] = if i.sel == 0xfac { c } else { std::array::from_fn(|k| (0..4).find(|&r| i.sel >> (r * 3) & 7 == 4 + k as u32).map_or(0, |r| c[r])) };
        store(p, i.dfmt, i.nfmt, m.map(f32::from_bits));
    }
    pub unsafe fn load(&self, g: &mut Guest, x: u32, y: u32) -> [u32; 4] { let t = self.texel(g, x, y); self.img.swizzle(t) }
    #[inline]
    #[target_feature(enable = "avx2,fma,f16c")]
    pub unsafe fn sample(&self, g: &mut Guest, s: &Sampler, u: f32, v: f32, smooth: bool) -> [u32; 4] {
        let (fu, fv) = if s.raw { (u, v) } else { (u * self.w as f32, v * self.h as f32) };
        if !self.ok || !(fu.abs() < 1e9 && fv.abs() < 1e9) { return [0; 4]; }
        let (fu, fv) = if smooth { (fu - 0.5, fv - 0.5) } else { (fu, fv) };
        let (x, y) = (fu.floor(), fv.floor());
        let (xi, yi) = (x as i32, y as i32);
        let m = if !smooth { self.reach(g, s, xi, yi) } else {
            let (a, b) = (_mm_set1_ps(fu - x), _mm_set1_ps(fv - y));
            let t = if xi >= 0 && yi >= 0 && xi + 1 < self.w as i32 && yi + 1 < self.h as i32 {
                let (x, y) = (xi as u32, yi as u32);
                [self.quick(g, x, y), self.quick(g, x + 1, y), self.quick(g, x, y + 1), self.quick(g, x + 1, y + 1)]
            } else { [self.reach(g, s, xi, yi), self.reach(g, s, xi + 1, yi), self.reach(g, s, xi, yi + 1), self.reach(g, s, xi + 1, yi + 1)] };
            let mix = |p: __m128, q: __m128, k: __m128| _mm_fmadd_ps(_mm_sub_ps(q, p), k, p);
            mix(mix(t[0], t[1], a), mix(t[2], t[3], a), b)
        };
        let mut r = [0u32; 4];
        _mm_storeu_ps(r.as_mut_ptr() as *mut f32, m);
        self.img.swizzle(r)
    }
    #[target_feature(enable = "avx2,fma,f16c")]
    pub unsafe fn sample_all(&self, s: &Sampler, u: &[u32; 64], v: &[u32; 64], exec: u64, smooth: bool) -> Option<[[u32; 64]; 4]> {
        if !self.ok || !matches!(self.how, How::Bytes4 | How::Srgb4) || s.raw || macro2d(self.img.tiling) || self.pitch * self.h as u64 * 4 > 1 << 30 { return None; }
        let mut out = [[0u32; 64]; 4];
        let held = [s.wrap[0], s.wrap[1]].map(|w| matches!(w, 2 | 4));
        let (w, h) = (_mm256_set1_epi32(self.w as i32 - 1), _mm256_set1_epi32(self.h as i32 - 1));
        let (zero, one, seven) = (_mm256_setzero_si256(), _mm256_set1_epi32(1), _mm256_set1_epi32(7));
        let table = |t: &[u16; 8]| _mm256_cvtepu16_epi32(_mm_loadu_si128(t.as_ptr() as *const __m128i));
        let (xs, ys) = (table(&self.xs), table(&self.ys));
        let pitch = _mm256_set1_epi32(if self.flat { self.pitch } else { self.pitch >> 3 } as i32);
        let half = _mm256_set1_ps(if smooth { 0.5 } else { 0.0 });
        let srgb = srgb8();
        for o in (0..64).step_by(8) {
            let live = (exec >> o) as i32 & 255;
            if live == 0 { continue; }
            let get = |c: &[u32; 64], n: u32| _mm256_fmsub_ps(_mm256_loadu_ps(c.as_ptr().add(o) as *const f32), _mm256_set1_ps(n as f32), half);
            let (fu, fv) = (get(u, self.w), get(v, self.h));
            let (gx, gy) = (_mm256_floor_ps(fu), _mm256_floor_ps(fv));
            let (x0, y0) = (_mm256_cvttps_epi32(gx), _mm256_cvttps_epi32(gy));
            let (x1, y1) = if smooth { (_mm256_add_epi32(x0, one), _mm256_add_epi32(y0, one)) } else { (x0, y0) };
            let out_of = |a: __m256i, b: __m256i, n: __m256i| _mm256_movemask_ps(_mm256_castsi256_ps(_mm256_or_si256(_mm256_cmpgt_epi32(zero, a), _mm256_cmpgt_epi32(b, n)))) & live;
            if (!held[0] && out_of(x0, x1, w) != 0) || (!held[1] && out_of(y0, y1, h) != 0) { return None; }
            let clamp = |a: __m256i, n: __m256i| _mm256_min_epi32(_mm256_max_epi32(a, zero), n);
            let texels = |x: __m256i, y: __m256i| -> __m256i {
                let (x, y) = (clamp(x, w), clamp(y, h));
                let at = if self.flat { _mm256_slli_epi32(_mm256_add_epi32(_mm256_mullo_epi32(y, pitch), x), 2) } else {
                    let tile = _mm256_add_epi32(_mm256_mullo_epi32(_mm256_srli_epi32(y, 3), pitch), _mm256_srli_epi32(x, 3));
                    _mm256_add_epi32(_mm256_slli_epi32(tile, 8), _mm256_add_epi32(_mm256_permutevar8x32_epi32(xs, _mm256_and_si256(x, seven)), _mm256_permutevar8x32_epi32(ys, _mm256_and_si256(y, seven))))
                };
                _mm256_i32gather_epi32::<1>(self.at as *const i32, at)
            };
            let channel = |t: __m256i, k: usize| -> __m256 {
                let c = _mm256_and_si256(_mm256_srl_epi32(t, _mm_cvtsi32_si128(k as i32 * 8)), _mm256_set1_epi32(255));
                if self.how == How::Srgb4 && k < 3 { _mm256_i32gather_ps::<4>(srgb.as_ptr(), c) } else { _mm256_mul_ps(_mm256_cvtepi32_ps(c), _mm256_set1_ps(1.0 / 255.0)) }
            };
            if smooth {
                let (a, b) = (_mm256_sub_ps(fu, gx), _mm256_sub_ps(fv, gy));
                let t = [texels(x0, y0), texels(x1, y0), texels(x0, y1), texels(x1, y1)];
                let mix = |p: __m256, q: __m256, k: __m256| _mm256_fmadd_ps(_mm256_sub_ps(q, p), k, p);
                for k in 0..4 {
                    let r = mix(mix(channel(t[0], k), channel(t[1], k), a), mix(channel(t[2], k), channel(t[3], k), a), b);
                    _mm256_storeu_ps(out[k].as_mut_ptr().add(o) as *mut f32, r);
                }
            } else {
                let t = texels(x0, y0);
                for k in 0..4 { _mm256_storeu_ps(out[k].as_mut_ptr().add(o) as *mut f32, channel(t, k)); }
            }
        }
        if self.img.sel == 0xfac { return Some(out); }
        Some(std::array::from_fn(|i| match self.img.sel >> (i * 3) & 7 { 1 => [1f32.to_bits(); 64], n @ 4..=7 => out[n as usize - 4], _ => [0; 64] }))
    }
    #[inline]
    #[target_feature(enable = "avx2,fma,f16c")]
    unsafe fn reach(&self, g: &mut Guest, s: &Sampler, x: i32, y: i32) -> __m128 {
        match (wrap(x as i64, self.w as i64, s.wrap[0]), wrap(y as i64, self.h as i64, s.wrap[1])) {
            (Some(x), Some(y)) => self.quick(g, x, y),
            _ => _mm_loadu_ps(s.border.as_ptr()),
        }
    }
}
#[inline]
fn wrap(v: i64, n: i64, mode: u32) -> Option<u32> {
    if v >= 0 && v < n { return Some(v as u32); }
    Some(match mode {
        0 => v.rem_euclid(n),
        1 => { let m = v.rem_euclid(2 * n); if m < n { m } else { 2 * n - 1 - m } }
        2 | 4 => v.clamp(0, n - 1),
        3 | 5 => (if v < 0 { -1 - v } else { v }).clamp(0, n - 1),
        _ => if (0..n).contains(&v) { v } else { return None },
    } as u32)
}
pub struct Sampler { pub wrap: [u32; 2], raw: bool, pub mag: bool, pub min: bool, pub mips: bool, pub bias: f32, pub lo: f32, pub hi: f32, pub border: [f32; 4] }
impl Sampler {
    pub fn new(s: &[u32; 4]) -> Sampler {
        let bias = ((s[2] & 0x3fff) << 18) as i32 >> 18;
        Sampler {
            wrap: [s[0] & 7, s[0] >> 3 & 7], raw: s[0] >> 15 & 1 == 1, mag: s[2] >> 20 & 1 == 1, min: s[2] >> 22 & 1 == 1, mips: s[2] >> 26 & 3 != 0,
            bias: bias as f32 / 256.0, lo: (s[1] & 0xfff) as f32 / 256.0, hi: (s[1] >> 12 & 0xfff) as f32 / 256.0,
            border: match s[3] >> 30 { 1 => [0.0, 0.0, 0.0, 1.0], 2 => [1.0; 4], _ => [0.0; 4] },
        }
    }
}

unsafe fn block(p: *const u8, dfmt: u32) -> [u32; 16] {
    let lo = (p as *const u64).read_unaligned();
    let hi = || (p.add(8) as *const u64).read_unaligned();
    match dfmt {
        35 => colours(lo, true),
        36 => { let c = colours(hi(), false); std::array::from_fn(|i| c[i] & 0xff_ffff | ((lo >> (i * 4) & 15) as u32 * 17) << 24) }
        37 => { let (c, a) = (colours(hi(), false), ramp(lo)); std::array::from_fn(|i| c[i] & 0xff_ffff | (a[i] as u32) << 24) }
        38 => ramp(lo).map(|r| r as u32 | 0xff00_0000),
        39 => { let (r, g) = (ramp(lo), ramp(hi())); std::array::from_fn(|i| r[i] as u32 | (g[i] as u32) << 8 | 0xff00_0000) }
        41 => bc7(lo as u128 | (hi() as u128) << 64),
        _ => [0; 16],
    }
}
fn colours(b: u64, alpha: bool) -> [u32; 16] {
    let (c0, c1) = (b as u32 & 0xffff, (b >> 16) as u32 & 0xffff);
    let x = |c: u32| [(c >> 11) * 255 / 31, (c >> 5 & 63) * 255 / 63, (c & 31) * 255 / 31];
    let (a, d) = (x(c0), x(c1));
    let mix = |m: u32, n: u32| { let t = m + n; (0..3).fold(0xff00_0000, |v, i| v | ((a[i] * m + d[i] * n) / t) << (i * 8)) };
    let pal = if c0 > c1 || !alpha { [mix(1, 0), mix(0, 1), mix(2, 1), mix(1, 2)] } else { [mix(1, 0), mix(0, 1), mix(1, 1), 0] };
    std::array::from_fn(|i| pal[(b >> (32 + i * 2) & 3) as usize])
}
fn ramp(b: u64) -> [u8; 16] {
    let (a, d) = (b as u32 & 255, (b >> 8) as u32 & 255);
    std::array::from_fn(|i| match ((b >> (16 + i * 3) & 7) as u32, a > d) {
        (0, _) => a, (1, _) => d,
        (n, true) => ((8 - n) * a + (n - 1) * d) / 7,
        (6, _) => 0, (7, _) => 255,
        (n, _) => ((6 - n) * a + (n - 1) * d) / 5,
    } as u8)
}
fn bc7(b: u128) -> [u32; 16] {
    let mode = (b as u32 | 256).trailing_zeros();
    let mut at = mode + 1;
    let mut get = |n: u32| { let v = (b >> at) as u32 & ((1 << n) - 1); at += n; v };
    const W2: [u32; 4] = [0, 21, 43, 64];
    const W3: [u32; 8] = [0, 9, 18, 27, 37, 46, 55, 64];
    const W4: [u32; 16] = [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];
    let mix = |a: u32, d: u32, w: u32| (a * (64 - w) + d * w + 32) >> 6;
    let widen = |v: u32, n: u32| { let v = v << (8 - n); v | v >> n };
    let (rot, pick, mut c, cbits, abits);
    match mode {
        6 => { rot = 0; pick = 0; cbits = 7; abits = 7; }
        5 => { rot = get(2); pick = 0; cbits = 7; abits = 8; }
        4 => { rot = get(2); pick = get(1); cbits = 5; abits = 6; }
        _ => return [0xff80_8080; 16],
    }
    c = [[0u32; 2]; 4];
    for (i, ch) in c.iter_mut().enumerate() { for e in ch.iter_mut() { *e = get(if i < 3 { cbits } else { abits }); } }
    if mode == 6 {
        let (p0, p1) = (get(1), get(1));
        for ch in &mut c { ch[0] = ch[0] << 1 | p0; ch[1] = ch[1] << 1 | p1; }
    } else { for (i, ch) in c.iter_mut().enumerate() { for e in ch.iter_mut() { *e = widen(*e, if i < 3 { cbits } else { abits }); } } }
    let mut read = |n: u32| -> [u32; 16] { std::array::from_fn(|i| get(if i == 0 { n - 1 } else { n })) };
    let (wc, wa): ([u32; 16], [u32; 16]) = match mode {
        6 => { let i = read(4).map(|i| W4[i as usize]); (i, i) }
        5 => { let a = read(2).map(|i| W2[i as usize]); (a, read(2).map(|i| W2[i as usize])) }
        _ => { let a = read(2).map(|i| W2[i as usize]); let d = read(3).map(|i| W3[i as usize]); if pick == 0 { (a, d) } else { (d, a) } }
    };
    std::array::from_fn(|i| {
        let mut v = [0, 1, 2, 3].map(|k| mix(c[k][0], c[k][1], if k < 3 { wc[i] } else { wa[i] }));
        if rot > 0 { v.swap(3, rot as usize - 1); }
        v[0] | v[1] << 8 | v[2] << 16 | v[3] << 24
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn halves() { for h in 0..0x7c00 { assert_eq!(to_half(half(h)), h); } assert_eq!(half(0x3c00), 1.0); assert_eq!(half(0xc000), -2.0); }
    #[test]
    fn formats() { unsafe {
        let mut b = [0u8; 16];
        store(b.as_mut_ptr(), 10, 0, [1.0, 0.5, 0.0, 1.0]);
        assert_eq!(b[..4], [255, 128, 0, 255]);
        for (d, n) in [(10, 0), (10, 9), (9, 0), (12, 7), (14, 7), (16, 0)] {
            store(b.as_mut_ptr(), d, n, [1.0, 0.0, 1.0, 1.0]);
            assert_eq!(fetch(b.as_ptr(), d, n).map(f32::from_bits), [1.0, 0.0, 1.0, 1.0], "format {d}");
        }
    } }
    #[test]
    fn quick_matches_texel() { unsafe {
        let mem: Vec<u64> = (0..64 * 64 * 4u64).map(|i| i.wrapping_mul(0x9e37_79b9_7f4a_7c15) & 0x3bff_3bff_3bff_3bff).collect();
        for tiling in [8, 9, 13] { for (dfmt, nfmt) in [(10, 0), (10, 9), (1, 0), (12, 7), (14, 7), (35, 0), (37, 0), (9, 0)] {
            let img = Image { base: mem.as_ptr() as u64, dfmt, nfmt, w: 40, h: 24, pitch: 40, depth: 1, tiling, sel: 0xfac, ..Default::default() };
            let (at, w, h, pitch) = img.level(0, 0);
            let bytes = size(dfmt);
            let part = |x, y| if linear(tiling) { 0 } else { offset(tiling, x, y, 8, bytes) as u16 };
            let how = match (dfmt, nfmt) { (10, 0) => How::Bytes4, (10, 9) => How::Srgb4, (1, 0) => How::Byte1, (12, 7) => How::Half4, (14, 7) => How::Float4, (35.., 0) => How::Block, _ => How::Other };
            let l = Level { at, w, h, pitch, img, ok: true, wok: true, flat: linear(tiling), bytes, xs: std::array::from_fn(|i| part(i as u64, 0)), ys: std::array::from_fn(|i| part(0, i as u64)), how };
            let mut g = Guest::new();
            let sampler = Sampler::new(&[2 | 2 << 3, 0, 0, 0]);
            let (u, v): ([u32; 64], [u32; 64]) = (std::array::from_fn(|i| (i as f32 * 0.019 - 0.1).to_bits()), std::array::from_fn(|i| ((i * 7 % 64) as f32 * 0.018 - 0.07).to_bits()));
            for smooth in [false, true] { if let Some(all) = l.sample_all(&sampler, &u, &v, !0, smooth) { for i in 0..64 {
                let one = l.sample(&mut g, &sampler, f32::from_bits(u[i]), f32::from_bits(v[i]), smooth);
                for k in 0..4 { assert!((f32::from_bits(all[k][i]) - f32::from_bits(one[k])).abs() < 1e-5, "format {dfmt} layout {tiling} lane {i}"); }
            } } else { assert!(dfmt != 10); } }
            for y in 0..24 { for x in 0..40 {
                let mut q = [0f32; 4];
                _mm_storeu_ps(q.as_mut_ptr(), l.quick(&mut g, x, y));
                let t = l.texel(&mut g, x, y).map(f32::from_bits);
                for k in 0..4 { assert!((q[k] - t[k]).abs() <= 1e-6 || q[k].to_bits() == t[k].to_bits(), "format {dfmt} layout {tiling} at {x},{y}: {q:?} {t:?}"); }
            } }
        } }
    } }
    #[test]
    fn tiles_are_bijective() { for m in [9, 13] { for n in [1u64, 2, 4, 8] {
        let mut s: Vec<u64> = (0..256).map(|i| offset(m, i % 16, i / 16, 16, n)).collect(); s.sort();
        assert!(s.iter().enumerate().all(|(i, o)| *o == i as u64 * n));
    } } }
    #[test]
    fn macro_tiles_are_bijective() { for m in [10, 14] { for n in [1u64, 2, 4, 8, 16] {
        let (w, h) = (macro_size(n).0 * 3, macro_size(n).1 * 2);
        let mut s: Vec<u64> = (0..w * h).map(|i| offset(m, i % w, i / w, w, n)).collect(); s.sort();
        assert!(s.iter().enumerate().all(|(i, o)| *o == i as u64 * n), "layout {m}, {n} bytes");
    } } }
    #[test]
    fn macro_copy_matches_offset() { for m in [9, 10, 13, 14] { for n in [1u64, 2, 4, 8, 16] {
        for (w, h, cw, ch) in [(macro_size(n).0 * 2, macro_size(n).1 * 2 + 8, macro_size(n).0 * 2 - 3, macro_size(n).1 * 2 + 3), (1920u64.next_multiple_of(macro_size(n).0), 1080, 1920, 1080)] {
            let mut mem: Vec<u8> = (0..w * (h + macro_size(n).1) * n).map(|i| (i * 7 + i / 251) as u8).collect();
            let mut rows = vec![0u8; (w * h * n) as usize];
            unsafe { copy(m, mem.as_ptr() as u64, w, n, cw, ch, rows.as_mut_ptr(), (w * n) as usize, false); }
            for y in 0..ch { for x in 0..cw { for k in 0..n {
                assert_eq!(rows[((y * w + x) * n + k) as usize], mem[(offset(m, x, y, w, n) + k) as usize], "layout {m}, {n} bytes, {x},{y}");
            } } }
            let before = mem.clone();
            unsafe { copy(m, mem.as_mut_ptr() as u64, w, n, cw, ch, rows.as_mut_ptr(), (w * n) as usize, true); }
            assert!(mem == before, "layout {m}, {n} bytes: writing back changed memory");
        }
    } } }
}
