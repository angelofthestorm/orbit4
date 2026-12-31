#![windows_subsystem = "windows"]
#![allow(non_snake_case, clippy::missing_safety_doc)]
use std::ffi::c_void;
use std::io::{BufRead, Read};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::null_mut;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[path = "../icons.rs"]
#[allow(dead_code)]
mod icons;
#[path = "../crypto.rs"]
#[allow(dead_code)]
mod crypto;
#[path = "../pkg_keys.rs"]
#[allow(dead_code)]
mod pkg_keys;
#[path = "../update.rs"]
mod update;
#[path = "../inflate.rs"]
mod inflate;
#[path = "../pup.rs"]
#[allow(dead_code)]
mod pup;

type H = *mut c_void;
type WndProc = unsafe extern "system" fn(H, u32, usize, isize) -> isize;

#[repr(C)]
struct WndClass { style: u32, proc_: WndProc, extra: [i32; 2], inst: H, icon: H, cursor: H, brush: H, menu: *const u16, name: *const u16 }
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Rect { l: i32, t: i32, r: i32, b: i32 }
#[repr(C)]
struct TrackMouse { size: u32, flags: u32, hwnd: H, hover: u32 }
#[repr(C)]
struct OpenFile {
    size: u32, owner: H, inst: H, filter: *const u16, custom: *mut u16, ncustom: u32, index: u32, file: *mut u16, nfile: u32,
    title_out: *mut u16, ntitle_out: u32, dir: *const u16, title: *const u16, flags: u32, off: u16, ext_off: u16, def_ext: *const u16,
    data: isize, hook: H, template: *const u16, res: H, res2: u32, flags_ex: u32,
}
#[repr(C)]
struct BrowseInfo { owner: H, root: H, display: *mut u16, title: *const u16, flags: u32, cb: H, lp: isize, image: i32 }
#[repr(C)]
struct GdipStart { version: u32, debug: H, no_thread: i32, no_codecs: i32 }

#[repr(C)]
#[derive(Default)]
struct Placement { size: u32, flags: u32, show: u32, min: [i32; 2], max: [i32; 2], normal: Rect }

#[link(name = "user32")]
extern "system" {
    fn RegisterClassW(c: *const WndClass) -> u16;
    fn CreateWindowExW(ex: u32, class: *const u16, title: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: H, menu: H, inst: H, p: H) -> H;
    fn DefWindowProcW(h: H, m: u32, w: usize, l: isize) -> isize;
    fn GetMessageW(m: *mut [u64; 6], h: H, a: u32, b: u32) -> i32;
    fn TranslateMessage(m: *const [u64; 6]) -> i32;
    fn DispatchMessageW(m: *const [u64; 6]) -> isize;
    fn PostQuitMessage(code: i32);
    fn LoadCursorW(i: H, n: usize) -> H;
    fn LoadIconW(i: H, n: usize) -> H;
    fn LoadImageW(i: H, n: usize, kind: u32, w: i32, h: i32, flags: u32) -> H;
    fn DestroyIcon(i: H) -> i32;
    fn DrawIconEx(dc: H, x: i32, y: i32, icon: H, w: i32, h: i32, step: u32, brush: H, flags: u32) -> i32;
    fn SetCursor(c: H) -> H;
    fn ShowWindow(h: H, c: i32) -> i32;
    fn InvalidateRect(h: H, r: *const Rect, erase: i32) -> i32;
    fn GetClientRect(h: H, r: *mut Rect) -> i32;
    fn BeginPaint(h: H, p: *mut [u8; 80]) -> H;
    fn EndPaint(h: H, p: *const [u8; 80]) -> i32;
    fn SetTimer(h: H, id: usize, ms: u32, f: H) -> usize;
    fn FillRect(dc: H, r: *const Rect, brush: H) -> i32;
    fn DrawTextW(dc: H, s: *const u16, n: i32, r: *mut Rect, fmt: u32) -> i32;
    fn CreatePopupMenu() -> H;
    fn AppendMenuW(m: H, flags: u32, id: usize, s: *const u16) -> i32;
    fn TrackPopupMenu(m: H, flags: u32, x: i32, y: i32, res: i32, h: H, r: *const Rect) -> i32;
    fn DestroyMenu(m: H) -> i32;
    fn ClientToScreen(h: H, p: *mut [i32; 2]) -> i32;
    fn SetCapture(h: H) -> H;
    fn ReleaseCapture() -> i32;
    fn MessageBoxW(h: H, text: *const u16, cap: *const u16, t: u32) -> i32;
    fn GetDpiForWindow(h: H) -> u32;
    fn SetProcessDpiAwarenessContext(c: isize) -> i32;
    fn TrackMouseEvent(t: *mut TrackMouse) -> i32;
    fn GetKeyState(k: i32) -> i16;
    fn SetWindowPos(h: H, after: H, x: i32, y: i32, w: i32, cy: i32, f: u32) -> i32;
    fn SetFocus(h: H) -> H;
    fn GetWindowPlacement(h: H, p: *mut Placement) -> i32;
    fn SetWindowPlacement(h: H, p: *const Placement) -> i32;
}
#[link(name = "gdi32")]
extern "system" {
    fn CreateCompatibleDC(dc: H) -> H;
    fn CreateCompatibleBitmap(dc: H, w: i32, h: i32) -> H;
    fn SelectObject(dc: H, o: H) -> H;
    fn BitBlt(dc: H, x: i32, y: i32, w: i32, h: i32, src: H, sx: i32, sy: i32, op: u32) -> i32;
    fn DeleteObject(o: H) -> i32;
    fn DeleteDC(dc: H) -> i32;
    fn CreateFontW(h: i32, w: i32, esc: i32, ori: i32, weight: i32, it: u32, ul: u32, so: u32, cs: u32, op: u32, cp: u32, q: u32, pf: u32, face: *const u16) -> H;
    fn SetBkMode(dc: H, m: i32) -> i32;
    fn SetTextColor(dc: H, c: u32) -> u32;
    fn CreateSolidBrush(c: u32) -> H;
    fn GetTextExtentPoint32W(dc: H, s: *const u16, n: i32, size: *mut [i32; 2]) -> i32;
}
#[link(name = "comdlg32")]
extern "system" { fn GetOpenFileNameW(o: *mut OpenFile) -> i32; }
#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(h: H, op: *const u16, file: *const u16, params: *const u16, dir: *const u16, show: i32) -> H;
    fn SHBrowseForFolderW(b: *const BrowseInfo) -> H;
    fn DragAcceptFiles(h: H, yes: i32);
    fn DragQueryFileW(d: H, i: u32, s: *mut u16, n: u32) -> u32;
    fn DragFinish(d: H);
    fn SHGetPathFromIDListW(id: H, path: *mut u16) -> i32;
}
#[link(name = "ole32")]
extern "system" { fn CoInitializeEx(r: H, f: u32) -> i32; fn CoTaskMemFree(p: H); }
#[link(name = "kernel32")]
extern "system" {
    fn CreateJobObjectW(sa: H, name: *const u16) -> H;
    fn SetInformationJobObject(j: H, class: i32, info: *const u8, n: u32) -> i32;
    fn AssignProcessToJobObject(j: H, p: H) -> i32;
    fn TerminateJobObject(j: H, code: u32) -> i32;
    fn QueryInformationJobObject(j: H, class: i32, info: *mut u8, n: u32, got: *mut u32) -> i32;
    fn CloseHandle(h: H) -> i32;
    fn GetModuleHandleW(n: *const u16) -> H;
    fn GetLastError() -> u32;
}
#[link(name = "dwmapi")]
extern "system" { fn DwmSetWindowAttribute(h: H, a: u32, v: *const i32, n: u32) -> i32; }
#[link(name = "uxtheme", kind = "raw-dylib")]
extern "system" {
    #[link_ordinal(135)] fn SetPreferredAppMode(mode: i32) -> i32;
    #[link_ordinal(136)] fn FlushMenuThemes();
}
#[link(name = "gdiplus")]
extern "system" {
    fn GdiplusStartup(token: *mut usize, input: *const GdipStart, out: H) -> i32;
    fn GdipCreateBitmapFromFile(name: *const u16, img: *mut H) -> i32;
    fn GdipCreateFromHDC(dc: H, g: *mut H) -> i32;
    fn GdipDeleteGraphics(g: H) -> i32;
    fn GdipSetInterpolationMode(g: H, m: i32) -> i32;
    fn GdipSetSmoothingMode(g: H, m: i32) -> i32;
    fn GdipDrawImageRectI(g: H, img: H, x: i32, y: i32, w: i32, h: i32) -> i32;
    fn GdipCreateSolidFill(argb: u32, b: *mut H) -> i32;
    fn GdipSetPixelOffsetMode(g: H, m: i32) -> i32;
    fn GdipGetImageWidth(img: H, v: *mut u32) -> i32;
    fn GdipGetImageHeight(img: H, v: *mut u32) -> i32;
    fn GdipCreateBitmapFromScan0(w: i32, h: i32, stride: i32, format: i32, data: H, img: *mut H) -> i32;
    fn GdipGetImageGraphicsContext(img: H, g: *mut H) -> i32;
    fn GdipDisposeImage(img: H) -> i32;
    fn GdipCreatePath(mode: i32, p: *mut H) -> i32;
    fn GdipAddPathArcI(p: H, x: i32, y: i32, w: i32, h: i32, from: f32, sweep: f32) -> i32;
    fn GdipClosePathFigure(p: H) -> i32;
    fn GdipDeletePath(p: H) -> i32;
    fn GdipFillPath(g: H, b: H, p: H) -> i32;
    fn GdipDrawPath(g: H, pen: H, p: H) -> i32;
    fn GdipCreatePen1(argb: u32, w: f32, unit: i32, pen: *mut H) -> i32;
    fn GdipDeletePen(pen: H) -> i32;
    fn GdipCreateTexture(img: H, wrap: i32, b: *mut H) -> i32;
    fn GdipTranslateTextureTransform(b: H, x: f32, y: f32, order: i32) -> i32;
    fn GdipCreateLineBrushFromRectI(r: *const [i32; 4], a: u32, b: u32, mode: i32, wrap: i32, br: *mut H) -> i32;
    fn GdipDeleteBrush(b: H) -> i32;
}

fn w(s: &str) -> Vec<u16> { s.encode_utf16().chain([0]).collect() }
const fn rgb(c: u32) -> u32 { (c >> 16 & 0xff) | (c & 0xff00) | (c & 0xff) << 16 }

const BG: u32 = 0x10131a;
const PANEL: u32 = 0x171b24;
const BAR: u32 = 0x1d2230;
const SIDE: u32 = 0x0c0f15;
const HOVER: u32 = 0x232a3a;
const SELECT: u32 = 0x1f3d6e;
const LINE: u32 = 0x2a3142;
const TEXT: u32 = 0xe8ebf2;
const MUTED: u32 = 0x9aa3b5;
const DIM: u32 = 0x5d6577;
const ACCENT: u32 = 0x4c8dff;
const ERR: u32 = 0xff7b72;
const WARN: u32 = 0xf2c14e;
const OK: u32 = 0x56d364;

fn tested(id: &str) -> Option<Compat> {
    include_str!("../../COMPATIBILITY.md").lines().find_map(|l| {
        let c: Vec<&str> = l.split('|').map(str::trim).collect();
        if c.len() > 5 && c[2] == id { Compat::parse(c[4]) } else { None }
    })
}
#[derive(Clone, Copy, PartialEq)]
enum Compat { Playable, Ingame, Intro, Loadable, Nothing, Untested }
impl Compat {
    const ALL: [Compat; 6] = [Compat::Playable, Compat::Ingame, Compat::Intro, Compat::Loadable, Compat::Nothing, Compat::Untested];
    fn name(self) -> &'static str { ["Playable", "In game", "Intro", "Loadable", "Nothing", "Untested"][self as usize] }
    fn color(self) -> u32 { [OK, WARN, 0xf08c3a, 0x5aa9e6, ERR, DIM][self as usize] }
    fn parse(s: &str) -> Option<Compat> { Compat::ALL.into_iter().find(|c| c.name().replace(' ', "").eq_ignore_ascii_case(&s.replace(' ', ""))) }
}
struct Game {
    id: String, title: String, version: String, category: String, firmware: String, size: u64,
    icon: PathBuf, art: PathBuf, folder: PathBuf,
    broken: Option<String>,
}

fn sfo(path: &Path) -> Vec<(String, String)> {
    let Ok(b) = std::fs::read(path) else { return vec![] };
    if b.get(..4) != Some(b"\0PSF") || b.len() < 20 { return vec![]; }
    let u32_ = |o: usize| b.get(o..o + 4).map_or(0, |x| u32::from_le_bytes(x.try_into().unwrap())) as usize;
    let u16_ = |o: usize| b.get(o..o + 2).map_or(0, |x| u16::from_le_bytes(x.try_into().unwrap())) as usize;
    let (keys, data, n) = (u32_(8), u32_(12), u32_(16));
    let mut out = vec![];
    for i in 0..n.min(256) {
        let e = 20 + i * 16;
        let (ko, fmt, len, doff) = (u16_(e), u16_(e + 2), u32_(e + 4), u32_(e + 12));
        let Some(k) = b.get(keys + ko..) else { continue };
        let key = String::from_utf8_lossy(&k[..k.iter().position(|&c| c == 0).unwrap_or(0)]).into_owned();
        let Some(v) = b.get(data + doff..data + doff + len) else { continue };
        let val = if fmt == 0x404 { format!("{:#x}", u32_(data + doff)) } else { String::from_utf8_lossy(&v[..v.iter().position(|&c| c == 0).unwrap_or(v.len())]).into_owned() };
        out.push((key, val));
    }
    out
}
fn get<'a>(s: &'a [(String, String)], k: &str) -> Option<&'a str> { s.iter().find(|x| x.0 == k).map(|x| x.1.as_str()) }
fn bcd_version(v: u32) -> String { if v == 0 { return String::new(); } format!("{:x}.{:02x}", v >> 24, v >> 16 & 0xff) }
fn category(c: &str) -> &'static str {
    match c { "gd" => "Game", "gde" | "gdf" => "System App", "gda" => "System App", "gdc" | "gdd" => "Application", c if c.starts_with("gp") => "Game Update", "ac" => "Add-on", _ => "Application" }
}
fn dir_size(p: &Path) -> u64 {
    std::fs::read_dir(p).map(|r| r.flatten().map(|e| match e.file_type() { Ok(t) if t.is_dir() => dir_size(&e.path()), _ => e.metadata().map_or(0, |m| m.len()) }).sum()).unwrap_or(0)
}
fn firmware_version(fw: &Path) -> Option<String> {
    let b = std::fs::read(fw.join("system_ex/app/NPXS20001/eboot.bin")).ok()?;
    let rd = |o: usize| b.get(o..o + 4).map(|x| u32::from_le_bytes(x.try_into().unwrap()));
    b.windows(4).enumerate().filter(|(i, x)| *x == b"ORBI" && *i >= 8).find_map(|(i, _)| {
        let (size, v) = (rd(i - 8)?, rd(i + 8)?);
        let bcd = |d: u32| d >> 4 < 10 && d & 15 < 10;
        ((0x10..0x200).contains(&size) && v >> 24 != 0 && bcd(v >> 24) && bcd(v >> 16 & 0xff)).then(|| bcd_version(v))
    })
}
fn now() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) }
fn when(t: u64) -> String {
    if t == 0 { return "Never played".into(); }
    let d = now().saturating_sub(t);
    match d { 0..=59 => "Just now".into(), 60..=3599 => format!("{} min ago", d / 60), 3600..=86399 => format!("{} h ago", d / 3600),
              86400..=172799 => "Yesterday".into(), _ => format!("{} days ago", d / 86400) }
}
fn duration(s: u64) -> String {
    if s == 0 { return "—".into(); }
    if s < 60 { format!("{s} s") } else if s < 3600 { format!("{} min", s / 60) } else { format!("{} h {} min", s / 3600, s / 60 % 60) }
}
fn gb(b: u64) -> String { if b == 0 { "—".into() } else if b < 1 << 30 { format!("{:.0} MB", b as f64 / 1048576.0) } else { format!("{:.2} GB", b as f64 / 1073741824.0) } }

fn read_kv(p: &Path) -> Vec<(String, String)> {
    std::fs::read_to_string(p).unwrap_or_default().lines().filter_map(|l| l.split_once(' ').map(|(a, b)| (a.to_string(), b.to_string()))).collect()
}
fn write_kv(p: &Path, kv: &[(String, String)]) {
    if let Some(d) = p.parent() { let _ = std::fs::create_dir_all(d); }
    let _ = std::fs::write(p, kv.iter().map(|(k, v)| format!("{k} {v}\n")).collect::<String>());
}
fn set_kv(kv: &mut Vec<(String, String)>, k: &str, v: String) { match kv.iter_mut().find(|x| x.0 == k) { Some(x) => x.1 = v, None => kv.push((k.into(), v)) } }

#[derive(Clone, Copy, PartialEq)]
enum Page { Library, Settings, Controls, Log }
#[derive(Clone, Copy, PartialEq)]
enum Act { None, Nav(Page), Cmd(usize), Game(usize), Sort(usize), Search, LogTab(usize), Dismiss }
#[derive(Clone, Copy, PartialEq)]
enum Focus { Content, Search, On(Act) }
#[derive(Clone, Copy, PartialEq)]
enum Look { Primary, Plain, Quiet, Chosen }
#[derive(Clone, Copy, PartialEq)]
enum Task { Title, Install, Firmware, Update }
type Seen = Vec<(String, String)>;
struct Running { job: H, label: String, id: Option<String>, task: Task, start: Instant, readers: Arc<AtomicUsize> }
#[derive(Clone, Default)]
struct Prog { id: String, name: String, at: u32, of: u32, done: u64, total: u64, files: u32, count: u32, speed: f64, whole: f64, left: f64 }
struct Notice { text: String, bad: bool, button: Option<(&'static str, Act)>, since: Instant }

const C_INSTALL: usize = 100; const C_FIRMWARE: usize = 101; const C_FOLDER: usize = 102; const C_REFRESH: usize = 104;
const C_BOOT_MENU: usize = 110; const C_START: usize = 111; const C_STOP: usize = 112; const C_RESET: usize = 113; const C_STOP_INST: usize = 114;
const C_GPU: usize = 120; const C_SOFT: usize = 121; const C_COMPARE: usize = 122; const C_QUICK: usize = 123; const C_SHADERS: usize = 124; const C_PLAY: usize = 125;
const C_SAVES: usize = 130; const C_GAMES_DIR: usize = 131; const C_REGISTER: usize = 132; const C_FW_DIR: usize = 133; const C_DROP_DIR: usize = 134; const C_PUP: usize = 135;
const C_LOGFILE: usize = 140; const C_SHOTS: usize = 141;
const C_GRID: usize = 150; const C_LIST: usize = 151; const C_SORT: usize = 152; const C_MORE: usize = 153;
const C_OPEN_GAME: usize = 170; const C_COPY_ID: usize = 171; const C_FINISH: usize = 172; const C_UNINSTALL: usize = 173;
const C_COMPAT: usize = 180;
const C_UPDATE: usize = 190; const C_CHECK: usize = 191; const C_AUTO: usize = 192; const C_NEWS: usize = 193; const C_STOP_UPD: usize = 194;
const SORTS: [(usize, &str); 5] = [(1, "Name"), (7, "Last played"), (8, "Time played"), (6, "Size"), (9, "Status")];

struct App {
    drag: Option<(i32, i32)>,
    hwnd: H, s: f32, root: PathBuf, core: PathBuf, firmware: PathBuf, fw_version: Option<String>,
    games: Vec<Game>, view: Vec<usize>, sel: Option<usize>, scroll: i32, content_h: i32, sort: (usize, bool), grid: bool,
    page: Page, search: String, focus: Focus, hot: Act, hits: Vec<(Rect, Act)>, tracking: bool,
    log_tab: usize, log_scroll: i32, logfile: Vec<String>, log_pos: u64, log_len: u64,
    cfg: Vec<(String, String)>, played: Vec<(String, String)>, compat: Vec<(String, String)>,
    run: Option<Running>, stopped: bool, notice: Option<Notice>,
    inst: Option<Running>, inst_stopped: bool, queue: Vec<String>, auto: Seen, done: Seen, seen: Seen, ticks: u32,
    release: Option<update::Release>, up: Option<Running>, staged: Option<PathBuf>, up_lock: Option<update::Lock>, updates: bool, checking: bool,
    logo: H, fonts: [H; 6], gdip: bool, last_status: String, pics: Vec<((PathBuf, i32, i32), H)>,
}
const F_BODY: usize = 0; const F_BOLD: usize = 1; const F_MONO: usize = 2; const F_SMALL: usize = 3; const F_TITLE: usize = 4; const F_HEAD: usize = 5;

static CONSOLE: Mutex<Vec<String>> = Mutex::new(Vec::new());
static DIRTY: AtomicBool = AtomicBool::new(true);
static PROG: Mutex<Option<Prog>> = Mutex::new(None);
static INST_ERR: Mutex<Option<String>> = Mutex::new(None);
static RELIST: AtomicBool = AtomicBool::new(false);
static CHECKED: Mutex<Option<(Result<Option<update::Release>, String>, bool)>> = Mutex::new(None);
static FETCHED: Mutex<Option<Result<PathBuf, String>>> = Mutex::new(None);
static WANTED: AtomicBool = AtomicBool::new(false);
static COPIED: AtomicUsize = AtomicUsize::new(0);
fn say(s: &str) {
    let mut c = CONSOLE.lock().unwrap();
    for l in s.lines() { c.push(l.to_string()); }
    let n = c.len();
    if n > 5000 { c.drain(..n - 5000); }
    DIRTY.store(true, Relaxed);
}
fn heard(l: &str) {
    if l == "@finished" { COMPLETE.store(true, Relaxed); }
    else if l == "@update" { WANTED.store(true, Relaxed); }
    else if let Some(r) = l.strip_prefix("@package ") {
        let v: Vec<&str> = r.splitn(4, ' ').collect();
        if let [at, of, id, name] = v[..] {
            let mut p = PROG.lock().unwrap();
            let whole = p.as_ref().map_or(0.0, |p| p.whole);
            *p = Some(Prog { id: id.into(), name: name.into(), at: at.parse().unwrap_or(1), of: of.parse().unwrap_or(1), whole, left: -1.0, ..Default::default() });
        }
    } else if let Some(r) = l.strip_prefix("@progress ") {
        let v: Vec<f64> = r.split(' ').map(|x| x.parse().unwrap_or(0.0)).collect();
        if let (Some(p), 9) = (PROG.lock().unwrap().as_mut(), v.len()) {
            if p.total == 0 { RELIST.store(true, Relaxed); }
            (p.done, p.total, p.files, p.count, p.speed, p.whole, p.left) = (v[2] as u64, v[3] as u64, v[4] as u32, v[5] as u32, v[6], v[7], v[8]);
        }
    } else {
        if let Some(e) = l.trim().strip_prefix("error: ") { INST_ERR.lock().unwrap().get_or_insert(e.to_string()); }
        say(l);
    }
    DIRTY.store(true, Relaxed);
}

static mut APP: Option<App> = None;
#[allow(static_mut_refs)]
fn app() -> &'static mut App { unsafe { APP.as_mut().unwrap() } }

impl Running {
    fn ended(&self) -> bool {
        let mut info = [0u8; 48];
        unsafe { QueryInformationJobObject(self.job, 1, info.as_mut_ptr(), 48, null_mut()) == 0 || u32::from_le_bytes(info[40..44].try_into().unwrap()) == 0 }
    }
}
fn key(path: &str) -> String { path.replace(' ', "?") }
fn packages(dir: &Path, depth: u32, out: &mut Seen) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let (p, Ok(m)) = (e.path(), e.metadata()) else { continue };
        if m.is_dir() { if depth < 4 { packages(&p, depth + 1, out); } }
        else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("pkg")) {
            let t = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
            out.push((p.to_string_lossy().into_owned(), format!("{} {t}", m.len())));
        }
    }
}

impl App {
    fn px(&self, v: i32) -> i32 { (v as f32 * self.s).round() as i32 }
    fn fonts(&mut self) {
        unsafe { if !self.logo.is_null() { DestroyIcon(self.logo); } self.logo = LoadImageW(GetModuleHandleW(null_mut()), 1, 1, self.px(32), self.px(32), 0); }
        for f in self.fonts { if !f.is_null() { unsafe { DeleteObject(f); } } }
        let mk = |size: i32, weight: i32, face: &str| unsafe { CreateFontW(-size, 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, w(face).as_ptr()) };
        self.fonts = [mk(self.px(14), 400, "Segoe UI"), mk(self.px(14), 600, "Segoe UI"), mk(self.px(13), 400, "Consolas"),
                      mk(self.px(12), 400, "Segoe UI"), mk(self.px(24), 600, "Segoe UI"), mk(self.px(17), 600, "Segoe UI")];
    }
    fn setting(&self, k: &str) -> Option<&str> { get(&self.cfg, k) }
    fn set(&mut self, k: &str, v: &str) { set_kv(&mut self.cfg, k, v.into()); self.save_cfg(); }
    fn renderer(&self) -> &str { self.setting("renderer").unwrap_or("gpu") }
    fn compat_of(&self, g: &Game) -> Compat {
        if let Some(c) = get(&self.compat, &g.id).and_then(Compat::parse) { return c; }
        tested(&g.id).unwrap_or(Compat::Untested)
    }
    fn played(&self, id: &str) -> (u64, u64) {
        let v = get(&self.played, id).unwrap_or("0 0");
        let mut it = v.split(' ').map(|x| x.parse().unwrap_or(0));
        (it.next().unwrap_or(0), it.next().unwrap_or(0))
    }
    fn tell(&mut self, text: impl Into<String>, bad: bool, button: Option<(&'static str, Act)>) {
        let text = text.into();
        say(&format!("> {text}"));
        self.notice = Some(Notice { text, bad, button, since: Instant::now() });
        self.redraw();
    }

    fn refresh(&mut self) {
        let keep = self.selected().map(|g| g.id.clone());
        self.games.clear();
        for (_, p) in self.pics.drain(..) { if !p.is_null() { unsafe { GdipDisposeImage(p); } } }
        if self.fw_version.is_none() { self.fw_version = firmware_version(&self.firmware); }
        let fs = self.root.join("runtime/fs/user");
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(fs.join("app")).map(|r| r.flatten().map(|e| e.path()).filter(|p| p.join("eboot.bin").exists() || p.join("sce_sys/param.sfo").exists()).collect()).unwrap_or_default();
        dirs.sort();
        for d in dirs {
            let id = d.file_name().unwrap().to_string_lossy().into_owned();
            let meta = fs.join("appmeta").join(&id);
            let mut p = sfo(&meta.join("param.sfo"));
            if p.is_empty() { p = sfo(&d.join("sce_sys/param.sfo")); }
            let patch = sfo(&fs.join("patch").join(&id).join("sce_sys/param.sfo"));
            let version = get(&patch, "APP_VER").or(get(&p, "APP_VER")).unwrap_or("").to_string();
            let fwv = get(&patch, "SYSTEM_VER").or(get(&p, "SYSTEM_VER")).and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok()).map(bcd_version).unwrap_or_default();
            let find = |names: &[&str]| names.iter().flat_map(|n| [meta.join(n), d.join("sce_sys").join(n)]).find(|p| p.exists()).unwrap_or_default();
            self.games.push(Game {
                title: get(&p, "TITLE").unwrap_or(&id).to_string(), version, category: category(get(&p, "CATEGORY").unwrap_or("gd")).into(), firmware: fwv,
                size: dir_size(&d) + dir_size(&fs.join("patch").join(&id)), icon: find(&["icon0.png"]), art: find(&["pic1.png", "pic0.png"]),
                broken: broken(&fs, &id), folder: d, id,
            });
        }
        self.filter();
        self.sel = keep.and_then(|k| self.view.iter().position(|&g| self.games[g].id == k)).or(if self.view.is_empty() { None } else { Some(0) });
    }
    unsafe fn pic(&mut self, p: &Path, wd: i32, ht: i32) -> H {
        if !self.gdip || p.as_os_str().is_empty() || wd < 1 || ht < 1 { return null_mut(); }
        if let Some(x) = self.pics.iter().find(|x| x.0 .1 == wd && x.0 .2 == ht && x.0 .0 == p) { return x.1; }
        let (mut from, mut to, mut g) = (null_mut(), null_mut(), null_mut());
        if GdipCreateBitmapFromFile(w(&p.to_string_lossy()).as_ptr(), &mut from) == 0 && !from.is_null() {
            let (mut iw, mut ih) = (0u32, 0u32);
            GdipGetImageWidth(from, &mut iw); GdipGetImageHeight(from, &mut ih);
            if iw > 0 && ih > 0 && GdipCreateBitmapFromScan0(wd, ht, 0, 0x26200A, null_mut(), &mut to) == 0 && GdipGetImageGraphicsContext(to, &mut g) == 0 {
                GdipSetInterpolationMode(g, 7); GdipSetPixelOffsetMode(g, 4);
                let k = (wd as f64 / iw as f64).max(ht as f64 / ih as f64);
                let (dw, dh) = ((iw as f64 * k).ceil() as i32 + 2, (ih as f64 * k).ceil() as i32 + 2);
                GdipDrawImageRectI(g, from, (wd - dw) / 2, (ht - dh) / 2, dw, dh);
                GdipDeleteGraphics(g);
            }
            GdipDisposeImage(from);
        }
        self.pics.push(((p.to_path_buf(), wd, ht), to));
        to
    }
    fn filter(&mut self) {
        let keep = self.selected().map(|g| g.id.clone());
        let q = self.search.to_lowercase();
        let mut v: Vec<usize> = (0..self.games.len()).filter(|&i| q.is_empty() || self.games[i].title.to_lowercase().contains(&q) || self.games[i].id.to_lowercase().contains(&q)).collect();
        let (col, asc) = self.sort;
        let key = |g: &Game| -> String {
            match col {
                3 => g.version.clone(), 6 => format!("{:020}", g.size), 7 => format!("{:020}", self.played(&g.id).0), 8 => format!("{:020}", self.played(&g.id).1),
                9 => format!("{}", self.compat_of(g) as usize), _ => g.title.to_lowercase(),
            }
        };
        v.sort_by(|&a, &b| { let o = key(&self.games[a]).cmp(&key(&self.games[b])); (if asc { o } else { o.reverse() }).then_with(|| self.games[a].title.cmp(&self.games[b].title)) });
        self.view = v;
        self.sel = keep.and_then(|k| self.view.iter().position(|&g| self.games[g].id == k)).or(if self.view.is_empty() { None } else { Some(0) });
    }
    fn sort_by(&mut self, col: usize) {
        self.sort = if self.sort.0 == col { (col, !self.sort.1) } else { (col, !matches!(col, 6..=8)) };
        let v = format!("{} {}", self.sort.0, self.sort.1 as u8);
        self.set("sort", &v);
        self.filter();
    }
    fn selected(&self) -> Option<&Game> { self.sel.and_then(|i| self.view.get(i)).and_then(|&g| self.games.get(g)) }
    fn installing(&self, id: &str) -> Option<Prog> { if self.inst.is_none() { return None; } PROG.lock().unwrap().clone().filter(|p| p.id == id) }

    fn client(&self) -> Rect { let mut r = Rect::default(); unsafe { GetClientRect(self.hwnd, &mut r); } r }
    fn rail(&self) -> i32 { self.px(184) }
    fn head(&self) -> i32 { self.px(72) }
    fn jobs(&self) -> i32 { self.run.is_some() as i32 + self.inst.is_some() as i32 + self.up.is_some() as i32 }
    fn bar(&self) -> i32 { self.jobs() * self.px(62) }
    fn detail(&self) -> i32 { if self.page == Page::Library && self.selected().is_some() { self.px(316) } else { 0 } }
    fn area(&self) -> Rect { let c = self.client(); Rect { l: self.rail(), t: self.head(), r: c.r - self.detail(), b: c.b - self.bar() } }
    fn games_top(&self) -> i32 { self.area().t + self.px(112 + 24 + 36) }
    fn columns(&self) -> i32 { if !self.grid { return 1; } let a = self.area(); ((a.w() - self.px(48) + self.px(20)) / self.px(160 + 20)).max(1) }
    fn cell(&self, i: usize) -> Rect {
        let (a, n, i) = (self.area(), self.columns(), i as i32);
        if self.grid {
            let (gap, room) = (self.px(20), a.w() - self.px(48));
            let cw = ((room + gap) / n - gap).min(self.px(210));
            let (x, h) = (a.l + self.px(24) + i % n * (cw + gap), cw + self.px(58));
            let y = self.games_top() + i / n * (h + self.px(10)) - self.scroll;
            Rect { l: x, t: y, r: x + cw, b: y + h }
        } else {
            let y = self.games_top() + self.px(30) + i * self.px(60) - self.scroll;
            Rect { l: a.l + self.px(24), t: y, r: a.r - self.px(24), b: y + self.px(56) }
        }
    }
    fn max_scroll(&self) -> i32 { (self.content_h - self.area().h()).max(0) }
    fn ensure_visible(&mut self) {
        let Some(s) = self.sel else { return };
        let (a, r) = (self.area(), self.cell(s));
        if (s as i32) < self.columns() { self.scroll = 0; return; }
        if r.t < a.t + self.px(12) { self.scroll -= a.t + self.px(12) - r.t; }
        if r.b > a.b - self.px(12) { self.scroll += r.b - a.b + self.px(12); }
        self.scroll = self.scroll.max(0);
    }
    fn hit(&self, x: i32, y: i32) -> Act { self.hits.iter().rev().find(|h| h.0.has(x, y)).map_or(Act::None, |h| h.1) }
    fn rect_of(&self, act: Act) -> Rect { self.hits.iter().rev().find(|h| h.1 == act).map_or(Rect { l: self.rail(), t: self.head(), r: self.rail(), b: self.head() }, |h| h.0) }
    fn tab(&mut self, back: bool) {
        let mut l: Vec<Act> = vec![];
        let mut hits: Vec<&(Rect, Act)> = self.hits.iter().collect();
        hits.sort_by_key(|(r, _)| (r.l >= self.rail(), r.t, r.l));
        for (r, act) in hits {
            if !matches!(act, Act::None | Act::Game(_)) && self.hit((r.l + r.r) / 2, (r.t + r.b) / 2) == *act && !l.contains(act) { l.push(*act); }
        }
        if l.is_empty() { return; }
        let cur = match self.focus { Focus::On(a) => l.iter().position(|x| *x == a), Focus::Search => l.iter().position(|x| *x == Act::Search), _ => None };
        let n = l.len();
        let next = l[match (cur, back) { (Some(i), false) => (i + 1) % n, (Some(i), true) => (i + n - 1) % n, (None, false) => 0, (None, true) => n - 1 }];
        self.focus = if next == Act::Search { Focus::Search } else { Focus::On(next) };
    }
    fn enabled(&self, cmd: usize) -> bool {
        match cmd {
            C_START => self.run.is_none() && self.fw_version.is_some() && self.selected().is_some_and(|g| g.broken.is_none() && self.installing(&g.id).is_none()),
            C_BOOT_MENU => self.run.is_none() && self.fw_version.is_some(),
            C_STOP => self.run.as_ref().is_some_and(|r| r.task != Task::Firmware),
            C_STOP_INST => self.inst.is_some(),
            C_UPDATE => self.release.is_some() && self.up.is_none(),
            C_CHECK => self.updates && !self.checking && self.up.is_none(),
            C_AUTO => self.updates,
            C_INSTALL => self.run.as_ref().is_none_or(|r| r.task != Task::Firmware),
            C_FINISH => self.selected().is_some_and(|g| g.broken.is_some()) && self.inst.is_none(),
            C_FIRMWARE | C_PUP | C_RESET | C_REGISTER => self.run.is_none() && self.inst.is_none(),
            C_UNINSTALL => self.run.is_none() && self.inst.is_none() && self.selected().is_some(),
            _ => true,
        }
    }

    unsafe fn paint(&mut self, dc: H) {
        let c = self.client();
        let (wd, ht) = (c.r.max(1), c.b.max(1));
        let mem = CreateCompatibleDC(dc);
        let bmp = CreateCompatibleBitmap(dc, wd, ht);
        let old = SelectObject(mem, bmp);
        SetBkMode(mem, 1);
        let mut g = null_mut();
        if self.gdip { GdipCreateFromHDC(mem, &mut g); GdipSetInterpolationMode(g, 7); GdipSetSmoothingMode(g, 4); GdipSetPixelOffsetMode(g, 4); }
        let p = Pen { dc: mem, g };
        fill(mem, c, BG);
        self.hits.clear();
        match self.page { Page::Library => self.library(p), Page::Settings => self.settings(p), Page::Controls => self.controls(p), Page::Log => self.log(p) }
        let s = self.scroll.clamp(0, self.max_scroll());
        if s != self.scroll { self.scroll = s; self.redraw(); }
        let (ms, a) = (if self.page == Page::Log { 0 } else { self.max_scroll() }, self.area());
        if ms > 0 {
            let thumb = (a.h() * a.h() / (a.h() + ms)).max(self.px(30));
            let y = a.t + (a.h() - thumb) * self.scroll / ms;
            round(p, Rect { l: a.r - self.px(8), t: y + 2, r: a.r - self.px(3), b: y + thumb - 2 }, self.px(2), 0x3a4357);
        }
        self.side(p);
        self.activity(p);
        self.notice(p);
        if let Focus::On(act) = self.focus {
            if self.hits.iter().any(|h| h.1 == act) { let r = self.rect_of(act); ring(p, r.grow(self.px(2)), self.px(8), 0xffffff, self.px(2)); }
        }
        if !g.is_null() { GdipDeleteGraphics(g); }
        BitBlt(dc, 0, 0, wd, ht, mem, 0, 0, 0x00CC_0020);
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
    }
    unsafe fn button(&mut self, p: Pen, r: Rect, icon: &str, label: &str, act: Act, look: Look, on: bool) {
        let hot = on && self.hot == act;
        let (bg, fg) = match (look, on) {
            (_, false) => (Some(0x1a1f2a), DIM),
            (Look::Primary, _) => (Some(if hot { 0x3d7cf0 } else { 0x2c6be0 }), 0xffffff),
            (Look::Plain, _) => (Some(if hot { 0x323b50 } else { 0x252c3b }), TEXT),
            (Look::Chosen, _) => (Some(SELECT), 0xffffff),
            (Look::Quiet, _) => (hot.then_some(HOVER), if hot { TEXT } else { MUTED }),
        };
        if let Some(c) = bg { round(p, r, self.px(6), c); }
        let font = self.fonts[if look == Look::Quiet { F_BODY } else { F_BOLD }];
        let iw = if icon.is_empty() { 0 } else { self.px(18) };
        let gap = if icon.is_empty() || label.is_empty() { 0 } else { self.px(8) };
        let x = r.l + (r.w() - iw - gap - width(p.dc, font, label)).max(0) / 2;
        if !icon.is_empty() { mark(p, icon, Rect { r: x + iw, l: x, ..r }, iw, fg); }
        text(p.dc, font, label, Rect { l: x + iw + gap, r: r.r - self.px(4), ..r }, fg, 0);
        if on { self.hits.push((r, act)); }
    }
    unsafe fn header(&mut self, p: Pen, title: &str) {
        let c = self.client();
        let r = Rect { l: self.rail(), t: 0, r: c.r, b: self.head() };
        fill(p.dc, r, BG);
        self.hits.push((r, Act::None));
        text(p.dc, self.fonts[F_TITLE], title, Rect { l: r.l + self.px(24), ..r }, TEXT, 0);
    }
    unsafe fn side(&mut self, p: Pen) {
        let c = self.client();
        let r = Rect { l: 0, t: 0, r: self.rail(), b: c.b };
        fill(p.dc, r, SIDE);
        self.hits.push((r, Act::None));
        DrawIconEx(p.dc, self.px(16), (self.head() - self.px(32)) / 2, self.logo, self.px(32), self.px(32), 0, null_mut(), 3);
        text(p.dc, self.fonts[F_HEAD], "Orbit4", Rect { l: self.px(58), t: 0, r: r.r, b: self.head() }, TEXT, 0);
        for (i, (page, icon, name)) in [(Page::Library, icons::LIBRARY, "Library"), (Page::Settings, icons::SETTINGS, "Settings"), (Page::Controls, icons::GAMEPAD, "Controls"), (Page::Log, icons::LOG, "Log")].into_iter().enumerate() {
            let y = self.head() + i as i32 * self.px(44);
            let b = Rect { l: self.px(10), t: y, r: r.r - self.px(10), b: y + self.px(40) };
            let (now, hot) = (self.page == page, self.hot == Act::Nav(page));
            if now || hot { round(p, b, self.px(6), if now { 0x1c2434 } else { 0x161b26 }); }
            if now { round(p, Rect { l: b.l, t: b.t + self.px(10), r: b.l + self.px(3), b: b.b - self.px(10) }, self.px(1), ACCENT); }
            mark(p, icon, Rect { l: b.l + self.px(13), r: b.l + self.px(33), ..b }, self.px(20), if now { ACCENT } else { MUTED });
            text(p.dc, self.fonts[if now { F_BOLD } else { F_BODY }], name, Rect { l: b.l + self.px(42), ..b }, if now { TEXT } else { MUTED }, 0);
            self.hits.push((b, Act::Nav(page)));
        }
        if let (Some(v), true) = (self.release.as_ref().map(|r| r.version.clone()), self.up.is_none()) {
            self.button(p, Rect { l: self.px(10), t: c.b - self.px(112), r: r.r - self.px(10), b: c.b - self.px(72) }, icons::DOWNLOAD, &format!("Get {v}"), Act::Cmd(C_UPDATE), Look::Primary, true);
        }
        let f = Rect { l: self.px(22), t: c.b - self.px(56), r: r.r - self.px(8), b: c.b - self.px(34) };
        text(p.dc, self.fonts[F_SMALL], &match &self.fw_version { Some(v) => format!("PS4 firmware {v}"), None => "No firmware".into() }, f, if self.fw_version.is_some() { MUTED } else { WARN }, 0);
        text(p.dc, self.fonts[F_SMALL], &format!("Orbit4 {}", update::VERSION), Rect { t: f.b, b: f.b + self.px(20), ..f }, 0x7a8396, 0);
    }
    unsafe fn library(&mut self, p: Pen) {
        let a = self.area();
        let (l, r) = (a.l + self.px(24), a.r - self.px(24));
        let card = Rect { l, t: a.t - self.scroll, r, b: a.t - self.scroll + self.px(112) };
        gradient(p, card, self.px(10), 0x0a2f78, 0x1a62c4);
        let bw = self.px(132);
        let button = Rect { l: r - self.px(24) - bw, t: card.t + self.px(36), r: r - self.px(24), b: card.t + self.px(76) };
        let tx = Rect { l: l + self.px(24), t: card.t + self.px(26), r: button.l - self.px(12), b: card.t + self.px(54) };
        let line2 = Rect { t: tx.b, b: tx.b + self.px(26), ..tx };
        if self.fw_version.is_some() {
            text(p.dc, self.fonts[F_HEAD], "PS4 home menu", tx, 0xffffff, 0);
            let on = self.run.as_ref().is_some_and(|r| r.id.as_deref() == Some("NPXS20001"));
            let (last, _) = self.played("NPXS20001");
            text(p.dc, self.fonts[F_BODY], &if on { "Running now".to_string() } else if last == 0 { "Start the console, with your games on its home screen".into() } else { format!("Last started {}", when(last).to_lowercase()) }, line2, 0xd5e3fb, 0);
            let (act, label, ok) = if on { (C_STOP, "Stop", true) } else { (C_BOOT_MENU, "Start PS4", self.enabled(C_BOOT_MENU)) };
            let bg = if !ok { 0x3f6db8 } else if self.hot == Act::Cmd(act) { 0xffffff } else { 0xe9f0fc };
            round(p, button, self.px(6), bg);
            text(p.dc, self.fonts[F_BOLD], label, button, if ok { 0x0a2f78 } else { 0xc4d4ee }, 1);
            if ok { self.hits.push((button, Act::Cmd(act))); }
        } else {
            text(p.dc, self.fonts[F_HEAD], "Firmware needed", tx, 0xffffff, 0);
            text(p.dc, self.fonts[F_BODY], "Choose a decrypted dump of your console to begin", line2, 0xd5e3fb, 0);
            round(p, button, self.px(6), 0xe9f0fc);
            text(p.dc, self.fonts[F_BOLD], "Choose folder", button, 0x0a2f78, 1);
            self.hits.push((button, Act::Cmd(C_FIRMWARE)));
        }
        let gt = self.games_top() - self.scroll;
        let n = self.view.len();
        text(p.dc, self.fonts[F_HEAD], &if self.search.is_empty() { format!("Games  ({n})") } else { format!("Results for \u{201C}{}\u{201D}  ({n})", self.search) }, Rect { l, t: gt - self.px(36), r, b: gt - self.px(8) }, TEXT, 0);
        if n == 0 {
            let (m1, m2) = if self.search.is_empty() { ("No games yet", "Drop .pkg files or folders on this window, or choose Add games.") } else { ("Nothing found", "No installed game has that name or serial. Press Esc to clear the search.") };
            mark(p, if self.search.is_empty() { icons::GAMEPAD } else { icons::SEARCH }, Rect { l, t: gt + self.px(36), r, b: gt + self.px(84) }, self.px(44), DIM);
            text(p.dc, self.fonts[F_HEAD], m1, Rect { l, t: gt + self.px(92), r, b: gt + self.px(120) }, TEXT, 1);
            text(p.dc, self.fonts[F_BODY], m2, Rect { l, t: gt + self.px(122), r, b: gt + self.px(146) }, MUTED, 1);
        }
        let cols: [(usize, &str, i32); 5] = [(9, "Status", 116), (3, "Version", 74), (6, "Size", 84), (8, "Time played", 104), (7, "Last played", 116)];
        if !self.grid && n > 0 {
            let hr = Rect { l, t: gt, r, b: gt + self.px(28) };
            let mut x = r;
            let sorted = |c: usize| if self.sort.0 == c { if self.sort.1 { "  \u{25B4}" } else { "  \u{25BE}" } } else { "" };
            let mut heads = vec![];
            for (c, name, cw) in cols { if x - self.px(cw) < l + self.px(220) { continue; } heads.push((c, name.to_string() + sorted(c), Rect { l: x - self.px(cw), r: x, ..hr })); x -= self.px(cw); }
            heads.push((1, "Name".to_string() + sorted(1), Rect { l: l + self.px(64), r: x, ..hr }));
            for (c, s, q) in heads { text(p.dc, self.fonts[F_SMALL], &s, q, if self.hot == Act::Sort(c) { TEXT } else { MUTED }, 0); self.hits.push((q, Act::Sort(c))); }
            fill(p.dc, Rect { t: hr.b, b: hr.b + 1, ..hr }, LINE);
        }
        let mut bottom = gt + self.px(160);
        for i in 0..n {
            let r = self.cell(i);
            bottom = r.b;
            if r.b < a.t || r.t > a.b { continue; }
            let gm = &self.games[self.view[i]];
            let (id, title, icon, bad, version, size, compat) = (gm.id.clone(), gm.title.clone(), gm.icon.clone(), gm.broken.is_some(), gm.version.clone(), gm.size, self.compat_of(gm));
            let prog = self.installing(&id);
            let (sel, hot) = (self.sel == Some(i), self.hot == Act::Game(i));
            let running = self.run.as_ref().is_some_and(|r| r.id.as_deref() == Some(&id));
            let (last, secs) = self.played(&id);
            let (state, col) = if let Some(q) = &prog { (format!("Installing {:.0}%", (q.done as f64 / q.total.max(1) as f64 * 100.0).floor()), ACCENT) }
                else if bad { ("Not finished".to_string(), WARN) } else if running { ("Running".into(), OK) } else { (when(last), MUTED) };
            if self.grid {
                let isz = r.w();
                let cover = Rect { b: r.t + isz, ..r };
                if hot || sel { round(p, r.grow(self.px(6)), self.px(10), if sel { 0x1b2740 } else { 0x171c27 }); }
                let img = self.pic(&icon, isz, isz);
                if img.is_null() { round(p, cover, self.px(8), 0x1d2432); mark(p, icons::GAMEPAD, cover, self.px(44), DIM); } else { picture(p, img, cover, self.px(8)); }
                if prog.is_some() || bad {
                    shade(p, cover, self.px(8), 0xa8);
                    if let Some(q) = &prog {
                        text(p.dc, self.fonts[F_TITLE], &format!("{:.0}%", (q.done as f64 / q.total.max(1) as f64 * 100.0).floor()), cover, 0xffffff, 1);
                        self.meter(p, Rect { l: cover.l + self.px(14), t: cover.b - self.px(20), r: cover.r - self.px(14), b: cover.b - self.px(14) }, q.done as f64 / q.total.max(1) as f64);
                    } else { mark(p, icons::WARNING, cover, self.px(44), WARN); }
                }
                if sel { ring(p, cover, self.px(8), ACCENT, self.px(2)); }
                text(p.dc, self.fonts[F_BOLD], &title, Rect { t: cover.b + self.px(8), b: cover.b + self.px(30), ..r }, TEXT, 0);
                text(p.dc, self.fonts[F_SMALL], &state, Rect { t: cover.b + self.px(30), b: cover.b + self.px(50), ..r }, col, 0);
            } else {
                if hot || sel { round(p, r, self.px(8), if sel { 0x1b2740 } else { 0x171c27 }); }
                let ic = Rect { l: r.l + self.px(6), t: r.t + self.px(6), r: r.l + self.px(50), b: r.b - self.px(6) };
                let img = self.pic(&icon, ic.w(), ic.h());
                if img.is_null() { round(p, ic, self.px(5), 0x1d2432); mark(p, icons::GAMEPAD, ic, self.px(22), DIM); } else { picture(p, img, ic, self.px(5)); }
                let mut x = r.r;
                for (c, _, cw) in cols {
                    if x - self.px(cw) < l + self.px(220) { continue; }
                    let q = Rect { l: x - self.px(cw), r: x - self.px(8), ..r };
                    x -= self.px(cw);
                    let (s, k) = match c {
                        9 => if prog.is_some() || bad || running { (state.clone(), col) } else { (compat.name().into(), compat.color()) },
                        3 => (if version.is_empty() { "\u{2014}".into() } else { version.clone() }, MUTED), 6 => (gb(size), MUTED), 8 => (duration(secs), MUTED), _ => (when(last), MUTED),
                    };
                    text(p.dc, self.fonts[F_BODY], &s, q, if k == DIM { MUTED } else { k }, 0);
                }
                text(p.dc, self.fonts[F_BOLD], &title, Rect { l: r.l + self.px(64), r: x - self.px(10), ..r }, TEXT, 0);
            }
            self.hits.push((r, Act::Game(i)));
        }
        self.content_h = bottom + self.px(24) - a.t + self.scroll;
        self.header(p, "Library");
        let c = self.client();
        let (y0, y1) = (self.px(18), self.px(54));
        let add = Rect { l: c.r - self.px(24 + 126), t: y0, r: c.r - self.px(24), b: y1 };
        self.button(p, add, icons::PLUS, "Add games", Act::Cmd(C_INSTALL), Look::Primary, self.enabled(C_INSTALL));
        let list = Rect { l: add.l - self.px(12 + 36), r: add.l - self.px(12), ..add };
        let grid = Rect { l: list.l - self.px(38), r: list.l - self.px(2), ..add };
        let on = self.grid;
        self.button(p, grid, icons::GRID, "", Act::Cmd(C_GRID), if on { Look::Chosen } else { Look::Plain }, true);
        self.button(p, list, icons::LIST, "", Act::Cmd(C_LIST), if on { Look::Plain } else { Look::Chosen }, true);
        let sort = Rect { l: grid.l - self.px(12 + 132), r: grid.l - self.px(12), ..add };
        let name = SORTS.iter().find(|s| s.0 == self.sort.0).map_or("Version", |s| s.1);
        self.button(p, sort, icons::SORT, name, Act::Cmd(C_SORT), Look::Plain, true);
        let sr = Rect { r: sort.l - self.px(12), l: (sort.l - self.px(12 + 250)).max(self.rail() + self.px(130)), ..add };
        let typing = self.focus == Focus::Search;
        round(p, sr, self.px(6), 0x0b0e14);
        ring(p, sr, self.px(6), if typing { ACCENT } else if self.hot == Act::Search { 0x4a5570 } else { LINE }, self.px(1).max(1));
        mark(p, icons::SEARCH, Rect { l: sr.l + self.px(10), r: sr.l + self.px(28), ..sr }, self.px(18), MUTED);
        let tx = Rect { l: sr.l + self.px(36), r: sr.r - self.px(8), ..sr };
        if self.search.is_empty() && !typing { text(p.dc, self.fonts[F_BODY], "Search games", tx, MUTED, 0); }
        else { text(p.dc, self.fonts[F_BODY], &format!("{}{}", self.search, if typing { "|" } else { "" }), tx, TEXT, 0); }
        self.hits.push((sr, Act::Search));
        self.details(p);
    }
    unsafe fn details(&mut self, p: Pen) {
        let dw = self.detail();
        if dw == 0 { return; }
        let c = self.client();
        let d = Rect { l: c.r - dw, t: self.head(), r: c.r, b: c.b - self.bar() };
        fill(p.dc, d, PANEL);
        self.hits.push((d, Act::None));
        let Some(gm) = self.selected() else { return };
        let (id, title, version, firmware, kind, size, compat) = (gm.id.clone(), gm.title.clone(), gm.version.clone(), gm.firmware.clone(), gm.category.clone(), gm.size, self.compat_of(gm));
        let (art, bad) = (if gm.art.as_os_str().is_empty() { gm.icon.clone() } else { gm.art.clone() }, gm.broken.is_some());
        let ar = Rect { b: d.t + dw * 9 / 16, ..d };
        let img = self.pic(&art, ar.w(), ar.h());
        if img.is_null() { fill(p.dc, ar, 0x1d2432); mark(p, icons::GAMEPAD, ar, self.px(44), DIM); } else { GdipDrawImageRectI(p.g, img, ar.l, ar.t, ar.w(), ar.h()); }
        let (l, r) = (d.l + self.px(20), d.r - self.px(20));
        let mut y = ar.b + self.px(16);
        y += wrap(p.dc, self.fonts[F_HEAD], &title, Rect { l, t: y, r, b: y + self.px(48) }, TEXT).min(self.px(48)) + self.px(14);
        let b = Rect { l, t: y, r: r - self.px(48), b: y + self.px(42) };
        let more = Rect { l: r - self.px(42), r, ..b };
        let prog = self.installing(&id);
        let running = self.run.as_ref().is_some_and(|x| x.id.as_deref() == Some(&id));
        let mut hint = None;
        if let Some(q) = &prog {
            let f = q.done as f64 / q.total.max(1) as f64;
            text(p.dc, self.fonts[F_BOLD], &format!("Installing  {:.0}%", (f * 100.0).floor()), Rect { b: b.t + self.px(24), ..b }, TEXT, 0);
            self.meter(p, Rect { t: b.t + self.px(30), b: b.t + self.px(36), ..b }, f);
        } else if running { self.button(p, b, icons::STOP, "Stop", Act::Cmd(C_STOP), Look::Plain, true); }
        else if bad {
            self.button(p, b, icons::DOWNLOAD, "Finish installing", Act::Cmd(C_FINISH), Look::Primary, self.enabled(C_FINISH));
            hint = Some(("Its installation was interrupted, so files are missing and it cannot start. Install it again to complete it.", WARN));
        } else {
            self.button(p, b, icons::PLAY, "Play", Act::Cmd(C_START), Look::Primary, self.enabled(C_START));
            if let Some(x) = &self.run { hint = Some((if x.id.as_deref() == Some("NPXS20001") { "The home menu is running: start the game there, or stop it first." } else { "Stop what is running first." }, MUTED)); }
        }
        self.button(p, more, icons::MORE, "", Act::Cmd(C_MORE), Look::Plain, true);
        y = b.b + self.px(14);
        if let Some((s, k)) = hint { y += wrap(p.dc, self.fonts[F_BODY], s, Rect { l, t: y, r, b: y + self.px(80) }, k) + self.px(12); }
        let (last, secs) = self.played(&id);
        let dash = |s: String| if s.is_empty() { "\u{2014}".to_string() } else { s };
        for (k, v) in [("Last played", when(last)), ("Time played", duration(secs)), ("Size", gb(prog.as_ref().map_or(size, |q| q.total))), ("Version", dash(version)), ("Made for firmware", dash(firmware)), ("Type", kind), ("Serial", id)] {
            if y + self.px(28) > d.b { return; }
            let q = Rect { l, t: y, r, b: y + self.px(28) };
            text(p.dc, self.fonts[F_BODY], k, q, MUTED, 0);
            text(p.dc, self.fonts[F_BODY], &v, Rect { l: l + self.px(124), ..q }, TEXT, 2);
            y += self.px(28);
        }
        if y + self.px(28) > d.b { return; }
        text(p.dc, self.fonts[F_BODY], "Status", Rect { l, t: y, r, b: y + self.px(28) }, MUTED, 0);
        text(p.dc, self.fonts[F_BOLD], compat.name(), Rect { l, t: y, r, b: y + self.px(28) }, if compat == Compat::Untested { MUTED } else { compat.color() }, 2);
    }
    unsafe fn meter(&self, p: Pen, r: Rect, f: f64) {
        round(p, r, r.h() / 2, 0x2b3345);
        let wd = (r.w() as f64 * f.clamp(0.0, 1.0)) as i32;
        if wd >= r.h() { round(p, Rect { r: r.l + wd, ..r }, r.h() / 2, ACCENT); }
    }
    unsafe fn activity(&mut self, p: Pen) {
        if self.jobs() == 0 { return; }
        let c = self.client();
        let mut y = c.b - self.bar();
        fill(p.dc, Rect { l: self.rail(), t: y, r: c.r, b: c.b }, BAR);
        self.hits.push((Rect { l: self.rail(), t: y, r: c.r, b: c.b }, Act::None));
        for cmd in [C_STOP_UPD, C_STOP_INST, C_STOP] {
            let Some(j) = (match cmd { C_STOP_UPD => &self.up, C_STOP_INST => &self.inst, _ => &self.run }) else { continue };
            let r = Rect { l: self.rail() + self.px(24), t: y, r: c.r - self.px(24), b: y + self.px(62) };
            fill(p.dc, Rect { l: self.rail(), t: y, r: c.r, b: y + 1 }, LINE);
            y = r.b;
            let s = j.start.elapsed().as_secs();
            let clock = if s < 3600 { format!("{}:{:02}", s / 60, s % 60) } else { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) };
            let (mut title, mut sub, mut frac, mut stop) = (j.label.clone(), clock, None, Some(cmd));
            match j.task {
                Task::Title => title = format!("{title} is running"),
                Task::Update => {
                    let (n, of) = (update::DONE.load(Relaxed), self.release.as_ref().map_or(1, |r| r.size.max(1)));
                    if self.staged.is_some() { title = format!("{title} is ready"); sub = "It installs as soon as nothing else is running, or when you close Orbit4.".into(); }
                    else { title = format!("Downloading {title}"); sub = if n >= of { "Checking the download\u{2026}".into() } else { format!("{:.1} of {:.1} MB", n as f64 / 1e6, of as f64 / 1e6) }; frac = Some((n as f64 / of as f64).min(1.0)); }
                }
                Task::Firmware => { sub = format!("{} files copied", COPIED.load(Relaxed)); stop = None; }
                Task::Install => if let Some(q) = PROG.lock().unwrap().clone() {
                    title = format!("Installing {}{}", q.name, if q.of > 1 { format!("  ({} of {})", q.at, q.of) } else { String::new() });
                    if !self.queue.is_empty() { title += &format!("  \u{2022}  {} more waiting", self.queue.len()); }
                    frac = Some(q.whole);
                    sub = if q.total == 0 { "Reading the package\u{2026}".into() } else if q.done >= q.total && q.files >= q.count { "Finishing\u{2026}".into() } else {
                        format!("{} of {}  \u{2022}  file {} of {}{}{}", gb(q.done), gb(q.total), (q.files + 1).min(q.count), q.count, if q.speed >= 1e6 { format!("  \u{2022}  {:.0} MB/s", q.speed / 1e6) } else { String::new() }, if q.left >= 0.0 { format!("  \u{2022}  {} left", left(q.left)) } else { String::new() }) };
                },
            }
            let word = if j.task == Task::Update { "Cancel" } else { "Stop" };
            let br = Rect { l: r.r - self.px(84), t: r.t + self.px(14), r: r.r, b: r.b - self.px(14) };
            if let Some(cmd) = stop { self.button(p, br, "", word, Act::Cmd(cmd), Look::Plain, true); }
            let mut right = br.l - self.px(20);
            if let Some(f) = frac {
                text(p.dc, self.fonts[F_HEAD], &format!("{:.0}%", (f * 100.0).floor()), Rect { l: right - self.px(60), r: right, ..r }, TEXT, 2);
                right -= self.px(76);
                self.meter(p, Rect { l: r.l, t: r.b - self.px(13), r: right, b: r.b - self.px(8) }, f);
            } else { round(p, Rect { l: r.l, t: r.t + self.px(17), r: r.l + self.px(8), b: r.t + self.px(25) }, self.px(4), OK); }
            let tl = if frac.is_some() { r.l } else { r.l + self.px(18) };
            text(p.dc, self.fonts[F_BOLD], &title, Rect { l: tl, t: r.t + self.px(8), r: right, b: r.t + self.px(30) }, TEXT, 0);
            text(p.dc, self.fonts[F_SMALL], &sub, Rect { l: tl, t: r.t + self.px(28), r: right, b: r.t + self.px(48) }, MUTED, 0);
        }
    }
    unsafe fn notice(&mut self, p: Pen) {
        let Some(n) = &self.notice else { return };
        let (s, bad, button) = (n.text.clone(), n.bad, n.button);
        let c = self.client();
        let (x0, x1) = (self.rail() + self.px(24), c.r - self.detail() - self.px(24));
        let bw = button.map_or(0, |b| width(p.dc, self.fonts[F_BOLD], b.0) + self.px(28));
        let room = x1 - x0 - self.px(18 + 52) - bw;
        let one = width(p.dc, self.fonts[F_BODY], &s) <= room;
        let h = self.px(if one { 48 } else { 66 });
        let b = c.b - self.bar() - self.px(16);
        let r = Rect { l: x0, t: b - h, r: x1, b };
        round(p, r.grow(1), self.px(8), if bad { 0x7a3a38 } else { 0x3a4660 });
        round(p, r, self.px(8), if bad { 0x2c1b1e } else { 0x1f2736 });
        self.hits.push((r, Act::None));
        let t = Rect { l: r.l + self.px(18), t: r.t, r: r.l + self.px(18) + room, b: r.b };
        if one { text(p.dc, self.fonts[F_BODY], &s, t, TEXT, 0); } else { wrap(p.dc, self.fonts[F_BODY], &s, Rect { t: r.t + self.px(12), b: r.b - self.px(8), ..t }, TEXT); }
        let mid = (r.t + r.b) / 2;
        let x = Rect { l: r.r - self.px(42), t: mid - self.px(16), r: r.r - self.px(10), b: mid + self.px(16) };
        self.button(p, x, icons::CLOSE, "", Act::Dismiss, Look::Quiet, true);
        if let Some((label, act)) = button { self.button(p, Rect { l: x.l - self.px(8) - bw, r: x.l - self.px(8), ..x }, "", label, act, Look::Plain, true); }
    }
    unsafe fn settings(&mut self, p: Pen) {
        let a = self.area();
        let (l, r) = (a.l + self.px(24), (a.l + self.px(24 + 780)).min(a.r - self.px(24)));
        let mut y = a.t - self.scroll;
        let fw = match &self.fw_version { Some(v) => format!("Version {v}. Choosing another dump keeps this one beside it."), None => "None yet. Choose a decrypted dump of your own console.".into() };
        let ren = self.renderer().to_string();
        let quick = self.setting("quick") == Some("1");
        let auto = self.setting("updates") != Some("0");
        let state = if !self.updates { format!("Version {}. This copy was built from source, so it does not update itself.", update::VERSION) }
            else if let Some(r) = &self.release { format!("You have {}. Version {} is available ({:.1} MB). Your firmware, games and saves are kept.", update::VERSION, r.version, r.size as f64 / 1e6) }
            else { format!("You have {}.", update::VERSION) };
        let act = if self.release.is_some() { vec![("What\u{2019}s new", C_NEWS, false), ("Update", C_UPDATE, false)] } else { vec![(if self.checking { "Checking\u{2026}" } else { "Check now" }, C_CHECK, false)] };
        type Row = (&'static str, String, Vec<(&'static str, usize, bool)>);
        let parts: [(&str, Vec<Row>); 4] = [
            ("Emulation", vec![
                ("Renderer", "Graphics card is fastest. Software is slow, for when pictures look wrong. Compare runs both, to find faults.".into(), vec![("Graphics card", C_GPU, ren == "gpu"), ("Software", C_SOFT, ren == "software"), ("Compare", C_COMPARE, ren == "compare")]),
                ("Show shader compiling", "Shows how many are left: over the game's picture while it starts, in a corner while you play.".into(), vec![("", C_SHADERS, self.setting("shaders") != Some("0"))]),
                ("Play while shaders compile", "Off: the game waits until they are ready. On: it starts sooner, but parts of the picture can be missing or wrong until you restart it.".into(), vec![("", C_PLAY, self.setting("play") == Some("1"))]),
                ("Skip sign-in", "Go straight to the home screen, without the welcome and sign-in screens.".into(), vec![("", C_QUICK, quick)]),
            ]),
            ("Games", vec![
                ("Games folder", "Packages put in this folder install by themselves while Orbit4 is open.".into(), vec![("Open", C_DROP_DIR, false)]),
                ("Installed games", "Where games are kept once installed.".into(), vec![("Open", C_GAMES_DIR, false)]),
                ("Home screen", "If a game is missing from the PS4 home screen, list them all again.".into(), vec![("Update list", C_REGISTER, false)]),
            ]),
            ("Console", vec![
                ("Firmware", fw, vec![("Choose dump\u{2026}", C_FIRMWARE, false), ("Choose PUP\u{2026}", C_PUP, false), ("Open", C_FW_DIR, false)]),
                ("Users and saved data", "Accounts and game saves of this console.".into(), vec![("Open", C_SAVES, false)]),
                ("Factory reset", "Back to a new console. Games stay, and the old state is kept in a folder.".into(), vec![("Reset\u{2026}", C_RESET, false)]),
            ]),
            ("Orbit4", vec![
                ("Version", state, act),
                ("Look for updates", "Ask GitHub for a newer version each time Orbit4 opens. Nothing installs until you choose Update.".into(), vec![("", C_AUTO, auto && self.updates)]),
                ("Program folder", self.root.display().to_string(), vec![("Open", C_FOLDER, false)]),
                ("Screenshots and logs", "The emulator writes them to its runtime folder.".into(), vec![("Open", C_SHOTS, false)]),
            ]),
        ];
        for (name, rows) in parts {
            text(p.dc, self.fonts[F_HEAD], name, Rect { l, t: y, r, b: y + self.px(32) }, TEXT, 0);
            y += self.px(40);
            let card = Rect { l, t: y, r, b: y + rows.len() as i32 * self.px(76) };
            round(p, card, self.px(8), PANEL);
            for (i, (title, sub, controls)) in rows.into_iter().enumerate() {
                let q = Rect { t: y, b: y + self.px(76), ..card };
                if i > 0 { fill(p.dc, Rect { l: q.l + self.px(20), t: y, r: q.r - self.px(20), b: y + 1 }, LINE); }
                let mut x = q.r - self.px(20);
                let several = controls.iter().any(|c| (C_GPU..=C_COMPARE).contains(&c.1));
                for (label, cmd, on) in controls.into_iter().rev() {
                    if matches!(cmd, C_QUICK | C_AUTO | C_SHADERS | C_PLAY) {
                        let s = Rect { l: x - self.px(44), t: y + self.px(26), r: x, b: y + self.px(50) };
                        round(p, s, self.px(12), if on { 0x2c6be0 } else if self.hot == Act::Cmd(cmd) { 0x465069 } else { 0x39425a });
                        let k = if on { s.r - self.px(21) } else { s.l + self.px(3) };
                        round(p, Rect { l: k, t: s.t + self.px(3), r: k + self.px(18), b: s.t + self.px(21) }, self.px(9), 0xffffff);
                        self.hits.push((s, Act::Cmd(cmd)));
                        x = s.l;
                    } else {
                        let bw = width(p.dc, self.fonts[F_BOLD], label) + self.px(28);
                        self.button(p, Rect { l: x - bw, t: y + self.px(20), r: x, b: y + self.px(56) }, "", label, Act::Cmd(cmd), if several && on { Look::Chosen } else { Look::Plain }, self.enabled(cmd));
                        x -= bw + self.px(if several { 4 } else { 8 });
                    }
                }
                let t = Rect { l: q.l + self.px(20), r: x - self.px(20), ..q };
                text(p.dc, self.fonts[F_BOLD], title, Rect { t: y + self.px(10), b: y + self.px(32), ..t }, TEXT, 0);
                wrap(p.dc, self.fonts[F_SMALL], &sub, Rect { t: y + self.px(33), b: y + self.px(70), ..t }, MUTED);
                y = q.b;
            }
            y += self.px(24);
        }
        self.content_h = y + self.scroll - a.t;
        self.header(p, "Settings");
    }
    unsafe fn controls(&mut self, p: Pen) {
        let a = self.area();
        let (l, r) = (a.l + self.px(24), (a.l + self.px(24 + 780)).min(a.r - self.px(24)));
        let mut y = a.t - self.scroll;
        y += wrap(p.dc, self.fonts[F_BODY], "Xbox and PlayStation controllers work as soon as they are plugged in; the Guide button is the PS button. With the emulator's window in front, the keyboard works too:", Rect { l, t: y, r, b: y + self.px(60) }, MUTED) + self.px(18);
        let keys: [(&str, &[&str]); 15] = [("D-pad", &["Arrow keys"]), ("Cross", &["Enter", "Space"]), ("Circle", &["Esc", "Backspace"]), ("Square", &["S"]), ("Triangle", &["D"]),
            ("L1 / R1", &["Q", "E"]), ("L2 / R2", &["1", "3"]), ("L3 / R3", &["Z", "C"]), ("Left stick, web pointer", &["I", "J", "K", "L"]), ("Right stick, scrolls web pages", &["Page Up", "Page Down"]),
            ("Right stick, sideways", &["Delete", "End"]), ("Options", &["O"]), ("Share", &["H"]), ("Touchpad", &["T"]), ("PS button (hold: quick menu)", &["P", "Home"])];
        let here: [(&str, &[&str]); 8] = [("Play the chosen game", &["Enter"]), ("Start the PS4 home menu", &["Ctrl", "B"]), ("Stop", &["Shift", "F5"]), ("Add games", &["Ctrl", "O"]), ("Search", &["Ctrl", "F"]),
            ("Change page", &["Ctrl", "1 \u{2013} 4"]), ("Next button", &["Tab"]), ("Look for games again", &["F5"])];
        for (name, rows) in [("Playing", &keys[..]), ("In this window", &here[..])] {
            text(p.dc, self.fonts[F_HEAD], name, Rect { l, t: y, r, b: y + self.px(32) }, TEXT, 0);
            y += self.px(40);
            round(p, Rect { l, t: y, r, b: y + rows.len() as i32 * self.px(40) }, self.px(8), PANEL);
            for (i, (what, ks)) in rows.iter().enumerate() {
                if i > 0 { fill(p.dc, Rect { l: l + self.px(20), t: y, r: r - self.px(20), b: y + 1 }, LINE); }
                text(p.dc, self.fonts[F_BODY], what, Rect { l: l + self.px(20), t: y, r, b: y + self.px(40) }, TEXT, 0);
                let mut x = r - self.px(20);
                for k in ks.iter().rev() {
                    let kw = (width(p.dc, self.fonts[F_SMALL], k) + self.px(18)).max(self.px(28));
                    let q = Rect { l: x - kw, t: y + self.px(8), r: x, b: y + self.px(32) };
                    round(p, q, self.px(5), 0x2b3345);
                    text(p.dc, self.fonts[F_SMALL], k, q, TEXT, 1);
                    x -= kw + self.px(6);
                }
                y += self.px(40);
            }
            y += self.px(24);
        }
        self.content_h = y + self.scroll - a.t;
        self.header(p, "Controls");
    }
    unsafe fn log(&mut self, p: Pen) {
        let a = self.area();
        fill(p.dc, a, 0x0b0e13);
        let lh = self.px(18);
        let lines: Vec<String> = if self.log_tab == 0 { self.logfile.clone() } else { CONSOLE.lock().unwrap().clone() };
        let fit = ((a.h() - self.px(16)) / lh).max(1) as usize;
        let max = lines.len().saturating_sub(fit);
        self.log_scroll = self.log_scroll.clamp(0, max as i32);
        let from = max - self.log_scroll as usize;
        let mut y = a.t + self.px(8);
        for s in lines.iter().skip(from).take(fit) {
            let low = s.to_lowercase();
            let col = if low.contains("error") || low.contains("failed") || low.contains("panic") || low.contains("bug:") { ERR }
                      else if low.contains("warn") || low.contains("not implemented") || low.contains("unknown") { WARN } else if low.starts_with('>') { ACCENT } else { 0xc3cad8 };
            text(p.dc, self.fonts[F_MONO], s, Rect { l: a.l + self.px(24), t: y, r: a.r - self.px(16), b: y + lh }, col, 0);
            y += lh;
        }
        if lines.is_empty() { text(p.dc, self.fonts[F_BODY], if self.log_tab == 0 { "The emulator's messages appear here while it runs." } else { "What Orbit4 does appears here." }, Rect { l: a.l + self.px(24), t: a.t + self.px(10), r: a.r, b: a.t + self.px(34) }, MUTED, 0); }
        if max > 0 {
            let thumb = (a.h() * fit as i32 / lines.len() as i32).max(self.px(30));
            let ty = a.t + (a.h() - thumb) * from as i32 / max as i32;
            round(p, Rect { l: a.r - self.px(8), t: ty + 2, r: a.r - self.px(3), b: ty + thumb - 2 }, self.px(2), 0x3a4357);
        }
        self.content_h = 0;
        self.header(p, "Log");
        let c = self.client();
        let mut x = self.rail() + self.px(100);
        for (k, (name, wd)) in [("Emulator", 104), ("Activity", 96)].into_iter().enumerate() {
            let r = Rect { l: x, t: self.px(18), r: x + self.px(wd), b: self.px(54) };
            let on = self.log_tab == k;
            self.button(p, r, "", name, Act::LogTab(k), if on { Look::Chosen } else { Look::Plain }, true);
            x = r.r + self.px(4);
        }
        self.button(p, Rect { l: c.r - self.px(24 + 130), t: self.px(18), r: c.r - self.px(24), b: self.px(54) }, icons::OPEN, "Open log file", Act::Cmd(C_LOGFILE), Look::Plain, true);
    }
    fn redraw(&self) { unsafe { InvalidateRect(self.hwnd, std::ptr::null(), 0); } }
    fn go(&mut self, page: Page) { if self.page != page { self.page = page; self.scroll = 0; self.log_scroll = 0; } self.redraw(); }
    fn press(&mut self, act: Act) {
        match act {
            Act::Nav(p) => self.go(p),
            Act::Cmd(c) => self.command(c),
            Act::Game(i) => { self.sel = Some(i); }
            Act::Sort(c) => self.sort_by(c),
            Act::Search => { self.focus = Focus::Search; }
            Act::LogTab(k) => { self.go(Page::Log); self.log_tab = k; self.log_scroll = 0; }
            Act::Dismiss => { self.notice = None; }
            Act::None => {}
        }
        self.redraw();
    }
    fn launch(&mut self, args: Vec<String>, label: String, id: Option<String>, task: Task) {
        if self.run.is_some() { self.tell("Something is already running. Stop it first.", true, None); return; }
        self.stopped = false;
        self.run = self.spawn(args, label, id, task);
        if self.run.is_some() { self.notice = None; }
        self.redraw();
    }
    fn spawn(&mut self, args: Vec<String>, label: String, id: Option<String>, task: Task) -> Option<Running> {
        say(&format!("> {} {}", self.core.file_name().unwrap().to_string_lossy(), args.join(" ")));
        let mut cmd = Command::new(&self.core);
        cmd.args(&args).env("ORBIT4_FIRMWARE", &self.firmware).current_dir(&self.root).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).creation_flags(0x0800_0000);
        if task == Task::Install { cmd.env("ORBIT4_PROGRESS", "1"); }
        let shaders = [("hide", self.setting("shaders") == Some("0")), ("now", self.setting("play") == Some("1"))];
        cmd.env("ORBIT4_SHADERS", shaders.iter().filter(|s| s.1).map(|s| s.0).collect::<Vec<_>>().join(","));
        cmd.env_remove("ORBIT4_UPDATE");
        if let (Task::Title, Some(r), None) = (task, &self.release, &self.up) { cmd.env("ORBIT4_UPDATE", &r.version); }
        match cmd.spawn() {
            Ok(mut child) => unsafe {
                let job = CreateJobObjectW(null_mut(), null_mut());
                let mut lim = [0u8; 144];
                lim[16..20].copy_from_slice(&0x2000u32.to_le_bytes());
                SetInformationJobObject(job, 9, lim.as_ptr(), 144);
                AssignProcessToJobObject(job, child.as_raw_handle() as H);
                let readers = Arc::new(AtomicUsize::new(0));
                for out in [child.stdout.take().map(|o| Box::new(o) as Box<dyn Read + Send>), child.stderr.take().map(|o| Box::new(o) as Box<dyn Read + Send>)].into_iter().flatten() {
                    readers.fetch_add(1, Relaxed);
                    let n = readers.clone();
                    std::thread::spawn(move || { for l in std::io::BufReader::new(out).lines().map_while(Result::ok) { heard(&l); } n.fetch_sub(1, Relaxed); });
                }
                std::mem::forget(child);
                if task == Task::Title { self.log_pos = 0; self.logfile.clear(); }
                Some(Running { job, label, id, task, start: Instant::now(), readers })
            },
            Err(e) => { self.tell(format!("Cannot start {}: {e}", self.core.display()), true, None); None }
        }
    }
    fn title_args(&self) -> Vec<String> {
        let mut a = vec![self.firmware.to_string_lossy().into_owned()];
        match self.renderer() { "software" => a.push("--software".into()), "compare" => a.push("--compare".into()), _ => {} }
        if self.setting("quick") == Some("1") { a.push("--quick".into()); }
        a
    }
    fn go_ahead(&mut self) {
        let Some(g) = self.selected() else { return };
        let (broken, busy) = (g.broken.is_some(), self.installing(&g.id).is_some());
        if busy { self.tell("This game is still being installed.", false, None); }
        else if broken { if self.enabled(C_FINISH) { self.finish(); } else { self.tell("This game's installation is not finished. Install it again when the current one is done.", true, None); } }
        else if self.fw_version.is_none() { self.tell("Choose the firmware first: games use the console's own libraries.", true, Some(("Choose\u{2026}", Act::Cmd(C_FIRMWARE)))); }
        else if let Some(r) = &self.run { let t = format!("{} is running. Stop it first.", r.label); self.tell(t, false, Some(("Stop", Act::Cmd(C_STOP)))); }
        else { self.start_selected(); }
    }
    fn start_selected(&mut self) {
        let Some(g) = self.selected() else { return };
        let (id, title) = (g.id.clone(), g.title.clone());
        let mut a = self.title_args();
        a.extend(["--game".into(), id.clone()]);
        self.launch(a, title, Some(id), Task::Title);
    }
    fn boot_menu(&mut self) {
        let a = self.title_args();
        self.launch(a, "PS4 home menu".into(), Some("NPXS20001".into()), Task::Title);
    }
    fn stop(&mut self) { if let Some(r) = &self.run { self.stopped = true; unsafe { TerminateJobObject(r.job, 1); } } }
    fn stop_install(&mut self) { if let Some(r) = &self.inst { self.inst_stopped = true; self.queue.clear(); unsafe { TerminateJobObject(r.job, 1); } } }
    fn check(&mut self, asked: bool) {
        if !self.updates || self.checking { return; }
        self.checking = true;
        std::thread::spawn(move || { let r = update::check(); *CHECKED.lock().unwrap() = Some((r, asked)); });
    }
    fn update(&mut self) {
        let (Some(r), None) = (self.release.clone(), &self.up) else { return };
        self.up_lock = update::lock(&self.root);
        if self.up_lock.is_none() { self.tell("The update cannot start: another Orbit4 window is updating, or Windows does not allow writing to this folder.", true, None); return; }
        update::STOP.store(false, Relaxed);
        update::DONE.store(0, Relaxed);
        *FETCHED.lock().unwrap() = None;
        self.notice = None;
        self.up = Some(Running { job: null_mut(), label: format!("Orbit4 {}", r.version), id: None, task: Task::Update, start: Instant::now(), readers: Default::default() });
        let root = self.root.clone();
        say(&format!("> downloading {}", r.url));
        std::thread::spawn(move || { let f = update::fetch(&root, &r); *FETCHED.lock().unwrap() = Some(f); });
    }
    fn update_over(&mut self) {
        (self.up, self.staged, self.up_lock) = (None, None, None);
        let root = self.root.clone();
        std::thread::spawn(move || update::clean(&root));
    }
    fn update_poll(&mut self) {
        let checked = CHECKED.lock().unwrap().take();
        if let Some((r, asked)) = checked {
            self.checking = false;
            match r {
                Ok(Some(r)) => {
                    let t = format!("Orbit4 {} is available.", r.version);
                    self.release = Some(r);
                    if self.notice.as_ref().is_none_or(|n| !n.bad) { self.tell(t, false, Some(("Update", Act::Cmd(C_UPDATE)))); }
                }
                Ok(None) => { self.release = None; if asked { self.tell(format!("Orbit4 {} is the latest version.", update::VERSION), false, None); } }
                Err(e) => if asked { self.tell(e, true, None); } else { say(&format!("> no update check: {e}")); },
            }
            self.redraw();
        }
        let fetched = FETCHED.lock().unwrap().take();
        match fetched {
            Some(_) if update::STOP.load(Relaxed) => { self.update_over(); self.tell("The update was cancelled.", false, None); }
            Some(Ok(p)) => { self.staged = Some(p); self.redraw(); }
            Some(Err(e)) => { self.update_over(); self.tell(e, true, Some(("Try again", Act::Cmd(C_UPDATE)))); }
            None => {}
        }
        if self.run.is_none() && self.inst.is_none() {
            if WANTED.swap(false, Relaxed) { self.update(); }
            if self.staged.is_some() { self.update_apply(true); }
        }
        if self.up.is_some() && self.staged.is_none() { self.redraw(); }
    }
    fn update_apply(&mut self, again: bool) {
        let Some(from) = self.staged.take() else { return };
        if let Err(e) = update::apply(&self.root, &from) { self.update_over(); self.tell(e, true, None); return; }
        self.up_lock = None;
        if !again { return; }
        self.save_window();
        match Command::new(self.root.join("Orbit4.exe")).args(["--updated", update::VERSION]).current_dir(&self.root).spawn() {
            Ok(_) => unsafe { PostQuitMessage(0) },
            Err(e) => { self.up = None; self.release = None; self.tell(format!("The update is installed, but Orbit4 could not restart ({e}). Close it and open it again."), true, None); }
        }
    }
    fn poll(&mut self) {
        if self.inst.as_ref().is_some_and(|r| r.ended() && r.readers.load(Relaxed) == 0) {
            let r = self.inst.take().unwrap();
            unsafe { CloseHandle(r.job); }
            if !self.auto.is_empty() {
                for (k, v) in std::mem::take(&mut self.auto) { set_kv(&mut self.done, &key(&k), v); }
                write_kv(&self.root.join("config/installed-packages.txt"), &self.done);
            }
            let (last, err, whole) = (PROG.lock().unwrap().take(), INST_ERR.lock().unwrap().take(), COMPLETE.swap(false, Relaxed));
            self.refresh();
            let next = std::mem::take(&mut self.queue);
            let log = Some(("Show log", Act::LogTab(1)));
            if self.inst_stopped { self.tell("Installation stopped. A game that was not finished can be completed from the library.", false, None); }
            else if let Some(e) = err { self.tell(format!("Not installed: {e}"), true, log); }
            else if !whole { self.tell("The installer ended before it was done. The log may say why.", true, log); }
            else {
                let t = duration(r.start.elapsed().as_secs().max(1));
                self.tell(match last { Some(p) if p.of > 1 => format!("{} packages installed in {t}.", p.of), Some(p) => format!("{} is installed ({t}).", p.name), None => "Installed.".into() }, false, None);
            }
            if !next.is_empty() { self.install_paths(next); }
            self.redraw();
        }
        if RELIST.swap(false, Relaxed) {
            self.refresh();
            let id = PROG.lock().unwrap().as_ref().map(|p| p.id.clone());
            if let Some(i) = id.and_then(|id| self.view.iter().position(|&g| self.games[g].id == id)) { self.sel = Some(i); if self.page == Page::Library { self.ensure_visible(); } }
            self.redraw();
        }
        self.ticks += 1;
        if self.ticks % 8 == 1 && self.inst.is_none() && self.run.as_ref().is_none_or(|r| r.task != Task::Firmware) { self.look_for_packages(); }
        if !self.run.as_ref().is_some_and(|r| r.ended()) { return; }
        let r = self.run.take().unwrap();
        unsafe { CloseHandle(r.job); }
        let secs = r.start.elapsed().as_secs();
        say(&format!("> {} ended after {}", r.label, duration(secs)));
        if let (Task::Title, Some(id)) = (r.task, &r.id) {
            let (_, total) = self.played(id);
            set_kv(&mut self.played, id, format!("{} {}", now(), total + secs));
            write_kv(&self.root.join("config/played.txt"), &self.played);
            if !self.stopped && secs < 10 { self.tell(format!("{} closed right after it started. The log may say why.", r.label), true, Some(("Show log", Act::LogTab(0)))); }
        } else { self.refresh(); self.tell("The home screen's list of games is up to date.", false, None); }
        self.redraw();
    }
    fn firmware_done(&mut self) {
        let r = self.run.take().unwrap();
        unsafe { CloseHandle(r.job); }
        self.fw_version = None;
        self.refresh();
        match FW_RESULT.lock().unwrap().take() {
            Some(Ok(v)) => { let own = self.root.join("firmware"); if own.exists() { self.firmware = own; } self.fw_version = firmware_version(&self.firmware); self.tell(format!("Firmware {v} is installed."), false, None); }
            Some(Err(e)) => { self.tell("The firmware was not installed. Nothing was changed.", true, None); message(self.hwnd, &format!("The firmware was not installed: {e}."), 0x30); }
            None => {}
        }
    }
    fn tail(&mut self) {
        let p = self.root.join("runtime/orbit4.log");
        let Ok(mut f) = std::fs::File::open(&p) else { return };
        let len = f.metadata().map_or(0, |m| m.len());
        if len < self.log_pos || len < self.log_len { self.log_pos = 0; self.logfile.clear(); }
        self.log_len = len;
        if len == self.log_pos { return; }
        use std::io::Seek;
        if self.log_pos == 0 && len > 256 * 1024 { self.log_pos = len - 256 * 1024; }
        let _ = f.seek(std::io::SeekFrom::Start(self.log_pos));
        let mut buf = vec![];
        let _ = f.take(4 << 20).read_to_end(&mut buf);
        let upto = buf.iter().rposition(|&c| c == b'\n').map_or(0, |i| i + 1);
        self.log_pos += upto as u64;
        for l in String::from_utf8_lossy(&buf[..upto]).lines() { self.logfile.push(l.to_string()); }
        let n = self.logfile.len();
        if n > 5000 { self.logfile.drain(..n - 5000); }
        DIRTY.store(true, Relaxed);
    }
    fn install(&mut self) {
        let files = open_files(self.hwnd, "PS4 packages (*.pkg)\0*.pkg\0All files\0*.*\0\0", "Add games, updates and add-ons");
        self.install_paths(files);
    }
    fn install_paths(&mut self, files: Vec<String>) {
        if files.is_empty() { return; }
        if files.iter().any(|f| pup::named(f)) { self.install_pup(files.into_iter().filter(|f| pup::named(f)).collect()); return; }
        if let Some(f) = files.iter().find(|f| !Path::new(f).is_dir() && !f.to_lowercase().ends_with(".pkg")) {
            let n = Path::new(f).file_name().unwrap_or_default().to_string_lossy().into_owned();
            self.tell(format!("{n} is not a PS4 package. Add .pkg files, or folders that hold them."), true, None); return;
        }
        if !self.enabled(C_INSTALL) { self.tell("The firmware is being installed. Try again when that is done.", true, None); return; }
        if self.inst.is_some() {
            say(&format!("> {} more to install after this one", files.len()));
            self.queue.extend(files);
        } else {
            let label = match &files[..] { [f] => format!("Installing {}", Path::new(f).file_name().unwrap_or_default().to_string_lossy()), l => format!("Installing {} packages", l.len()) };
            let mut a = vec!["--install".to_string()];
            a.extend(files);
            *PROG.lock().unwrap() = None;
            *INST_ERR.lock().unwrap() = None;
            COMPLETE.store(false, Relaxed);
            self.inst_stopped = false;
            self.inst = self.spawn(a, label, None, Task::Install);
            if self.inst.is_some() { self.notice = None; }
        }
        self.redraw();
    }
    fn finish(&mut self) {
        let Some(p) = self.selected().and_then(|g| g.broken.clone()) else { return };
        if !p.is_empty() && Path::new(&p).is_file() { self.install_paths(vec![p]); } else { self.install(); }
    }
    fn uninstall(&mut self) {
        let Some((id, title, size)) = self.selected().map(|g| (g.id.clone(), g.title.clone(), g.size)) else { return };
        if !confirm(self.hwnd, &format!("Uninstall {title}?\n\nThe game, its updates and its add-ons are deleted for good ({}). To play again you need its packages. Saved data stays.", gb(size))) { return; }
        let fs = self.root.join("runtime/fs/user");
        for d in ["app", "patch", "addcont", "appmeta"] {
            let p = fs.join(d).join(&id);
            if !p.exists() { continue; }
            if let Err(e) = std::fs::remove_dir_all(&p) { self.refresh(); self.tell(format!("{title} was not removed completely: {e}"), true, None); return; }
        }
        for d in ["app", "patch", "addcont"] { let _ = std::fs::remove_file(fs.join(".installing").join(format!("user-{d}-{id}"))); }
        say(&format!("> uninstalled {title} ({id})"));
        self.refresh();
        self.launch(vec!["--register".into()], "Updating the home screen".into(), None, Task::Install);
    }
    fn look_for_packages(&mut self) {
        let dir = self.root.join("games");
        let _ = std::fs::create_dir_all(&dir);
        let mut found = vec![];
        packages(&dir, 0, &mut found);
        let now: Seen = found.into_iter().filter(|(p, v)| get(&self.done, &key(p)) != Some(v)).collect();
        let ready: Seen = now.iter().filter(|(p, v)| get(&self.seen, p) == Some(v) && std::fs::OpenOptions::new().read(true).share_mode(1).open(p).is_ok()).cloned().collect();
        self.seen = now;
        if ready.is_empty() { return; }
        say(&format!("> found {} new package(s) in {}", ready.len(), dir.display()));
        let files = ready.iter().map(|x| x.0.clone()).collect();
        self.auto = ready;
        self.install_paths(files);
        if self.inst.is_none() { self.auto.clear(); }
    }
    fn install_firmware(&mut self) {
        let Some(dir) = pick_folder(self.hwnd, "Choose a decrypted dump of your console: the folder that holds system, system_ex and preinst.") else { return };
        let ok = ["system_ex/app/NPXS20001/eboot.bin", "system/common/lib", "system/vsh/SceShellCore.elf"].iter().all(|p| dir.join(p).exists());
        if !ok { message(self.hwnd, &format!("{}\ndoes not look like a console dump: it needs system/common/lib, system/vsh/SceShellCore.elf and system_ex/app/NPXS20001/eboot.bin.", dir.display()), 0x30); return; }
        if let Err(e) = pup::check(&dir) { message(self.hwnd, &format!("This firmware cannot be used: {e}.\n\nDump it from the console with decryption (GoldHEN's FTP does this)."), 0x30); return; }
        let ver = firmware_version(&dir).unwrap_or("unknown".into());
        if !confirm(self.hwnd, &format!("Install firmware {ver} from\n{}?\n\nThe current firmware folder is kept beside it as firmware.old-<time>; nothing is deleted.", dir.display())) { return; }
        let (root, fw) = (self.root.clone(), self.firmware.clone());
        COPIED.store(0, Relaxed);
        self.run = Some(Running { job: unsafe { CreateJobObjectW(null_mut(), null_mut()) }, label: "Installing firmware".into(), id: None, task: Task::Firmware, start: Instant::now(), readers: Default::default() });
        BUSY.store(true, Relaxed);
        std::thread::spawn(move || {
            let tmp = root.join("firmware.new");
            let _ = std::fs::remove_dir_all(&tmp);
            say(&format!("> copying firmware {ver} from {}", dir.display()));
            let mut n = 0usize;
            let r = (|| -> std::io::Result<()> {
                for sub in ["system", "system_ex", "preinst"] { if dir.join(sub).exists() { copy_tree(&dir.join(sub), &tmp.join(sub), &mut n)?; } }
                if fw.exists() { std::fs::rename(&fw, root.join(format!("firmware.old-{}", now())))?; }
                std::fs::rename(&tmp, root.join("firmware"))
            })();
            *FW_RESULT.lock().unwrap() = Some(r.map(|_| ver).map_err(|e| e.to_string()));
            BUSY.store(false, Relaxed);
        });
        self.firmware = self.root.join("firmware");
    }
    fn choose_pup(&mut self) {
        let files = open_files(self.hwnd, "Decrypted PS4 update files (*.PUP.dec, *.PUP)\0*.pup.dec;*.pup\0All files\0*.*\0\0", "Choose PS4UPDATE1.PUP.dec and PS4UPDATE2.PUP.dec");
        if !files.is_empty() { self.install_pup(files); }
    }
    fn install_pup(&mut self, files: Vec<String>) {
        if !self.enabled(C_PUP) { self.tell("Stop the PS4 and wait for installs to finish, then install the firmware.", true, None); return; }
        let files = pup::with_partner(&files.iter().map(PathBuf::from).collect::<Vec<_>>());
        let names = files.iter().map(|f| f.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect::<Vec<_>>().join("\n");
        if !confirm(self.hwnd, &format!("Install the PS4 system software in these files?\n\n{names}\n\nOrbit4 checks first that it can run. The current firmware folder is kept beside it as firmware.old-<time>; nothing is deleted.")) { return; }
        let (root, fw) = (self.root.clone(), self.firmware.clone());
        COPIED.store(0, Relaxed);
        self.run = Some(Running { job: unsafe { CreateJobObjectW(null_mut(), null_mut()) }, label: "Installing firmware".into(), id: None, task: Task::Firmware, start: Instant::now(), readers: Default::default() });
        BUSY.store(true, Relaxed);
        std::thread::spawn(move || {
            say(&format!("> installing firmware from {}", names.replace('\n', " and ")));
            let r = pup::install(&files, &root, &fw, &|n| COPIED.store(n, Relaxed));
            if let Err(e) = &r { say(&format!("the firmware was not installed: {e}")); }
            *FW_RESULT.lock().unwrap() = Some(r.map(|_| firmware_version(&root.join("firmware")).unwrap_or("unknown".into())));
            BUSY.store(false, Relaxed);
        });
        self.notice = None;
        self.redraw();
    }
    fn factory_reset(&mut self) {
        if !confirm(self.hwnd, "Factory reset?\n\nUsers, settings, saved data and the home screen go back to the state a new console leaves the factory in, and first-time setup runs again on the next boot. Installed games stay installed.\n\nNothing is deleted: the old state moves to runtime/before-reset-<time>.") { return; }
        let old = self.root.join(format!("runtime/before-reset-{}", now()));
        let mut moved = 0;
        let fs = self.root.join("runtime/fs");
        for f in ["fs", "users.txt", "registry.txt"] {
            let from = self.root.join("runtime").join(f);
            if !from.exists() { continue; }
            let _ = std::fs::create_dir_all(&old);
            match std::fs::rename(&from, old.join(f)) { Ok(()) => moved += 1, Err(e) => { message(self.hwnd, &format!("{} cannot be moved: {e}", from.display()), 0x10); return; } }
        }
        for d in ["user/app", "user/patch", "user/addcont", "user/appmeta"] {
            let (from, to) = (old.join("fs").join(d), fs.join(d));
            if from.exists() { let _ = std::fs::create_dir_all(to.parent().unwrap()); let _ = std::fs::rename(&from, &to); }
        }
        say(&format!("> factory reset: {moved} item(s) moved to {}", old.display()));
        if fs.join("user/app").exists() { self.launch(vec!["--register".into()], "Updating the home screen".into(), None, Task::Install); }
    }
    fn command(&mut self, cmd: usize) {
        if !self.enabled(cmd) { return; }
        match cmd {
            C_INSTALL => self.install(),
            C_FIRMWARE => self.install_firmware(),
            C_PUP => self.choose_pup(),
            C_FOLDER => open(&self.root),
            C_REFRESH => { self.fw_version = None; self.refresh(); }
            C_BOOT_MENU => self.boot_menu(),
            C_START => self.start_selected(),
            C_STOP => self.stop(),
            C_STOP_INST => if confirm(self.hwnd, "Stop installing?\n\nA game that is not finished cannot start until it is installed again.") { self.stop_install(); },
            C_FINISH => self.finish(),
            C_UNINSTALL => self.uninstall(),
            C_RESET => self.factory_reset(),
            C_GPU | C_SOFT | C_COMPARE => self.set("renderer", ["gpu", "software", "compare"][cmd - C_GPU]),
            C_UPDATE => self.update(),
            C_CHECK => self.check(true),
            C_AUTO => { let v = if self.setting("updates") == Some("0") { "1" } else { "0" }; self.set("updates", v); }
            C_NEWS => { let v = self.release.as_ref().map_or(update::VERSION, |r| &r.version).to_string(); open(Path::new(&update::page(&v))); }
            C_STOP_UPD => if self.staged.is_some() { self.update_over(); self.tell("The update was cancelled.", false, None); } else { update::STOP.store(true, Relaxed); },
            C_SHADERS => { let v = if self.setting("shaders") == Some("0") { "1" } else { "0" }; self.set("shaders", v); }
            C_PLAY => { let v = if self.setting("play") == Some("1") { "0" } else { "1" }; self.set("play", v); }
            C_QUICK => { let v = if self.setting("quick") == Some("1") { "0" } else { "1" }; self.set("quick", v); }
            C_GRID | C_LIST => { self.grid = cmd == C_GRID; self.scroll = 0; self.set("view", if cmd == C_GRID { "grid" } else { "list" }); }
            C_SORT => {
                let items: Vec<Item> = SORTS.iter().enumerate().map(|(i, s)| Item::Check(200 + i, s.1, self.sort.0 == s.0)).collect();
                let r = self.rect_of(Act::Cmd(C_SORT));
                let c = self.popup(&items, r.l, r.b + self.px(4));
                if c >= 200 { self.sort_by(SORTS[c - 200].0); }
            }
            C_MORE => { let r = self.rect_of(Act::Cmd(C_MORE)); self.game_menu(r.l, r.b + self.px(4)); }
            C_SAVES => self.open_made("runtime/fs/user/home"),
            C_GAMES_DIR => self.open_made("runtime/fs/user/app"),
            C_FW_DIR => open(&self.firmware),
            C_DROP_DIR => self.open_made("games"),
            C_REGISTER => self.launch(vec!["--register".into()], "Updating the home screen".into(), None, Task::Install),
            C_LOGFILE => open(&self.root.join("runtime/orbit4.log")),
            C_SHOTS => self.open_made("runtime"),
            C_OPEN_GAME => if let Some(g) = self.selected() { open(&g.folder) },
            C_COPY_ID => if let Some(g) = self.selected() { let id = g.id.clone(); let _ = Command::new("cmd").args(["/c", &format!("echo|set /p={id}|clip")]).creation_flags(0x0800_0000).status(); self.tell(format!("Copied {id}."), false, None); },
            c if (C_COMPAT..C_COMPAT + 6).contains(&c) => if let Some(g) = self.selected() {
                let id = g.id.clone();
                set_kv(&mut self.compat, &id, Compat::ALL[c - C_COMPAT].name().into());
                write_kv(&self.root.join("config/compat.txt"), &self.compat);
            },
            _ => {}
        }
        self.redraw();
    }
    fn open_made(&self, rel: &str) { let d = self.root.join(rel); let _ = std::fs::create_dir_all(&d); open(&d); }
    fn save_cfg(&self) { write_kv(&self.root.join("config/settings.txt"), &self.cfg); }
    fn popup(&mut self, items: &[Item], x: i32, y: i32) -> usize {
        unsafe {
            let m = CreatePopupMenu();
            for i in items {
                match i {
                    Item::Do(id, s) => { AppendMenuW(m, if self.enabled(*id) { 0 } else { 3 }, *id, w(s).as_ptr()); }
                    Item::Check(id, s, on) => { AppendMenuW(m, if *on { 8 } else { 0 }, *id, w(s).as_ptr()); }
                    Item::Line => { AppendMenuW(m, 0x800, 0, null_mut()); }
                    Item::Status(now) => {
                        let sub = CreatePopupMenu();
                        for (k, c) in Compat::ALL.iter().enumerate() { AppendMenuW(sub, if c == now { 8 } else { 0 }, C_COMPAT + k, w(c.name()).as_ptr()); }
                        AppendMenuW(m, 0x10, sub as usize, w("Status").as_ptr());
                    }
                }
            }
            let mut p = [x, y];
            ClientToScreen(self.hwnd, &mut p);
            let cmd = TrackPopupMenu(m, 0x100 | 0x2, p[0], p[1], 0, self.hwnd, std::ptr::null()) as usize;
            DestroyMenu(m);
            self.hot = Act::None;
            cmd
        }
    }
    fn game_menu(&mut self, x: i32, y: i32) {
        let Some(g) = self.selected() else { return };
        let first = if g.broken.is_some() { Item::Do(C_FINISH, "Finish installing") } else { Item::Do(C_START, "Play") };
        let items = [first, Item::Line, Item::Status(self.compat_of(g)), Item::Do(C_OPEN_GAME, "Open folder"), Item::Do(C_COPY_ID, "Copy serial"), Item::Line, Item::Do(C_UNINSTALL, "Uninstall\u{2026}")];
        let c = self.popup(&items, x, y);
        if c != 0 { self.command(c); }
    }
    fn save_window(&mut self) {
        let mut p = Placement { size: 44, ..Default::default() };
        if unsafe { GetWindowPlacement(self.hwnd, &mut p) } == 0 { return; }
        let v = format!("{} {} {} {} {}", p.normal.l, p.normal.t, p.normal.r, p.normal.b, (p.show == 3) as u8);
        self.set("window", &v);
    }
}
enum Item { Do(usize, &'static str), Check(usize, &'static str, bool), Line, Status(Compat) }
static BUSY: AtomicBool = AtomicBool::new(false);
static FW_RESULT: Mutex<Option<Result<String, String>>> = Mutex::new(None);
static COMPLETE: AtomicBool = AtomicBool::new(false);

fn broken(user: &Path, id: &str) -> Option<String> {
    for d in ["app", "patch"] {
        if let Ok(p) = std::fs::read_to_string(user.join(".installing").join(format!("user-{d}-{id}"))) { return Some(p); }
        let f = user.join(d).join(id).join("eboot.bin");
        let mut h = [0u8; 0x18];
        let read = std::fs::File::open(&f).and_then(|mut f| f.read_exact(&mut h)).is_ok();
        if read && h[..4] == [0x4f, 0x15, 0x3d, 0x1d] && u64::from_le_bytes(h[0x10..].try_into().unwrap()) > std::fs::metadata(&f).map_or(0, |m| m.len()) { return Some(String::new()); }
    }
    None
}
fn left(s: f64) -> String { let s = s as u64; if s < 60 { format!("{} s", s.max(1)) } else if s < 3600 { format!("{} min {} s", s / 60, s % 60) } else { format!("{} h {} min", s / 3600, s / 60 % 60) } }

fn copy_tree(from: &Path, to: &Path, n: &mut usize) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        if e.file_type()?.is_dir() { copy_tree(&e.path(), &to.join(e.file_name()), n)?; } else {
            std::fs::copy(e.path(), to.join(e.file_name()))?;
            *n += 1;
            COPIED.store(*n, Relaxed);
        }
    }
    Ok(())
}
unsafe fn fill(dc: H, r: Rect, c: u32) { let b = CreateSolidBrush(rgb(c)); FillRect(dc, &r, b); DeleteObject(b); }
unsafe fn text(dc: H, font: H, s: &str, mut r: Rect, c: u32, align: u32) {
    SelectObject(dc, font);
    SetTextColor(dc, rgb(c));
    if s.is_empty() { return; }
    let t = w(s);
    DrawTextW(dc, t.as_ptr(), t.len() as i32 - 1, &mut r, align | 0x4 | 0x20 | 0x800 | 0x8000);
}
#[derive(Clone, Copy)]
struct Pen { dc: H, g: H }
impl Rect {
    fn w(&self) -> i32 { self.r - self.l }
    fn h(&self) -> i32 { self.b - self.t }
    fn has(&self, x: i32, y: i32) -> bool { x >= self.l && x < self.r && y >= self.t && y < self.b }
    fn grow(&self, n: i32) -> Rect { Rect { l: self.l - n, t: self.t - n, r: self.r + n, b: self.b + n } }
}
unsafe fn path(r: Rect, rad: i32) -> H {
    let mut p = null_mut();
    GdipCreatePath(0, &mut p);
    let d = (rad * 2).clamp(1, r.w().min(r.h()).max(1));
    for (x, y, a) in [(r.l, r.t, 180.0), (r.r - d, r.t, 270.0), (r.r - d, r.b - d, 0.0), (r.l, r.b - d, 90.0)] { GdipAddPathArcI(p, x, y, d, d, a, 90.0); }
    GdipClosePathFigure(p);
    p
}
unsafe fn mark(p: Pen, icon: &str, r: Rect, size: i32, c: u32) { icons::draw(p.g, icon, (r.l + (r.w() - size) / 2) as f32, (r.t + (r.h() - size) / 2) as f32, size as f32, c); }
unsafe fn fill_path(p: Pen, r: Rect, rad: i32, brush: H) { let q = path(r, rad); GdipFillPath(p.g, brush, q); GdipDeletePath(q); GdipDeleteBrush(brush); }
unsafe fn tint(p: Pen, r: Rect, rad: i32, argb: u32) { let mut b = null_mut(); GdipCreateSolidFill(argb, &mut b); fill_path(p, r, rad, b); }
unsafe fn round(p: Pen, r: Rect, rad: i32, c: u32) { if p.g.is_null() { fill(p.dc, r, c); } else { tint(p, r, rad, 0xff00_0000 | c); } }
unsafe fn shade(p: Pen, r: Rect, rad: i32, alpha: u32) { if !p.g.is_null() { tint(p, r, rad, alpha << 24); } }
unsafe fn ring(p: Pen, r: Rect, rad: i32, c: u32, wd: i32) {
    if p.g.is_null() { return; }
    let (mut pen, q) = (null_mut(), path(r, rad));
    GdipCreatePen1(0xff00_0000 | c, wd as f32, 2, &mut pen);
    GdipDrawPath(p.g, pen, q);
    GdipDeletePen(pen); GdipDeletePath(q);
}
unsafe fn gradient(p: Pen, r: Rect, rad: i32, a: u32, b: u32) {
    if p.g.is_null() { return fill(p.dc, r, a); }
    let mut br = null_mut();
    if GdipCreateLineBrushFromRectI(&[r.l - 1, r.t - 1, r.w() + 2, r.h() + 2], 0xff00_0000 | a, 0xff00_0000 | b, 0, 0, &mut br) == 0 { fill_path(p, r, rad, br); } else { round(p, r, rad, a); }
}
unsafe fn picture(p: Pen, img: H, r: Rect, rad: i32) {
    let mut b = null_mut();
    if GdipCreateTexture(img, 0, &mut b) != 0 { return; }
    GdipTranslateTextureTransform(b, r.l as f32, r.t as f32, 0);
    fill_path(p, r, rad, b);
}
unsafe fn width(dc: H, font: H, s: &str) -> i32 {
    SelectObject(dc, font);
    let (t, mut z) = (s.encode_utf16().collect::<Vec<u16>>(), [0i32; 2]);
    GetTextExtentPoint32W(dc, t.as_ptr(), t.len() as i32, &mut z);
    z[0]
}
unsafe fn wrap(dc: H, font: H, s: &str, mut r: Rect, c: u32) -> i32 {
    SelectObject(dc, font);
    SetTextColor(dc, rgb(c));
    let (t, mut m) = (w(s), r);
    DrawTextW(dc, t.as_ptr(), t.len() as i32 - 1, &mut m, 0x10 | 0x800 | 0x400);
    DrawTextW(dc, t.as_ptr(), t.len() as i32 - 1, &mut r, 0x10 | 0x800 | 0x2000 | 0x8000);
    m.h().min(r.h())
}
fn message(h: H, s: &str, kind: u32) { unsafe { MessageBoxW(h, w(s).as_ptr(), w("Orbit4").as_ptr(), kind); } }
fn confirm(h: H, s: &str) -> bool { unsafe { MessageBoxW(h, w(s).as_ptr(), w("Orbit4").as_ptr(), 0x4 | 0x30 | 0x100) == 6 } }
fn open(p: &Path) { unsafe { ShellExecuteW(null_mut(), w("open").as_ptr(), w(&p.to_string_lossy()).as_ptr(), null_mut(), null_mut(), 1); } }
fn open_files(h: H, filter: &str, title: &str) -> Vec<String> {
    let mut buf = vec![0u16; 65536];
    let (f, t) = (filter.encode_utf16().collect::<Vec<u16>>(), w(title));
    let mut o = OpenFile { size: std::mem::size_of::<OpenFile>() as u32, owner: h, inst: null_mut(), filter: f.as_ptr(), custom: null_mut(), ncustom: 0, index: 1,
        file: buf.as_mut_ptr(), nfile: buf.len() as u32, title_out: null_mut(), ntitle_out: 0, dir: null_mut(), title: t.as_ptr(),
        flags: 0x200 | 0x80000 | 0x1000 | 0x800,
        off: 0, ext_off: 0, def_ext: null_mut(), data: 0, hook: null_mut(), template: null_mut(), res: null_mut(), res2: 0, flags_ex: 0 };
    if unsafe { GetOpenFileNameW(&mut o) } == 0 { return vec![]; }
    let parts: Vec<String> = buf.split(|&c| c == 0).take_while(|p| !p.is_empty()).map(String::from_utf16_lossy).collect();
    match parts.len() { 0 => vec![], 1 => parts, _ => parts[1..].iter().map(|n| Path::new(&parts[0]).join(n).to_string_lossy().into_owned()).collect() }
}
fn pick_folder(h: H, title: &str) -> Option<PathBuf> {
    let t = w(title);
    let mut name = vec![0u16; 260];
    let b = BrowseInfo { owner: h, root: null_mut(), display: name.as_mut_ptr(), title: t.as_ptr(), flags: 0x1 | 0x40, cb: null_mut(), lp: 0, image: 0 };
    unsafe {
        let id = SHBrowseForFolderW(&b);
        if id.is_null() { return None; }
        let mut path = vec![0u16; 1024];
        let ok = SHGetPathFromIDListW(id, path.as_mut_ptr());
        CoTaskMemFree(id);
        if ok == 0 { return None; }
        Some(PathBuf::from(String::from_utf16_lossy(&path[..path.iter().position(|&c| c == 0).unwrap_or(0)])))
    }
}

fn lo(l: isize) -> i32 { (l & 0xffff) as i16 as i32 }
fn hi(l: isize) -> i32 { ((l >> 16) & 0xffff) as i16 as i32 }

unsafe extern "system" fn wndproc(h: H, m: u32, wp: usize, lp: isize) -> isize {
    #[allow(static_mut_refs)]
    if APP.is_none() { return DefWindowProcW(h, m, wp, lp); }
    let a = app();
    match m {
        0x0002 => { PostQuitMessage(0); 0 }
        0x000F => { let mut ps = [0u8; 80]; let dc = BeginPaint(h, &mut ps); a.paint(dc); EndPaint(h, &ps); 0 }
        0x0014 => 1,
        0x0005 => { a.redraw(); 0 }
        0x0024 => { let p = lp as *mut i32; *p.add(6) = a.px(1000); *p.add(7) = a.px(600); 0 }
        0x02E0 => {
            a.s = (wp & 0xffff) as f32 / 96.0; a.fonts();
            let r = &*(lp as *const Rect);
            SetWindowPos(h, null_mut(), r.l, r.t, r.r - r.l, r.b - r.t, 0x14);
            0
        }
        0x0113 => {
            if wp == 1 {
                a.tail();
                a.update_poll();
                if a.run.as_ref().is_some_and(|r| r.task == Task::Firmware) { if !BUSY.load(Relaxed) { a.firmware_done(); } } else { a.poll(); }
                if a.notice.as_ref().is_some_and(|n| !n.bad && n.since.elapsed().as_secs() >= 8) { a.notice = None; a.redraw(); }
                let secs = |r: &Option<Running>| r.as_ref().map_or(0, |r| r.start.elapsed().as_secs() + 1);
                let st = format!("{} {}", secs(&a.run), secs(&a.inst));
                if DIRTY.swap(false, Relaxed) || st != a.last_status { a.last_status = st; a.redraw(); }
            }
            0
        }
        0x0200 => {
            let (x, y) = (lo(lp), hi(lp));
            if !a.tracking { let mut t = TrackMouse { size: 24, flags: 2, hwnd: h, hover: 0 }; TrackMouseEvent(&mut t); a.tracking = true; }
            if let Some((y0, s0)) = a.drag {
                let (r, ms) = (a.area(), a.max_scroll());
                let thumb = (r.h() * r.h() / (r.h() + ms).max(1)).max(a.px(30));
                a.scroll = (s0 + (y - y0) * ms / (r.h() - thumb).max(1)).clamp(0, ms);
                a.redraw();
                return 0;
            }
            let hot = a.hit(x, y);
            if hot != a.hot { a.hot = hot; a.redraw(); }
            SetCursor(LoadCursorW(null_mut(), match hot { Act::Search => 32513, Act::None | Act::Game(_) => 32512, _ => 32649 }));
            0
        }
        0x02A3 => { a.tracking = false; if a.hot != Act::None { a.hot = Act::None; a.redraw(); } 0 }
        0x0020 => if lo(lp) == 1 { 1 } else { DefWindowProcW(h, m, wp, lp) },
        0x0201 | 0x0203 => {
            let (x, y) = (lo(lp), hi(lp));
            SetFocus(h);
            a.focus = Focus::Content;
            let r = a.area();
            if a.page != Page::Log && a.max_scroll() > 0 && r.has(x, y) && x >= r.r - a.px(12) { a.drag = Some((y, a.scroll)); SetCapture(h); return 0; }
            let act = a.hit(x, y);
            a.press(act);
            if m == 0x0203 && matches!(act, Act::Game(_)) { a.go_ahead(); }
            0
        }
        0x0202 => { if a.drag.take().is_some() { ReleaseCapture(); } 0 }
        0x0215 => { a.drag = None; 0 }
        0x0204 => {
            let (x, y) = (lo(lp), hi(lp));
            if let Act::Game(i) = a.hit(x, y) { a.sel = Some(i); a.focus = Focus::Content; a.redraw(); a.game_menu(x, y); a.redraw(); }
            0
        }
        0x020A => {
            let d = (wp >> 16) as i16 as i32;
            if a.page == Page::Log { a.log_scroll = (a.log_scroll + d / 40).max(0); } else { a.scroll = (a.scroll - d * a.px(90) / 120).clamp(0, a.max_scroll()); }
            a.redraw();
            0
        }
        0x0100 => {
            let ctrl = GetKeyState(0x11) < 0;
            let shift = GetKeyState(0x10) < 0;
            match (wp, ctrl, shift) {
                (0x46, true, _) => { a.go(Page::Library); a.focus = Focus::Search; }
                (0x4F, true, _) => a.command(C_INSTALL),
                (0x42, true, _) => a.command(C_BOOT_MENU),
                (0x4C, true, _) => a.go(Page::Log),
                (0x31..=0x34, true, _) => { a.focus = Focus::Content; a.go([Page::Library, Page::Settings, Page::Controls, Page::Log][wp - 0x31]); }
                (0x74, _, true) => a.command(C_STOP),
                (0x74, _, false) => a.command(C_REFRESH),
                (0x09, false, _) => a.tab(shift),
                (0x1B, _, _) => { if !a.search.is_empty() { a.search.clear(); a.filter(); } else if a.focus != Focus::Content { a.focus = Focus::Content; } else { a.notice = None; } }
                (0x0D | 0x20, _, _) if matches!(a.focus, Focus::On(_)) => { if let Focus::On(act) = a.focus { if a.hits.iter().any(|x| x.1 == act) { a.press(act); } else { a.focus = Focus::Content; } } }
                (0x0D, _, _) if a.page == Page::Library => { a.focus = Focus::Content; a.go_ahead(); }
                (0x21..=0x28, _, _) if a.page == Page::Library && !a.view.is_empty() && !(a.focus == Focus::Search && matches!(wp, 0x23..=0x25 | 0x27)) => {
                    a.focus = Focus::Content;
                    let cols = a.columns() as isize;
                    let row = if a.grid { a.cell(0).h() + a.px(10) } else { a.px(60) };
                    let page = (a.area().h() / row.max(1)).max(1) as isize * cols;
                    let cur = a.sel.unwrap_or(0) as isize;
                    let n = a.view.len() as isize;
                    let next = match wp { 0x28 => cur + cols, 0x26 => cur - cols, 0x27 if a.grid => cur + 1, 0x25 if a.grid => cur - 1, 0x22 => cur + page, 0x21 => cur - page, 0x24 => 0, 0x23 => n - 1, _ => cur };
                    a.sel = Some(if next < 0 && wp == 0x26 { cur } else { next.clamp(0, n - 1) } as usize);
                    a.ensure_visible();
                }
                (0x21..=0x28, _, _) if a.page != Page::Library => {
                    let page = a.area().h() - a.px(40);
                    let d = match wp { 0x28 => a.px(60), 0x26 => -a.px(60), 0x22 => page, 0x21 => -page, 0x24 => -1_000_000, 0x23 => 1_000_000, _ => 0 };
                    if a.page == Page::Log { a.log_scroll = (a.log_scroll - d / a.px(18)).max(0); } else { a.scroll = (a.scroll + d).clamp(0, a.max_scroll()); }
                }
                _ => return DefWindowProcW(h, m, wp, lp),
            }
            a.redraw();
            0
        }
        0x0102 => {
            if a.focus == Focus::Search && a.page == Page::Library {
                match wp { 8 => { a.search.pop(); } c if c >= 32 && c != 127 => if let Some(ch) = char::from_u32(c as u32) { a.search.push(ch); }, _ => return 0 }
                a.filter(); a.scroll = 0; a.redraw();
            }
            0
        }
        0x0112 if wp & 0xfff0 == 0xF100 && lp != 32 => 0,
        0x0233 => {
            let d = wp as H;
            let files = (0..DragQueryFileW(d, u32::MAX, null_mut(), 0)).map(|i| {
                let mut b = vec![0u16; DragQueryFileW(d, i, null_mut(), 0) as usize + 1];
                let n = DragQueryFileW(d, i, b.as_mut_ptr(), b.len() as u32) as usize;
                String::from_utf16_lossy(&b[..n])
            }).collect();
            DragFinish(d);
            a.install_paths(files);
            0
        }
        0x0010 => {
            let ask = if a.inst.is_some() { "A game is still being installed. Stop and close Orbit4?\n\nIt cannot start until it is installed again." }
                      else if a.run.as_ref().is_some_and(|r| r.task == Task::Firmware) { "The firmware is still being installed. Stop and close Orbit4?" }
                      else if a.run.is_some() { "The emulator is still running. Stop it and close Orbit4?" } else { "" };
            if !ask.is_empty() && !confirm(h, ask) { return 0; }
            a.save_window();
            a.stop();
            a.stop_install();
            a.update_apply(false);
            DefWindowProcW(h, m, wp, lp)
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

fn locate() -> (PathBuf, PathBuf, PathBuf) {
    let exe = std::env::current_exe().unwrap_or_default();
    let mut root = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    for _ in 0..3 { if root.join("factory").exists() { break; } match root.parent() { Some(p) => root = p.to_path_buf(), None => break } }
    if !root.join("factory").exists() { root = exe.parent().map(Path::to_path_buf).unwrap_or_default(); }
    let core = [root.join("bin/orbit4.exe"), root.join("target/release/orbit4.exe"), exe.with_file_name("orbit4.exe")].into_iter().find(|p| p.exists()).unwrap_or(root.join("bin/orbit4.exe"));
    let firmware = [root.join("firmware"), root.join("../ps4fs")].into_iter().find(|p| p.exists()).unwrap_or(root.join("firmware"));
    (root, core, std::fs::canonicalize(&firmware).map(|p| PathBuf::from(p.to_string_lossy().trim_start_matches(r"\\?\"))).unwrap_or(firmware))
}

fn main() {
    std::panic::set_hook(Box::new(|i| {
        let p = std::env::current_exe().unwrap_or_default().with_file_name("orbit4-ui-crash.txt");
        let _ = std::fs::write(p, format!("{i}\n{}", std::backtrace::Backtrace::force_capture()));
    }));
    unsafe {
        SetProcessDpiAwarenessContext(-4);
        CoInitializeEx(null_mut(), 0x2);
        SetPreferredAppMode(2);
        FlushMenuThemes();
        let mut token = 0usize;
        let gdip = GdiplusStartup(&mut token, &GdipStart { version: 1, debug: null_mut(), no_thread: 0, no_codecs: 0 }, null_mut()) == 0;

        let (root, core, firmware) = locate();
        let cfg = read_kv(&root.join("config/settings.txt"));
        let inst = GetModuleHandleW(null_mut());
        let class = w("Orbit4Window");
        RegisterClassW(&WndClass { style: 0x8 | 0x3, proc_: wndproc, extra: [0, 0], inst, icon: LoadIconW(inst, 1), cursor: LoadCursorW(null_mut(), 32512), brush: null_mut(), menu: null_mut(), name: class.as_ptr() });
        let hwnd = CreateWindowExW(0, class.as_ptr(), w(&format!("Orbit4 {}", update::VERSION)).as_ptr(), 0x00CF_0000,
                                   0x8000_0000u32 as i32, 0x8000_0000u32 as i32, 1400, 820, null_mut(), null_mut(), inst, null_mut());
        if hwnd.is_null() { message(null_mut(), &format!("The window cannot be made (error {}).", GetLastError()), 0x10); return; }
        let s = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
        let dark = 1i32;
        DwmSetWindowAttribute(hwnd, 20, &dark, 4);
        let caption = rgb(BAR) as i32;
        DwmSetWindowAttribute(hwnd, 35, &caption, 4);
        let sort = get(&cfg, "sort").and_then(|v| v.split_once(' ')).and_then(|(c, up)| Some((c.parse().ok()?, up == "1"))).unwrap_or((1, true));
        let place: Vec<i32> = get(&cfg, "window").unwrap_or("").split(' ').filter_map(|v| v.parse().ok()).collect();
        APP = Some(App {
            drag: None, hwnd, s, root: root.clone(), core, firmware, fw_version: None, games: vec![], view: vec![], sel: None, scroll: 0, content_h: 0, sort, grid: get(&cfg, "view") != Some("list"),
            page: Page::Library, search: String::new(), focus: Focus::Content, hot: Act::None, hits: vec![], tracking: false,
            log_tab: 0, log_scroll: 0, logfile: vec![], log_pos: 0, log_len: 0,
            played: read_kv(&root.join("config/played.txt")), compat: read_kv(&root.join("config/compat.txt")), cfg,
            run: None, stopped: false, notice: None, inst: None, inst_stopped: false, queue: vec![], auto: vec![], done: read_kv(&root.join("config/installed-packages.txt")), seen: vec![], ticks: 0,
            release: None, up: None, staged: None, up_lock: None, updates: false, checking: false,
            logo: null_mut(), fonts: [null_mut(); 6], gdip, last_status: String::new(), pics: vec![],
        });
        let a = app();
        a.fonts();
        say(&format!("Orbit4 {} - {}", update::VERSION, root.display()));
        a.updates = update::supported(&root);
        if a.updates {
            if update::recover(&root) { a.tell("The last update did not finish, so the version before it was put back.", true, None); }
            let r = root.clone();
            std::thread::spawn(move || update::clean(&r));
            if a.setting("updates") != Some("0") { a.check(false); }
        }
        let args: Vec<String> = std::env::args().skip(1).collect();
        if args.first().is_some_and(|x| x == "--updated") { a.tell(format!("Orbit4 is now version {}.", update::VERSION), false, Some(("What\u{2019}s new", Act::Cmd(C_NEWS)))); }
        if !a.core.exists() { let t = format!("The emulator is missing: {}", a.core.display()); a.tell(t, true, None); }
        a.refresh();
        SetWindowPos(hwnd, null_mut(), 0, 0, (1400.0 * s) as i32, (820.0 * s) as i32, 0x2 | 0x4);
        if let [l, t, r, b, max] = place[..] {
            SetWindowPlacement(hwnd, &Placement { size: 44, show: if max == 1 { 3 } else { 1 }, min: [-1; 2], max: [-1; 2], normal: Rect { l, t, r, b }, ..Default::default() });
        } else { ShowWindow(hwnd, 1); }
        DragAcceptFiles(hwnd, 1);
        let pups: Vec<String> = args.into_iter().filter(|x| pup::named(x)).collect();
        if !pups.is_empty() { a.install_pup(pups); }
        a.install_paths(std::env::args().skip(1).filter(|x| x.to_lowercase().ends_with(".pkg") || Path::new(x).is_dir()).collect());
        SetTimer(hwnd, 1, 250, null_mut());
        let mut msg = [0u64; 6];
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 { TranslateMessage(&msg); DispatchMessageW(&msg); }
        for r in [&app().run, &app().inst].into_iter().flatten() { TerminateJobObject(r.job, 1); }
    }
}
