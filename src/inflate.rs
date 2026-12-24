struct Bits<'a> { d: &'a [u8], pos: usize, buf: u64, n: u32 }
impl<'a> Bits<'a> {
    #[inline]
    fn need(&mut self, k: u32) -> Result<(), &'static str> {
        while self.n < k {
            let b = *self.d.get(self.pos).ok_or("compressed data ends early")?;
            self.pos += 1;
            self.buf |= (b as u64) << self.n;
            self.n += 8;
        }
        Ok(())
    }
    #[inline]
    fn fill(&mut self) {
        while self.n <= 56 {
            match self.d.get(self.pos) { Some(&b) => { self.buf |= (b as u64) << self.n; self.n += 8; self.pos += 1; } None => break }
        }
    }
    #[inline]
    fn get(&mut self, k: u32) -> Result<u32, &'static str> {
        if k == 0 { return Ok(0); }
        self.need(k)?;
        let v = (self.buf & ((1u64 << k) - 1)) as u32;
        self.buf >>= k;
        self.n -= k;
        Ok(v)
    }
}

const FAST: u32 = 10;
struct Huff { fast: Vec<u16>, count: [u16; 16], sym: Vec<u16> }
impl Huff {
    fn new(lens: &[u8]) -> Result<Huff, &'static str> {
        let mut count = [0u16; 16];
        for &l in lens { count[l as usize] += 1; }
        count[0] = 0;
        let mut offs = [0u16; 16];
        for i in 1..16 { offs[i] = offs[i - 1] + count[i - 1]; }
        let mut sym = vec![0u16; lens.len()];
        for (s, &l) in lens.iter().enumerate() { if l != 0 { sym[offs[l as usize] as usize] = s as u16; offs[l as usize] += 1; } }
        let mut fast = vec![0u16; 1 << FAST];
        let mut code = 0u32;
        let mut k = 0usize;
        for len in 1..=15u32 {
            for _ in 0..count[len as usize] {
                if len <= FAST {
                    let rev = code.reverse_bits() >> (32 - len);
                    let mut i = rev;
                    while i < 1 << FAST { fast[i as usize] = sym[k] << 4 | len as u16; i += 1 << len; }
                }
                code += 1;
                k += 1;
            }
            code <<= 1;
        }
        Ok(Huff { fast, count, sym })
    }
    #[inline]
    fn decode(&self, b: &mut Bits) -> Result<u16, &'static str> {
        b.fill();
        let e = self.fast[(b.buf & ((1 << FAST) - 1)) as usize];
        if e != 0 && (e & 15) as u32 <= b.n {
            let l = (e & 15) as u32;
            b.buf >>= l;
            b.n -= l;
            return Ok(e >> 4);
        }
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for len in 1..16 {
            code |= b.get(1)? as i32;
            let c = self.count[len] as i32;
            if code - c < first { return Ok(self.sym[(index + code - first) as usize]); }
            index += c;
            first += c;
            first <<= 1;
            code <<= 1;
        }
        Err("bad Huffman code")
    }
}

const LBASE: [u16; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LEXT: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DBASE: [u16; 30] = [1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577];
const DEXT: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];

fn fixed() -> &'static (Huff, Huff) {
    static F: std::sync::OnceLock<(Huff, Huff)> = std::sync::OnceLock::new();
    F.get_or_init(|| {
        let mut l = [0u8; 288];
        l[..144].fill(8); l[144..256].fill(9); l[256..280].fill(7); l[280..].fill(8);
        (Huff::new(&l).unwrap(), Huff::new(&[5u8; 30]).unwrap())
    })
}

pub fn zlib(data: &[u8], out: &mut Vec<u8>) -> Result<(), &'static str> {
    let raw = data.len() < 2 || data[0] & 0x0f != 8 || (u16::from_be_bytes([data[0], data[1]]) % 31) != 0;
    let mut b = Bits { d: if raw { data } else { &data[2..] }, pos: 0, buf: 0, n: 0 };
    loop {
        let last = b.get(1)?;
        match b.get(2)? {
            0 => {
                let drop = b.n % 8; b.get(drop)?;
                let len = b.get(16)? as usize;
                let _nlen = b.get(16)?;
                for _ in 0..len { out.push(b.get(8)? as u8); }
            }
            1 => { let (l, d) = fixed(); block(&mut b, out, l, d)?; }
            2 => {
                let (hlit, hdist, hclen) = (b.get(5)? as usize + 257, b.get(5)? as usize + 1, b.get(4)? as usize + 4);
                const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
                let mut cl = [0u8; 19];
                for &o in &ORDER[..hclen] { cl[o] = b.get(3)? as u8; }
                let ch = Huff::new(&cl)?;
                let mut lens = vec![0u8; hlit + hdist];
                let mut i = 0;
                while i < lens.len() {
                    let s = ch.decode(&mut b)?;
                    let (v, rep) = match s {
                        0..=15 => (s as u8, 1),
                        16 => (*lens.get(i.wrapping_sub(1)).ok_or("repeat with nothing before")?, 3 + b.get(2)?),
                        17 => (0, 3 + b.get(3)?),
                        _ => (0, 11 + b.get(7)?),
                    };
                    for _ in 0..rep { *lens.get_mut(i).ok_or("too many code lengths")? = v; i += 1; }
                }
                let l = Huff::new(&lens[..hlit])?;
                let d = Huff::new(&lens[hlit..])?;
                block(&mut b, out, &l, &d)?;
            }
            _ => return Err("bad block type"),
        }
        if last == 1 { return Ok(()); }
    }
}
fn block(b: &mut Bits, out: &mut Vec<u8>, l: &Huff, d: &Huff) -> Result<(), &'static str> {
    loop {
        let s = l.decode(b)? as usize;
        if s < 256 { out.push(s as u8); continue; }
        if s == 256 { return Ok(()); }
        let s = s - 257;
        if s >= 29 { return Err("bad length"); }
        let len = LBASE[s] as usize + b.get(LEXT[s] as u32)? as usize;
        let ds = d.decode(b)? as usize;
        if ds >= 30 { return Err("bad distance"); }
        let dist = DBASE[ds] as usize + b.get(DEXT[ds] as u32)? as usize;
        if dist > out.len() { return Err("distance too far back"); }
        let start = out.len() - dist;
        if dist >= len { out.extend_from_within(start..start + len); } else { for i in 0..len { out.push(out[start + i]); } }
    }
}
