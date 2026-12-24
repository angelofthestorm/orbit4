use std::f32::consts::PI;
use std::sync::OnceLock;

struct Book { codes: Vec<(u16, u8)>, values: usize, bits: usize, longest: usize, lookup: Vec<(u16, u8)> }
struct Tables { unsigned: Vec<Book>, signed: Vec<Book>, spectrum: Vec<Book>, weights: [[i32; 32]; 8], curve: [i32; 48] }

const UNIT: [usize; 31] = [0, 2, 4, 6, 8, 10, 12, 14, 16, 20, 24, 28, 32, 40, 48, 56, 64, 72, 80, 88, 96, 112, 128, 144, 160, 176, 192, 208, 224, 240, 256];
const UNITS_OF_BAND: [usize; 19] = [0, 4, 8, 10, 12, 13, 14, 15, 16, 18, 20, 21, 22, 23, 24, 25, 26, 28, 30];
const RATES: [u32; 16] = [11025, 12000, 16000, 22050, 24000, 32000, 44100, 48000, 44100, 48000, 64000, 88200, 96000, 128000, 176400, 192000];
const POWER: [usize; 16] = [6, 6, 7, 7, 7, 8, 8, 8, 6, 6, 7, 7, 7, 8, 8, 8];
const MAX_BANDS: [usize; 16] = [8, 8, 12, 12, 12, 18, 18, 18, 8, 8, 12, 12, 12, 16, 16, 16];

static TABLES: OnceLock<Option<Tables>> = OnceLock::new();
fn tables() -> Option<&'static Tables> {
    TABLES.get_or_init(|| {
        let d = std::fs::read(crate::fs::resolve("/system/common/lib/libSceNgs2.sprx")?).ok()?;
        let t = read_tables(&d);
        if t.is_none() { crate::log!("sound: ATRAC9 tables not found in libSceNgs2.sprx; music stays silent"); }
        t
    }).as_ref()
}
fn read_tables(d: &[u8]) -> Option<Tables> {
    let steps: Vec<u8> = (1..=15).flat_map(|n| (2.0f32 / ((1u32 << n) - 1) as f32).to_le_bytes()).collect();
    let at = d.windows(steps.len()).position(|w| w == steps)?;
    let p = std::cell::Cell::new(at + 0x80);
    let book = |values: usize, bits: usize| -> Option<Book> {
        let (n, p0) = (1usize << (values * bits), p.get());
        let codes: Vec<(u16, u8)> = (0..n).map(|i| Some((u16::from_le_bytes(d.get(p0 + i * 4..p0 + i * 4 + 2)?.try_into().ok()?), d[p0 + i * 4 + 2]))).collect::<Option<_>>()?;
        p.set((p0 + n * 4).next_multiple_of(16));
        let longest = codes.iter().map(|c| c.1).max()? as usize;
        if !(1..=12).contains(&longest) { return None; }
        let mut lookup = vec![(0u16, 0u8); 1 << longest];
        for (v, (code, len)) in codes.iter().enumerate().filter(|(_, c)| c.1 != 0) {
            let shift = longest - *len as usize;
            for k in 0..1usize << shift { *lookup.get_mut((*code as usize) << shift | k)? = (v as u16, *len); }
        }
        if lookup.iter().any(|e| e.1 == 0) { return None; }
        Some(Book { codes, values, bits, longest, lookup })
    };
    let unsigned = (1..=6).map(|b| book(1, b)).collect::<Option<Vec<_>>>()?;
    let signed = (2..=5).map(|b| book(1, b)).collect::<Option<Vec<_>>>()?;
    let w = p.get();
    let mut weights = [[0; 32]; 8];
    for (i, row) in weights.iter_mut().enumerate() { for (j, v) in row.iter_mut().enumerate() { *v = *d.get(w + i * 0x30 + j)? as i32; } }
    p.set(w + 8 * 0x30);
    let mut spectrum = vec![];
    for _set in 0..2 { for bits in 2..=7 { for group in 0..4 {
        let values = match (bits, group) { (2, 0) => 2, (2, _) => 4, (3 | 4, _) => 2, _ => 1 };
        spectrum.push(book(values, bits)?);
    } } }
    let head: Vec<u8> = [1u32, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 4, 4, 5, 5, 6].iter().flat_map(|v| v.to_le_bytes()).collect();
    let c = d.windows(head.len()).position(|w| w == head)?;
    let curve = std::array::from_fn(|i| d[c + i * 4] as i32);
    Some(Tables { unsigned, signed, spectrum, weights, curve })
}

struct Bits<'a> { d: &'a [u8], at: usize }
impl Bits<'_> {
    fn peek(&self, n: usize) -> u32 {
        let mut v = 0u64;
        for i in 0..4 { v = v << 8 | *self.d.get(self.at / 8 + i).unwrap_or(&0) as u64; }
        (v >> (32 - self.at % 8 - n) & ((1 << n) - 1)) as u32
    }
    fn int(&mut self, n: usize) -> i32 { let v = self.peek(n); self.at += n; v as i32 }
    fn signed(&mut self, n: usize) -> i32 { sign(self.int(n), n) }
    fn bit(&mut self) -> bool { self.int(1) != 0 }
    fn code(&mut self, b: &Book) -> i32 { let (v, n) = b.lookup[self.peek(b.longest) as usize]; self.at += n as usize; v as i32 }
}
fn sign(v: i32, n: usize) -> i32 { v << (32 - n) >> (32 - n) }

#[derive(Clone, Copy, PartialEq)]
enum Kind { Mono, Stereo, Lfe }
#[derive(Clone)]
struct Channel { sf: [i32; 32], sf_prev: [i32; 32], spectrum: Vec<f32>, overlap: Vec<f32>, coded: usize }
impl Channel { fn new(n: usize) -> Self { Channel { sf: [0; 32], sf_prev: [0; 32], spectrum: vec![0.0; 256], overlap: vec![0.0; n], coded: 0 } } }
struct Block { kind: Kind, ch: Vec<Channel>, first: bool, reuse: bool, units: usize, stereo_unit: usize, ext: bool, ext_unit: usize, units_prev: usize, gradient: [i32; 32], mode: i32, boundary: usize, primary: usize }

pub struct Decoder {
    pub channels: usize, pub rate: u32, pub frame_samples: usize, pub frame_bytes: usize, pub frames: usize,
    pub left: usize, pub next: usize,
    rate_index: usize, blocks: Vec<Block>, cosine: Vec<f32>, window: Vec<f32>,
    pub extension: bool,
}
impl Decoder {
    pub fn new(config: &[u8]) -> Option<Self> {
        tables()?;
        let mut b = Bits { d: config, at: 0 };
        if b.int(8) != 0xfe { return None; }
        let rate_index = b.int(4) as usize;
        let kinds: &[Kind] = match b.int(3) { 0 => &[Kind::Mono], 1 => &[Kind::Mono; 2], 2 => &[Kind::Stereo], 3 => &[Kind::Stereo, Kind::Mono, Kind::Lfe, Kind::Stereo], 4 => &[Kind::Stereo, Kind::Mono, Kind::Lfe, Kind::Stereo, Kind::Stereo], 5 => &[Kind::Stereo; 2], _ => return None };
        if b.bit() { return None; }
        let frame_bytes = b.int(11) as usize + 1;
        let frames = 1 << b.int(2);
        let n = 1usize << POWER[rate_index];
        let blocks: Vec<Block> = kinds.iter().map(|k| Block { kind: *k, ch: vec![Channel::new(n); if *k == Kind::Stereo { 2 } else { 1 }], first: true, reuse: false, units: 0, stereo_unit: 0, ext: false, ext_unit: 0, units_prev: 0, gradient: [0; 32], mode: 0, boundary: 0, primary: 0 }).collect();
        let cosine = (0..n * n).map(|i| ((((2 * (i / n) + 1) * (2 * (i % n) + 1)) % (8 * n)) as f64 * std::f64::consts::PI / (4 * n) as f64).cos() as f32).collect();
        let w = |i: usize| ((((i as f32 + 0.5) / n as f32 - 0.5) * PI).sin() + 1.0) * 0.5;
        let window = (0..n).map(|i| w(i) / (w(i) * w(i) + w(n - 1 - i) * w(n - 1 - i))).collect();
        Some(Decoder { channels: blocks.iter().map(|b| b.ch.len()).sum(), rate: RATES[rate_index], frame_samples: n, frame_bytes, frames, left: frame_bytes * frames, next: 0, rate_index, blocks, cosine, window, extension: false })
    }
    pub fn frame(&mut self, data: &[u8], out: &mut Vec<f32>) -> Option<usize> {
        if data.len() < self.frame_bytes.min(self.left) { return None; }
        let (n, start) = (self.frame_samples, out.len());
        out.resize(start + n * self.channels, 0.0);
        let mut b = Bits { d: data, at: 0 };
        let mut c = 0;
        for bl in &mut self.blocks {
            bl.read(&mut b, self.rate_index)?;
            b.at = b.at.next_multiple_of(8);
            self.extension |= bl.ext;
            for ch in &mut bl.ch {
                let used = ch.spectrum[..n].iter().rposition(|v| *v != 0.0).map_or(0, |i| i + 1);
                let mut u = vec![0f32; n];
                for (row, x) in self.cosine.chunks_exact(n).zip(&ch.spectrum[..used]) { if *x != 0.0 { for (o, k) in u.iter_mut().zip(row) { *o += x * k; } } }
                for i in 0..n {
                    let now = if i < n / 2 { -u[n / 2 + i] } else { u[3 * n / 2 - 1 - i] };
                    let tail = if i < n / 2 { u[n / 2 - 1 - i] } else { u[i - n / 2] };
                    out[start + i * self.channels + c] = (now * self.window[i] + ch.overlap[i]) / 32768.0;
                    ch.overlap[i] = tail * self.window[n - 1 - i];
                }
                c += 1;
            }
        }
        self.next += 1;
        let took = if self.next == self.frames { self.next = 0; std::mem::replace(&mut self.left, self.frame_bytes * self.frames) } else { let t = b.at / 8; self.left = self.left.checked_sub(t)?; t };
        Some(took)
    }
}
impl Block {
    fn read(&mut self, b: &mut Bits, rate: usize) -> Option<()> {
        self.first = !b.bit();
        self.reuse = b.bit();
        if self.kind == Kind::Lfe {
            self.units = 2;
            let c = &mut self.ch[0];
            for i in 0..2 { c.sf[i] = b.int(5); }
            let precision = if self.reuse { 8 } else { 4 };
            c.spectrum.fill(0.0);
            for i in 0..2 { for k in UNIT[i]..UNIT[i + 1] { c.spectrum[k] = b.signed(precision + 1) as f32 * step(precision) * scale(c.sf[i]); } }
            return Some(());
        }
        if self.first && self.reuse { return None; }
        let least = if rate > 7 { 1 } else { 3 };
        if !self.reuse {
            let bands = b.int(4) as usize + least;
            if bands > MAX_BANDS[rate] { return None; }
            self.units = UNITS_OF_BAND[bands];
            self.stereo_unit = if self.kind == Kind::Stereo { *UNITS_OF_BAND.get(b.int(4) as usize + least)? } else { self.units };
            self.ext = b.bit();
            self.ext_unit = if self.ext { *UNITS_OF_BAND.get(b.int(4) as usize + least)? } else { self.units };
            if self.ext_unit < self.units || self.stereo_unit > self.units { return None; }
        }
        self.read_gradient(b)?;
        let mut flip = [false; 32];
        self.primary = 0;
        if self.kind == Kind::Stereo {
            self.primary = b.int(1) as usize;
            if b.bit() { for s in &mut flip[self.stereo_unit..self.units] { *s = b.bit(); } }
        }
        self.read_extension(b);
        for c in 0..self.ch.len() {
            self.ch[c].coded = if c == self.primary { self.units } else { self.stereo_unit };
            self.read_scale(b, c)?;
            self.read_spectrum(b, c, rate);
        }
        self.units_prev = if self.ext { self.ext_unit } else { self.units };
        if self.kind == Kind::Stereo {
            let (a, z) = self.ch.split_at_mut(1);
            let (from, to) = if self.primary == 0 { (&a[0], &mut z[0]) } else { (&z[0], &mut a[0]) };
            for i in self.stereo_unit..self.units { for k in UNIT[i]..UNIT[i + 1] { to.spectrum[k] = if flip[i] { -from.spectrum[k] } else { from.spectrum[k] }; } }
        }
        for c in &mut self.ch { for i in 0..self.units { let s = scale(c.sf[i]); for v in &mut c.spectrum[UNIT[i]..UNIT[i + 1]] { *v *= s; } } }
        Some(())
    }
    fn read_gradient(&mut self, b: &mut Bits) -> Option<()> {
        self.mode = b.int(2);
        let (from, to, low, high);
        if self.mode > 0 { (from, to) = (b.int(5) as usize, 31); (low, high) = (b.int(5), 31); }
        else { (from, to) = (b.int(6) as usize, b.int(6) as usize + 1); (low, high) = (b.int(5), b.int(5)); }
        self.boundary = b.int(4) as usize;
        if from >= 32 || to > 32 { return None; }
        for (i, g) in self.gradient.iter_mut().enumerate() { *g = if i < to { low } else { high }; }
        if to > from && high != low {
            let (n, span) = (to - from, (high - low).abs() - 1);
            for i in 0..n {
                let v = tables()?.curve[i * 48 / n] * span / 31 + 1;
                self.gradient[from + i] = if high > low { low + v } else { low - v };
            }
        }
        Some(())
    }
    fn read_extension(&mut self, b: &mut Bits) {
        if self.ext { b.at += if self.kind == Kind::Stereo { 2 } else { 1 }; }
        if b.bit() { b.at += 2; let n = b.int(5); b.at += n as usize; }
    }
    fn read_scale(&mut self, b: &mut Bits, c: usize) -> Option<()> {
        let t = tables()?;
        let n = self.ext_unit;
        let mode = b.int(2);
        let mut s = [0i32; 32];
        let (base, known) = if c == 0 || mode == 3 { (self.ch[c].sf_prev, self.units_prev) } else { (self.ch[0].sf, n) };
        let known = known.min(n);
        match (c, mode) {
            (_, 0) => {
                let w = &t.weights[b.int(3) as usize];
                let add = b.int(5);
                let bits = b.int(2) as usize + 3;
                s[0] = b.int(bits);
                for i in 1..n { s[i] = (s[i - 1] + b.code(&t.unsigned[bits - 1])) & ((1 << bits) - 1); }
                for i in 0..n { s[i] += add - w[i]; }
            }
            (0, 1) => {
                let bits = b.int(2) as usize + 2;
                let add = if bits < 5 { b.int(5) } else { 0 };
                for v in &mut s[..n] { *v = b.int(bits) + add; }
            }
            (0, 2) | (1, 1) | (1, 3) => {
                let bits = b.int(2) as usize + 2;
                for i in 0..known { s[i] = (base[i] + sign(b.code(&t.signed[bits - 2]), bits)) & 31; }
                for v in &mut s[known..n] { *v = b.int(5); }
            }
            _ => {
                let add = b.int(5) - 16;
                let bits = b.int(2) as usize + 1;
                s[0] = b.int(bits);
                for i in 1..known { s[i] = (s[i - 1] + b.code(&t.unsigned[bits - 1])) & ((1 << bits) - 1); }
                for i in 0..known { s[i] += add + base[i]; }
                for v in &mut s[known..n] { *v = b.int(5); }
            }
        }
        if s.iter().any(|v| !(0..32).contains(v)) { return None; }
        self.ch[c].sf = s;
        self.ch[c].sf_prev = s;
        Some(())
    }
    fn read_spectrum(&mut self, b: &mut Bits, c: usize, rate: usize) {
        let Some(t) = tables() else { return };
        let (units, coded) = (self.units, self.ch[c].coded);
        let sf = self.ch[c].sf;
        let mut extra = [0i32; 32];
        for i in 1..units {
            let d = sf[i] - sf[i - 1];
            if d > 1 { extra[i] += (d - 1).min(5); } else if d < -1 { extra[i - 1] += (-d - 1).min(5); }
        }
        let mut precision = [0i32; 32];
        for i in 0..units {
            let mut p = sf[i] - self.gradient[i];
            if self.mode != 0 { p += extra[i]; if p > 0 { p = match self.mode { 1 => p / 2, 2 => 3 * p / 8, _ => p / 4 }; } }
            precision[i] = p.max(1) + (i < self.boundary) as i32;
        }
        let fine: [i32; 32] = std::array::from_fn(|i| (precision[i] - 15).max(0));
        for p in &mut precision { *p = (*p).min(15); }
        let mut set = [0usize; 32];
        if coded > 1 && rate <= 7 {
            let next = |i: usize| if i + 1 < coded { sf[i + 1] } else { sf[coded - 1] };
            let average = if coded > 12 { (sf[..12].iter().sum::<i32>() + 6) / 12 } else { 0 };
            for i in 8..coded {
                let (p, q) = (sf[i - 1], next(i));
                let rise = sf[i] - p.min(q);
                if rise >= 3 || 2 * sf[i] - p - q >= 3 { set[i] = 1; }
                else if i >= 12 && rise >= 2 && sf[i] >= average - (UNIT[i + 1] - UNIT[i] == 16) as i32 { set[i] = 1; }
            }
        }
        let out = &mut self.ch[c].spectrum;
        out.fill(0.0);
        let huffman = if rate > 7 { 1 } else { 7 };
        for i in 0..coded {
            let (bits, s) = (precision[i] as usize + 1, step(precision[i] as usize));
            let (from, to) = (UNIT[i], UNIT[i + 1]);
            if bits <= huffman {
                let group = match to - from { 2 => 0, 4 => 1, 8 => 2, _ => 3 };
                let book = &t.spectrum[set[i] * 24 + (bits - 2) * 4 + group];
                for k in (from..to).step_by(book.values) {
                    let v = b.code(book);
                    for j in 0..book.values { out[k + j] = sign(v >> ((book.values - 1 - j) * book.bits), book.bits) as f32 * s; }
                }
            } else { for v in &mut out[from..to] { *v = b.signed(bits) as f32 * s; } }
        }
        for i in (0..coded).filter(|i| fine[*i] > 0) {
            for v in &mut out[UNIT[i]..UNIT[i + 1]] { *v += b.signed(fine[i] as usize + 1) as f32 * step(fine[i] as usize) / 65535.0; }
        }
    }
}
fn step(precision: usize) -> f32 { 2.0 / ((2u32 << precision) - 1) as f32 }
fn scale(sf: i32) -> f32 { 2f32.powi(sf - 15) }

pub fn file(path: &str) -> Option<Vec<u8>> {
    let d = std::fs::read(path).ok()?;
    let find = |n: &[u8]| d.windows(4).position(|w| w == n).map(|p| p + 8);
    let (f, a) = (find(b"fmt ")?, find(b"data")?);
    let mut dec = Decoder::new(&d[f + 0x2c..f + 0x30])?;
    crate::log!("{} channels, {} Hz, {} samples and {} bytes a frame", dec.channels, dec.rate, dec.frame_samples, dec.frame_bytes);
    let (mut out, mut at) = (vec![], a);
    while at < d.len() { match dec.frame(&d[at..], &mut out) { Some(n) => at += n, None => { crate::log!("stopped at byte {at:#x} of {:#x}", d.len()); break; } } }
    crate::log!("band extension: {}; codes in the first book: {}", dec.extension, tables()?.unsigned[0].codes.len());
    Some(out.iter().flat_map(|v| ((v * 32768.0).round().clamp(-32768.0, 32767.0) as i16).to_le_bytes()).collect())
}
