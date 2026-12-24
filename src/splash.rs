use crate::window::{H, SCREEN, W};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

pub static ON: AtomicBool = AtomicBool::new(false);
pub static READY: AtomicBool = AtomicBool::new(false);
const SYMBOL: u32 = 0xf8ea;
const HEIGHT: usize = 260;

pub fn start() {
    let Some((mask, w)) = crate::fs::resolve("/system/common/font2/PS4Icon.ttf").and_then(|p| std::fs::read(p).ok()).and_then(|d| outline(&d, SYMBOL)).map(|o| fill(&o, HEIGHT)) else {
        crate::log!("no startup logo: the icon font could not be read");
        return;
    };
    SCREEN.lock().unwrap().resize(W * H, 0);
    ON.store(true, Relaxed);
    std::thread::spawn(move || {
        while crate::shell::resting() { std::thread::sleep(Duration::from_millis(30)); }
        let began = Instant::now();
        let draw = |light: f32| {
            let light = light.clamp(0.0, 1.0);
            let mut s = SCREEN.lock().unwrap();
            let (x0, y0) = ((W - w) / 2, (H - HEIGHT) / 2);
            for y in 0..HEIGHT { for x in 0..w { s[(y0 + y) * W + x0 + x] = (mask[y * w + x] * light * 255.0 + 0.5) as u32 * 0x01_0101; } }
            drop(s);
            crate::window::refresh();
            std::thread::sleep(Duration::from_millis(16));
        };
        std::thread::sleep(Duration::from_millis(500));
        while began.elapsed().as_secs_f32() < 1.5 { draw(began.elapsed().as_secs_f32() - 0.5); }
        while !READY.load(Relaxed) || began.elapsed().as_secs_f32() < 4.0 { draw(1.0); std::thread::sleep(Duration::from_millis(50)); }
        let end = Instant::now();
        while end.elapsed().as_secs_f32() < 0.5 { draw(1.0 - end.elapsed().as_secs_f32() * 2.0); }
        draw(0.0);
        ON.store(false, Relaxed);
        crate::log!("startup logo shown for {:.1} seconds", began.elapsed().as_secs_f32());
    });
}

fn outline(d: &[u8], symbol: u32) -> Option<Vec<[f32; 4]>> {
    let u16_at = |o: usize| Some(u16::from_be_bytes(d.get(o..o + 2)?.try_into().ok()?) as usize);
    let i16_at = |o: usize| u16_at(o).map(|v| v as u16 as i16 as f32);
    let u32_at = |o: usize| Some(u32::from_be_bytes(d.get(o..o + 4)?.try_into().ok()?) as usize);
    let table = |name: &[u8]| (0..u16_at(4)?).map(|i| 12 + i * 16).find(|&e| d.get(e..e + 4) == Some(name)).and_then(|e| u32_at(e + 8));
    let cmap = table(b"cmap")?;
    let map = (0..u16_at(cmap + 2)?).filter_map(|i| Some(cmap + u32_at(cmap + 8 + i * 8)?)).find(|&m| u16_at(m) == Some(4))?;
    let segments = u16_at(map + 6)? / 2;
    let part = |which: usize, i: usize| u16_at(map + 14 + which * segments * 2 + if which > 0 { 2 } else { 0 } + i * 2);
    let ch = symbol as usize;
    let i = (0..segments).find(|&i| part(0, i).is_some_and(|e| ch <= e))?;
    let (first, delta, skip) = (part(1, i)?, part(2, i)?, part(3, i)?);
    if ch < first { return None; }
    let glyph = if skip == 0 { ch + delta & 0xffff } else { u16_at(map + 16 + 6 * segments + i * 2 + skip + (ch - first) * 2)? };
    let loca = table(b"loca")?;
    let at = table(b"glyf")? + if u16_at(table(b"head")? + 50)? == 0 { u16_at(loca + glyph * 2)? * 2 } else { u32_at(loca + glyph * 4)? };
    let contours = i16_at(at)?;
    if contours <= 0.0 { return None; }
    let contours = contours as usize;
    let ends: Vec<usize> = (0..contours).map(|i| u16_at(at + 10 + i * 2)).collect::<Option<_>>()?;
    let n = ends[contours - 1] + 1;
    let mut p = at + 10 + contours * 2;
    p += 2 + u16_at(p)?;
    let mut flags = vec![];
    while flags.len() < n {
        let f = *d.get(p)?;
        p += 1;
        flags.push(f);
        if f & 8 != 0 { for _ in 0..*d.get(p)? { flags.push(f); } p += 1; }
    }
    let mut axis = |short: u8, same: u8| -> Option<Vec<f32>> {
        let mut v = 0.0;
        flags[..n].iter().map(|f| {
            if f & short != 0 { let s = *d.get(p)? as f32; p += 1; v += if f & same != 0 { s } else { -s }; }
            else if f & same == 0 { v += i16_at(p)?; p += 2; }
            Some(v)
        }).collect()
    };
    let (xs, ys) = (axis(2, 16)?, axis(4, 32)?);
    let mut lines = vec![];
    let mut from = 0;
    for end in ends {
        let mut pts: Vec<(f32, f32, bool)> = vec![];
        for i in from..=end {
            let q = (xs[i], ys[i], flags[i] & 1 != 0);
            let b = if i == from { end } else { i - 1 };
            if !q.2 && flags[b] & 1 == 0 { pts.push(((xs[b] + q.0) / 2.0, (ys[b] + q.1) / 2.0, true)); }
            pts.push(q);
        }
        from = end + 1;
        let Some(s) = pts.iter().position(|q| q.2) else { continue };
        pts.rotate_left(s);
        pts.push(pts[0]);
        let mut i = 0;
        while i + 1 < pts.len() {
            let (a, b) = (pts[i], pts[i + 1]);
            if b.2 { lines.push([a.0, a.1, b.0, b.1]); i += 1; continue; }
            let c = pts[i + 2];
            let on = |t: f32| { let u = 1.0 - t; (u * u * a.0 + 2.0 * u * t * b.0 + t * t * c.0, u * u * a.1 + 2.0 * u * t * b.1 + t * t * c.1) };
            for k in 0..16 { let (m, n) = (on(k as f32 / 16.0), on((k + 1) as f32 / 16.0)); lines.push([m.0, m.1, n.0, n.1]); }
            i += 2;
        }
    }
    Some(lines)
}
fn fill(lines: &[[f32; 4]], height: usize) -> (Vec<f32>, usize) {
    const SUB: usize = 8;
    let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
    for l in lines { for k in 0..4 { lo[k & 1] = lo[k & 1].min(l[k]); hi[k & 1] = hi[k & 1].max(l[k]); } }
    let scale = height as f32 / (hi[1] - lo[1]);
    let w = ((hi[0] - lo[0]) * scale).ceil() as usize + 1;
    let mut out = vec![0f32; w * height];
    for row in 0..height * SUB {
        let y = hi[1] - (row as f32 + 0.5) / SUB as f32 / scale;
        let mut cross: Vec<(f32, i32)> = lines.iter().filter(|l| (l[1] <= y) != (l[3] <= y))
            .map(|l| ((l[0] + (y - l[1]) / (l[3] - l[1]) * (l[2] - l[0]) - lo[0]) * scale, if l[1] <= y { 1 } else { -1 })).collect();
        cross.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut wind = 0;
        for k in 0..cross.len().saturating_sub(1) {
            wind += cross[k].1;
            if wind == 0 { continue; }
            let (a, b) = (cross[k].0, cross[k + 1].0);
            for x in a as usize..=(b as usize).min(w - 1) { out[row / SUB * w + x] += (b.min(x as f32 + 1.0) - a.max(x as f32)).max(0.0) / SUB as f32; }
        }
    }
    for v in &mut out { *v = v.min(1.0); }
    (out, w)
}
