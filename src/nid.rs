const SUFFIX: [u8; 16] = [0x51,0x8D,0x64,0xA6,0x35,0xDE,0xD8,0xC1,0xE6,0xB0,0x39,0xB1,0xC3,0xE5,0x52,0x30];
const ALPHA: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+-";

pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut m = data.to_vec();
    m.push(0x80);
    while m.len() % 64 != 56 { m.push(0); }
    m.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for c in m.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 { w[i] = u32::from_be_bytes(c[i * 4..i * 4 + 4].try_into().unwrap()); }
        for i in 16..80 { w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1); }
        let [mut a, mut b, mut cc, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i / 20 {
                0 => ((b & cc) | (!b & d), 0x5A827999),
                1 => (b ^ cc ^ d, 0x6ED9EBA1),
                2 => ((b & cc) | (b & d) | (cc & d), 0x8F1BBCDC),
                _ => (b ^ cc ^ d, 0xCA62C1D6u32),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*wi);
            e = d; d = cc; cc = b.rotate_left(30); b = a; a = t;
        }
        for (x, y) in h.iter_mut().zip([a, b, cc, d, e]) { *x = x.wrapping_add(y); }
    }
    let mut out = [0; 20];
    for i in 0..5 { out[i * 4..i * 4 + 4].copy_from_slice(&h[i].to_be_bytes()); }
    out
}

pub fn nid(name: &str) -> String {
    let mut d = name.as_bytes().to_vec();
    d.extend_from_slice(&SUFFIX);
    let s = sha1(&d);
    let v = u64::from_le_bytes(s[..8].try_into().unwrap());
    let mut o = String::new();
    for i in 0..10 { o.push(ALPHA[((v >> (58 - i * 6)) & 63) as usize] as char); }
    o.push(ALPHA[((v & 15) << 2) as usize] as char);
    o
}

pub fn decode_id(s: &str) -> Option<u16> {
    s.bytes().try_fold(0u16, |v, c| ALPHA.iter().position(|&a| a == c).map(|p| (v << 6) | p as u16))
}

#[cfg(test)]
mod tests {
    #[test] fn sha1_vector() { assert_eq!(super::sha1(b"abc")[..4], [0xa9, 0x99, 0x3e, 0x36]); }
}
