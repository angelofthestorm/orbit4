#![windows_subsystem = "windows"]
#![allow(clippy::missing_safety_doc)]
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::Instant;

const MAGIC: &[u8; 8] = b"ORBIT4PK";
#[path = "../icons.rs"]
#[allow(dead_code)]
mod icons;

type H = *mut c_void;
type WndProc = unsafe extern "system" fn(H, u32, usize, isize) -> isize;
type List = Vec<(String, &'static [u8])>;

#[repr(C)]
struct WndClass { style: u32, proc_: WndProc, extra: [i32; 2], inst: H, icon: H, cursor: H, brush: H, menu: *const u16, name: *const u16 }
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Rect { l: i32, t: i32, r: i32, b: i32 }
#[repr(C)]
struct BrowseInfo { owner: H, root: H, display: *mut u16, title: *const u16, flags: u32, cb: H, lp: isize, image: i32 }
#[repr(C)]
struct GdipStart { version: u32, debug: H, no_thread: i32, no_codecs: i32 }
#[repr(C)]
struct BitmapInfo { size: u32, w: i32, h: i32, planes: u16, bits: u16, rest: [u32; 7] }
#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

#[link(name = "user32")]
extern "system" {
    fn RegisterClassW(c: *const WndClass) -> u16;
    fn CreateWindowExW(ex: u32, class: *const u16, title: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: H, menu: H, inst: H, p: H) -> H;
    fn DefWindowProcW(h: H, m: u32, w: usize, l: isize) -> isize;
    fn GetMessageW(m: *mut [u64; 6], h: H, a: u32, b: u32) -> i32;
    fn DispatchMessageW(m: *const [u64; 6]) -> isize;
    fn PostQuitMessage(code: i32);
    fn DestroyWindow(h: H) -> i32;
    fn LoadCursorW(i: H, n: usize) -> H;
    fn LoadIconW(i: H, n: usize) -> H;
    fn SetCursor(c: H) -> H;
    fn ShowWindow(h: H, c: i32) -> i32;
    fn InvalidateRect(h: H, r: *const Rect, erase: i32) -> i32;
    fn BeginPaint(h: H, p: *mut [u8; 80]) -> H;
    fn EndPaint(h: H, p: *const [u8; 80]) -> i32;
    fn SetTimer(h: H, id: usize, ms: u32, f: H) -> usize;
    fn DrawTextW(dc: H, s: *const u16, n: i32, r: *mut Rect, fmt: u32) -> i32;
    fn MessageBoxW(h: H, text: *const u16, cap: *const u16, t: u32) -> i32;
    fn GetDpiForWindow(h: H) -> u32;
    fn SetProcessDpiAwarenessContext(c: isize) -> i32;
    fn AdjustWindowRectExForDpi(r: *mut Rect, style: u32, menu: i32, ex: u32, dpi: u32) -> i32;
    fn SetWindowPos(h: H, after: H, x: i32, y: i32, w: i32, cy: i32, f: u32) -> i32;
    fn SystemParametersInfoW(a: u32, n: u32, p: *mut Rect, f: u32) -> i32;
}
#[link(name = "gdi32")]
extern "system" {
    fn CreateCompatibleDC(dc: H) -> H;
    fn CreateDIBSection(dc: H, i: *const BitmapInfo, usage: u32, bits: *mut *mut u32, sec: H, off: u32) -> H;
    fn SelectObject(dc: H, o: H) -> H;
    fn BitBlt(dc: H, x: i32, y: i32, w: i32, h: i32, src: H, sx: i32, sy: i32, op: u32) -> i32;
    fn DeleteObject(o: H) -> i32;
    fn CreateFontW(h: i32, w: i32, esc: i32, ori: i32, weight: i32, it: u32, ul: u32, so: u32, cs: u32, op: u32, cp: u32, q: u32, pf: u32, face: *const u16) -> H;
    fn SetBkMode(dc: H, m: i32) -> i32;
    fn SetTextColor(dc: H, c: u32) -> u32;
    fn SetTextCharacterExtra(dc: H, n: i32) -> i32;
    fn GdiFlush() -> i32;
}
#[link(name = "shell32")]
extern "system" {
    fn SHBrowseForFolderW(b: *const BrowseInfo) -> H;
    fn SHGetPathFromIDListW(id: H, path: *mut u16) -> i32;
    fn SHGetKnownFolderPath(id: *const Guid, flags: u32, token: H, path: *mut *mut u16) -> i32;
    fn ShellExecuteW(h: H, op: *const u16, file: *const u16, params: *const u16, dir: *const u16, show: i32) -> H;
}
#[link(name = "ole32")]
extern "system" { fn CoInitializeEx(r: H, f: u32) -> i32; fn CoTaskMemFree(p: H); }
#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(n: *const u16) -> H;
    fn GetDiskFreeSpaceExW(dir: *const u16, free: *mut u64, total: *mut u64, all: *mut u64) -> i32;
}
#[link(name = "dwmapi")]
extern "system" { fn DwmSetWindowAttribute(h: H, a: u32, v: *const i32, n: u32) -> i32; }
#[link(name = "gdiplus")]
extern "system" {
    fn GdiplusStartup(token: *mut usize, input: *const GdipStart, out: H) -> i32;
    fn GdipCreateFromHDC(dc: H, g: *mut H) -> i32;
    fn GdipDeleteGraphics(g: H) -> i32;
    fn GdipSetSmoothingMode(g: H, m: i32) -> i32;
    fn GdipSetPixelOffsetMode(g: H, m: i32) -> i32;
    fn GdipCreateSolidFill(argb: u32, b: *mut H) -> i32;
    fn GdipDeleteBrush(b: H) -> i32;
    fn GdipFillEllipse(g: H, b: H, x: f32, y: f32, w: f32, h: f32) -> i32;
    fn GdipCreatePath(mode: i32, p: *mut H) -> i32;
    fn GdipAddPathArc(p: H, x: f32, y: f32, w: f32, h: f32, from: f32, sweep: f32) -> i32;
    fn GdipClosePathFigure(p: H) -> i32;
    fn GdipDeletePath(p: H) -> i32;
    fn GdipFillPath(g: H, b: H, p: H) -> i32;
    fn GdipDrawPath(g: H, pen: H, p: H) -> i32;
    fn GdipCreatePen1(argb: u32, w: f32, unit: i32, pen: *mut H) -> i32;
    fn GdipSetPenLineCap197819(pen: H, a: i32, b: i32, dash: i32) -> i32;
    fn GdipSetPenLineJoin(pen: H, j: i32) -> i32;
    fn GdipDeletePen(pen: H) -> i32;
    fn GdipDrawLines(g: H, pen: H, pts: *const [f32; 2], n: i32) -> i32;
}

const W: i32 = 920;
const HT: i32 = 580;
const SPLIT: i32 = 350;
const TEXT: u32 = 0xeef2fa;
const MUTED: u32 = 0x9fabc2;
const ACCENT: u32 = 0x4c8dff;
const GREEN: u32 = 0x48e28a;
const WARN: u32 = 0xf2c14e;
const ERR: u32 = 0xff7b72;
const STYLE: u32 = 0x00CA_0000;

static DONE: AtomicU32 = AtomicU32::new(0);
static RESULT: Mutex<Option<Result<(), String>>> = Mutex::new(None);

fn w(s: &str) -> Vec<u16> { s.encode_utf16().chain([0]).collect() }
fn message(h: H, text: &str, kind: u32) -> i32 { unsafe { MessageBoxW(h, w(text).as_ptr(), w("Orbit4").as_ptr(), kind) } }
fn ease(x: f32) -> f32 { let x = x.clamp(0.0, 1.0); x * x * (3.0 - 2.0 * x) }

fn files(dir: &Path, base: &Path, out: &mut Vec<(String, Vec<u8>)>) -> std::io::Result<()> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)?.map(|e| e.map(|e| e.path())).collect::<Result<_, _>>()?;
    entries.sort();
    for p in entries {
        if p.is_dir() {
            files(&p, base, out)?;
        } else {
            let name = p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            out.push((name, fs::read(&p)?));
        }
    }
    Ok(())
}

fn pack(folder: &Path, out: &Path) -> std::io::Result<()> {
    let mut list = Vec::new();
    files(folder, folder, &mut list)?;
    let mut data = Vec::new();
    for (name, body) in &list {
        data.extend_from_slice(&(name.len() as u32).to_le_bytes());
        data.extend_from_slice(&(body.len() as u32).to_le_bytes());
        data.extend_from_slice(name.as_bytes());
        data.extend_from_slice(body);
    }
    let mut exe = fs::read(std::env::current_exe()?)?;
    exe.extend_from_slice(&data);
    exe.extend_from_slice(&(data.len() as u64).to_le_bytes());
    exe.extend_from_slice(MAGIC);
    fs::write(out, exe)
}

fn unpack(exe: &'static [u8]) -> Option<List> {
    let end = exe.len().checked_sub(16)?;
    if &exe[end + 8..] != MAGIC {
        return None;
    }
    let len = u64::from_le_bytes(exe[end..end + 8].try_into().ok()?) as usize;
    let mut d = &exe[end.checked_sub(len)?..end];
    let mut list = Vec::new();
    while !d.is_empty() {
        let n = u32::from_le_bytes(d.get(..4)?.try_into().ok()?) as usize;
        let size = u32::from_le_bytes(d.get(4..8)?.try_into().ok()?) as usize;
        let name = std::str::from_utf8(d.get(8..8 + n)?).ok()?;
        if name.contains("..") || name.contains(':') || name.starts_with('/') {
            return None;
        }
        list.push((name.to_string(), d.get(8 + n..8 + n + size)?));
        d = &d[8 + n + size..];
    }
    Some(list)
}


fn installed(dir: &Path) -> bool { dir.join("Orbit4.exe").is_file() && dir.join("bin/orbit4.exe").is_file() }
fn target(folder: &Path) -> PathBuf { if installed(folder) { folder.to_path_buf() } else { folder.join("Orbit4") } }

fn ready(dir: &Path, list: &List) -> Result<(), String> {
    if dir.is_file() { return Err("A file named Orbit4 is in the way. Choose another folder.".into()); }
    if !installed(dir) {
        let ours = |n: &str| n == "firmware" || list.iter().any(|(f, _)| f.split('/').next().is_some_and(|t| t.eq_ignore_ascii_case(n)));
        let other = fs::read_dir(dir).is_ok_and(|d| d.flatten().any(|e| !ours(&e.file_name().to_string_lossy())));
        if other { return Err("This Orbit4 folder already holds other files. Choose another folder.".into()); }
    }
    for (name, _) in list.iter().filter(|(n, _)| n.ends_with(".exe")) {
        let p = dir.join(name);
        if p.exists() && fs::OpenOptions::new().write(true).open(&p).is_err() { return Err("Orbit4 is open or its files are protected. Close it, then try again.".into()); }
    }
    Ok(())
}

fn install(dir: &Path, list: &List) -> Result<(), String> {
    ready(dir, list)?;
    let fail = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::PermissionDenied => "Windows does not allow writing to this folder. Choose another one.".to_string(),
        _ => format!("The files could not be written: {e}"),
    };
    fs::create_dir_all(dir.join("firmware")).map_err(fail)?;
    let total: usize = list.iter().map(|f| f.1.len()).sum::<usize>().max(1);
    let mut n = 0;
    for (name, body) in list {
        let p = dir.join(name);
        if let Some(parent) = p.parent() { fs::create_dir_all(parent).map_err(fail)?; }
        fs::write(&p, body).map_err(fail)?;
        n += body.len();
        DONE.store((n as u64 * 1000 / total as u64) as u32, Relaxed);
    }
    Ok(())
}

fn known(id: Guid) -> Option<PathBuf> {
    unsafe {
        let mut p = null_mut();
        let ok = SHGetKnownFolderPath(&id, 0, null_mut(), &mut p) == 0;
        let path = (ok && !p.is_null()).then(|| { let n = (0..).take_while(|&i| *p.add(i) != 0).count(); PathBuf::from(String::from_utf16_lossy(std::slice::from_raw_parts(p, n))) });
        CoTaskMemFree(p as H);
        path
    }
}
fn pick_folder(h: H) -> Option<PathBuf> {
    let (t, mut name, mut path) = (w("Orbit4 gets its own folder inside the one you choose."), [0u16; 260], [0u16; 1024]);
    let b = BrowseInfo { owner: h, root: null_mut(), display: name.as_mut_ptr(), title: t.as_ptr(), flags: 0x41, cb: null_mut(), lp: 0, image: 0 };
    unsafe {
        let id = SHBrowseForFolderW(&b);
        if id.is_null() { return None; }
        let ok = SHGetPathFromIDListW(id, path.as_mut_ptr());
        CoTaskMemFree(id);
        (ok != 0).then(|| PathBuf::from(String::from_utf16_lossy(&path[..path.iter().position(|&c| c == 0).unwrap_or(0)])))
    }
}
fn free_space(p: &Path) -> Option<u64> {
    let (at, mut n) = (p.ancestors().find(|a| a.is_dir())?, 0);
    (unsafe { GetDiskFreeSpaceExW(w(&at.to_string_lossy()).as_ptr(), &mut n, null_mut(), null_mut()) } != 0).then_some(n)
}

struct Place { icon: &'static str, name: &'static str, folder: Option<PathBuf> }
#[derive(Clone, Copy, PartialEq)]
enum Page { Choose, Copy, Finish }
#[derive(Clone, Copy, PartialEq)]
enum Act { None, Pick(usize), Install, Close, Start, Folder }

struct App {
    hwnd: H, s: f32, list: &'static List, places: Vec<Place>, sel: usize, page: Page, since: Instant, born: Instant, hot: Act, hits: Vec<(Rect, Act)>,
    error: Option<String>, dir: PathBuf, update: bool, room: Option<u64>, shown: f32, dc: H, bmp: H, bits: *mut u32, back: Vec<u32>, size: (i32, i32), fonts: [H; 7],
}
static mut APP: *mut App = null_mut();

const F_BODY: usize = 0; const F_BOLD: usize = 1; const F_SMALL: usize = 2; const F_HEAD: usize = 3; const F_LOGO: usize = 4; const F_TINY: usize = 5; const F_BIG: usize = 6;

impl App {
    fn px(&self, v: f32) -> f32 { v * self.s }
    fn rect(&self, l: i32, t: i32, r: i32, b: i32) -> Rect { let f = |v: i32| (v as f32 * self.s).round() as i32; Rect { l: f(l), t: f(t), r: f(r), b: f(b) } }

    unsafe fn setup(&mut self) {
        for f in self.fonts { DeleteObject(f); }
        let make = |pt: f32, weight: i32, face: &str| CreateFontW(-(pt * self.s).round() as i32, 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, w(face).as_ptr());
        self.fonts = [make(15.0, 400, "Segoe UI"), make(16.0, 600, "Segoe UI"), make(13.0, 400, "Segoe UI"), make(27.0, 600, "Segoe UI"), make(50.0, 300, "Segoe UI Light"),
                      make(12.0, 600, "Segoe UI"), make(44.0, 300, "Segoe UI Light")];
        let (wd, ht) = ((W as f32 * self.s).round() as i32, (HT as f32 * self.s).round() as i32);
        self.size = (wd, ht);
        if self.dc.is_null() { self.dc = CreateCompatibleDC(null_mut()); }
        let info = BitmapInfo { size: 40, w: wd, h: -ht, planes: 1, bits: 32, rest: [0; 7] };
        let bmp = CreateDIBSection(self.dc, &info, 0, &mut self.bits, null_mut(), 0);
        SelectObject(self.dc, bmp);
        DeleteObject(self.bmp);
        self.bmp = bmp;
        self.back = sky(wd as usize, ht as usize, self.s);
    }

    fn choose(&mut self, i: usize) {
        if self.places[i].folder.is_none() || (i == self.places.len() - 1 && self.sel == i) {
            let Some(f) = pick_folder(self.hwnd) else { return };
            self.places[i].folder = Some(f);
        }
        self.sel = i;
        self.look();
    }
    fn look(&mut self) {
        self.dir = target(self.places[self.sel].folder.as_deref().unwrap_or(Path::new(".")));
        self.update = installed(&self.dir);
        self.room = free_space(&self.dir);
        self.error = None;
    }
    fn go(&mut self, a: Act) {
        match a {
            Act::Pick(i) => self.choose(i),
            Act::Install => {
                if let Err(e) = ready(&self.dir, self.list) { self.error = Some(e); return; }
                self.error = None;
                self.page = Page::Copy;
                self.since = Instant::now();
                self.shown = 0.0;
                DONE.store(0, Relaxed);
                let (dir, list) = (self.dir.clone(), self.list);
                std::thread::spawn(move || { let r = install(&dir, list); *RESULT.lock().unwrap() = Some(r); });
            }
            Act::Start => match Command::new(self.dir.join("Orbit4.exe")).current_dir(&self.dir).spawn() {
                Ok(_) => unsafe { DestroyWindow(self.hwnd); },
                Err(e) => { message(self.hwnd, &format!("Orbit4 could not be started: {e}"), 0x10); }
            },
            Act::Folder => unsafe { ShellExecuteW(self.hwnd, w("open").as_ptr(), w(&self.dir.to_string_lossy()).as_ptr(), null_mut(), null_mut(), 1); },
            Act::Close => unsafe { DestroyWindow(self.hwnd); },
            Act::None => {}
        }
    }
    fn tick(&mut self) {
        if self.page != Page::Copy { return; }
        let most = (self.since.elapsed().as_secs_f32() / 1.1).min(1.0);
        self.shown = (DONE.load(Relaxed) as f32 / 1000.0).min(ease(most));
        let mut r = RESULT.lock().unwrap();
        match &*r {
            Some(Err(e)) => { self.error = Some(e.clone()); self.page = Page::Choose; *r = None; }
            Some(Ok(())) if self.shown >= 1.0 => { self.page = Page::Finish; self.since = Instant::now(); *r = None; }
            _ => {}
        }
    }
    fn key(&mut self, k: usize) {
        match (self.page, k) {
            (Page::Choose, 0x26) if self.sel > 0 => { self.sel -= 1; self.look(); }
            (Page::Choose, 0x28) if self.sel + 1 < self.places.len() && self.places[self.sel + 1].folder.is_some() => { self.sel += 1; self.look(); }
            (Page::Choose, 0x0d) => self.go(Act::Install),
            (Page::Finish, 0x0d) => self.go(Act::Start),
            (Page::Choose | Page::Finish, 0x1b) => self.go(Act::Close),
            _ => {}
        }
    }

    unsafe fn text(&self, f: usize, s: &str, mut r: Rect, c: u32, fmt: u32) {
        SelectObject(self.dc, self.fonts[f]);
        SetTextColor(self.dc, (c >> 16 & 0xff) | (c & 0xff00) | (c & 0xff) << 16);
        let t = w(s);
        DrawTextW(self.dc, t.as_ptr(), -1, &mut r, fmt | 0x800);
    }
    unsafe fn block(&self, g: H, r: Rect, rad: f32, fill: u32, line: u32, wd: f32) {
        let (mut p, d) = (null_mut(), self.px(rad) * 2.0);
        GdipCreatePath(0, &mut p);
        let (l, t, rr, b) = (r.l as f32 + 0.5, r.t as f32 + 0.5, r.r as f32 - 0.5, r.b as f32 - 0.5);
        for (x, y, a) in [(l, t, 180.0), (rr - d, t, 270.0), (rr - d, b - d, 0.0), (l, b - d, 90.0)] { GdipAddPathArc(p, x, y, d, d, a, 90.0); }
        GdipClosePathFigure(p);
        if fill >> 24 != 0 { let mut br = null_mut(); GdipCreateSolidFill(fill, &mut br); GdipFillPath(g, br, p); GdipDeleteBrush(br); }
        if line >> 24 != 0 { let mut pen = null_mut(); GdipCreatePen1(line, self.px(wd), 2, &mut pen); GdipDrawPath(g, pen, p); GdipDeletePen(pen); }
        GdipDeletePath(p);
    }
    unsafe fn dot(&self, g: H, x: f32, y: f32, r: f32, c: u32) { let mut b = null_mut(); GdipCreateSolidFill(c, &mut b); GdipFillEllipse(g, b, x - r, y - r, r * 2.0, r * 2.0); GdipDeleteBrush(b); }
    unsafe fn lines(&self, g: H, pts: &[[f32; 2]], c: u32, wd: f32) {
        if pts.len() < 2 { return; }
        let mut pen = null_mut();
        GdipCreatePen1(c, wd, 2, &mut pen);
        GdipSetPenLineCap197819(pen, 2, 2, 0);
        GdipSetPenLineJoin(pen, 2);
        GdipDrawLines(g, pen, pts.as_ptr(), pts.len() as i32);
        GdipDeletePen(pen);
    }
    unsafe fn button(&mut self, g: H, r: Rect, s: &str, a: Act, main: bool) {
        let hot = self.hot == a;
        let (fill, line) = if main { (if hot { 0xff6aa2ff } else { 0xff000000 | ACCENT }, 0) } else { (if hot { 0x40ffffff } else { 0x1cffffff }, 0x50ffffff) };
        self.block(g, r, 9.0, fill, line, 1.0);
        GdiFlush();
        self.text(F_BOLD, s, r, if main { 0xffffff } else { TEXT }, 0x25);
        self.hits.push((r, a));
    }

    unsafe fn orbit(&self, g: H) {
        let t = self.born.elapsed().as_secs_f32();
        let grow = ease(t / 1.4);
        let turn = t * 0.55;
        let (cx, cy, a, b) = (self.px(175.0), self.px(212.0), self.px(146.0), self.px(54.0));
        let at = |v: f32| { let (x, y, q) = (a * v.cos(), b * v.sin(), -0.17f32); [cx + x * q.cos() - y * q.sin(), cy + x * q.sin() + y * q.cos()] };
        let n = (120.0 * grow) as usize;
        let pts: Vec<[f32; 2]> = (0..=n).map(|i| at(i as f32 / 120.0 * std::f32::consts::TAU + turn * 0.2 - 2.4)).collect();
        self.lines(g, &pts, 0x303c8cff, self.px(6.0));
        self.lines(g, &pts, 0xc05aa0ff, self.px(1.6));
        for i in 0..4 {
            let k = ease(t * 1.6 - 0.9 - i as f32 * 0.35);
            if k <= 0.0 { continue; }
            let [x, y] = at(turn + i as f32 * std::f32::consts::FRAC_PI_2);
            for (r, c) in [(11.0, 0x18ffffff), (7.0, 0x38ffffff), (3.4, 0xffffffff)] { self.dot(g, x, y, self.px(r) * k, c); }
        }
    }

    unsafe fn paint(&mut self) {
        GdiFlush();
        std::ptr::copy_nonoverlapping(self.back.as_ptr(), self.bits, self.back.len());
        self.hits.clear();
        SetBkMode(self.dc, 1);
        let mut g = null_mut();
        GdipCreateFromHDC(self.dc, &mut g);
        GdipSetSmoothingMode(g, 4);
        GdipSetPixelOffsetMode(g, 4);
        self.orbit(g);
        GdiFlush();
        SetTextCharacterExtra(self.dc, self.px(7.0) as i32);
        self.text(F_LOGO, "ORBIT4", self.rect(-35, 170, SPLIT, 250), 0xffffff, 0x25);
        SetTextCharacterExtra(self.dc, 0);
        self.text(F_BODY, "The PS4 home menu, on your PC", self.rect(0, 296, SPLIT, 322), 0xc9d8f2, 0x25);
        self.text(F_SMALL, concat!("Version ", env!("CARGO_PKG_VERSION")), self.rect(24, HT - 40, SPLIT, HT - 16), 0x8195ba, 0x24);
        match self.page { Page::Choose => self.choose_page(g), Page::Copy => self.copy_page(g), Page::Finish => self.finish_page(g) }
        GdipDeleteGraphics(g);
    }

    unsafe fn choose_page(&mut self, g: H) {
        let (l, r) = (SPLIT + 40, W - 40);
        self.text(F_HEAD, "Where should Orbit4 go?", self.rect(l, 30, r, 70), TEXT, 0x24);
        self.text(F_BODY, "Orbit4 is portable. Everything stays in one folder.", self.rect(l, 72, r, 116), MUTED, 0x10);
        let mut y = 124;
        for i in 0..self.places.len() {
            let (rc, on, a) = (self.rect(l, y, r, y + 62), self.sel == i, Act::Pick(i));
            let hot = self.hot == a;
            self.block(g, rc, 10.0, if on { 0x553a78e0 } else if hot { 0x26ffffff } else { 0x12ffffff }, if on { 0xff000000 | ACCENT } else { 0x26ffffff }, if on { 1.8 } else { 1.0 });
            let (cx, cy) = (self.px((r - 26) as f32), self.px((y + 31) as f32));
            if on { self.dot(g, cx, cy, self.px(9.0), 0xff000000 | ACCENT); self.dot(g, cx, cy, self.px(3.6), 0xffffffff); } else { self.dot(g, cx, cy, self.px(9.0), 0x30ffffff); self.dot(g, cx, cy, self.px(7.6), 0xff1a2338); }
            GdiFlush();
            let p = &self.places[i];
            icons::draw(g, p.icon, self.px((l + 20) as f32), self.px((y + 19) as f32), self.px(24.0), if on { 0xffffff } else { 0x9db8ea });
            GdiFlush();
            let here = p.folder.as_deref().map(target);
            let has = here.as_deref().is_some_and(installed);
            self.text(F_BOLD, p.name, self.rect(l + 62, y + 9, r - 160, y + 32), TEXT, 0x24);
            if has { self.text(F_TINY, "Installed here", self.rect(r - 170, y + 9, r - 50, y + 32), GREEN, 0x26); }
            let path = here.map_or("Pick any folder on this PC".into(), |d| d.display().to_string());
            self.text(F_SMALL, &path, self.rect(l + 62, y + 32, r - 50, y + 53), MUTED, 0x4024);
            self.hits.push((rc, a));
            y += 70;
        }
        let full = self.dir.display().to_string();
        let synced = full.to_lowercase().contains("onedrive");
        let (note, c) = if let Some(e) = &self.error { (e.clone(), ERR) }
            else if synced { ("This folder syncs to OneDrive, so your firmware and games would be uploaded too.".into(), WARN) }
            else if let Some(n) = self.room {
                let gb = n as f64 / 1073741824.0;
                if gb < 2.0 { (format!("Only {gb:.1} GB free here. The PS4 firmware needs about 1.2 GB, plus your games."), WARN) }
                else if self.update { ("Your firmware, games, users and saved data are kept.".into(), GREEN) }
                else { (format!("{gb:.0} GB free. The PS4 firmware you add later needs about 1.2 GB."), MUTED) }
            } else { (String::new(), MUTED) };
        self.text(F_SMALL, &note, self.rect(l, y + 4, r, y + 44), c, 0x10);
        let (b, u) = (self.rect(r - 170, HT - 74, r, HT - 30), self.update);
        self.button(g, b, if u { "Update" } else { "Install" }, Act::Install, true);
        let b = self.rect(r - 290, HT - 74, r - 182, HT - 30);
        self.button(g, b, "Cancel", Act::Close, false);
    }

    unsafe fn copy_page(&mut self, g: H) {
        let (l, r) = (SPLIT + 40, W - 40);
        self.text(F_HEAD, if self.update { "Updating Orbit4" } else { "Installing Orbit4" }, self.rect(l, 150, r, 190), TEXT, 0x24);
        self.text(F_BIG, &format!("{:.0}%", self.shown * 100.0), self.rect(l, 200, r, 260), 0xffffff, 0x24);
        let bar = self.rect(l, 276, r, 288);
        self.block(g, bar, 6.0, 0x30ffffff, 0, 0.0);
        let wd = ((bar.r - bar.l) as f32 * self.shown) as i32;
        if wd > bar.b - bar.t { self.block(g, Rect { r: bar.l + wd, ..bar }, 6.0, 0xff000000 | ACCENT, 0, 0.0); }
        GdiFlush();
        self.text(F_SMALL, &self.dir.display().to_string(), self.rect(l, 300, r, 324), MUTED, 0x4024);
    }

    unsafe fn finish_page(&mut self, g: H) {
        let (l, r) = (SPLIT + 40, W - 40);
        let t = self.since.elapsed().as_secs_f32();
        let (cx, cy, k) = (self.px((l + 24) as f32), self.px(56.0), ease(t / 0.3));
        let z = ease((t - 0.05) / 0.6);
        self.dot(g, cx, cy, self.px(24.0 + 14.0 * z), ((90.0 * (1.0 - z)) as u32) << 24 | GREEN);
        self.dot(g, cx, cy, self.px(24.0) * k, 0xff000000 | GREEN);
        let (p, m) = ([[-10.0f32, 1.0], [-3.0, 8.0], [11.0, -7.0]], ease((t - 0.2) / 0.4));
        let at = |a: [f32; 2], b: [f32; 2], v: f32| [cx + self.px(a[0] + (b[0] - a[0]) * v), cy + self.px(a[1] + (b[1] - a[1]) * v)];
        if m > 0.0 {
            let mut v = vec![at(p[0], p[0], 0.0), at(p[0], p[1], (m * 3.0).min(1.0))];
            if m > 1.0 / 3.0 { v.push(at(p[1], p[2], (m * 3.0 - 1.0) / 2.0)); }
            self.lines(g, &v, 0xff06281a, self.px(4.4));
        }
        GdiFlush();
        self.text(F_HEAD, if self.update { "Orbit4 is up to date" } else { "Orbit4 is ready" }, self.rect(l + 64, 36, r, 76), TEXT, 0x24);
        self.text(F_BODY, "You can find it in this folder:", self.rect(l, 102, r, 126), MUTED, 0x24);
        let (rc, hot) = (self.rect(l, 130, r, 186), self.hot == Act::Folder);
        self.block(g, rc, 10.0, if hot { 0x703a78e0 } else { 0x553a78e0 }, 0xff000000 | ACCENT, 1.6);
        GdiFlush();
        icons::draw(g, icons::FOLDER, self.px((l + 18) as f32), self.px(146.0), self.px(24.0), 0xffffff);
        GdiFlush();
        let (one, two, friendly) = spot(&self.dir, &self.places);
        if two.is_empty() { self.text(F_BOLD, &one, self.rect(l + 58, 130, r - 12, 186), 0xffffff, 0x4024); }
        else {
            self.text(if friendly { F_BOLD } else { F_SMALL }, &one, self.rect(l + 58, 136, r - 12, 158), 0xffffff, 0x4024);
            self.text(F_SMALL, &two, self.rect(l + 58, 158, r - 12, 180), if friendly { 0xc9d8f2 } else { 0xffffff }, 0x4024);
        }
        self.hits.push((rc, Act::Folder));
        self.text(F_BODY, "What is inside:", self.rect(l, 206, r, 230), MUTED, 0x24);
        let rows = [(icons::PLAY, "Orbit4.exe", "Open this to start Orbit4"), (icons::CHIP, "firmware", "Put the decrypted dump from your own PS4 here"),
                    (icons::GAMEPAD, "games", "Drop .pkg files here while Orbit4 is open"), (icons::BOOK, "README.md", "The full setup guide")];
        for (i, (icon, name, what)) in rows.iter().enumerate() {
            let y = 236 + i as i32 * 54;
            self.block(g, self.rect(l, y, r, y + 47), 8.0, 0x12ffffff, 0, 0.0);
            GdiFlush();
            icons::draw(g, icon, self.px((l + 19) as f32), self.px(y as f32 + 12.5), self.px(22.0), 0x9db8ea);
            GdiFlush();
            self.text(F_BOLD, name, self.rect(l + 58, y, l + 170, y + 47), TEXT, 0x24);
            self.text(F_SMALL, what, self.rect(l + 170, y, r - 10, y + 47), MUTED, 0x24);
        }
        let b = self.rect(r - 170, HT - 74, r, HT - 30);
        self.button(g, b, "Start Orbit4", Act::Start, true);
        let b = self.rect(r - 326, HT - 74, r - 182, HT - 30);
        self.button(g, b, "Open folder", Act::Folder, false);
        let b = self.rect(l, HT - 74, l + 92, HT - 30);
        self.button(g, b, "Close", Act::Close, false);
    }
}

fn sky(wd: usize, ht: usize, s: f32) -> Vec<u32> {
    let mut seed = 0x2545_f491u32;
    let mut next = || { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; seed };
    let mut stars = vec![0f32; wd * ht];
    for _ in 0..260 {
        let (x, y, v) = (next() as usize % (wd - 2) + 1, next() as usize % (ht - 2) + 1, (next() % 1000) as f32 / 1000.0);
        let i = y * wd + x;
        stars[i] += v * v * 0.9;
        for j in [i - 1, i + 1, i - wd, i + wd] { stars[j] += v * v * 0.25; }
    }
    let (cx, rad, top, split) = (175.0 * s, 900.0 * s, 440.0 * s, SPLIT as f32 * s);
    let mut out = Vec::with_capacity(wd * ht);
    for y in 0..ht {
        for x in 0..wd {
            let (fx, fy) = (x as f32, y as f32);
            let d = ((fx - cx).powi(2) + (fy - top - rad).powi(2)).sqrt() - rad;
            let side = (-((fx - cx) / (250.0 * s)).powi(2)).exp();
            let v = 1.0 - fy / ht as f32 * 0.5;
            let mut c = if d > 0.0 { let k = stars[y * wd + x]; [0.02 * v + k, 0.045 * v + k, 0.13 * v + k] } else { [0.012, 0.025, 0.06] };
            let glow = if d > 0.0 { (-d / (52.0 * s)).exp() } else { (d / (12.0 * s)).exp() } * side;
            let edge = (-d.abs() / (2.2 * s)).exp() * side;
            let sun = (-((fx - cx).powi(2) + (fy - top).powi(2)) / (2.0 * (46.0 * s).powi(2))).exp() * if d > 0.0 { 0.75 } else { 0.18 };
            for (i, (a, b)) in [(0.12, 1.0), (0.5, 0.95), (1.0, 0.86)].into_iter().enumerate() { c[i] += glow * a * 0.85 + edge * b + sun * b; }
            if fx >= split { let k = 0.86; let p = [0.055, 0.07, 0.105]; for i in 0..3 { c[i] = c[i] * (1.0 - k) + p[i] * k; } }
            if (fx - split).abs() < 0.6 { for v in &mut c { *v += 0.1; } }
            let grain = (next() % 256) as f32 / 256.0;
            let q = |v: f32| ((v.clamp(0.0, 1.0) * 254.0) + grain) as u32;
            out.push(q(c[0]) << 16 | q(c[1]) << 8 | q(c[2]));
        }
    }
    out
}

unsafe extern "system" fn wndproc(h: H, m: u32, wp: usize, l: isize) -> isize {
    if APP.is_null() { return DefWindowProcW(h, m, wp, l); }
    let a = &mut *APP;
    let over = |a: &App| { let (x, y) = ((l & 0xffff) as i16 as i32, (l >> 16 & 0xffff) as i16 as i32); a.hits.iter().rev().find(|(r, _)| x >= r.l && x < r.r && y >= r.t && y < r.b).map_or(Act::None, |h| h.1) };
    match m {
        0x000f => {
            let mut ps = [0u8; 80];
            let dc = BeginPaint(h, &mut ps);
            a.paint();
            BitBlt(dc, 0, 0, a.size.0, a.size.1, a.dc, 0, 0, 0x00cc_0020);
            EndPaint(h, &ps);
        }
        0x0014 => return 1,
        0x0113 => { a.tick(); InvalidateRect(h, null_mut(), 0); }
        0x0200 => { a.hot = over(a); SetCursor(LoadCursorW(null_mut(), if a.hot == Act::None { 32512 } else { 32649 })); }
        0x0202 => { let act = over(a); a.go(act); }
        0x0100 => a.key(wp),
        0x0010 if a.page == Page::Copy => {}
        0x02e0 => {
            a.s = (wp & 0xffff) as f32 / 96.0;
            a.setup();
            let r = &*(l as *const Rect);
            SetWindowPos(h, null_mut(), r.l, r.t, r.r - r.l, r.b - r.t, 0x14);
        }
        0x0002 => PostQuitMessage(0),
        _ => return DefWindowProcW(h, m, wp, l),
    }
    0
}

fn spot(dir: &Path, places: &[Place]) -> (String, String, bool) {
    let path = dir.display().to_string();
    let known = places.iter().find(|p| p.folder.is_some() && p.folder.as_deref() == dir.parent()).map(|p| p.name);
    if let Some(n @ ("Desktop" | "Downloads")) = known { return (format!("{} your {n}, in the Orbit4 folder", if n == "Desktop" { "On" } else { "In" }), path, true); }
    let c: Vec<char> = path.chars().collect();
    if c.len() <= 48 { return (path, String::new(), false); }
    let cut = c.iter().enumerate().filter(|&(i, &x)| x == '\\' && i < 62).last().map_or(62.min(c.len()), |(i, _)| i + 1);
    (c[..cut].iter().collect(), c[cut..].iter().collect(), false)
}

fn places(me: &Path) -> Vec<Place> {
    let desktop = known(Guid(0xB4BFCC3A, 0xDB2C, 0x424C, [0xB0, 0x29, 0x7F, 0xE9, 0x9A, 0x87, 0xC6, 0x41]));
    let downloads = known(Guid(0x374DE290, 0x123F, 0x4565, [0x91, 0x64, 0x39, 0xC4, 0x92, 0x5E, 0x46, 0x7B]));
    let temp = fs::canonicalize(std::env::temp_dir()).unwrap_or_default();
    let here = (!fs::canonicalize(me).is_ok_and(|p| p.starts_with(&temp))).then(|| me.to_path_buf());
    let mut v: Vec<Place> = Vec::new();
    for (icon, name, folder) in [(icons::MONITOR, "Desktop", desktop), (icons::DOWNLOAD, "Downloads", downloads), (icons::FOLDER, "Same folder as this installer", here)] {
        if folder.as_ref().is_some_and(|f| f.is_dir() && !v.iter().any(|p| p.folder.as_ref() == Some(f))) { v.push(Place { icon, name, folder }); }
    }
    v.push(Place { icon: icons::MORE, name: "Another folder...", folder: None });
    v
}

unsafe fn window(me: &Path, list: &'static List) {
    SetProcessDpiAwarenessContext(-4);
    CoInitializeEx(null_mut(), 2);
    let mut token = 0;
    GdiplusStartup(&mut token, &GdipStart { version: 1, debug: null_mut(), no_thread: 0, no_codecs: 0 }, null_mut());
    let (inst, class) = (GetModuleHandleW(null_mut()), w("Orbit4Setup"));
    RegisterClassW(&WndClass { style: 0, proc_: wndproc, extra: [0; 2], inst, icon: LoadIconW(inst, 1), cursor: LoadCursorW(null_mut(), 32512), brush: null_mut(), menu: null_mut(), name: class.as_ptr() });
    let h = CreateWindowExW(0, class.as_ptr(), w("Orbit4 Setup").as_ptr(), STYLE, 0x8000_0000u32 as i32, 0x8000_0000u32 as i32, 400, 300, null_mut(), null_mut(), inst, null_mut());
    if h.is_null() { message(null_mut(), "The setup window could not be opened. Use the zip from the Releases page.", 0x10); return; }
    let dpi = GetDpiForWindow(h).max(96);
    let (dark, bar) = (1i32, 0x1a0f08i32);
    DwmSetWindowAttribute(h, 20, &dark, 4);
    DwmSetWindowAttribute(h, 35, &bar, 4);
    let places = places(me);
    let last = places.len() - 1;
    let has = |p: &Place| p.folder.as_deref().is_some_and(|f| installed(&target(f)));
    let sel = places.iter().position(has).or_else(|| places.iter().position(|p| p.folder.as_deref() == Some(me))).unwrap_or(0).min(last);
    let mut app = Box::new(App {
        hwnd: h, s: dpi as f32 / 96.0, list, places, sel, page: Page::Choose, since: Instant::now(), born: Instant::now(), hot: Act::None, hits: vec![],
        error: None, dir: PathBuf::new(), update: false, room: None, shown: 0.0, dc: null_mut(), bmp: null_mut(), bits: null_mut(), back: vec![], size: (0, 0), fonts: [null_mut(); 7],
    });
    app.setup();
    if app.places[sel].folder.is_some() { app.look(); }
    let mut r = Rect { l: 0, t: 0, r: app.size.0, b: app.size.1 };
    AdjustWindowRectExForDpi(&mut r, STYLE, 0, 0, dpi);
    let (wd, ht, mut area) = (r.r - r.l, r.b - r.t, Rect::default());
    SystemParametersInfoW(0x30, 0, &mut area, 0);
    SetWindowPos(h, null_mut(), (area.l + (area.r - area.l - wd) / 2).max(area.l), (area.t + (area.b - area.t - ht) / 2).max(area.t), wd, ht, 0x14);
    APP = Box::into_raw(app);
    ShowWindow(h, 1);
    SetTimer(h, 1, 15, null_mut());
    let mut msg = [0u64; 6];
    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 { DispatchMessageW(&msg); }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() == 3 && args[0] == "--pack" {
        if let Err(e) = pack(Path::new(&args[1]), Path::new(&args[2])) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    let quiet = args.iter().any(|a| a == "--quiet");
    let Ok(me) = std::env::current_exe() else { return };
    let exe: &'static [u8] = Box::leak(fs::read(&me).unwrap_or_default().into_boxed_slice());
    let Some(list) = unpack(exe) else {
        if !quiet { message(null_mut(), "This file is incomplete. Download it again.", 0x10); }
        std::process::exit(1);
    };
    let here = me.parent().unwrap_or(Path::new("."));
    if quiet {
        if let Err(e) = install(&target(here), &list) { eprintln!("{e}"); std::process::exit(1); }
        return;
    }
    unsafe { window(here, Box::leak(Box::new(list))); }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn says_where_it_is() {
        let at = |name, f: &str| Place { icon: "", name, folder: Some(f.into()) };
        let p = [at("Desktop", r"C:\Users\me\Desktop"), at("Downloads", r"D:\Get")];
        assert_eq!(spot(Path::new(r"C:\Users\me\Desktop\Orbit4"), &p).0, "On your Desktop, in the Orbit4 folder");
        assert_eq!(spot(Path::new(r"D:\Get\Orbit4"), &p), ("In your Downloads, in the Orbit4 folder".into(), r"D:\Get\Orbit4".into(), true));
        assert_eq!(spot(Path::new(r"E:\Orbit4"), &p), (r"E:\Orbit4".into(), String::new(), false));
        let long = format!(r"C:\{}\{}\Orbit4", "a".repeat(40), "b".repeat(40));
        let (one, two, _) = spot(Path::new(&long), &p);
        assert_eq!((one.len(), format!("{one}{two}")), (44, long));
    }
}
