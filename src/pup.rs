use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const MAGIC: [u8; 4] = [0x4f, 0x15, 0x3d, 0x1d];
const IMAGES: [(u64, &str); 2] = [(6, "system"), (12, "system_ex")];
pub const NEEDED: [&str; 3] = ["system_ex/app/NPXS20001/eboot.bin", "system/common/lib", "system/vsh/SceShellCore.elf"];

fn n16(b: &[u8], o: usize) -> Option<usize> { Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?) as usize) }
fn n32(b: &[u8], o: usize) -> Option<usize> { Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?) as usize) }
fn n64(b: &[u8], o: usize) -> Option<u64> { Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?)) }

#[derive(Default)]
pub struct Found { pub version: Option<String>, pub files: usize, pub programs: usize, pub encrypted: usize, pub folders: Vec<&'static str> }

#[allow(dead_code)]
pub fn named(p: &str) -> bool { let p = p.to_lowercase(); p.ends_with(".pup") || p.ends_with(".pup.dec") }

pub fn encrypted(b: &[u8]) -> bool {
    b.starts_with(&MAGIC) && (0..n16(b, 0x18).unwrap_or(0)).any(|i| n64(b, 0x20 + i * 0x20).is_some_and(|f| f & 2 != 0))
}
fn version(b: &[u8]) -> Option<String> {
    let e = 0x20 + n16(b, 0x18)? * 0x20;
    let end = e + n64(b, e + 32)? as usize + n16(b, e + 54)? * n16(b, e + 56)?;
    let v = n64(b, (end + 15 & !15) + 24)? >> 32;
    let (major, minor) = (v >> 8 & 0xff, v & 0xff);
    (major != 0 && v >> 16 == 0).then(|| format!("{major:x}.{minor:02x}"))
}

struct Segment { flags: u64, off: u64, packed: u64, size: u64 }
struct Pup { f: File, len: u64, segs: Vec<Segment> }
impl Pup {
    fn open(p: &Path) -> Result<Pup, String> {
        let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let mut f = File::open(p).map_err(|e| format!("{name} cannot be opened: {e}"))?;
        let len = f.metadata().map_err(|e| e.to_string())?.len();
        let mut h = [0u8; 0x20];
        f.read_exact(&mut h).map_err(|_| format!("{name} is not a PS4 update file"))?;
        if h.starts_with(b"SLB2") { return Err(format!("{name} is still encrypted. Only decrypted update files (.PUP.dec) can be read")); }
        if !h.starts_with(&MAGIC) { return Err(format!("{name} is not a decrypted PS4 update file")); }
        if n64(&h, 16) != Some(len) { return Err(format!("{name} is incomplete or damaged: its size is not the one it states")); }
        let mut t = vec![0u8; n16(&h, 0x18).unwrap() * 0x20];
        f.read_exact(&mut t).map_err(|_| format!("{name} is damaged"))?;
        let segs = t.chunks_exact(0x20).map(|e| Segment { flags: n64(e, 0).unwrap(), off: n64(e, 8).unwrap(), packed: n64(e, 16).unwrap(), size: n64(e, 24).unwrap() }).collect();
        Ok(Pup { f, len, segs })
    }
    fn read(&mut self, off: u64, len: u64) -> Result<Vec<u8>, String> {
        if off.checked_add(len).is_none_or(|e| e > self.len) { return Err("the update file is damaged".into()); }
        let mut b = vec![0u8; len as usize];
        self.f.seek(SeekFrom::Start(off)).and_then(|_| self.f.read_exact(&mut b)).map_err(|e| e.to_string())?;
        Ok(b)
    }
    fn image(&self, id: u64) -> Option<usize> { self.segs.iter().position(|s| s.flags >> 20 == id && s.flags & 1 == 0 && s.flags & 0x800 != 0) }
    fn unpack(&mut self, i: usize) -> Result<Vec<u8>, String> {
        let bad = || "the update file is damaged".to_string();
        let Segment { flags, off, packed, size } = self.segs[i];
        if size > 4 << 30 { return Err(bad()); }
        let block = 1u64 << ((flags >> 12 & 15) + 12);
        let n = size.div_ceil(block) as usize;
        let (to, tl) = self.segs.iter().find(|s| s.flags & 1 != 0 && s.flags >> 20 == i as u64).map(|s| (s.off, s.packed)).ok_or_else(bad)?;
        let table = self.read(to, tl)?;
        if table.len() < n * 40 { return Err(bad()); }
        let mut out = Vec::with_capacity(size as usize);
        for k in 0..n {
            let e = n * 32 + k * 8;
            let (at, len) = (n32(&table, e).unwrap() as u64, n32(&table, e + 4).unwrap() as u64);
            let want = block.min(size - k as u64 * block) as usize;
            if at + len > packed + 15 { return Err(bad()); }
            let d = self.read(off + at, len.min(packed.saturating_sub(at)))?;
            let from = out.len();
            if flags & 8 == 0 || d.len() >= want && d.len() - want < 16 { out.extend_from_slice(d.get(..want).ok_or_else(bad)?); }
            else { crate::inflate::zlib(&d, &mut out).map_err(|e| format!("the update file is damaged ({e})"))?; }
            if out.len() < from + want { return Err(bad()); }
            out.truncate(from + want);
        }
        Ok(out)
    }
}

struct ExFat<'a> { d: &'a [u8], fat: usize, heap: usize, cluster: usize, clusters: usize }
impl<'a> ExFat<'a> {
    fn open(d: &'a [u8]) -> Option<(ExFat<'a>, usize)> {
        if d.get(3..11)? != b"EXFAT   " { return None; }
        let (ss, cs) = (*d.get(108)? as u32, *d.get(109)? as u32);
        if !(9..=12).contains(&ss) || ss + cs > 25 { return None; }
        Some((ExFat { d, fat: n32(d, 80)? << ss, heap: n32(d, 88)? << ss, cluster: 1 << (ss + cs), clusters: n32(d, 92)? }, n32(d, 96)?))
    }
    fn read(&self, first: usize, size: Option<usize>, contiguous: bool) -> Option<Vec<u8>> {
        if size == Some(0) { return Some(vec![]); }
        if size.is_some_and(|s| s > self.d.len()) { return None; }
        if contiguous {
            let at = self.heap + first.checked_sub(2)? * self.cluster;
            return Some(self.d.get(at..at + size?)?.to_vec());
        }
        let (mut c, mut out) = (first, vec![]);
        for _ in 0..self.clusters {
            let at = self.heap + c.checked_sub(2)? * self.cluster;
            out.extend_from_slice(self.d.get(at..at + self.cluster)?);
            if size.is_some_and(|s| out.len() >= s) { break; }
            c = n32(self.d, self.fat + c * 4)?;
            if c >= 0xffff_fff7 { break; }
        }
        if let Some(s) = size { if out.len() < s { return None; } out.truncate(s); }
        Some(out)
    }
    fn write(&self, dir: &[u8], to: &Path, depth: u32, r: &mut Found, note: &dyn Fn(usize)) -> Result<(), String> {
        let bad = || "the file system in the update file is damaged".to_string();
        if depth > 32 { return Err(bad()); }
        std::fs::create_dir_all(to).map_err(|e| format!("{} cannot be created: {e}", to.display()))?;
        let mut i = 0;
        while i + 32 <= dir.len() && dir[i] != 0 {
            if dir[i] != 0x85 { i += 32; continue; }
            let more = dir[i + 1] as usize;
            let set = dir.get(i..i + 32 * (more + 1)).ok_or_else(bad)?;
            i += set.len();
            if more < 2 || set[32] != 0xc0 { return Err(bad()); }
            let s = &set[32..64];
            let name: Vec<u16> = set[64..].chunks_exact(32).filter(|e| e[0] == 0xc1).flat_map(|e| e[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]))).take(s[3] as usize).collect();
            let name = String::from_utf16(&name).map_err(|_| bad())?;
            if name.is_empty() || name.ends_with(['.', ' ']) || name.contains(|c: char| c < ' ' || "/\\:*?\"<>|".contains(c)) { return Err(format!("the update file holds a name that cannot be used: {name:?}")); }
            let data = self.read(n32(s, 20).unwrap(), Some(n64(s, 24).unwrap() as usize), s[1] & 2 != 0).ok_or_else(bad)?;
            let path = to.join(&name);
            if set[4] & 16 != 0 { self.write(&data, &path, depth + 1, r, note)?; continue; }
            if data.starts_with(&MAGIC) || data.starts_with(b"\x7fELF") { r.programs += 1; }
            if encrypted(&data) { r.encrypted += 1; }
            if name == "SceShellCore.elf" && data.starts_with(&MAGIC) { r.version = version(&data); }
            std::fs::write(&path, &data).map_err(|e| format!("{} cannot be written: {e}", path.display()))?;
            r.files += 1;
            note(r.files);
        }
        Ok(())
    }
}

pub fn with_partner(files: &[PathBuf]) -> Vec<PathBuf> {
    let mut all = files.to_vec();
    for f in files {
        let name = f.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let up = name.to_uppercase();
        for (a, b) in [("UPDATE1.PUP", "2"), ("UPDATE2.PUP", "1")] {
            let Some(i) = up.find(a).filter(|_| up.len() == name.len()) else { continue };
            let other = f.with_file_name(format!("{}{b}{}", &name[..i + 6], &name[i + 7..]));
            if other.is_file() && !all.contains(&other) { all.push(other); }
        }
    }
    all
}

pub fn unpack(files: &[PathBuf], out: &Path, note: &dyn Fn(usize)) -> Result<Found, String> {
    let mut r = Found::default();
    let mut pups = files.iter().map(|f| Pup::open(f)).collect::<Result<Vec<_>, _>>()?;
    for (id, folder) in IMAGES {
        let Some((p, i)) = pups.iter_mut().find_map(|p| p.image(id).map(|i| (p, i))) else { continue };
        let img = p.unpack(i)?;
        let (fs, root) = ExFat::open(&img).ok_or_else(|| format!("the {folder} image in the update file is not a file system that can be read"))?;
        let dir = fs.read(root, None, false).ok_or("the file system in the update file is damaged")?;
        fs.write(&dir, &out.join(folder), 0, &mut r, note)?;
        r.folders.push(folder);
    }
    if r.folders.is_empty() { return Err("there is no system software in this file".into()); }
    Ok(r)
}

pub fn check(dir: &Path) -> Result<(), String> {
    if let Some(p) = NEEDED.iter().find(|p| !dir.join(p).exists()) { return Err(format!("{p} is missing")); }
    for p in [NEEDED[0], NEEDED[2]] {
        if encrypted(&std::fs::read(dir.join(p)).map_err(|e| format!("{p} cannot be read: {e}"))?) { return Err(format!("{p} is still encrypted")); }
    }
    Ok(())
}

pub fn swap(new: &Path, fw: &Path) -> Result<(), String> {
    let old = fw.with_file_name(format!("firmware.old-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())));
    let had = fw.exists();
    if had { std::fs::rename(fw, &old).map_err(|e| format!("the current firmware folder cannot be moved: {e}"))?; }
    std::fs::rename(new, fw).map_err(|e| { if had { let _ = std::fs::rename(&old, fw); } format!("the new firmware folder cannot be put in place: {e}") })
}

fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        if e.file_type()?.is_dir() { copy(&e.path(), &to.join(e.file_name()))?; } else { std::fs::copy(e.path(), to.join(e.file_name()))?; }
    }
    Ok(())
}

pub fn install(files: &[PathBuf], root: &Path, current: &Path, note: &dyn Fn(usize)) -> Result<Found, String> {
    let tmp = root.join("firmware.new");
    let clear = || if tmp.exists() { std::fs::remove_dir_all(&tmp).map_err(|e| format!("{} cannot be cleared: {e}", tmp.display())) } else { Ok(()) };
    clear()?;
    let r = (|| {
        let r = unpack(&with_partner(files), &tmp, note)?;
        for (_, f) in IMAGES {
            if !r.folders.contains(&f) { return Err(format!("the {f} part is missing. An update is two files, PS4UPDATE1 and PS4UPDATE2: choose both")); }
        }
        if r.encrypted > 0 {
            return Err(format!("{} of the {} programs in this update{} are still encrypted, so it cannot run. Decrypting a .pup opens the container only; its programs have to be decrypted too, as in a dump from the console. Nothing was changed",
                r.encrypted, r.programs, r.version.as_ref().map_or(String::new(), |v| format!(" ({v})"))));
        }
        check(&tmp)?;
        if current.join("preinst").exists() { copy(&current.join("preinst"), &tmp.join("preinst")).map_err(|e| format!("preinst cannot be copied: {e}"))?; }
        swap(&tmp, &root.join("firmware"))?;
        Ok(r)
    })();
    if r.is_err() { let _ = clear(); }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encrypted_reads_segment_flags() {
        let mut b = vec![0u8; 0x80];
        b[..4].copy_from_slice(&MAGIC);
        b[0x18] = 1;
        b[0x40..0x44].copy_from_slice(b"\x7fELF");
        b[0x21] = 0x08;
        assert!(!encrypted(&b));
        b[0x20] = 2;
        assert!(encrypted(&b));
        assert!(!encrypted(b"\x7fELF"));
    }
    #[test]
    fn names() {
        assert!(named("A/PS4UPDATE1.PUP.dec") && named("x.pup") && !named("x.pkg") && !named("x.dec"));
    }
}
