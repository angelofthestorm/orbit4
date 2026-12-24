use crate::{linker, mem};

unsafe fn word(p: u64) -> u64 { if p % 8 == 0 && mem::readable(p, 8) { *(p as *const u64) } else { 0 } }
fn identifier(p: u64) -> Option<String> {
    if p < 0x1_0000 || !mem::readable(p, 1) { return None; }
    let s = unsafe { mem::cstr(p) };
    (s.len() > 2 && s.len() < 100 && s.bytes().all(|c| c.is_ascii_alphanumeric() || b"._`<>".contains(&c))).then_some(s)
}
unsafe fn class(o: u64) -> Option<String> {
    let k = word(word(o));
    if k == 0 { return None; }
    (4..16).find_map(|i| identifier(word(k + i * 8)))
}
pub unsafe fn string(o: u64) -> Option<String> {
    if class(o)? != "String" { return None; }
    let n = *((o + 16) as *const u32) as u64;
    if n > 4096 || !mem::readable(o + 20, n * 2 + 2) { return None; }
    Some(String::from_utf16_lossy(&(0..n).map(|i| ((o + 20 + i * 2) as *const u16).read_unaligned()).collect::<Vec<_>>()))
}
pub unsafe fn exceptions(sp: u64) {
    let mut seen = vec![];
    for i in 0..4096 {
        let at = sp + i * 8;
        if !mem::readable(at, 8) { break; }
        let o = word(at);
        if o < 0x1_0000 || seen.contains(&o) { continue; }
        let Some(name) = class(o) else { continue };
        if !name.ends_with("Exception") && !name.ends_with("Error") { continue; }
        describe(o, &name, &mut seen);
    }
}
pub unsafe fn strings(sp: u64) {
    let mut seen = std::collections::BTreeSet::new();
    for i in 0..1024 {
        if !mem::readable(sp + i * 8, 8) { break; }
        if let Some(s) = string(word(sp + i * 8)) { if s.len() > 3 && seen.insert(s.clone()) { crate::log!("     text \"{}\"", s.chars().take(600).collect::<String>()); } }
    }
}
unsafe fn describe(o: u64, name: &str, seen: &mut Vec<u64>) {
    seen.push(o);
    crate::log!("C# exception {name}");
    let mut inner = vec![];
        for f in 2..16 {
            let v = word(o + f * 8);
            for at in [o + f * 8, v + 16, v + 32, word(v + 16) + 32, word(word(v + 16) + 16) + 32] {
                let e = word(at);
                if e > 0x1_0000 && class(e).is_some_and(|n| n.ends_with("Exception")) { inner.push(e); }
            }
            if let Some(s) = string(v) { if !s.is_empty() { crate::log!("     \"{s}\""); } }
            else if v != 0 && word(v + 24) > 0 && word(v + 24) < 200 {
                for k in 0..word(v + 24).min(40) { let d = linker::describe(word(v + 32 + k * 8)); if d.contains("+0x") { crate::log!("     at {d}"); } }
            }
        }
    for e in inner { if !seen.contains(&e) { let n = class(e).unwrap_or_default(); describe(e, &n, seen); } }
}
pub unsafe fn links(module: &str, start: u64, file: &str) {
    let Some(base) = linker::WORLD.read().ok().and_then(|w| w.mods.iter().find(|m| m.name == module).map(|m| m.base)) else { return };
    let mut out = String::new();
    let mut at = base + start;
    while mem::readable(at, 10) && *(at as *const u16) == 0x25ff {
        let slot = (at + 6).wrapping_add(((at + 2) as *const i32).read_unaligned() as i64 as u64);
        out += &format!("{:x} {}\n", at - base, linker::describe(word(slot)));
        at += 10;
    }
    let _ = std::fs::write(file, out);
}
