use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Mutex;

pub const USER: i32 = 0x1000_0000;
const FILE: &str = "runtime/users.txt";
const GUEST: i32 = 0x2000_0000;
fn is_guest(user: i32) -> bool { user as u32 >> 29 == 1 }
const NAME: u32 = 1;
pub static QUICK: AtomicBool = AtomicBool::new(false);

pub static DIRECT: AtomicBool = AtomicBool::new(false);
static BORROWED: AtomicBool = AtomicBool::new(false);

struct Users { settings: BTreeMap<(i32, u32), Vec<u8>>, online: Vec<i32>, front: i32, first: i32 }
static USERS: Mutex<Option<Users>> = Mutex::new(None);

fn load() -> Users {
    let mut settings = BTreeMap::new();
    for l in std::fs::read_to_string(FILE).unwrap_or_default().lines() {
        let w: Vec<&str> = l.split(' ').collect();
        let hex = |s: &str| i64::from_str_radix(s, 16).ok();
        let (Some(u), Some(k)) = (w.first().and_then(|s| hex(s)), w.get(1).and_then(|s| hex(s))) else { continue };
        let v = w.get(2).unwrap_or(&"").as_bytes().chunks(2).filter_map(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok()).collect();
        if !is_guest(u as i32) { settings.insert((u as i32, k as u32), v); }
    }
    if DIRECT.load(Relaxed) && !settings.contains_key(&(USER, NAME)) { BORROWED.store(true, Relaxed); }
    if QUICK.load(Relaxed) { settings.entry((USER, NAME)).or_insert(b"Orbit4\0".to_vec()); }
    let online = if QUICK.load(Relaxed) { vec![USER] } else { vec![] };
    let first = online.first().copied().unwrap_or(-1);
    Users { settings, online, front: first, first }
}
impl Users {
    fn all(&self) -> Vec<i32> { self.settings.keys().filter(|k| k.1 == NAME).map(|k| k.0).collect() }
    fn set(&mut self, user: i32, key: u32, v: Vec<u8>) {
        self.settings.insert((user, key), v);
        self.save();
    }
    fn save(&self) {
        if BORROWED.load(Relaxed) { return; }
        let text: String = self.settings.iter().map(|((u, k), v)| format!("{u:x} {k:x} {}\n", v.iter().map(|b| format!("{b:02x}")).collect::<String>())).collect();
        if let Err(e) = std::fs::write(FILE, text) { crate::log!("cannot save the users: {e}"); }
    }
}
pub fn greeting() -> Vec<Vec<u8>> { USERS.lock().unwrap().get_or_insert_with(load).online.iter().map(|&u| event(0, u)).collect() }
pub fn front() -> i32 { USERS.lock().unwrap().get_or_insert_with(load).front }
pub fn online() -> Vec<i32> { USERS.lock().unwrap().get_or_insert_with(load).online.clone() }
fn event(kind: i32, user: i32) -> Vec<u8> { [kind, user].iter().flat_map(|v| v.to_le_bytes()).collect() }

pub fn call(method: u32, input: &[&[u8]], out: &mut [&mut [u8]]) -> Option<(u32, Option<Vec<u8>>)> {
    if !matches!(method, 0x3000e | 0x3000c) {
        let text: Vec<String> = input.iter().map(|b| b.iter().take(24).map(|b| format!("{b:02x}")).collect()).collect();
        crate::log!("user service {method:#x}: {}", text.join(", "));
    }
    let mut lock = USERS.lock().unwrap();
    let s = lock.get_or_insert_with(load);
    let arg = |i: usize| input.first().and_then(|b| b.get(i * 4..i * 4 + 4)).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
    let user = arg(0) as i32;
    let mut put = |i: usize, v: &[u8]| if let Some(o) = out.get_mut(i) { let n = v.len().min(o.len()); o[..n].copy_from_slice(&v[..n]); };
    let list = |u: &[i32]| -> Vec<u8> { (0..20).flat_map(|i| u.get(i).copied().unwrap_or(-1).to_le_bytes()).collect() };
    const DONE: u32 = 0x4000_0000;
    let mut tell = None;
    let mut verdict = 0;
    match method {
        0x30000 => {
            if !s.online.contains(&user) { s.online.push(user); }
            if s.first == -1 { s.first = user; }
            if s.front == -1 { s.front = user; }
            crate::log!("user {user:#x} logs in");
            tell = Some(event(0, user));
            verdict = DONE;
        }
        0x30001 => {
            s.online.retain(|&u| u != user);
            if s.front == user { s.front = s.online.first().copied().unwrap_or(-1); }
            if s.first == user { s.first = s.front; }
            crate::log!("user {user:#x} logs out");
            if is_guest(user) { s.settings.retain(|k, _| k.0 != user); s.save(); }
            tell = Some(event(1, user));
            verdict = DONE;
        }
        0x30002 => {
            let (used, first) = (s.all(), if arg(0) == 1 { GUEST } else { USER });
            let new = (first..).find(|u| !used.contains(u)).unwrap();
            let mut name: Vec<u8> = input.get(1).map_or(vec![], |b| b.iter().copied().take_while(|c| *c != 0).collect());
            crate::log!("new user {new:#x} \"{}\"", String::from_utf8_lossy(&name));
            name.push(0);
            s.set(new, NAME, name);
            let _ = std::fs::create_dir_all(format!("runtime/fs/system/priv/home/{new:08x}"));
            verdict = new as u32;
        }
        0x30003 => {
            crate::log!("user {user:#x} deleted");
            s.settings.retain(|k, _| k.0 != user);
            s.save();
            verdict = DONE;
        }
        0x3001f => { put(0, &2u32.to_le_bytes()); put(1, &(if arg(0) == DONE { 0 } else { arg(0) }).to_le_bytes()); }
        0x30004 | 0x30006 | 0x30008 | 0x3000a => {
            let number = |v: u32| v.to_le_bytes().to_vec();
            put(0, &match (s.settings.get(&(user, arg(1))), arg(1)) {
                (Some(v), _) => v.clone(),
                (_, 0x3) => number(QUICK.load(Relaxed) as u32),
                (_, 0x5) => number((user - USER + 1).clamp(1, 16) as u32),
                (_, 0x6 | 0x10 | 0x204) => number(1),
                _ => vec![],
            });
        }
        0x30005 | 0x3000b => { if let Some(v) = input.get(1) { s.set(user, arg(1), v.to_vec()); } }
        0x30007 => { if let Some(v) = input.first().and_then(|b| b.get(8..16)) { s.set(user, arg(1), v.to_vec()); } }
        0x30009 => s.set(user, arg(1), arg(2).to_le_bytes().to_vec()),
        0x3000c => put(0, &s.front.to_le_bytes()),
        0x3000d => s.front = user,
        0x3000e => put(0, &list(&s.online)),
        0x3000f => put(0, &list(&s.all())),
        0x30011 => put(0, &s.first.to_le_bytes()),
        _ => return None,
    }
    Some((verdict, tell))
}
