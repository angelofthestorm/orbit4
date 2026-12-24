const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3,
    0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
    0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
    0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut m = data.to_vec();
    m.push(0x80);
    while m.len() % 64 != 56 { m.push(0); }
    m.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for c in m.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 { w[i] = u32::from_be_bytes(c[i * 4..i * 4 + 4].try_into().unwrap()); }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
        }
        for i in 0..8 { h[i] = h[i].wrapping_add(v[i]); }
    }
    let mut out = [0u8; 32];
    for i in 0..8 { out[i * 4..i * 4 + 4].copy_from_slice(&h[i].to_be_bytes()); }
    out
}
pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 { k[..32].copy_from_slice(&sha256(key)); } else { k[..key.len()].copy_from_slice(key); }
    let mut inner: Vec<u8> = k.iter().map(|b| b ^ 0x36).collect();
    inner.extend_from_slice(msg);
    let mut outer: Vec<u8> = k.iter().map(|b| b ^ 0x5c).collect();
    outer.extend_from_slice(&sha256(&inner));
    sha256(&outer)
}

fn xtime(b: u8) -> u8 { (b << 1) ^ if b & 0x80 != 0 { 0x1b } else { 0 } }
fn gmul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0;
    while b != 0 { if b & 1 != 0 { p ^= a; } a = xtime(a); b >>= 1; }
    p
}
fn sboxes() -> &'static ([u8; 256], [u8; 256]) {
    static S: std::sync::OnceLock<([u8; 256], [u8; 256])> = std::sync::OnceLock::new();
    S.get_or_init(|| {
        let (mut s, mut inv) = ([0u8; 256], [0u8; 256]);
        for x in 0..256u32 {
            let i = if x == 0 { 0 } else { (1..256u32).find(|&y| gmul(x as u8, y as u8) == 1).unwrap() as u8 };
            let b = i ^ i.rotate_left(1) ^ i.rotate_left(2) ^ i.rotate_left(3) ^ i.rotate_left(4) ^ 0x63;
            s[x as usize] = b;
            inv[b as usize] = x as u8;
        }
        (s, inv)
    })
}

#[derive(Clone)]
pub struct Aes { ek: [[u8; 16]; 11], dk: [[u8; 16]; 11], ni: bool }
impl Aes {
    pub fn new(key: &[u8; 16]) -> Aes {
        let s = &sboxes().0;
        let mut ek = [[0u8; 16]; 11];
        ek[0] = *key;
        let mut rcon = 1u8;
        for r in 1..11 {
            let p = ek[r - 1];
            let mut t = [s[p[13] as usize] ^ rcon, s[p[14] as usize], s[p[15] as usize], s[p[12] as usize]];
            rcon = xtime(rcon);
            let mut k = [0u8; 16];
            for w in 0..4 {
                for j in 0..4 { k[w * 4 + j] = p[w * 4 + j] ^ t[j]; }
                t.copy_from_slice(&k[w * 4..w * 4 + 4]);
            }
            ek[r] = k;
        }
        let mut dk = [[0u8; 16]; 11];
        dk[0] = ek[10];
        dk[10] = ek[0];
        for i in 1..10 { dk[i] = inv_mix(ek[10 - i]); }
        Aes { ek, dk, ni: std::is_x86_feature_detected!("aes") }
    }
    pub fn encrypt(&self, b: &mut [u8; 16]) {
        if self.ni { return unsafe { ni::encrypt(&self.ek, b) }; }
        let s = &sboxes().0;
        xor(b, &self.ek[0]);
        for r in 1..11 {
            for x in b.iter_mut() { *x = s[*x as usize]; }
            shift_rows(b);
            if r != 10 { mix(b); }
            xor(b, &self.ek[r]);
        }
    }
    pub fn decrypt(&self, b: &mut [u8; 16]) {
        if self.ni { return unsafe { ni::decrypt(&self.dk, b) }; }
        let inv = &sboxes().1;
        xor(b, &self.ek[10]);
        for r in (0..10).rev() {
            inv_shift_rows(b);
            for x in b.iter_mut() { *x = inv[*x as usize]; }
            xor(b, &self.ek[r]);
            if r != 0 { *b = inv_mix(*b); }
        }
    }
}
fn xor(a: &mut [u8; 16], b: &[u8; 16]) { for i in 0..16 { a[i] ^= b[i]; } }
fn shift_rows(b: &mut [u8; 16]) { let c = *b; for i in 0..16 { b[i] = c[(i + (i % 4) * 4) % 16]; } }
fn inv_shift_rows(b: &mut [u8; 16]) { let c = *b; for i in 0..16 { b[(i + (i % 4) * 4) % 16] = c[i]; } }
fn mix(b: &mut [u8; 16]) {
    for c in b.chunks_exact_mut(4) {
        let a = [c[0], c[1], c[2], c[3]];
        for i in 0..4 { c[i] = xtime(a[i]) ^ (xtime(a[(i + 1) % 4]) ^ a[(i + 1) % 4]) ^ a[(i + 2) % 4] ^ a[(i + 3) % 4]; }
    }
}
fn inv_mix(mut b: [u8; 16]) -> [u8; 16] {
    for c in b.chunks_exact_mut(4) {
        let a = [c[0], c[1], c[2], c[3]];
        for i in 0..4 { c[i] = gmul(a[i], 14) ^ gmul(a[(i + 1) % 4], 11) ^ gmul(a[(i + 2) % 4], 13) ^ gmul(a[(i + 3) % 4], 9); }
    }
    b
}
mod ni {
    use std::arch::x86_64::*;
    #[target_feature(enable = "aes,sse2")]
    pub unsafe fn encrypt(k: &[[u8; 16]; 11], b: &mut [u8; 16]) {
        let mut x = _mm_xor_si128(_mm_loadu_si128(b.as_ptr() as _), _mm_loadu_si128(k[0].as_ptr() as _));
        for r in 1..10 { x = _mm_aesenc_si128(x, _mm_loadu_si128(k[r].as_ptr() as _)); }
        x = _mm_aesenclast_si128(x, _mm_loadu_si128(k[10].as_ptr() as _));
        _mm_storeu_si128(b.as_mut_ptr() as _, x);
    }
    #[target_feature(enable = "aes,sse2")]
    pub unsafe fn decrypt(k: &[[u8; 16]; 11], b: &mut [u8; 16]) {
        let mut x = _mm_xor_si128(_mm_loadu_si128(b.as_ptr() as _), _mm_loadu_si128(k[0].as_ptr() as _));
        for r in 1..10 { x = _mm_aesdec_si128(x, _mm_loadu_si128(k[r].as_ptr() as _)); }
        x = _mm_aesdeclast_si128(x, _mm_loadu_si128(k[10].as_ptr() as _));
        _mm_storeu_si128(b.as_mut_ptr() as _, x);
    }
}

pub fn cbc_decrypt(key: &[u8; 16], iv: &[u8; 16], data: &mut [u8]) {
    let aes = Aes::new(key);
    let mut prev = *iv;
    for c in data.chunks_exact_mut(16) {
        let block: [u8; 16] = c.try_into().unwrap();
        let mut d = block;
        aes.decrypt(&mut d);
        for i in 0..16 { c[i] = d[i] ^ prev[i]; }
        prev = block;
    }
}

pub struct Xts { data: Aes, tweak: Aes }
impl Xts {
    pub fn new(data_key: &[u8; 16], tweak_key: &[u8; 16]) -> Xts { Xts { data: Aes::new(data_key), tweak: Aes::new(tweak_key) } }
    pub fn decrypt(&self, mut sector: u64, data: &mut [u8]) {
        for s in data.chunks_mut(0x1000) {
            let mut t = [0u8; 16];
            t[..8].copy_from_slice(&sector.to_le_bytes());
            self.tweak.encrypt(&mut t);
            for c in s.chunks_exact_mut(16) {
                for i in 0..16 { c[i] ^= t[i]; }
                self.data.decrypt(c.try_into().unwrap());
                for i in 0..16 { c[i] ^= t[i]; }
                let carry = t[15] >> 7;
                for i in (1..16).rev() { t[i] = (t[i] << 1) | (t[i - 1] >> 7); }
                t[0] = (t[0] << 1) ^ if carry != 0 { 0x87 } else { 0 };
            }
            sector += 1;
        }
    }
}

type Big = Vec<u32>;
fn big(be: &[u8], limbs: usize) -> Big {
    let mut v = vec![0u32; limbs];
    for (i, b) in be.iter().rev().enumerate() { v[i / 4] |= (*b as u32) << (8 * (i % 4)); }
    v
}
fn ge(a: &[u32], b: &[u32]) -> bool {
    for i in (0..a.len()).rev() { if a[i] != b[i] { return a[i] > b[i]; } }
    true
}
fn sub(a: &mut [u32], b: &[u32]) {
    let mut borrow = 0i64;
    for i in 0..a.len() {
        let d = a[i] as i64 - b[i] as i64 - borrow;
        a[i] = d as u32;
        borrow = (d < 0) as i64;
    }
}
fn mont(a: &[u32], b: &[u32], n: &[u32], ninv: u32) -> Big {
    let s = n.len();
    let mut t = vec![0u32; s + 2];
    for i in 0..s {
        let mut c = 0u64;
        for j in 0..s { let x = t[j] as u64 + a[j] as u64 * b[i] as u64 + c; t[j] = x as u32; c = x >> 32; }
        let x = t[s] as u64 + c; t[s] = x as u32; t[s + 1] = (x >> 32) as u32;
        let m = t[0].wrapping_mul(ninv);
        let mut c = (t[0] as u64 + m as u64 * n[0] as u64) >> 32;
        for j in 1..s { let x = t[j] as u64 + m as u64 * n[j] as u64 + c; t[j - 1] = x as u32; c = x >> 32; }
        let x = t[s] as u64 + c; t[s - 1] = x as u32;
        t[s] = t[s + 1] + (x >> 32) as u32;
    }
    let mut r = t[..s + 1].to_vec();
    let mut nn = n.to_vec(); nn.push(0);
    if ge(&r, &nn) { sub(&mut r, &nn); }
    r.truncate(s);
    r
}
fn modexp(base: &[u8], exp: &[u8], modulus: &[u8]) -> Vec<u8> {
    let s = modulus.len() / 4;
    let n = big(modulus, s);
    let mut inv = 1u32;
    for _ in 0..5 { inv = inv.wrapping_mul(2u32.wrapping_sub(n[0].wrapping_mul(inv))); }
    let ninv = inv.wrapping_neg();
    let mut r = vec![0u32; s + 1];
    r[0] = 1;
    let mut nn = n.clone(); nn.push(0);
    let double = |r: &mut Big| {
        let mut c = 0;
        for x in r.iter_mut() { let y = (*x >> 31) as u32; *x = (*x << 1) | c; c = y; }
        if ge(r, &nn) { sub(r, &nn); }
    };
    for _ in 0..s * 32 { double(&mut r); }
    let one_m = r[..s].to_vec();
    for _ in 0..s * 32 { double(&mut r); }
    let r2 = r[..s].to_vec();
    let x = mont(&big(base, s), &r2, &n, ninv);
    let mut acc = one_m;
    for byte in exp {
        for bit in (0..8).rev() {
            acc = mont(&acc, &acc, &n, ninv);
            if byte >> bit & 1 != 0 { acc = mont(&acc, &x, &n, ninv); }
        }
    }
    let mut one = vec![0u32; s]; one[0] = 1;
    let out = mont(&acc, &one, &n, ninv);
    let mut be = vec![0u8; s * 4];
    for i in 0..s * 4 { be[s * 4 - 1 - i] = (out[i / 4] >> (8 * (i % 4))) as u8; }
    be
}
fn unhex(s: &str) -> Vec<u8> { (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect() }
pub fn rsa_decrypt(cipher: &[u8], n_hex: &str, d_hex: &str) -> Option<Vec<u8>> {
    let m = modexp(cipher, &unhex(d_hex), &unhex(n_hex));
    if m[0] != 0 || m[1] != 2 { return None; }
    let z = m[2..].iter().position(|&b| b == 0)? + 2;
    if z < 10 { return None; }
    Some(m[z + 1..].to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn hex(b: &[u8]) -> String { b.iter().map(|x| format!("{x:02x}")).collect() }
    #[test]
    fn known_answers() {
        assert_eq!(hex(&sha256(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(hex(&hmac_sha256(b"key", b"The quick brown fox jumps over the lazy dog")), "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8");
        let key: [u8; 16] = unhex("000102030405060708090a0b0c0d0e0f").try_into().unwrap();
        let b: [u8; 16] = unhex("00112233445566778899aabbccddeeff").try_into().unwrap();
        let mut a = Aes::new(&key);
        for ni in [false, a.ni] {
            a.ni = ni;
            let mut c = b; a.encrypt(&mut c);
            assert_eq!(hex(&c), "69c4e0d86a7b0430d8cdb78070b4c55a");
            a.decrypt(&mut c);
            assert_eq!(c, b);
        }
        let n = unhex(crate::pkg_keys::FAKE_N);
        let mut m = vec![0u8; 256]; m[1] = 2; for i in 2..200 { m[i] = i as u8 | 1; } m[200] = 0; m[201..].fill(7);
        let c = modexp(&m, &[1, 0, 1], &n);
        assert_eq!(rsa_decrypt(&c, crate::pkg_keys::FAKE_N, crate::pkg_keys::FAKE_D).unwrap(), vec![7u8; 55]);
    }
}
