use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

pub struct Roots { pub dump: PathBuf, pub overlay: PathBuf, pub app0: String }
pub static ROOTS: OnceLock<Roots> = OnceLock::new();

pub static CWD: Mutex<String> = Mutex::new(String::new());
static MOUNTS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
pub fn mount(at: &str, to: &str) { let mut m = MOUNTS.lock().unwrap(); m.retain(|x| x.0 != at); m.push((at.to_string(), to.to_string())); }
pub fn unmount(at: &str) -> bool { let mut m = MOUNTS.lock().unwrap(); let n = m.len(); m.retain(|x| x.0 != at); m.len() != n }
pub fn mounted(at: &str) -> Option<String> { MOUNTS.lock().unwrap().iter().find(|x| x.0 == at).map(|x| x.1.clone()) }
pub fn title() -> Option<String> { ROOTS.get()?.app0.strip_prefix("/user/app/").map(|t| t.trim_matches('/').to_string()).filter(|t| !t.is_empty()) }
fn clean(p: &str) -> Option<String> {
    let r = ROOTS.get()?;
    let joined;
    let p = if p.starts_with('/') { p } else { joined = format!("{}/{p}", CWD.lock().unwrap()); &joined };
    let p = match p.strip_prefix("/app0") {
        Some(t) if t.is_empty() || t.starts_with('/') => format!("{}{t}", r.app0),
        _ => p.to_string(),
    };
    let p = MOUNTS.lock().unwrap().iter().find_map(|(at, to)| match p.strip_prefix(at.as_str()) {
        Some(t) if t.is_empty() || t.starts_with('/') => Some(format!("{to}{t}")),
        _ => None,
    }).unwrap_or(p);
    let mut out: Vec<&str> = vec![];
    for c in p.split('/') {
        match c {
            "" | "." => {}
            ".." => { out.pop(); }
            c if c.contains([':', '\\']) => return None,
            c => out.push(c),
        }
    }
    Some(out.join("/"))
}
pub fn resolve(p: &str) -> Option<PathBuf> {
    if p.is_empty() { return None; }
    let (c, r) = (clean(p)?, ROOTS.get()?);
    if let Some(rest) = c.strip_prefix("user/app/") {
        let patched = r.overlay.join("user/patch").join(rest);
        if rest.contains('/') && patched.exists() { return Some(patched); }
    }
    if let Some(x) = [r.overlay.join(&c), r.dump.join(&c)].into_iter().find(|x| x.exists()) { return Some(x); }
    c.strip_prefix("system/").map(|t| r.dump.join("preinst").join(t)).filter(|x| x.exists())
}
fn at_top(p: &str) -> bool { crate::shell::helper().is_some() && !p.starts_with('/') && CWD.lock().unwrap().trim_matches('/').is_empty() }
pub fn writable(p: &str) -> Option<PathBuf> { if p.is_empty() || at_top(p) { return None; } Some(ROOTS.get()?.overlay.join(clean(p)?)) }
