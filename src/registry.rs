use std::collections::BTreeMap;
use std::sync::{atomic::Ordering::Relaxed, Mutex};

const FILE: &str = "runtime/registry.txt";
static REG: Mutex<Option<BTreeMap<u32, Vec<u8>>>> = Mutex::new(None);

fn load() -> BTreeMap<u32, Vec<u8>> {
    std::fs::read_to_string(FILE).unwrap_or_default().lines().filter_map(|l| {
        let (k, v) = l.split_once(' ')?;
        let v = v.as_bytes().chunks(2).map(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok()).collect::<Option<_>>()?;
        Some((u32::from_str_radix(k, 16).ok()?, v))
    }).collect()
}
pub fn set(key: u32, v: &[u8]) {
    let mut g = REG.lock().unwrap();
    let r = g.get_or_insert_with(load);
    if r.insert(key, v.to_vec()).as_deref() == Some(v) { return; }
    let text: String = r.iter().map(|(k, v)| format!("{k:x} {}\n", v.iter().map(|b| format!("{b:02x}")).collect::<String>())).collect();
    if let Err(e) = std::fs::write(FILE, text) { crate::log!("cannot save the settings: {e}"); }
}
pub fn get(key: u32, out: &mut [u8]) {
    out.fill(0);
    if let Some(v) = REG.lock().unwrap().get_or_insert_with(load).get(&key) {
        let n = v.len().min(out.len());
        out[..n].copy_from_slice(&v[..n]);
    } else if key == 0x1980_0000 && out.len() >= 3 {
        out[..2].copy_from_slice(b"np");
    } else if out.len() >= 4 {
        out[0] = match key {
            0x0202_0000 => 1,
            0x0204_0000 => crate::user::QUICK.load(Relaxed) as u8,
            0x020b_0000 => 1,
            0x0282_0800 => 1,
            _ => 0,
        };
    }
}
