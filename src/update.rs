use std::ffi::c_void;
use std::fs;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

type H = *mut c_void;

#[link(name = "winhttp")]
extern "system" {
    fn WinHttpOpen(agent: *const u16, access: u32, proxy: *const u16, bypass: *const u16, flags: u32) -> H;
    fn WinHttpConnect(s: H, host: *const u16, port: u16, r: u32) -> H;
    fn WinHttpOpenRequest(c: H, verb: *const u16, path: *const u16, version: *const u16, referrer: *const u16, accept: *const *const u16, flags: u32) -> H;
    fn WinHttpSendRequest(r: H, headers: *const u16, n: u32, body: H, len: u32, total: u32, ctx: usize) -> i32;
    fn WinHttpReceiveResponse(r: H, x: H) -> i32;
    fn WinHttpQueryHeaders(r: H, what: u32, name: *const u16, out: *mut u32, n: *mut u32, index: *mut u32) -> i32;
    fn WinHttpQueryOption(h: H, what: u32, out: *mut u16, n: *mut u32) -> i32;
    fn WinHttpReadData(r: H, out: *mut u8, n: u32, got: *mut u32) -> i32;
    fn WinHttpSetTimeouts(h: H, resolve: i32, connect: i32, send: i32, receive: i32) -> i32;
    fn WinHttpCloseHandle(h: H) -> i32;
}

pub const VERSION: &str = match option_env!("ORBIT4_TEST_VERSION") { Some(v) => v, None => env!("CARGO_PKG_VERSION") };
const FEED: &str = match option_env!("ORBIT4_TEST_FEED") { Some(v) => v, None => "https://api.github.com/repos/angelofthestorm/orbit4/releases/latest" };
const FILES: &str = match option_env!("ORBIT4_TEST_FILES") { Some(v) => v, None => "https://github.com/angelofthestorm/orbit4/releases/download/" };
const PAGES: &str = match option_env!("ORBIT4_TEST_PAGES") { Some(v) => v, None => "https://github.com/angelofthestorm/orbit4/releases/" };
const LARGEST: u64 = 256 << 20;

pub static DONE: AtomicU64 = AtomicU64::new(0);
pub static STOP: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug, PartialEq)]
pub struct Release { pub version: String, pub url: String, pub size: u64, pub sha: String }

pub fn page(version: &str) -> String { format!("https://github.com/angelofthestorm/orbit4/releases/tag/v{version}") }

struct Handle(H);
impl Drop for Handle { fn drop(&mut self) { if !self.0.is_null() { unsafe { WinHttpCloseHandle(self.0); } } } }

struct Reply { r: Handle, _c: Handle, _s: Handle }

fn ask(verb: &str, url: &str) -> Result<Reply, String> {
    let w = |s: &str| -> Vec<u16> { s.encode_utf16().chain([0]).collect() };
    let (secure, rest) = match url.split_once("://") { Some(("https", r)) => (true, r), Some(("http", r)) => (false, r), _ => return Err("the address is not valid".into()) };
    let (place, path) = rest.split_once('/').unwrap_or((rest, ""));
    let (host, port) = place.split_once(':').map_or((place, if secure { 443 } else { 80 }), |(h, p)| (h, p.parse().unwrap_or(0)));
    let offline = || "GitHub could not be reached. Check the internet connection.".to_string();
    unsafe {
        let s = Handle(WinHttpOpen(w("Orbit4").as_ptr(), 4, null_mut(), null_mut(), 0));
        if s.0.is_null() { return Err(offline()); }
        WinHttpSetTimeouts(s.0, 10_000, 10_000, 15_000, 20_000);
        let c = Handle(WinHttpConnect(s.0, w(host).as_ptr(), port, 0));
        let r = Handle(if c.0.is_null() { null_mut() } else { WinHttpOpenRequest(c.0, w(verb).as_ptr(), w(&format!("/{path}")).as_ptr(), null_mut(), null_mut(), null_mut(), if secure { 0x0080_0000 } else { 0 }) });
        if r.0.is_null() || WinHttpSendRequest(r.0, null_mut(), 0, null_mut(), 0, 0, 0) == 0 || WinHttpReceiveResponse(r.0, null_mut()) == 0 { return Err(offline()); }
        let (mut code, mut n) = (0u32, 4u32);
        WinHttpQueryHeaders(r.0, 19 | 0x2000_0000, null_mut(), &mut code, &mut n, null_mut());
        match code { 200 => {} 403 | 429 => return Err("GitHub is not answering more requests right now. Try again in an hour.".into()), _ => return Err(format!("GitHub answered with error {code}.")) }
        Ok(Reply { r, _c: c, _s: s })
    }
}

fn get(url: &str, limit: u64, seen: impl Fn(u64) -> bool) -> Result<Vec<u8>, String> {
    let Reply { r, _c, _s } = &ask("GET", url)?;
    unsafe {
        let mut out = Vec::new();
        let mut b = vec![0u8; 65536];
        loop {
            let mut n = 0u32;
            if WinHttpReadData(r.0, b.as_mut_ptr(), b.len() as u32, &mut n) == 0 { return Err("The connection was lost. Try again.".into()); }
            if n == 0 { return Ok(out); }
            out.extend_from_slice(&b[..n as usize]);
            if out.len() as u64 > limit { return Err("The file is larger than GitHub said.".into()); }
            if !seen(out.len() as u64) { return Err(String::new()); }
        }
    }
}

fn head(url: &str) -> Result<(String, u64), String> {
    let a = ask("HEAD", url)?;
    let (mut at, mut n, mut size, mut four) = ([0u16; 2048], 4096u32, 0u32, 4u32);
    unsafe {
        if WinHttpQueryOption(a.r.0, 34, at.as_mut_ptr(), &mut n) == 0 { n = 0; }
        if WinHttpQueryHeaders(a.r.0, 5 | 0x2000_0000, null_mut(), &mut size, &mut four, null_mut()) == 0 { size = 0; }
    }
    Ok((String::from_utf16_lossy(&at[..n as usize / 2]).trim_end_matches('\0').into(), size as u64))
}

enum Json { Text(String), Number(f64), List(Vec<Json>), Map(Vec<(String, Json)>), Other(bool) }
impl Json {
    fn get(&self, k: &str) -> Option<&Json> { match self { Json::Map(m) => m.iter().find(|x| x.0 == k).map(|x| &x.1), _ => None } }
    fn text(&self, k: &str) -> Option<&str> { match self.get(k) { Some(Json::Text(s)) => Some(s), _ => None } }
}
struct Reader<'a> { b: &'a [u8], i: usize }
impl Reader<'_> {
    fn next(&mut self) -> Option<u8> { while self.b.get(self.i)?.is_ascii_whitespace() { self.i += 1; } Some(self.b[self.i]) }
    fn eat(&mut self, c: u8) -> Option<bool> { let yes = self.next()? == c; if yes { self.i += 1; } Some(yes) }
    fn hex(&mut self) -> Option<u32> { let v = u32::from_str_radix(std::str::from_utf8(self.b.get(self.i..self.i + 4)?).ok()?, 16).ok(); self.i += 4; v }
    fn string(&mut self) -> Option<String> {
        if !self.eat(b'"')? { return None; }
        let mut out = Vec::new();
        loop {
            let c = *self.b.get(self.i)?;
            self.i += 1;
            match c {
                b'"' => return String::from_utf8(out).ok(),
                b'\\' => {
                    let e = *self.b.get(self.i)?;
                    self.i += 1;
                    let ch = match e {
                        b'n' => '\n', b't' => '\t', b'r' => '\r', b'b' => '\u{8}', b'f' => '\u{c}',
                        b'u' => {
                            let mut v = self.hex()?;
                            if (0xd800..0xdc00).contains(&v) && self.b.get(self.i..self.i + 2) == Some(b"\\u") {
                                self.i += 2;
                                v = 0x10000 + ((v - 0xd800) << 10) + self.hex()?.checked_sub(0xdc00)?;
                            }
                            char::from_u32(v).unwrap_or('\u{fffd}')
                        }
                        _ => e as char,
                    };
                    out.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
                }
                _ => out.push(c),
            }
        }
    }
    fn value(&mut self, depth: u32) -> Option<Json> {
        if depth > 32 { return None; }
        match self.next()? {
            b'"' => self.string().map(Json::Text),
            b'{' => {
                self.i += 1;
                let mut m = vec![];
                if self.eat(b'}')? { return Some(Json::Map(m)); }
                loop {
                    let k = self.string()?;
                    if !self.eat(b':')? { return None; }
                    m.push((k, self.value(depth + 1)?));
                    if self.eat(b'}')? { return Some(Json::Map(m)); }
                    if !self.eat(b',')? { return None; }
                }
            }
            b'[' => {
                self.i += 1;
                let mut l = vec![];
                if self.eat(b']')? { return Some(Json::List(l)); }
                loop {
                    l.push(self.value(depth + 1)?);
                    if self.eat(b']')? { return Some(Json::List(l)); }
                    if !self.eat(b',')? { return None; }
                }
            }
            _ => {
                let from = self.i;
                while self.b.get(self.i).is_some_and(|c| c.is_ascii_alphanumeric() || b"+-.".contains(c)) { self.i += 1; }
                match std::str::from_utf8(&self.b[from..self.i]).ok()? { "true" => Some(Json::Other(true)), "false" | "null" => Some(Json::Other(false)), n => n.parse().ok().map(Json::Number) }
            }
        }
    }
}

fn numbers(v: &str) -> Option<[u32; 3]> {
    let p: Vec<u32> = v.split('.').map(|x| x.parse().ok()).collect::<Option<_>>()?;
    p.try_into().ok()
}
fn newer(new: &str, old: &str) -> bool { matches!((numbers(new), numbers(old)), (Some(a), Some(b)) if a > b) }

fn read(feed: &[u8]) -> Result<Option<Release>, String> {
    let bad = || "GitHub's answer could not be read.".to_string();
    let j = Reader { b: feed, i: 0 }.value(0).ok_or_else(bad)?;
    let version = j.text("tag_name").and_then(|t| t.strip_prefix('v')).ok_or_else(bad)?;
    if !newer(version, VERSION) || matches!(j.get("draft"), Some(Json::Other(true))) || matches!(j.get("prerelease"), Some(Json::Other(true))) { return Ok(None); }
    let name = format!("Orbit4-{version}-windows-x64-portable.zip");
    let Some(Json::List(files)) = j.get("assets") else { return Err(bad()) };
    let Some(f) = files.iter().find(|f| f.text("name") == Some(&name)) else { return Ok(None) };
    let size = match f.get("size") { Some(Json::Number(n)) if *n > 0.0 && *n <= LARGEST as f64 => *n as u64, _ => return Err(bad()) };
    let sha = f.text("digest").and_then(|d| d.strip_prefix("sha256:")).filter(|d| d.len() == 64 && d.bytes().all(|c| c.is_ascii_hexdigit())).ok_or("GitHub gave no checksum for the update, so it was not used.")?;
    Ok(Some(Release { version: version.into(), url: format!("{FILES}v{version}/{name}"), size, sha: sha.to_ascii_lowercase() }))
}

fn listed(html: &str, version: &str) -> Option<String> {
    let name = format!("/download/v{version}/Orbit4-{version}-windows-x64-portable.zip\"");
    let own = html.split_once(&name)?.1;
    let own = own.split("href=\"").next()?;
    let sha = own.split_once("sha256:")?.1.get(..64)?;
    sha.bytes().all(|c| c.is_ascii_hexdigit()).then(|| sha.to_ascii_lowercase())
}

fn look() -> Result<Option<Release>, String> {
    let bad = || "GitHub's release page could not be read.".to_string();
    let at = head(&format!("{PAGES}latest"))?.0;
    let version = at.rsplit_once("/tag/v").map(|x| x.1).filter(|v| numbers(v).is_some()).ok_or_else(bad)?;
    if !newer(version, VERSION) { return Ok(None); }
    let html = get(&format!("{PAGES}expanded_assets/v{version}"), 4 << 20, |_| true)?;
    let sha = listed(&String::from_utf8_lossy(&html), version).ok_or_else(bad)?;
    let url = format!("{FILES}v{version}/Orbit4-{version}-windows-x64-portable.zip");
    let size = head(&url)?.1;
    if size == 0 || size > LARGEST { return Err(bad()); }
    Ok(Some(Release { version: version.into(), url, size, sha }))
}

pub fn check() -> Result<Option<Release>, String> {
    get(FEED, 4 << 20, |_| true).and_then(|f| read(&f)).or_else(|e| look().map_err(|_| e))
}

pub fn supported(root: &Path) -> bool {
    let same = |a: &Path, b: &Path| matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b);
    std::env::current_exe().is_ok_and(|e| same(&e, &root.join("Orbit4.exe"))) && root.join("bin/orbit4.exe").is_file()
}

fn work(root: &Path) -> PathBuf { root.join("update") }
pub struct Lock { _file: fs::File }
pub fn lock(root: &Path) -> Option<Lock> {
    fs::create_dir_all(work(root)).ok()?;
    fs::OpenOptions::new().write(true).create(true).truncate(false).share_mode(0).open(work(root).join("lock")).ok().map(|f| Lock { _file: f })
}

pub fn fetch(root: &Path, r: &Release) -> Result<PathBuf, String> {
    let write = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::PermissionDenied => "Windows does not allow writing to Orbit4's folder.".to_string(),
        _ => format!("The update could not be saved: {e}"),
    };
    DONE.store(0, Relaxed);
    let data = get(&r.url, r.size, |n| { DONE.store(n, Relaxed); !STOP.load(Relaxed) })?;
    let sha: String = crate::crypto::sha256(&data).iter().map(|b| format!("{b:02x}")).collect();
    if data.len() as u64 != r.size || sha != r.sha { return Err("The download does not match GitHub's checksum, so it was not used. Try again.".into()); }
    let (dir, new) = (work(root), work(root).join("new"));
    let zip = dir.join("update.zip");
    if new.exists() { fs::remove_dir_all(&new).map_err(write)?; }
    fs::create_dir_all(&new).map_err(write)?;
    fs::write(&zip, &data).map_err(write)?;
    let tar = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into())).join("System32\\tar.exe");
    let done = std::process::Command::new(tar).arg("-xf").arg(&zip).arg("-C").arg(&new).creation_flags(0x0800_0000).output();
    let _ = fs::remove_file(&zip);
    if !done.is_ok_and(|o| o.status.success()) { return Err("Windows could not unpack the update.".into()); }
    let from = new.join(format!("Orbit4-{}-windows-x64", r.version));
    let program = |n: &str| fs::read(from.join(n)).is_ok_and(|b| b.starts_with(b"MZ"));
    if !program("Orbit4.exe") || !program("bin/orbit4.exe") { return Err("The update is incomplete, so it was not used.".into()); }
    Ok(from)
}

fn files(dir: &Path, base: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for e in fs::read_dir(dir)? {
        let p = e?.path();
        if p == base.join("source") { continue; }
        if p.is_dir() { files(&p, base, out)?; } else { out.push(p.strip_prefix(base).unwrap().to_path_buf()); }
    }
    Ok(())
}

pub fn apply(root: &Path, from: &Path) -> Result<(), String> {
    let old = work(root).join("old");
    let mut moves: Vec<(PathBuf, Option<PathBuf>)> = vec![];
    let r = (|| -> std::io::Result<()> {
        if old.exists() { fs::remove_dir_all(&old)?; }
        let _ = fs::remove_file(work(root).join("done"));
        let mut list = vec![];
        files(from, from, &mut list)?;
        list.sort_by_key(|p| match p.to_string_lossy().replace('\\', "/").as_str() { "Orbit4.exe" => 2, "bin/orbit4.exe" => 1, _ => 0 });
        let mut put = |new: &Path, at: PathBuf, keep: PathBuf| -> std::io::Result<()> {
            for p in [at.parent(), keep.parent()].into_iter().flatten() { fs::create_dir_all(p)?; }
            let had = at.exists();
            if had { fs::rename(&at, &keep)?; }
            moves.push((at.clone(), had.then_some(keep)));
            fs::rename(new, &at)
        };
        if root.join("source").is_dir() && from.join("source").is_dir() {
            let keep = (0..).map(|n| root.join(if n == 0 { format!("source-{VERSION}") } else { format!("source-{VERSION}-{n}") })).find(|p| !p.exists()).unwrap();
            put(&from.join("source"), root.join("source"), keep)?;
        }
        for f in &list { put(&from.join(f), root.join(f), old.join(f))?; }
        Ok(())
    })();
    let Err(e) = r else { let _ = fs::write(work(root).join("done"), b""); return Ok(()) };
    let mut whole = true;
    for (at, keep) in moves.into_iter().rev() {
        if at.is_dir() { whole &= fs::remove_dir_all(&at).is_ok(); } else if at.exists() { whole &= fs::remove_file(&at).is_ok(); }
        if let Some(k) = keep { whole &= fs::rename(&k, &at).is_ok(); }
    }
    Err(if whole { format!("The update could not be installed ({e}). Your version was put back.") } else { format!("The update could not be installed ({e}). Run the installer from GitHub to repair Orbit4.") })
}

pub fn recover(root: &Path) -> bool {
    let (dir, old) = (work(root), work(root).join("old"));
    if !dir.exists() { return false; }
    let Some(_lock) = lock(root) else { return false };
    if !old.exists() || dir.join("done").exists() || old.join("Orbit4.exe").exists() { return false; }
    let mut list = vec![];
    let _ = files(&old, &old, &mut list);
    for f in &list {
        let at = root.join(f);
        if at.exists() { let _ = fs::remove_file(&at); }
        let _ = fs::rename(old.join(f), at);
    }
    !list.is_empty()
}

pub fn clean(root: &Path) {
    let dir = work(root);
    for _ in 0..20 {
        if !dir.exists() { return; }
        if let Some(_lock) = lock(root) {
            for n in ["old", "new"] { let _ = fs::remove_dir_all(dir.join(n)); }
            let _ = fs::remove_file(dir.join("update.zip"));
            if !dir.join("old").exists() { let _ = fs::remove_file(dir.join("done")); }
        }
        if !["old", "new", "update.zip", "done"].iter().any(|n| dir.join(n).exists()) { let _ = fs::remove_file(dir.join("lock")); let _ = fs::remove_dir(&dir); return; }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn feed(tag: &str, name: &str, extra: &str) -> String {
        format!(r#"{{"tag_name":"{tag}","body":"a \"b\" \u00e9 \ud83d\ude00 {{[","draft":false{extra},"assets":[{{"name":"x.exe","size":1}},{{"name":"{name}","size":12,"digest":"sha256:{}"}}]}}"#, "aB".repeat(32))
    }
    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("orbit4-update-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        for (f, t) in [("Orbit4.exe", "old ui"), ("bin/orbit4.exe", "old core"), ("README.md", "old"), ("games/mine.pkg", "game"), ("runtime/save", "save"), ("source/Cargo.toml", "old"), ("source/edit.rs", "mine")] { put(&d.join(f), t); }
        for (f, t) in [("Orbit4.exe", "new ui"), ("bin/orbit4.exe", "new core"), ("README.md", "new"), ("docs/a.png", "new"), ("source/Cargo.toml", "new")] { put(&d.join("update/new/x").join(f), t); }
        d
    }
    fn put(p: &Path, t: &str) { fs::create_dir_all(p.parent().unwrap()).unwrap(); fs::write(p, t).unwrap(); }
    fn see(d: &Path, f: &str) -> String { fs::read_to_string(d.join(f)).unwrap_or_default() }

    #[test]
    fn picks_only_newer_releases() {
        assert!(newer("0.2.10", "0.2.9") && newer("1.0.0", "0.9.9") && !newer("0.2.4", "0.2.4") && !newer("0.2.3", "0.2.4") && !newer("0.3.0-rc", "0.2.4"));
        let r = read(feed("v99.0.1", "Orbit4-99.0.1-windows-x64-portable.zip", "").as_bytes()).unwrap().unwrap();
        assert_eq!((r.version.as_str(), r.size, r.sha), ("99.0.1", 12, "ab".repeat(32)));
        assert!(r.url.ends_with("v99.0.1/Orbit4-99.0.1-windows-x64-portable.zip"));
        assert_eq!(read(feed("v0.0.1", "x", "").as_bytes()), Ok(None));
        assert_eq!(read(feed("v99.0.1", "other.zip", "").as_bytes()), Ok(None));
        assert_eq!(read(feed("v99.0.1", "x", r#","prerelease":true"#).as_bytes()), Ok(None));
        assert!(read(b"<html>").is_err() && read(b"").is_err() && read(b"{\"tag_name\":\"v9").is_err() && read(&b"[".repeat(9999)).is_err());
        assert!(read(feed("v99.0.1/../../x", "x", "").as_bytes()) == Ok(None));
    }
    #[test]
    fn reads_the_release_page() {
        let item = |f: &str, sha: &str| format!(r#"<a href="/a/b/releases/download/v9.0.1/{f}"><span>{f}</span></a> <span>{sha}</span>"#);
        let (exe, zip) = ("Orbit4-9.0.1-windows-x64-installer.exe", "Orbit4-9.0.1-windows-x64-portable.zip");
        let (a, b) = (format!("sha256:{}", "a".repeat(64)), format!("sha256:{}", "bC".repeat(32)));
        assert_eq!(listed(&(item(exe, &a) + &item(zip, &b)), "9.0.1"), Some("bc".repeat(32)));
        assert_eq!(listed(&(item(zip, "") + &item(exe, &a)), "9.0.1"), None);
        assert_eq!(listed(&item(zip, "sha256:12"), "9.0.1"), None);
        assert_eq!(listed(&item(zip, &format!("sha256:{}", "z".repeat(64))), "9.0.1"), None);
        assert_eq!(listed(&item(exe, &a), "9.0.1"), None);
        assert_eq!(listed(&item(zip, &b), "9.0.2"), None);
    }
    #[test]
    fn replaces_programs_and_keeps_the_rest() {
        let d = folder("apply");
        apply(&d, &d.join("update/new/x")).unwrap();
        for (f, t) in [("Orbit4.exe", "new ui"), ("bin/orbit4.exe", "new core"), ("README.md", "new"), ("docs/a.png", "new"), ("games/mine.pkg", "game"), ("runtime/save", "save"), ("source/Cargo.toml", "new")] { assert_eq!(see(&d, f), t, "{f}"); }
        assert_eq!(see(&d, &format!("source-{VERSION}/edit.rs")), "mine");
        assert!(!recover(&d));
        clean(&d);
        assert!(!d.join("update").exists());
        fs::remove_dir_all(&d).unwrap();
    }
    #[test]
    fn puts_everything_back_after_a_failure() {
        let d = folder("undo");
        let held = fs::OpenOptions::new().read(true).share_mode(1).open(d.join("bin/orbit4.exe")).unwrap();
        assert!(apply(&d, &d.join("update/new/x")).unwrap_err().contains("put back"));
        drop(held);
        for (f, t) in [("Orbit4.exe", "old ui"), ("bin/orbit4.exe", "old core"), ("README.md", "old"), ("docs/a.png", ""), ("source/edit.rs", "mine")] { assert_eq!(see(&d, f), t, "{f}"); }
        fs::remove_dir_all(&d).unwrap();
    }
    #[test]
    fn repairs_an_interrupted_update() {
        let d = folder("cut");
        fs::create_dir_all(d.join("update/old/bin")).unwrap();
        fs::rename(d.join("bin/orbit4.exe"), d.join("update/old/bin/orbit4.exe")).unwrap();
        let busy = lock(&d).unwrap();
        assert!(!recover(&d));
        drop(busy);
        assert!(recover(&d));
        assert_eq!(see(&d, "bin/orbit4.exe"), "old core");
        clean(&d);
        assert!(!d.join("update").exists());
        fs::remove_dir_all(&d).unwrap();
    }
}
