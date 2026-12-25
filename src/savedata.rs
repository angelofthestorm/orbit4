use crate::cpu::Frame;
use crate::{fs, log, mem};
use std::path::PathBuf;
use std::sync::Mutex;

const PARAMETER: u64 = 0x809f_0000;
const NOT_MOUNTED: u64 = 0x809f_0004;
const EXISTS: u64 = 0x809f_0007;
const NOT_FOUND: u64 = 0x809f_0008;
const MOUNT_FULL: u64 = 0x809f_000c;
const BLOCK: u64 = 32768;
const PARAM_SIZE: usize = 0x530;

unsafe fn r32(at: u64) -> u32 { if mem::readable(at, 4) { (at as *const u32).read_unaligned() } else { 0 } }
unsafe fn r64(at: u64) -> u64 { if mem::readable(at, 8) { (at as *const u64).read_unaligned() } else { 0 } }
unsafe fn w32(at: u64, v: u32) { if mem::writable(at, 4) { (at as *mut u32).write_unaligned(v); } }
unsafe fn w64(at: u64, v: u64) { if mem::writable(at, 8) { (at as *mut u64).write_unaligned(v); } }
unsafe fn put(at: u64, b: &[u8]) { if mem::writable(at, b.len() as u64) { std::ptr::copy_nonoverlapping(b.as_ptr(), at as *mut u8, b.len()); } }
unsafe fn text(at: u64, n: usize) -> String {
    let mut s = vec![];
    for i in 0..n as u64 { if !mem::readable(at + i, 1) { break; } let c = *((at + i) as *const u8); if c == 0 { break; } s.push(c); }
    String::from_utf8_lossy(&s).into_owned()
}
fn valid(name: &str) -> bool { !name.is_empty() && name.len() < 32 && !name.starts_with('.') && !name.ends_with('.') && name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'@' | b'.')) }

fn folder(user: u32, title: &str, dir: &str) -> String { format!("/user/home/{user:x}/savedata/{title}/{dir}") }
fn host(path: &str) -> Option<PathBuf> { fs::writable(path) }
unsafe fn title_at(p: u64) -> Option<String> { if p == 0 { fs::title() } else { Some(text(p, 10)) } }

static MOUNTED: Mutex<[Option<(u32, String, u64)>; 16]> = Mutex::new([const { None }; 16]);
unsafe fn mount_point(p: u64) -> Option<usize> {
    let s = text(p, 16);
    s.strip_prefix("/savedata").and_then(|n| n.parse::<usize>().ok()).filter(|n| *n < 16)
}
fn used_blocks(dir: &PathBuf) -> u64 {
    fn size(p: &std::path::Path) -> u64 {
        std::fs::read_dir(p).map(|r| r.flatten().map(|e| {
            let m = e.metadata();
            if m.as_ref().is_ok_and(|m| m.is_dir()) { size(&e.path()) } else { m.map_or(0, |m| m.len()).div_ceil(BLOCK) * BLOCK }
        }).sum()).unwrap_or(0)
    }
    size(dir) / BLOCK
}

pub unsafe fn initialize(_: &Frame) -> u64 { 0 }

pub unsafe fn mount2(f: &Frame) -> u64 {
    let (req, res) = (f.arg(0), f.arg(1));
    mount(r32(req), fs::title(), text(r64(req + 8), 32), r64(req + 16), r32(req + 24), res)
}
pub unsafe fn mount1(f: &Frame) -> u64 {
    let (req, res) = (f.arg(0), f.arg(1));
    mount(r32(req), title_at(r64(req + 8)), text(r64(req + 16), 32), r64(req + 32), r32(req + 40), res)
}
unsafe fn mount(user: u32, title: Option<String>, name: String, blocks: u64, mode: u32, res: u64) -> u64 {
    let Some(title) = title.filter(|_| valid(&name)) else {
        log!("save data: refused to mount {name:?}");
        return PARAMETER;
    };
    let path = folder(user, &title, &name);
    let Some(dir) = host(&path) else { return PARAMETER };
    let create = mode & (4 | 32) != 0;
    let fresh = !dir.is_dir();
    let r = (|| {
        if fresh && !create { return Err(NOT_FOUND); }
        if !fresh && mode & 4 != 0 && mode & 32 == 0 { return Err(EXISTS); }
        let mut m = MOUNTED.lock().unwrap();
        if m.iter().flatten().any(|x| x.0 == user && x.1 == name) { return Err(0x809f_0003u64); }
        let slot = m.iter().position(|x| x.is_none()).ok_or(MOUNT_FULL)?;
        if fresh { std::fs::create_dir_all(dir.join("sce_sys")).map_err(|_| 0x809f_000bu64)?; }
        let blocks = if blocks == 0 { std::fs::read_to_string(dir.join("sce_sys/blocks")).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(100_000) } else { blocks };
        if fresh { let _ = std::fs::write(dir.join("sce_sys/blocks"), blocks.to_string()); }
        m[slot] = Some((user, name.clone(), blocks));
        Ok(slot)
    })();
    log!("save data: mount {path} (mode {mode:#x}, {blocks} blocks) -> {}", match r { Ok(s) => format!("/savedata{s}{}", if fresh { ", created" } else { "" }), Err(e) => format!("error {e:#x}") });
    let slot = match r { Ok(s) => s, Err(e) => return e };
    let at = format!("/savedata{slot}");
    fs::mount(&at, &path);
    let mut mp = [0u8; 16];
    mp[..at.len()].copy_from_slice(at.as_bytes());
    put(res, &mp);
    w64(res + 16, 0);
    w32(res + 24, 0);
    w32(res + 28, fresh as u32);
    0
}
pub unsafe fn umount(f: &Frame) -> u64 {
    let Some(n) = mount_point(f.arg(0)) else { return PARAMETER };
    let at = format!("/savedata{n}");
    if MOUNTED.lock().unwrap()[n].take().is_none() { return NOT_MOUNTED; }
    fs::unmount(&at);
    log!("save data: unmount {at}");
    0
}
pub unsafe fn mount_info(f: &Frame) -> u64 {
    let Some(n) = mount_point(f.arg(0)) else { return PARAMETER };
    let Some((_, _, blocks)) = MOUNTED.lock().unwrap()[n].clone() else { return NOT_MOUNTED };
    let used = fs::mounted(&format!("/savedata{n}")).and_then(|p| host(&p)).map_or(0, |d| used_blocks(&d));
    w64(f.arg(1), blocks);
    w64(f.arg(1) + 8, blocks.saturating_sub(used));
    0
}
fn field(kind: u32) -> Option<(usize, usize)> {
    Some(match kind { 0 => (0, PARAM_SIZE), 1 => (0, 128), 2 => (128, 128), 3 => (256, 1024), 4 => (1280, 4), 5 => (1288, 8), _ => return None })
}
fn param_file(n: usize) -> Option<PathBuf> { host(&fs::mounted(&format!("/savedata{n}"))?).map(|d| d.join("sce_sys/param.bin")) }
pub unsafe fn set_param(f: &Frame) -> u64 {
    let (Some(n), kind, at, size) = (mount_point(f.arg(0)), f.arg(1) as u32, f.arg(2), f.arg(3) as usize) else { return PARAMETER };
    let Some(file) = param_file(n) else { return NOT_MOUNTED };
    let mut p = std::fs::read(&file).unwrap_or_default();
    p.resize(PARAM_SIZE, 0);
    let Some((off, len)) = field(kind) else { return PARAMETER };
    let len = len.min(size.max(if kind == 0 { PARAM_SIZE } else { 0 }));
    if !mem::readable(at, len as u64) { return PARAMETER; }
    p[off..off + len].copy_from_slice(std::slice::from_raw_parts(at as *const u8, len));
    if kind != 5 { let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()); p[1288..1296].copy_from_slice(&t.to_le_bytes()); }
    let _ = std::fs::write(file, p);
    0
}
pub unsafe fn get_param(f: &Frame) -> u64 {
    let (Some(n), kind, at, size) = (mount_point(f.arg(0)), f.arg(1) as u32, f.arg(2), f.arg(3) as usize) else { return PARAMETER };
    let Some(file) = param_file(n) else { return NOT_MOUNTED };
    let mut p = std::fs::read(&file).unwrap_or_default();
    p.resize(PARAM_SIZE, 0);
    let Some((off, len)) = field(kind) else { return PARAMETER };
    let len = len.min(size);
    if !mem::writable(at, len as u64) { return PARAMETER; }
    put(at, &p[off..off + len]);
    if f.arg(4) != 0 { w64(f.arg(4), len as u64); }
    0
}
pub unsafe fn save_icon(f: &Frame) -> u64 {
    let Some(n) = mount_point(f.arg(0)) else { return PARAMETER };
    let Some(file) = param_file(n) else { return NOT_MOUNTED };
    let (at, size) = (r64(f.arg(1)), r64(f.arg(1) + 16));
    if size == 0 || size > 1 << 24 || !mem::readable(at, size) { return PARAMETER; }
    let _ = std::fs::write(file.with_file_name("icon0.png"), std::slice::from_raw_parts(at as *const u8, size as usize));
    0
}
pub unsafe fn load_icon(f: &Frame) -> u64 {
    let Some(n) = mount_point(f.arg(0)) else { return PARAMETER };
    let Some(file) = param_file(n) else { return NOT_MOUNTED };
    let Ok(b) = std::fs::read(file.with_file_name("icon0.png")) else { return NOT_FOUND };
    let (at, room) = (r64(f.arg(1)), r64(f.arg(1) + 8));
    if (b.len() as u64) > room { return PARAMETER; }
    put(at, &b);
    w64(f.arg(1) + 16, b.len() as u64);
    0
}
fn recover_worlds(loose: &std::path::Path, saves: &std::path::Path) {
    fn copy(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
        std::fs::create_dir_all(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            if e.file_type()?.is_dir() { copy(&e.path(), &to.join(e.file_name()))? } else { std::fs::copy(e.path(), to.join(e.file_name()))?; }
        }
        Ok(())
    }
    let Ok(list) = std::fs::read_dir(loose) else { return };
    for e in list.flatten() {
        let (world, id) = (e.path().join("P"), e.file_name().to_string_lossy().into_owned());
        let (name, mark) = (format!("BedrockWorld{id}P1"), e.path().join("copied"));
        let to = saves.join(&name);
        if !valid(&name) || !id.ends_with('@') || mark.exists() || to.exists() { continue; }
        let Ok(changed) = std::fs::metadata(world.join("level.dat")).and_then(|m| m.modified()) else { continue };
        let part = saves.join(format!(".{name}"));
        let _ = std::fs::remove_dir_all(&part);
        let done = (|| {
            copy(&world, &part)?;
            std::fs::create_dir_all(part.join("sce_sys"))?;
            std::fs::write(part.join("sce_sys/blocks"), (used_blocks(&part) * 2).max(960).to_string())?;
            let mut p = vec![0u8; PARAM_SIZE];
            p[..9].copy_from_slice(b"Minecraft");
            let title = std::fs::read(world.join("levelname.txt")).unwrap_or_default();
            let n = title.len().min(127);
            p[128..128 + n].copy_from_slice(&title[..n]);
            let t = changed.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            p[1288..1296].copy_from_slice(&t.to_le_bytes());
            std::fs::write(part.join("sce_sys/param.bin"), p)?;
            std::fs::rename(&part, &to)?;
            std::fs::write(&mark, name.as_bytes())
        })();
        if done.is_err() { let _ = std::fs::remove_dir_all(&part); }
        log!("save data: loose world {id} -> {name}: {}", if done.is_ok() { "copied" } else { "could not be copied" });
    }
}
pub unsafe fn dir_name_search(f: &Frame) -> u64 {
    let (c, r) = (f.arg(0), f.arg(1));
    let user = r32(c);
    let Some(title) = title_at(r64(c + 8)) else { return PARAMETER };
    let pattern = if r64(c + 16) == 0 { "%".to_string() } else { text(r64(c + 16), 32) };
    let (key, descending) = (r32(c + 24), r32(c + 28) == 1);
    let base = host(&format!("/user/home/{user:x}/savedata/{title}"));
    if let (true, Some(b), Some(loose)) = (pattern.starts_with("BedrockWorld"), &base, host("/minecraftWorlds")) { recover_worlds(&loose, b); }
    let matches = |n: &str| match pattern.find('%') { Some(i) => n.starts_with(&pattern[..i]) && n.ends_with(&pattern[i + 1..]), None => n == pattern };
    let mut found: Vec<(String, PathBuf)> = base.and_then(|b| std::fs::read_dir(b).ok()).map(|d| d.flatten().filter(|e| e.path().is_dir())
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path())).filter(|(n, _)| valid(n) && matches(n)).collect()).unwrap_or_default();
    let time = |p: &PathBuf| std::fs::metadata(p.join("sce_sys/param.bin")).or_else(|_| std::fs::metadata(p)).and_then(|m| m.modified()).ok();
    match key { 0 => found.sort_by(|a, b| a.0.cmp(&b.0)), 3 => found.sort_by_key(|x| time(&x.1)), _ => found.sort_by_key(|x| used_blocks(&x.1)) }
    if descending { found.reverse(); }
    let (names, room, params, infos) = (r64(r + 8), r32(r + 16) as usize, r64(r + 24), r64(r + 32));
    let set = found.len().min(room);
    for (i, (n, p)) in found.iter().take(set).enumerate() {
        let i = i as u64;
        let mut b = [0u8; 32];
        b[..n.len()].copy_from_slice(n.as_bytes());
        if names != 0 { put(names + i * 32, &b); }
        if params != 0 {
            let mut d = std::fs::read(p.join("sce_sys/param.bin")).unwrap_or_default();
            d.resize(PARAM_SIZE, 0);
            put(params + i * PARAM_SIZE as u64, &d);
        }
        if infos != 0 {
            let blocks = std::fs::read_to_string(p.join("sce_sys/blocks")).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(100_000u64);
            put(infos + i * 48, &[0; 48]);
            w64(infos + i * 48, blocks);
            w64(infos + i * 48 + 8, blocks.saturating_sub(used_blocks(p)));
        }
    }
    w32(r, found.len() as u32);
    w32(r + 20, set as u32);
    log!("save data: search {title} for {pattern:?}: {} found", found.len());
    0
}
pub unsafe fn delete(f: &Frame) -> u64 {
    let d = f.arg(0);
    let (user, name) = (r32(d), text(r64(d + 16), 32));
    let Some(title) = title_at(r64(d + 8)) else { return PARAMETER };
    if !valid(&name) { return PARAMETER; }
    if MOUNTED.lock().unwrap().iter().flatten().any(|x| x.0 == user && x.1 == name) { return 0x809f_0003; }
    let Some(dir) = host(&folder(user, &title, &name)) else { return PARAMETER };
    if !dir.is_dir() { return NOT_FOUND; }
    let _ = std::fs::remove_dir_all(&dir);
    log!("save data: deleted {}", folder(user, &title, &name));
    0
}
pub unsafe fn not_found(_: &Frame) -> u64 { NOT_FOUND }

pub unsafe fn download_space(f: &Frame) -> u64 { space(f, "/download0") }
pub unsafe fn temporary_space(f: &Frame) -> u64 { space(f, "/temp0") }
unsafe fn space(f: &Frame, root: &str) -> u64 {
    let sfo = fs::resolve("/app0/sce_sys/param.sfo").and_then(|p| std::fs::read(p).ok()).and_then(|b| crate::pkg::Sfo::parse(&b));
    let mib = sfo.as_ref().map_or(0, |s| s.int("DOWNLOAD_DATA_SIZE").unwrap_or(0).max(s.int("DOWNLOAD_DATA_SIZE_1").unwrap_or(0)));
    let quota = if mib == 0 { 1 << 20 } else { mib as u64 * 1024 };
    let used = host(root).map_or(0, |d| used_blocks(&d) * BLOCK / 1024);
    w64(f.arg(1), quota.saturating_sub(used));
    0
}

pub unsafe fn temporary_mount(f: &Frame) -> u64 {
    let Some(dir) = host("/temp0") else { return PARAMETER };
    if f.arg(0) & 1 != 0 { let _ = std::fs::remove_dir_all(&dir); }
    let _ = std::fs::create_dir_all(&dir);
    let mut mp = [0u8; 16];
    mp[..6].copy_from_slice(b"/temp0");
    put(f.arg(1), &mp);
    log!("temporary data: mount /temp0{}", if f.arg(0) & 1 != 0 { " (emptied)" } else { "" });
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn names() {
        assert!(valid("BedrockWorldjEzxSE4cZ3U@P1") && valid("CUSA00744-261225015226.1") && valid("SAVEDATA00"));
        assert!(!valid("") && !valid("..") && !valid("a/b") && !valid("a\\b") && !valid(".a") && !valid("a.") && !valid("../a") && !valid(&"x".repeat(32)));
    }
    #[test] fn worlds_are_copied_once() {
        let d = std::env::temp_dir().join(format!("orbit4-worlds-{}", std::process::id()));
        let (loose, saves) = (d.join("minecraftWorlds"), d.join("saves"));
        std::fs::create_dir_all(loose.join("AbC-_1@/P/db")).unwrap();
        std::fs::create_dir_all(loose.join("empty@/P")).unwrap();
        std::fs::create_dir_all(&saves).unwrap();
        std::fs::write(loose.join("AbC-_1@/P/level.dat"), b"level").unwrap();
        std::fs::write(loose.join("AbC-_1@/P/levelname.txt"), b"My World").unwrap();
        std::fs::write(loose.join("AbC-_1@/P/db/CURRENT"), b"x").unwrap();
        recover_worlds(&loose, &saves);
        let w = saves.join("BedrockWorldAbC-_1@P1");
        assert_eq!(std::fs::read(w.join("db/CURRENT")).unwrap(), b"x");
        assert_eq!(&std::fs::read(w.join("sce_sys/param.bin")).unwrap()[128..136], b"My World");
        assert!(loose.join("AbC-_1@/P/level.dat").exists());
        assert_eq!(std::fs::read_dir(&saves).unwrap().count(), 1);
        std::fs::remove_dir_all(&w).unwrap();
        recover_worlds(&loose, &saves);
        assert!(!w.exists());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
