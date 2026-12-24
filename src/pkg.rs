use crate::crypto::{self, Xts};
use crate::{inflate, pkg_keys as keys};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

fn be32(b: &[u8], o: usize) -> u32 { u32::from_be_bytes(b[o..o + 4].try_into().unwrap()) }
fn be64(b: &[u8], o: usize) -> u64 { u64::from_be_bytes(b[o..o + 8].try_into().unwrap()) }
fn le16(b: &[u8], o: usize) -> u16 { u16::from_le_bytes(b[o..o + 2].try_into().unwrap()) }
fn le32(b: &[u8], o: usize) -> u32 { u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) }
fn le64(b: &[u8], o: usize) -> u64 { u64::from_le_bytes(b[o..o + 8].try_into().unwrap()) }

fn read_at(f: &mut File, at: u64, len: usize) -> Result<Vec<u8>, String> {
    let mut v = vec![0u8; len];
    f.seek(SeekFrom::Start(at)).and_then(|_| f.read_exact(&mut v)).map_err(|e| format!("reading the package at {at:#x}: {e}"))?;
    Ok(v)
}

pub struct Sfo(pub Vec<(String, SfoValue)>);
#[derive(Clone, Debug)]
pub enum SfoValue { Text(String), Int(u32) }
impl Sfo {
    pub fn parse(b: &[u8]) -> Option<Sfo> {
        if b.get(..4)? != b"\0PSF" { return None; }
        let (keys, data, n) = (le32(b, 8) as usize, le32(b, 12) as usize, le32(b, 16) as usize);
        let mut out = vec![];
        for i in 0..n {
            let e = 20 + i * 16;
            let (ko, fmt, len, doff) = (le16(b, e) as usize, le16(b, e + 2), le32(b, e + 4) as usize, le32(b, e + 12) as usize);
            let k = b.get(keys + ko..)?;
            let key = String::from_utf8_lossy(&k[..k.iter().position(|&c| c == 0)?]).into_owned();
            let v = b.get(data + doff..data + doff + len)?;
            out.push((key, if fmt == 0x0404 { SfoValue::Int(le32(v, 0)) } else {
                SfoValue::Text(String::from_utf8_lossy(&v[..v.iter().position(|&c| c == 0).unwrap_or(v.len())]).into_owned())
            }));
        }
        Some(Sfo(out))
    }
    pub fn text(&self, k: &str) -> Option<String> {
        self.0.iter().find(|(n, _)| n == k).and_then(|(_, v)| if let SfoValue::Text(s) = v { Some(s.clone()) } else { None })
    }
    pub fn int(&self, k: &str) -> Option<u32> {
        self.0.iter().find(|(n, _)| n == k).and_then(|(_, v)| if let SfoValue::Int(i) = v { Some(*i) } else { None })
    }
}

pub struct Entry { pub id: u32, pub raw: [u8; 32], pub offset: u64, pub size: u64 }
pub struct Pkg {
    path: PathBuf,
    pub content_id: String,
    pub entries: Vec<Entry>,
    pub sfo: Option<Sfo>,
    pfs_offset: u64,
    pfs_size: u64,
}

impl Pkg {
    pub fn open(path: &Path) -> Result<Pkg, String> {
        let mut f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let h = read_at(&mut f, 0, 0x1000)?;
        if be32(&h, 0) != 0x7F434E54 { return Err("not a PS4 package (no CNT header)".into()); }
        let (count, table) = (be32(&h, 0x10) as u64, be32(&h, 0x18) as u64);
        let content_id = String::from_utf8_lossy(&h[0x40..0x64]).trim_end_matches('\0').to_string();
        let t = read_at(&mut f, table, count as usize * 32)?;
        let entries: Vec<Entry> = t.chunks_exact(32).map(|e| Entry { id: be32(e, 0), raw: e.try_into().unwrap(), offset: be32(e, 16) as u64, size: be32(e, 20) as u64 }).collect();
        let sfo = entries.iter().find(|e| e.id == 0x1000).and_then(|e| read_at(&mut f, e.offset, e.size as usize).ok()).and_then(|b| Sfo::parse(&b));
        Ok(Pkg { path: path.into(), content_id, entries, sfo, pfs_offset: be64(&h, 0x410), pfs_size: be64(&h, 0x418) })
    }
    pub fn title_id(&self) -> String {
        self.sfo.as_ref().and_then(|s| s.text("TITLE_ID")).unwrap_or_else(|| self.content_id.get(7..16).unwrap_or("UNKNOWN").to_string())
    }
    pub fn category(&self) -> String { self.sfo.as_ref().and_then(|s| s.text("CATEGORY")).unwrap_or_default() }

    fn ekpfs(&self, f: &mut File) -> Result<[u8; 32], String> {
        let ek = self.entries.iter().find(|e| e.id == 0x10).ok_or("the package has no key table")?;
        let ik = self.entries.iter().find(|e| e.id == 0x20).ok_or("the package has no image key")?;
        let keyblock = read_at(f, ek.offset + 32 + 7 * 32 + 3 * 256, 256)?;
        let dk3 = crypto::rsa_decrypt(&keyblock, keys::DK3_N, keys::DK3_D).ok_or(
            "this package is encrypted for one console (a store purchase), not fake-signed, so it cannot be installed here. \
             Make a fake-signed package from your console's dump first")?;
        let mut cat = ik.raw.to_vec();
        cat.extend_from_slice(&dk3[..32.min(dk3.len())]);
        cat.resize(64, 0);
        let iv_key = crypto::sha256(&cat);
        let mut img = read_at(f, ik.offset, 256)?;
        crypto::cbc_decrypt(iv_key[16..32].try_into().unwrap(), iv_key[..16].try_into().unwrap(), &mut img);
        let k = crypto::rsa_decrypt(&img, keys::FAKE_N, keys::FAKE_D).ok_or("the image key does not open with the fake-package key")?;
        k.get(..32).and_then(|s| s.try_into().ok()).ok_or_else(|| "the image key is too short".into())
    }
}

struct Outer { f: File, base: u64, xts: Option<Xts>, plain: u64 }
impl Outer {
    fn read(&mut self, at: u64, len: usize) -> Result<Vec<u8>, String> {
        let start = at & !0xfff;
        let end = (at + len as u64 + 0xfff) & !0xfff;
        let mut v = read_at(&mut self.f, self.base + start, (end - start) as usize)?;
        if let Some(x) = &self.xts {
            let first_enc = self.plain.max(start);
            if first_enc < end {
                let o = (first_enc - start) as usize;
                x.decrypt(first_enc / 0x1000, &mut v[o..]);
            }
        }
        let o = (at - start) as usize;
        Ok(v[o..o + len].to_vec())
    }
}

struct Inner { outer: Outer, at: u64, map: Vec<u64>, block: u64 }
impl Inner {
    fn block(&mut self, i: u64) -> Result<Vec<u8>, String> { self.blocks(i, 1).map(|mut v| v.pop().unwrap()) }
    fn blocks(&mut self, first: u64, n: u64) -> Result<Vec<Vec<u8>>, String> {
        let last = (first + n).min(self.map.len() as u64 - 1);
        if first >= last { return Err(format!("block {first} is past the end of the file system")); }
        let (s, e) = (self.map[first as usize], self.map[last as usize]);
        let raw = self.outer.read(self.at + s, (e - s) as usize)?;
        let mut out = vec![];
        for i in first..last {
            let (a, b) = ((self.map[i as usize] - s) as usize, (self.map[i as usize + 1] - s) as usize);
            let c = &raw[a..b];
            if c.len() as u64 >= self.block { out.push(c[..self.block as usize].to_vec()); continue; }
            let mut d = Vec::with_capacity(self.block as usize);
            inflate::zlib(c, &mut d).map_err(|e| format!("block {i}: {e}"))?;
            d.resize(self.block as usize, 0);
            out.push(d);
        }
        Ok(out)
    }
}

struct Node { size: u64, loc: u64 }
struct FileJob { path: PathBuf, node: Node }

fn inode(inodes: &[u8], ino: u64, isz: usize, per: usize, bs: usize) -> Result<Node, String> {
    let o = (ino as usize / per) * bs + (ino as usize % per) * isz;
    let n = inodes.get(o..o + isz).ok_or(format!("inode {ino} is out of range"))?;
    Ok(Node { size: le64(n, 8), loc: le32(n, 0x64) as u64 })
}

fn dirents(fs: &mut Inner, n: &Node) -> Result<Vec<(u64, u32, String)>, String> {
    let mut out = vec![];
    let bs = fs.block as usize;
    let nb = (n.size as usize).div_ceil(bs).max(1) as u64;
    for (k, b) in fs.blocks(n.loc, nb)?.into_iter().enumerate() {
        let lim = (n.size as usize - k * bs).min(bs);
        let mut p = 0;
        while p + 16 <= lim {
            let (ino, ty, nl, es) = (le32(&b, p), le32(&b, p + 4), le32(&b, p + 8) as usize, le32(&b, p + 12) as usize);
            if ino == 0 || es == 0 { break; }
            let name = String::from_utf8_lossy(b.get(p + 16..p + 16 + nl).ok_or("damaged directory")?).into_owned();
            out.push((ino as u64, ty, name));
            p += es;
        }
    }
    Ok(out)
}

pub struct Progress { pub done: AtomicU64, pub total: AtomicU64, pub files: AtomicUsize }
pub static PROGRESS: Progress = Progress { done: AtomicU64::new(0), total: AtomicU64::new(0), files: AtomicUsize::new(0) };

static BATCH: std::sync::Mutex<(usize, usize, u64, u64, u64)> = std::sync::Mutex::new((1, 1, 0, 0, 0));
static BEGAN: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
static WROTE: AtomicU64 = AtomicU64::new(0);
fn for_window() -> bool { std::env::var_os("ORBIT4_PROGRESS").is_some() }
#[link(name = "kernel32")]
extern "system" { fn GetDiskFreeSpaceExW(dir: *const u16, free: *mut u64, total: *mut u64, all: *mut u64) -> i32; }
fn free_space(dir: &Path) -> Option<u64> {
    let d: Vec<u16> = dir.to_string_lossy().encode_utf16().chain([0]).collect();
    let mut n = 0;
    (unsafe { GetDiskFreeSpaceExW(d.as_ptr(), &mut n, std::ptr::null_mut(), std::ptr::null_mut()) } != 0).then_some(n)
}

pub struct Installed { pub title_id: String, pub name: String, pub category: String, pub version: String, pub dest: PathBuf, pub files: usize, pub bytes: u64 }

fn place(p: &Pkg) -> String {
    let t = p.title_id();
    match p.category().as_str() {
        c if c.starts_with("gp") => format!("user/patch/{t}"),
        "ac" => format!("user/addcont/{t}/{}", p.content_id.get(20..).unwrap_or("addon")),
        _ => format!("user/app/{t}"),
    }
}

fn note(root: &Path, rel: &str) -> PathBuf { root.join("user/.installing").join(rel.replace(['/', '\\'], "-")) }
fn cut_off(eboot: &Path) -> bool {
    let (Ok(mut f), Ok(m)) = (File::open(eboot), std::fs::metadata(eboot)) else { return false };
    let mut h = [0u8; 0x18];
    f.read_exact(&mut h).is_ok() && h[..4] == [0x4f, 0x15, 0x3d, 0x1d] && u64::from_le_bytes(h[0x10..].try_into().unwrap()) > m.len()
}
pub fn incomplete(root: &Path, title: &str) -> bool {
    ["user/app", "user/patch"].iter().any(|d| note(root, &format!("{d}/{title}")).exists() || cut_off(&root.join(d).join(title).join("eboot.bin")))
}
pub fn pictures(root: &Path, title: &str, all: bool) {
    let (from, meta) = (root.join("user/app").join(title).join("sce_sys"), root.join("user/appmeta").join(title));
    for n in ["param.sfo", "icon0.png", "pic0.png", "pic1.png", "snd0.at9", "save_data.png", "shareparam.json"] {
        if from.join(n).exists() && (all || !meta.join(n).exists()) { let _ = std::fs::create_dir_all(&meta); let _ = std::fs::copy(from.join(n), meta.join(n)); }
    }
}

pub fn install(pkg_path: &Path, root: &Path, mut say: impl FnMut(&str)) -> Result<Installed, String> {
    let p = Pkg::open(pkg_path)?;
    let mut f = File::open(&p.path).map_err(|e| e.to_string())?;
    let rel = place(&p);
    let dest = root.join(&rel);
    let name = p.sfo.as_ref().and_then(|s| s.text("TITLE")).unwrap_or_else(|| p.title_id());
    let version = p.sfo.as_ref().and_then(|s| s.text("APP_VER").or(s.text("VERSION"))).unwrap_or_default();
    say(&format!("{name} ({}, {}, version {version}) -> {}", p.title_id(), match p.category().as_str() { c if c.starts_with("gp") => "game update", "ac" => "add-on", _ => "game" }, dest.display()));

    if for_window() { let b = BATCH.lock().unwrap(); println!("@package {} {} {} {name}", b.0, b.1, p.title_id()); }
    let ekpfs = p.ekpfs(&mut f)?;

    let note = note(root, &rel);
    std::fs::create_dir_all(note.parent().unwrap()).and_then(|_| std::fs::write(&note, std::path::absolute(pkg_path).unwrap_or(pkg_path.into()).to_string_lossy().as_bytes())).map_err(|e| format!("{}: {e}", note.display()))?;
    let sce_sys = dest.join("sce_sys");
    std::fs::create_dir_all(&sce_sys).map_err(|e| e.to_string())?;
    for e in &p.entries {
        let Some(&(_, n)) = crate::pkg_names::NAMES.iter().find(|(id, _)| *id == e.id) else { continue };
        if e.id < 0x1000 { continue; }
        let b = read_at(&mut f, e.offset, e.size as usize)?;
        let out = sce_sys.join(n);
        if let Some(d) = out.parent() { let _ = std::fs::create_dir_all(d); }
        std::fs::write(&out, &b).map_err(|e| format!("{}: {e}", out.display()))?;
    }

    let hdr = read_at(&mut f, p.pfs_offset, 0x400)?;
    let mode = le16(&hdr, 0x1c);
    let obs = le32(&hdr, 0x20) as u64;
    let seed = &hdr[0x370..0x380];
    let mut msg = 1u32.to_le_bytes().to_vec();
    msg.extend_from_slice(seed);
    let k = crypto::hmac_sha256(&ekpfs, &msg);
    let xts = if mode & 4 != 0 { Some(Xts::new(k[16..32].try_into().unwrap(), k[..16].try_into().unwrap())) } else { None };
    let mut outer = Outer { f: File::open(&p.path).map_err(|e| e.to_string())?, base: p.pfs_offset, xts, plain: obs.max(0x1000) };

    let mut at = None;
    let mut o = 0x20000;
    while o < p.pfs_size {
        if outer.read(o, 4)? == b"PFSC" { at = Some(o); break; }
        o += 0x10000;
    }
    let at = at.ok_or("the package's file system could not be decrypted (no PFSC image inside)")?;
    let ph = outer.read(at, 0x30)?;
    let (block, offsets, length) = (le64(&ph, 0x10), le64(&ph, 0x18), le64(&ph, 0x28));
    if block == 0 || block > 1 << 20 { return Err("damaged PFSC header".into()); }
    let nblocks = length / block;
    let m = outer.read(at + offsets, (nblocks as usize + 1) * 8)?;
    let map: Vec<u64> = m.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())).collect();
    let mut fs = Inner { outer, at, map, block };

    let sb = fs.block(0)?;
    let (imode, bs, ninodes, iblocks, superroot) = (le16(&sb, 0x1c), le32(&sb, 0x20) as u64, le64(&sb, 0x30), le64(&sb, 0x40), le64(&sb, 0x48));
    if bs != block { return Err(format!("unexpected block size {bs:#x}")); }
    if imode & 3 != 0 { return Err(format!("this package's inner file system (mode {imode:#x}) is a kind not supported yet")); }
    let isz = 0xA8usize;
    let per = bs as usize / isz;
    let iblocks = iblocks.max((ninodes as usize).div_ceil(per) as u64);
    let inodes: Vec<u8> = fs.blocks(1, iblocks)?.concat();

    let root_dir = inode(&inodes, superroot, isz, per, bs as usize)?;
    let uroot = dirents(&mut fs, &root_dir)?.into_iter().find(|(_, t, n)| *t == 3 && n == "uroot").ok_or("the package has no root folder")?;
    let mut jobs = vec![];
    let mut stack = vec![(uroot.0, dest.clone())];
    while let Some((ino, dir)) = stack.pop() {
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let n = inode(&inodes, ino, isz, per, bs as usize)?;
        for (child, ty, name) in dirents(&mut fs, &n)? {
            if name.contains(['/', '\\', ':']) || name == "." || name == ".." { continue; }
            match ty {
                2 => jobs.push(FileJob { path: dir.join(&name), node: inode(&inodes, child, isz, per, bs as usize)? }),
                3 => stack.push((child, dir.join(&name))),
                _ => {}
            }
        }
    }

    let total: u64 = jobs.iter().map(|j| j.node.size).sum();
    PROGRESS.total.store(total, Relaxed);
    PROGRESS.done.store(0, Relaxed);
    PROGRESS.files.store(0, Relaxed);
    say(&format!("{} files, {:.1} GB", jobs.len(), total as f64 / 1e9));
    let have: u64 = jobs.iter().map(|j| std::fs::metadata(&j.path).map_or(0, |m| m.len().min(j.node.size))).sum();
    if let Some(free) = free_space(&dest) {
        if total - have > free { return Err(format!("not enough disk space: {:.1} GB more is needed, {:.1} GB is free", (total - have) as f64 / 1e9, free as f64 / 1e9)); }
    }
    jobs.sort_by(|a, b| b.node.size.cmp(&a.node.size));
    let count = jobs.len();
    let next = AtomicUsize::new(0);
    let (map, xts_keys) = (fs.map.clone(), (k, mode & 4 != 0));
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(16);
    let err: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                let run = || -> Result<(), String> {
                    let xts = if xts_keys.1 { Some(Xts::new(xts_keys.0[16..32].try_into().unwrap(), xts_keys.0[..16].try_into().unwrap())) } else { None };
                    let outer = Outer { f: File::open(&p.path).map_err(|e| e.to_string())?, base: p.pfs_offset, xts, plain: obs.max(0x1000) };
                    let mut fs = Inner { outer, at, map: map.clone(), block };
                    loop {
                        let i = next.fetch_add(1, Relaxed);
                        let Some(j) = jobs.get(i) else { return Ok(()) };
                        if err.lock().unwrap().is_some() { return Ok(()); }
                        let mut out = std::io::BufWriter::with_capacity(1 << 20, File::create(&j.path).map_err(|e| format!("{}: {e}", j.path.display()))?);
                        let mut left = j.node.size;
                        let mut b = 0;
                        let nb = j.node.size.div_ceil(block);
                        while b < nb {
                            let n = (nb - b).min(64);
                            for chunk in fs.blocks(j.node.loc + b, n).map_err(|e| format!("{}: {e}", j.path.display()))? {
                                let w = left.min(block) as usize;
                                out.write_all(&chunk[..w]).map_err(|e| format!("{}: {e}", j.path.display()))?;
                                left -= w as u64;
                                PROGRESS.done.fetch_add(w as u64, Relaxed);
                            }
                            b += n;
                        }
                        out.flush().map_err(|e| e.to_string())?;
                        PROGRESS.files.fetch_add(1, Relaxed);
                    }
                };
                if let Err(e) = run() { err.lock().unwrap().get_or_insert(e); }
            });
        }
        s.spawn(|| {
            let window = for_window();
            let (at, of, before, size, all) = *BATCH.lock().unwrap();
            let mut past = std::collections::VecDeque::from([(std::time::Instant::now(), 0u64)]);
            loop {
                let due = std::time::Instant::now() + std::time::Duration::from_millis(if window { 200 } else { 500 });
                while std::time::Instant::now() < due && PROGRESS.files.load(Relaxed) < count && err.lock().unwrap().is_none() { std::thread::sleep(std::time::Duration::from_millis(5)); }
                let (d, f) = (PROGRESS.done.load(Relaxed), PROGRESS.files.load(Relaxed));
                let now = std::time::Instant::now();
                past.push_back((now, d));
                while past.len() > 2 && now.duration_since(past[0].0).as_secs_f64() > 8.0 { past.pop_front(); }
                let speed = (d - past[0].1) as f64 / now.duration_since(past[0].0).as_secs_f64().max(0.001);
                let part = d as f64 / total.max(1) as f64;
                let over = f >= count || err.lock().unwrap().is_some();
                if window {
                    let whole = (before as f64 + part * size as f64) / all.max(1) as f64;
                    let left = (total - d) as f64 + (all - before - size) as f64 * total as f64 / size.max(1) as f64;
                    let (t, wrote) = (BEGAN.get_or_init(std::time::Instant::now).elapsed().as_secs_f64(), (WROTE.load(Relaxed) + d) as f64);
                    let eta = if t > 3.0 && whole > 0.05 && wrote > 0.0 { left * t / wrote } else { -1.0 };
                    println!("@progress {at} {of} {d} {total} {f} {count} {speed:.0} {whole:.5} {eta:.0}");
                } else { eprint!("\r  {:5.1}%  {f}/{count} files  {:.0} MB/s   ", part * 100.0, speed / 1e6); }
                if over { WROTE.fetch_add(d, Relaxed); if !window { eprintln!(); } break; }
            }
        });
    });
    if let Some(e) = err.into_inner().unwrap() { return Err(e); }

    if !p.category().starts_with("gp") && p.category() != "ac" {
        pictures(root, &p.title_id(), true);
    }
    std::fs::remove_file(&note).map_err(|e| format!("{}: {e}", note.display()))?;
    Ok(Installed { title_id: p.title_id(), name, category: p.category(), version, dest, files: count, bytes: total })
}

pub fn install_cli(paths: &[String]) -> Result<(), String> {
    if paths.is_empty() { return Err("--install needs one or more .pkg files".into()); }
    let root = PathBuf::from("runtime/fs");
    let mut found = vec![];
    for p in paths { packages(&PathBuf::from(p), 0, &mut found); }
    if found.is_empty() { return Err("no .pkg files there".into()); }
    let mut failed = vec![];
    let mut ps: Vec<(PathBuf, bool)> = found.into_iter().map(|p| {
        let upd = Pkg::open(&p).map(|k| k.category().starts_with("gp")).unwrap_or(false);
        (p, upd)
    }).collect();
    ps.sort_by_key(|(_, u)| *u);
    let sizes: Vec<u64> = ps.iter().map(|(p, _)| std::fs::metadata(p).map_or(0, |m| m.len())).collect();
    let of = ps.len();
    BEGAN.get_or_init(std::time::Instant::now);
    for (n, (p, _)) in ps.into_iter().enumerate() {
        println!("installing {}", p.display());
        *BATCH.lock().unwrap() = (n + 1, of, sizes[..n].iter().sum(), sizes[n], sizes.iter().sum());
        let t = std::time::Instant::now();
        let r = match install(&p, &root, |m| println!("  {m}")) { Ok(r) => r, Err(e) => { println!("  error: {e}"); failed.push(format!("{}: {e}", p.display())); continue; } };
        println!("  {} {} installed in {}: {} files, {:.2} GB in {:.0} s", r.name, r.version, r.dest.display(), r.files, r.bytes as f64 / 1e9, t.elapsed().as_secs_f64());
        if !r.category.starts_with("gp") && r.category != "ac" {
            println!("  play it with:  orbit4 <ps4fs folder> --game {}", r.title_id);
        }
    }
    if for_window() { println!("@finished"); }
    if failed.is_empty() { Ok(()) } else { Err(format!("not installed: {}", failed.join("; "))) }
}
fn packages(p: &std::path::Path, depth: u32, out: &mut Vec<PathBuf>) {
    if !p.is_dir() { out.push(p.to_path_buf()); return; }
    let mut l: Vec<PathBuf> = std::fs::read_dir(p).map(|d| d.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    l.sort();
    for f in l {
        if f.is_dir() { if depth < 4 { packages(&f, depth + 1, out); } }
        else if f.extension().is_some_and(|x| x.eq_ignore_ascii_case("pkg")) { out.push(f); }
    }
}
