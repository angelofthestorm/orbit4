#![windows_subsystem = "windows"]
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const MAGIC: &[u8; 8] = b"ORBIT4PK";

#[link(name = "user32")]
extern "system" {
    fn MessageBoxW(owner: *mut c_void, text: *const u16, title: *const u16, kind: u32) -> i32;
}

fn message(text: &str, kind: u32) -> i32 {
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    unsafe { MessageBoxW(std::ptr::null_mut(), wide(text).as_ptr(), wide("Orbit4").as_ptr(), kind) }
}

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

fn unpack(exe: &[u8]) -> Option<Vec<(String, &[u8])>> {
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

fn install(dir: &Path, list: &[(String, &[u8])]) -> std::io::Result<()> {
    for (name, body) in list {
        let p = dir.join(name);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(p, body)?;
    }
    fs::create_dir_all(dir.join("firmware"))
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
    let exe = fs::read(&me).unwrap_or_default();
    let Some(list) = unpack(&exe) else {
        if !quiet {
            message("This file is incomplete. Download it again.", 0x10);
        }
        std::process::exit(1);
    };
    let dir = me.parent().unwrap_or(Path::new(".")).join("Orbit4");
    let ask = if dir.join("Orbit4.exe").exists() {
        format!("Update Orbit4 in this folder?\n\n{}\n\nYour firmware, games, users and saved data are kept.", dir.display())
    } else {
        format!("Put Orbit4 in this folder and start it?\n\n{}\n\nYou need a decrypted firmware dump from your own PS4. README.md in the folder explains the setup.", dir.display())
    };
    if !quiet && message(&ask, 0x41) != 1 {
        return;
    }
    if let Err(e) = install(&dir, &list) {
        if !quiet {
            message(&format!("Orbit4 could not be written to\n{}\n\n{e}\n\nClose Orbit4 if it is open, or move this file to another folder and try again.", dir.display()), 0x10);
        }
        std::process::exit(1);
    }
    if !quiet {
        let _ = Command::new(dir.join("Orbit4.exe")).current_dir(&dir).spawn();
    }
}
