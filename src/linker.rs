use crate::{cpu, mem, nid};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::RwLock;

#[derive(Default, Clone, Debug)]
pub struct Module {
    pub id: u32, pub name: String, pub path: String, pub base: u64, pub size: u64, pub entry: u64,
    pub segs: Vec<(u64, u32, u32)>,
    pub init: u64, pub fini: u64, pub proc_param: (u64, u64), pub module_param: (u64, u64),
    pub eh_hdr: (u64, u64),
    pub tls_index: u32, pub tls_addr: u64, pub tls_filesz: u64, pub tls_memsz: u64, pub tls_align: u64, pub tls_offset: u64,
    pub needed: Vec<String>, pub fingerprint: [u8; 20],
    exports: HashMap<(String, String), (u64, u8)>,
    relocs: Vec<Reloc>,
    stub: u64, stub_end: u64, text: (u64, u64),
}
#[derive(Clone, Debug)]
struct Reloc { at: u64, kind: u32, addend: i64, sym: Option<Sym> }
#[derive(Clone, Debug)]
struct Sym { nid: String, lib: String, kind: u8, bind: u8, value: u64, defined: bool }

pub struct World { pub mods: Vec<Module>, pub missing: Vec<String>, pub unresolved: Vec<(String, String, String)>, tls_total: u64, tls_count: u32, table: Option<HashMap<String, Vec<(String, u64, usize)>>>, indexed: usize }
pub static WORLD: RwLock<World> = RwLock::new(World { mods: vec![], missing: vec![], unresolved: vec![], tls_total: 0, tls_count: 0, table: None, indexed: 0 });
static DIRS: RwLock<Vec<(PathBuf, String)>> = RwLock::new(vec![]);

fn rd<const N: usize>(b: &[u8], o: usize) -> Result<[u8; N], String> {
    b.get(o..o.checked_add(N).ok_or("offset overflow")?).and_then(|s| s.try_into().ok()).ok_or(format!("read past end at {o:#x}"))
}
fn r16(b: &[u8], o: usize) -> Result<u16, String> { Ok(u16::from_le_bytes(rd(b, o)?)) }
fn r32(b: &[u8], o: usize) -> Result<u32, String> { Ok(u32::from_le_bytes(rd(b, o)?)) }
fn r64(b: &[u8], o: usize) -> Result<u64, String> { Ok(u64::from_le_bytes(rd(b, o)?)) }

pub fn add_dir(host: PathBuf, guest: &str) { if host.is_dir() { DIRS.write().unwrap().push((host, guest.into())); } }

pub fn stem(n: &str) -> String {
    let n = n.rsplit('/').next().unwrap_or(n);
    let n = n.strip_suffix(".sprx").or(n.strip_suffix(".prx")).unwrap_or(n);
    let n = n.strip_suffix("-module").unwrap_or(n);
    if n == "libkernel" { "libkernel_sys".into() } else { n.into() }
}
fn find_file(stem: &str) -> Option<(PathBuf, String)> {
    for (h, g) in DIRS.read().unwrap().iter() {
        for ext in ["sprx", "prx"] {
            let p = h.join(format!("{stem}.{ext}"));
            if p.is_file() { return Some((p, format!("{g}/{stem}.{ext}"))); }
        }
    }
    None
}

pub fn load_tree(host: &Path, guest: &str) -> Result<Vec<u32>, String> {
    let mut w = WORLD.write().unwrap();
    let first = w.mods.len();
    load_one(&mut w, host, guest)?;
    let mut i = first;
    while i < w.mods.len() {
        for n in w.mods[i].needed.clone() {
            let s = stem(&n);
            if w.mods.iter().any(|m| stem(&m.name) == s) { continue; }
            match find_file(&s) {
                Some((h, g)) => load_one(&mut w, &h, &g)?,
                None => if !w.missing.contains(&n) { w.missing.push(n) },
            }
        }
        i += 1;
    }
    for i in first..w.mods.len() { relocate(&mut w, i)?; }
    Ok(w.mods[first..].iter().rev().map(|m| m.id).collect())
}

pub fn load_prx(guest: &str) -> Result<u32, String> {
    let s = stem(guest);
    if let Some(m) = WORLD.read().unwrap().mods.iter().find(|m| stem(&m.name) == s || m.path == guest) { return Ok(m.id); }
    let direct = crate::fs::resolve(guest).or_else(|| guest.strip_suffix(".prx").and_then(|p| crate::fs::resolve(&format!("{p}.sprx"))));
    let (h, g) = direct.map(|h| (h, guest.to_string())).or_else(|| find_file(&s)).ok_or("not found")?;
    let ids = load_tree(&h, &g)?;
    Ok(*ids.last().unwrap())
}

fn load_one(w: &mut World, host: &Path, guest: &str) -> Result<(), String> {
    let b = std::fs::read(host).map_err(|e| format!("{}: {e}", host.display()))?;
    let b = if b.starts_with(&[0x4f, 0x15, 0x3d, 0x1d]) { unself(&b).map_err(|e| format!("{guest}: {e}"))? } else { b };
    let mut b = b;
    if stem(guest) == "libSceSsl" { trust(&mut b); }
    load_bytes(w, &b, guest).map_err(|e| format!("{guest}: {e}"))
}

fn trust(b: &mut [u8]) {
    let find = |b: &[u8], w: &[u8]| { let mut i = b.windows(w.len()).enumerate().filter(|(_, x)| *x == w).map(|(i, _)| i); match (i.next(), i.next()) { (Some(i), None) => Some(i), _ => None } };
    let pick = |at: u32, len: u32| [&[0x41, 0xbe, 0x1d, 0, 0, 0, 0xbe][..], &at.to_le_bytes(), &[0x41, 0xbc], &len.to_le_bytes()].concat();
    let old = [0x5e, 0x74, 0xdb, 0xdd, 0x2d, 0x5c, 0xb7, 0x9b, 0xc3, 0x4c, 0x3d, 0x0e, 0x10, 0x43, 0x38, 0x26, 0xe5, 0x5e, 0x63, 0xd4];
    let new = [0x2f, 0x4c, 0x84, 0x5c, 0x5b, 0xca, 0xdb, 0x94, 0xcf, 0xe5, 0x04, 0x3c, 0x38, 0x63, 0xe0, 0xbc, 0x3d, 0xee, 0x8a, 0x4f];
    let (Some(p), Some(h)) = (find(b, &pick(0xa75b, 0x53c)), find(b, &old)) else { return crate::log!("libSceSsl: another version, its certificates stay as they are") };
    let w = pick(0x1757d, 0x524);
    b[p..p + w.len()].copy_from_slice(&w);
    b[h..h + 20].copy_from_slice(&new);
}

fn unself(b: &[u8]) -> Result<Vec<u8>, String> {
    let n = r16(b, 0x18)? as usize;
    let elf = 0x20 + n * 0x20;
    let e = b.get(elf..elf + 64).ok_or("SELF too short")?;
    if &e[..4] != b"\x7fELF" { return Err("SELF holds no ELF header".into()); }
    let (phoff, phes, phn) = (r64(e, 32)? as usize, r16(e, 54)? as usize, r16(e, 56)? as usize);
    let ph = b.get(elf + phoff..elf + phoff + phes * phn).ok_or("SELF program headers past end")?;
    let mut size = phoff + ph.len();
    for i in 0..phn { size = size.max((r64(ph, i * phes + 8)? + r64(ph, i * phes + 32)?) as usize); }
    let mut out = vec![0u8; size];
    out[..64].copy_from_slice(e);
    out[phoff..phoff + ph.len()].copy_from_slice(ph);
    for s in 0..n {
        let o = 0x20 + s * 0x20;
        let (flags, off, _csz, dsz) = (r64(b, o)?, r64(b, o + 8)? as usize, r64(b, o + 16)?, r64(b, o + 24)? as usize);
        if flags & 0x800 == 0 { continue; }
        let id = (flags >> 20 & 0xfff) as usize;
        if id >= phn { continue; }
        if flags & 2 != 0 { return Err("this program is encrypted; it must come from a decrypted dump (fake-signed package)".into()); }
        if flags & 8 != 0 { return Err("compressed SELF segments are not supported yet".into()); }
        let (poff, pfsz) = (r64(ph, id * phes + 8)? as usize, r64(ph, id * phes + 32)? as usize);
        let len = dsz.min(pfsz);
        out[poff..poff + len].copy_from_slice(b.get(off..off + len).ok_or("SELF segment past end")?);
    }
    Ok(out)
}

struct Ph { t: u32, f: u32, off: u64, va: u64, fsz: u64, msz: u64, al: u64 }

fn load_bytes(w: &mut World, b: &[u8], guest: &str) -> Result<(), String> {
    if b.get(..4) != Some(b"\x7fELF") || r16(b, 18)? != 0x3e { return Err("not a decrypted x86-64 ELF".into()); }
    let (phoff, phes, phn) = (r64(b, 32)? as usize, r16(b, 54)? as usize, r16(b, 56)? as usize);
    let mut ph = vec![];
    for i in 0..phn {
        let o = phoff + i * phes;
        ph.push(Ph { t: r32(b, o)?, f: r32(b, o + 4)?, off: r64(b, o + 8)?, va: r64(b, o + 16)?, fsz: r64(b, o + 32)?, msz: r64(b, o + 40)?, al: r64(b, o + 48)? });
    }
    let loads: Vec<&Ph> = ph.iter().filter(|p| matches!(p.t, 1 | 0x6100_0010) && p.msz > 0).collect();
    let end = loads.iter().map(|p| p.va.saturating_add(p.msz)).max().ok_or("no segments")?;
    if end > 1 << 30 { return Err("image too large".into()); }
    let size = mem::up(end, mem::PAGE);
    const STUBS: u64 = 0x10_0000;
    let short = guest.rsplit('/').next().unwrap_or(guest).to_string();
    let base = mem::map(0, size + STUBS, 3, 0x20_0000, false, &short).ok_or("out of guest memory")?;
    for p in &loads {
        let s = b.get(p.off as usize..p.off.saturating_add(p.fsz) as usize).ok_or("segment past end of file")?;
        if p.fsz > p.msz { return Err("bad segment size".into()); }
        unsafe { std::ptr::copy_nonoverlapping(s.as_ptr(), (base + p.va) as *mut u8, s.len()); }
    }
    let mut m = Module { id: w.mods.len() as u32, name: short, path: guest.into(), base, size, entry: base + r64(b, 24)?,
        stub: base + size, stub_end: base + size + STUBS, ..Default::default() };
    for p in &ph {
        match p.t {
            1 | 0x6100_0010 if p.msz > 0 => {
                if p.t == 1 && p.f & 1 != 0 { m.text = (base + p.va, p.fsz); }
                m.segs.push((base + p.va, p.msz as u32, (p.f & 1) << 2 | (p.f & 2) | (p.f >> 2 & 1)));
            }
            0x6100_0001 => m.proc_param = (base + p.va, p.msz),
            0x6100_0002 => m.module_param = (base + p.va, p.msz),
            0x6474_e550 => m.eh_hdr = (base + p.va, p.msz),
            7 if p.msz > 0 => {
                w.tls_count += 1;
                let al = p.al.max(1);
                w.tls_total = mem::up(w.tls_total + p.msz, al.max(16));
                m.tls_index = w.tls_count;
                m.tls_offset = w.tls_total;
                m.tls_addr = base + p.va;
                m.tls_filesz = p.fsz;
                m.tls_memsz = p.msz;
                m.tls_align = al;
            }
            _ => {}
        }
    }
    if let (Some(dy), Some(da)) = (ph.iter().find(|p| p.t == 2), ph.iter().find(|p| p.t == 0x6100_0000)) {
        read_dynamic(&mut m, b, dy, da)?;
    }
    unhook(&mut m);
    patch(&mut m)?;
    hook(&mut m)?;
    unsafe { cpu::plant(&m.name, m.text.0, m.text.1); cpu::plant_at(&m.name, m.base); }
    w.mods.push(m);
    Ok(())
}

fn read_dynamic(m: &mut Module, b: &[u8], dy: &Ph, da: &Ph) -> Result<(), String> {
    let base = m.base;
    let mut tags = vec![];
    for o in (dy.off..dy.off + dy.fsz).step_by(16) {
        let (t, v) = (r64(b, o as usize)?, r64(b, o as usize + 8)?);
        if t == 0 { break; }
        tags.push((t, v));
    }
    let d = |t: u64| tags.iter().find(|x| x.0 == t).map(|x| x.1);
    let at = |t: u64| d(t).map(|v| (da.off + v) as usize);
    let st = at(0x6100_0035).ok_or("no string table")?;
    let s = |o: u64| -> String {
        b.get(st + o as usize..).map(|x| String::from_utf8_lossy(&x[..x.iter().position(|&c| c == 0).unwrap_or(0)]).into_owned()).unwrap_or_default()
    };
    if let Some(v) = d(12) { m.init = base + v; }
    if let Some(v) = d(13) { m.fini = base + v; }
    if let Some(o) = at(0x6100_0007) { m.fingerprint = rd(b, o)?; }
    let mut libs: HashMap<u16, String> = HashMap::new();
    for (t, v) in &tags {
        match t {
            1 => m.needed.push(s(*v)),
            0x6100_0013 | 0x6100_0015 => { libs.insert((v >> 48) as u16, s(v & 0xffff_ffff)); }
            _ => {}
        }
    }
    let symt = at(0x6100_0039).ok_or("no symbol table")?;
    let nsym = d(0x6100_003f).unwrap_or(0) as usize / 24;
    let sym = |i: usize| -> Result<Option<Sym>, String> {
        if i == 0 || i >= nsym { return Ok(None); }
        let o = symt + i * 24;
        let info = rd::<1>(b, o + 4)?[0];
        let value = r64(b, o + 8)?;
        let n = s(r32(b, o)? as u64);
        let mut parts = n.split('#');
        let nid = parts.next().unwrap_or("").to_string();
        let lib = parts.next().and_then(nid::decode_id).and_then(|i| libs.get(&i).cloned()).unwrap_or_default();
        Ok(Some(Sym { nid, lib, kind: info & 15, bind: info >> 4, value, defined: r16(b, o + 6)? != 0 || value != 0 }))
    };
    for i in 1..nsym {
        if let Some(y) = sym(i)? {
            if y.defined && y.bind != 0 && y.kind != 6 { m.exports.insert((y.nid, y.lib), (base + y.value, y.kind)); }
        }
    }
    for (t, sz) in [(0x6100_002f, 0x6100_0031), (0x6100_0029, 0x6100_002d)] {
        let (Some(o), Some(n)) = (at(t), d(sz)) else { continue };
        for r in (o..o + n as usize).step_by(24) {
            let info = r64(b, r + 8)?;
            let off = r64(b, r)?;
            if off.saturating_add(8) > m.size { return Err("relocation outside image".into()); }
            m.relocs.push(Reloc { at: base + off, kind: info as u32, addend: r64(b, r + 16)? as i64, sym: sym((info >> 32) as usize)? });
        }
    }
    Ok(())
}

unsafe fn put(at: u64, b: &[u8]) { std::ptr::copy_nonoverlapping(b.as_ptr(), at as *mut u8, b.len()); }
impl Module {
    fn emit(&mut self, b: &[u8]) -> Result<u64, String> {
        let a = self.stub;
        if a + b.len() as u64 > self.stub_end { return Err("stub area full".into()); }
        unsafe { put(a, b); }
        self.stub += b.len() as u64;
        Ok(a)
    }
    pub fn export(&self, nid: &str) -> Option<u64> { self.exports.iter().find(|((n, _), _)| n == nid).map(|(_, v)| v.0) }
}
fn rel32(from_end: u64, to: u64) -> [u8; 4] { ((to as i64 - from_end as i64) as i32).to_le_bytes() }

fn patch(m: &mut Module) -> Result<(), String> {
    let mut s = vec![0x65, 0x4C, 0x8B, 0x1C, 0x25];
    s.extend_from_slice(&cpu::host_slot().to_le_bytes());
    s.extend_from_slice(&[0xFF, 0x25, 0, 0, 0, 0]);
    s.extend_from_slice(&(cpu::orbit_syscall as *const () as u64).to_le_bytes());
    let gate = m.emit(&s)?;
    let (a, n) = m.text;
    if n < 9 { return Ok(()); }
    let fs = cpu::fs_slot().to_le_bytes();
    let kernel = m.name.starts_with("libkernel");
    let mut i = a;
    let end = a + n - 9;
    while i <= end {
        let c: [u8; 9] = unsafe { *(i as *const [u8; 9]) };
        if kernel && c[..5] == [0x49, 0x89, 0xCA, 0x0F, 0x05] {
            let r = rel32(i + 5, gate);
            unsafe { put(i, &[0xE8, r[0], r[1], r[2], r[3]]); }
            i += 5;
            continue;
        }
        if c[0] == 0x64 && (c[1] == 0x48 || c[1] == 0x4C) && c[2] == 0x8B && c[3] & 0xC7 == 4 && c[4] == 0x25 && c[6..9] == [0, 0, 0] && (c[5] == 0 || c[5] == 0x10) {
            let load = [0x65, c[1], 0x8B, c[3], 0x25, fs[0], fs[1], fs[2], fs[3]];
            if c[5] == 0 {
                unsafe { put(i, &load); }
            } else {
                let (hi, reg) = ((c[1] >> 2) & 1, (c[3] >> 3) & 7);
                let mut t = load.to_vec();
                t.extend_from_slice(&[0x48 | hi << 2 | hi, 0x8B, 0x40 | reg << 3 | reg]);
                if reg == 4 { t.push(0x24); }
                t.push(0x10);
                t.push(0xE9);
                let at = m.stub + t.len() as u64 + 4;
                t.extend_from_slice(&rel32(at, i + 9));
                let st = m.emit(&t)?;
                let r = rel32(i + 5, st);
                unsafe { put(i, &[0xE9, r[0], r[1], r[2], r[3], 0x90, 0x90, 0x90, 0x90]); }
            }
            i += 9;
            continue;
        }
        i += 1;
    }
    Ok(())
}

const STARTS: [(&str, &str, [u8; 12], &[u8]); 1] = [
    ("libSceSystemService", "sceAppMessagingTryReceiveMsg", [0x55, 0x48, 0x89, 0xe5, 0x41, 0x56, 0x53, 0x48, 0x83, 0xec, 0x10, 0x4c], &[0x8b, 0x35]),
];
fn redirected(c: &[u8], base: u64, end: u64) -> Option<u64> {
    if c.len() < 12 || c[..2] != [0x48, 0xb8] || c[10..12] != [0xff, 0xe0] { return None; }
    let to = u64::from_le_bytes(c[2..10].try_into().ok()?);
    (to < base || to >= end).then_some(to)
}
fn unhook(m: &mut Module) {
    let (text, end) = (m.text.0, m.text.0 + m.text.1);
    let mut seen = HashSet::new();
    for ((id, _), (at, kind)) in &m.exports {
        if *kind != 2 || *at < text || *at + 16 > end || !seen.insert(*at) { continue; }
        let c = unsafe { std::slice::from_raw_parts(*at as *const u8, 16) };
        let Some(to) = redirected(c, m.base, m.base + m.size) else { continue };
        let known = STARTS.iter().find(|s| s.0 == stem(&m.name) && nid::nid(s.1) == *id && c[12..].starts_with(s.3));
        match known {
            Some(s) => {
                unsafe { put(*at, &s.2); }
                crate::log!("{}: {} was redirected to {to:#x} by homebrew on the console this firmware was dumped from; repaired", m.name, s.1);
            }
            None => crate::log!("{}: function {id} is redirected to {to:#x} by homebrew on the console this firmware was dumped from, and cannot be repaired; restart the console without plugins and dump the firmware again", m.name),
        }
    }
}

pub const UNRESOLVED: u32 = 0x4000_0000;
fn hook(m: &mut Module) -> Result<(), String> {
    let gate = m.base + m.size;
    let lib = stem(&m.name);
    for (i, (l, name, _)) in crate::videoout::FUNCS.iter().enumerate() {
        if *l != lib || l.starts_with("libSceIme") && !crate::entry::ours() { continue; }
        let Some(at) = m.export(&nid::nid(name)) else { continue };
        let mut c = vec![0xB8];
        c.extend_from_slice(&(crate::videoout::HOOK | i as u32).to_le_bytes());
        c.push(0xE8);
        let stub = m.stub;
        c.extend_from_slice(&rel32(stub + 10, gate));
        c.extend_from_slice(&[0xC3, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC]);
        let stub = m.emit(&c)?;
        let mut j = vec![0xE9];
        j.extend_from_slice(&rel32(at + 5, stub));
        unsafe { if l.starts_with("libSceIme") && at % 8 == 0 { crate::entry::hooked(at, &j); } else { put(at, &j); } }
    }
    Ok(())
}
fn relocate(w: &mut World, idx: usize) -> Result<(), String> {
    let relocs = std::mem::take(&mut w.mods[idx].relocs);
    let gate = w.mods[idx].base + w.mods[idx].size;
    let mut found: Vec<Option<u64>> = vec![];
    {
        let own: HashSet<usize> = w.mods[idx].needed.iter().filter_map(|n| { let s = stem(n); w.mods.iter().position(|m| stem(&m.name) == s) }).collect();
        let table = w.table.get_or_insert_with(HashMap::new);
        for (i, m) in w.mods.iter().enumerate().skip(w.indexed) {
            for ((n, l), (a, _)) in &m.exports { table.entry(n.clone()).or_default().push((l.clone(), *a, i)); }
        }
        w.indexed = w.mods.len();
        for r in &relocs {
            found.push(match &r.sym {
                None => Some(0),
                Some(y) if y.defined => Some(w.mods[idx].base + y.value),
                Some(y) => table.get(&y.nid).and_then(|v| v.iter().find(|e| e.0 == y.lib && own.contains(&e.2)).or(v.iter().find(|e| e.0 == y.lib)).or(v.first())).map(|e| e.1),
            });
        }
    }
    let mut stubs: HashMap<String, u64> = HashMap::new();
    for (r, f) in relocs.iter().zip(found) {
        let s = match f {
            Some(a) => a,
            None => {
                let y = r.sym.as_ref().unwrap();
                if let Some(a) = stubs.get(&y.nid) { *a } else {
                    let a = if y.kind == 1 { w.mods[idx].emit(&[0; 256])? } else {
                        let n = UNRESOLVED | w.unresolved.len() as u32;
                        let name = w.mods[idx].name.clone();
                        w.unresolved.push((y.nid.clone(), y.lib.clone(), name));
                        let mut c = vec![0xB8];
                        c.extend_from_slice(&n.to_le_bytes());
                        c.push(0xE8);
                        let at = w.mods[idx].stub + 10;
                        c.extend_from_slice(&rel32(at, gate));
                        c.extend_from_slice(&[0xC3, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC]);
                        w.mods[idx].emit(&c)?
                    };
                    stubs.insert(y.nid.clone(), a);
                    a
                }
            }
        };
        let m = &w.mods[idx];
        let value = r.sym.as_ref().map_or(0, |y| y.value).wrapping_add(r.addend as u64);
        let v = match r.kind {
            8 => m.base.wrapping_add(r.addend as u64),
            1 => s.wrapping_add(r.addend as u64),
            6 | 7 => s,
            16 => m.tls_index as u64,
            17 => value,
            18 => value.wrapping_sub(m.tls_offset),
            k => return Err(format!("{}: relocation type {k} not supported", m.name)),
        };
        unsafe { (r.at as *mut u64).write_unaligned(v); }
    }
    let m = &w.mods[idx];
    for (a, n, p) in &m.segs { mem::protect(*a, *n as u64, *p); }
    mem::protect(m.base + m.size, m.stub_end - m.base - m.size, 7);
    unsafe { crate::win::FlushInstructionCache(crate::win::GetCurrentProcess(), m.base as _, m.size as usize); }
    Ok(())
}

pub fn find_addr(a: u64) -> Option<(String, u64)> {
    let w = WORLD.try_read().ok()?;
    w.mods.iter().find(|m| a >= m.base && a < m.stub_end).map(|m| (m.name.clone(), a - m.base))
}
pub fn describe(a: u64) -> String {
    match find_addr(a) { Some((n, o)) => format!("{n}+{o:#x}"), None => format!("{a:#x}") }
}
pub fn start_order() -> Vec<u32> {
    let w = WORLD.read().unwrap();
    let mut seen = vec![false; w.mods.len()];
    let mut out = vec![];
    fn visit(w: &World, i: usize, seen: &mut Vec<bool>, out: &mut Vec<u32>) {
        if seen[i] { return; }
        seen[i] = true;
        for n in &w.mods[i].needed {
            let s = stem(n);
            if let Some(j) = w.mods.iter().position(|m| stem(&m.name) == s) { visit(w, j, seen, out); }
        }
        out.push(w.mods[i].id);
    }
    if w.mods.is_empty() { return out; }
    visit(&w, 0, &mut seen, &mut out);
    out.pop();
    out.insert(0, w.mods[0].id);
    for i in 0..w.mods.len() { if !seen[i] { visit(&w, i, &mut seen, &mut out); } }
    out
}

pub fn summary() {
    let w = WORLD.read().unwrap();
    let total: u64 = w.mods.iter().map(|m| m.size).sum();
    crate::log!("loaded {} modules, {} MB; {} imports have no provider", w.mods.len(), total >> 20, w.unresolved.len());
    if !w.missing.is_empty() { crate::log!("libraries not found: {}", w.missing.join(", ")); }
    let libs: HashSet<&str> = w.unresolved.iter().map(|u| u.1.as_str()).collect();
    let mut l: Vec<String> = libs.iter().map(|l| format!("{l}({})", w.unresolved.iter().filter(|u| u.1 == *l).count())).collect();
    l.sort();
    if !l.is_empty() { crate::log!("unresolved by library: {}", l.join(" ")); }
    if std::env::var_os("ORBIT4_SYMS").is_some() {
        for m in &w.mods { crate::log!("   module {} {} needs {}", m.id, m.name, m.needed.join(" ")); }
    }
    for u in w.unresolved.iter().take(20) { crate::log!("   unresolved {} from {} in {}", u.0, if u.1.is_empty() { "?" } else { &u.1 }, u.2); }
    if let Ok(v) = std::env::var("ORBIT4_SYMS") {
        for m in w.mods.iter().filter(|m| v.split(',').any(|n| n == m.name)) {
            for ((n, l), (a, _)) in &m.exports { crate::log!("   export {} {n} {l} +{:#x}", m.name, a - m.base); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn redirections() {
        let mut c = vec![0x48, 0xb8];
        c.extend_from_slice(&0x7000_0172_f200u64.to_le_bytes());
        c.extend_from_slice(&[0xff, 0xe0, 0x8b, 0x35]);
        assert_eq!(redirected(&c, 0x9_0000_0000, 0x9_0010_0000), Some(0x7000_0172_f200));
        assert_eq!(redirected(&c, 0x7000_0000_0000, 0x7000_1000_0000), None);
        assert_eq!(redirected(&STARTS[0].2, 0, 1), None);
    }
}
