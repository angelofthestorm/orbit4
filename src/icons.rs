use std::ffi::c_void;
use std::ptr::null_mut;

type H = *mut c_void;

#[link(name = "gdiplus")]
extern "system" {
    fn GdipCreatePath(mode: i32, p: *mut H) -> i32;
    fn GdipDeletePath(p: H) -> i32;
    fn GdipStartPathFigure(p: H) -> i32;
    fn GdipClosePathFigure(p: H) -> i32;
    fn GdipAddPathLine(p: H, x: f32, y: f32, x2: f32, y2: f32) -> i32;
    fn GdipAddPathBezier(p: H, x: f32, y: f32, x1: f32, y1: f32, x2: f32, y2: f32, x3: f32, y3: f32) -> i32;
    fn GdipAddPathArc(p: H, x: f32, y: f32, w: f32, h: f32, from: f32, sweep: f32) -> i32;
    fn GdipAddPathEllipse(p: H, x: f32, y: f32, w: f32, h: f32) -> i32;
    fn GdipFillPath(g: H, b: H, p: H) -> i32;
    fn GdipDrawPath(g: H, pen: H, p: H) -> i32;
    fn GdipCreatePen1(argb: u32, w: f32, unit: i32, pen: *mut H) -> i32;
    fn GdipSetPenLineCap197819(pen: H, a: i32, b: i32, dash: i32) -> i32;
    fn GdipSetPenLineJoin(pen: H, j: i32) -> i32;
    fn GdipDeletePen(pen: H) -> i32;
    fn GdipCreateSolidFill(argb: u32, b: *mut H) -> i32;
    fn GdipDeleteBrush(b: H) -> i32;
}

pub const LIBRARY: &str = "R 3.5 4 5 16 1 R 8.5 4 5 16 1 M 16.2 5.1 L 18.9 4.4 L 22 18.9 L 19.3 19.6 Z";
pub const SETTINGS: &str = "M 3.5 7 L 12.5 7 M 18.5 7 L 20.5 7 O 15.5 7 3 M 3.5 17 L 5.5 17 M 11.5 17 L 20.5 17 O 8.5 17 3";
pub const GAMEPAD: &str = "M 7.5 5.5 L 16.5 5.5 C 19 5.5 20.6 7.1 21 9.5 L 22 15.6 C 22.3 18.3 19.6 19.5 18 17.7 L 15.7 15 L 8.3 15 L 6 17.7 C 4.4 19.5 1.7 18.3 2 15.6 L 3 9.5 C 3.4 7.1 5 5.500 7.5 5.5 Z M 8.2 8.4 L 8.2 12 M 6.4 10.2 L 10 10.2 D 14.7 11.4 1.2 D 17.2 9 1.2";
pub const LOG: &str = "R 3 4 18 16 3 M 7 9 L 10 12 L 7 15 M 12.5 15 L 17 15";
pub const SEARCH: &str = "O 10.5 10.5 6.5 M 15.3 15.3 L 20.5 20.5";
pub const PLUS: &str = "M 12 5 L 12 19 M 5 12 L 19 12";
pub const GRID: &str = "R 4 4 6 6 1.5 R 14 4 6 6 1.5 R 4 14 6 6 1.5 R 14 14 6 6 1.5";
pub const LIST: &str = "M 9.5 6 L 20.5 6 M 9.5 12 L 20.5 12 M 9.5 18 L 20.5 18 D 4.7 6 1.4 D 4.7 12 1.4 D 4.7 18 1.4";
pub const SORT: &str = "M 7 4.5 L 7 19.5 M 3.5 16 L 7 19.5 L 10.5 16 M 17 19.5 L 17 4.5 M 13.5 8 L 17 4.5 L 20.5 8";
pub const PLAY: &str = "F M 7 6 C 7 4.4 8.6 3.5 10 4.3 L 19.4 10.3 C 20.7 11.1 20.7 12.9 19.4 13.7 L 10 19.7 C 8.6 20.5 7 19.6 7 18 Z";
pub const STOP: &str = "F R 5.5 5.5 13 13 3";
pub const DOWNLOAD: &str = "M 12 3.5 L 12 15 M 7 10.5 L 12 15.5 L 17 10.5 M 4 20 L 20 20";
pub const MORE: &str = "D 5 12 1.8 D 12 12 1.8 D 19 12 1.8";
pub const CLOSE: &str = "M 6 6 L 18 18 M 18 6 L 6 18";
pub const OPEN: &str = "M 14 4 L 20 4 L 20 10 M 20 4 L 11 13 M 18 14.5 L 18 18 C 18 19.1 17.1 20 16 20 L 6 20 C 4.9 20 4 19.1 4 18 L 4 8 C 4 6.9 4.9 6 6 6 L 9.5 6";
pub const WARNING: &str = "M 12 3.8 L 21.5 20 L 2.5 20 Z M 12 10 L 12 14 D 12 17 1.2";
pub const FOLDER: &str = "M 3 7 C 3 5.900 3.9 5 5 5 L 9.2 5 L 11.7 7.5 L 19 7.5 C 20.1 7.5 21 8.4 21 9.5 L 21 17 C 21 18.1 20.1 19 19 19 L 5 19 C 3.9 19 3 18.1 3 17 Z";
pub const CHIP: &str = "R 6 6 12 12 2 R 10 10 4 4 0.5 M 9.5 3 L 9.5 6 M 14.5 3 L 14.5 6 M 9.5 18 L 9.5 21 M 14.5 18 L 14.5 21 M 3 9.5 L 6 9.5 M 3 14.5 L 6 14.5 M 18 9.5 L 21 9.5 M 18 14.5 L 21 14.5";
pub const BOOK: &str = "M 12 6.5 C 10 5 7 4.5 3 4.5 L 3 18 C 7 18 10 18.500 12 20 C 14 18.5 17 18 21 18 L 21 4.5 C 17 4.5 14 5 12 6.5 Z M 12 6.5 L 12 20";
pub const MONITOR: &str = "R 3 4 18 12.5 2 M 12 16.5 L 12 20.5 M 8 20.5 L 16 20.5";

pub unsafe fn draw(g: H, icon: &str, x: f32, y: f32, size: f32, color: u32) {
    if g.is_null() { return; }
    let k = size / 24.0;
    let (mut lines, mut solid) = (null_mut(), null_mut());
    GdipCreatePath(0, &mut lines);
    GdipCreatePath(1, &mut solid);
    let mut words = icon.split_ascii_whitespace().peekable();
    let filled = words.next_if_eq(&"F").is_some();
    let main = if filled { solid } else { lines };
    let mut at = (0.0f32, 0.0f32);
    while let Some(op) = words.next() {
        let mut v = [0f32; 6];
        let mut n = 0;
        while let Some(f) = words.peek().and_then(|s| s.parse::<f32>().ok()) { if n < 6 { v[n] = f; n += 1; } words.next(); }
        let (px, py) = (|a: f32| x + a * k, |a: f32| y + a * k);
        match op {
            "M" => { GdipStartPathFigure(main); at = (v[0], v[1]); }
            "L" => { GdipAddPathLine(main, px(at.0), py(at.1), px(v[0]), py(v[1])); at = (v[0], v[1]); }
            "C" => { GdipAddPathBezier(main, px(at.0), py(at.1), px(v[0]), py(v[1]), px(v[2]), py(v[3]), px(v[4]), py(v[5])); at = (v[4], v[5]); }
            "Z" => { GdipClosePathFigure(main); }
            "O" | "D" => { GdipAddPathEllipse(if op == "D" { solid } else { main }, px(v[0] - v[2]), py(v[1] - v[2]), v[2] * 2.0 * k, v[2] * 2.0 * k); }
            "R" => {
                let [l, t, w, h, r, _] = v;
                let d = r * 2.0;
                GdipStartPathFigure(main);
                for (cx, cy, a) in [(l, t, 180.0), (l + w - d, t, 270.0), (l + w - d, t + h - d, 0.0), (l, t + h - d, 90.0)] { GdipAddPathArc(main, px(cx), py(cy), d * k, d * k, a, 90.0); }
                GdipClosePathFigure(main);
            }
            _ => {}
        }
    }
    let (mut pen, mut brush) = (null_mut(), null_mut());
    GdipCreatePen1(0xff00_0000 | color, (1.9 * k).max(1.3), 2, &mut pen);
    GdipSetPenLineCap197819(pen, 2, 2, 0);
    GdipSetPenLineJoin(pen, 2);
    GdipCreateSolidFill(0xff00_0000 | color, &mut brush);
    GdipFillPath(g, brush, solid);
    GdipDrawPath(g, pen, lines);
    GdipDeleteBrush(brush);
    GdipDeletePen(pen);
    GdipDeletePath(lines);
    GdipDeletePath(solid);
}

pub const ORBIT: &str = "M 2.32 16.31 L 2.25 16.08 L 2.24 15.82 L 2.29 15.53 L 2.40 15.23 L 2.57 14.90 L 2.80 14.56 L 3.08 14.20 L 3.42 13.82 L 3.82 13.44 L 4.26 13.05 L 4.75 12.65 M 17.33 7.05 L 17.96 6.95 L 18.54 6.88 L 19.09 6.85 L 19.60 6.84 L 20.06 6.87 L 20.46 6.93 L 20.82 7.02 L 21.12 7.15 L 21.37 7.30 L 21.55 7.48 L 21.68 7.69 M 21.68 7.69 L 21.76 7.95 L 21.76 8.25 L 21.68 8.57 L 21.53 8.92 L 21.31 9.29 L 21.02 9.68 L 20.66 10.09 L 20.23 10.52 L 19.74 10.95 L 19.19 11.40 L 18.59 11.85 L 17.93 12.30 L 17.24 12.74 L 16.50 13.19 L 15.72 13.62 L 14.92 14.04 L 14.10 14.45 L 13.26 14.83 L 12.41 15.20 L 11.56 15.54 L 10.71 15.85 L 9.87 16.14 L 9.05 16.39 L 8.25 16.61 L 7.48 16.79 L 6.74 16.94 L 6.04 17.05 L 5.39 17.12 L 4.79 17.16 L 4.24 17.15 L 3.76 17.10 L 3.33 17.02 L 2.97 16.90 L 2.68 16.74 L 2.46 16.54 L 2.32 16.31";

pub unsafe fn logo(g: H, x: f32, y: f32, size: f32) {
    draw(g, "D 12 12 5.6", x, y, size, 0x4c8dff);
    draw(g, ORBIT, x, y, size, 0xffffff);
}
