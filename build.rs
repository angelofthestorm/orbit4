fn icon(ico: &[u8]) -> Vec<u8> {
    let u16_at = |p: usize| u16::from_le_bytes([ico[p], ico[p + 1]]);
    let u32_at = |p: usize| u32::from_le_bytes(ico[p..p + 4].try_into().unwrap()) as usize;
    let mut out = Vec::new();
    let mut add = |kind: u16, id: u16, data: &[u8]| {
        for v in [data.len() as u32, 32, 0xffff | (kind as u32) << 16, 0xffff | (id as u32) << 16, 0, 0x0409_1030, 0, 0] { out.extend_from_slice(&v.to_le_bytes()); }
        out.extend_from_slice(data);
        out.resize(out.len().next_multiple_of(4), 0);
    };
    add(0, 0, &[]);
    let mut group = ico[..6].to_vec();
    for i in 0..u16_at(4) {
        let e = 6 + i as usize * 16;
        group.extend_from_slice(&ico[e..e + 12]);
        group.extend_from_slice(&(i + 1).to_le_bytes());
        add(3, i + 1, &ico[u32_at(e + 12)..][..u32_at(e + 8)]);
    }
    add(14, 1, &group);
    out
}

fn main() {
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bin=orbit4=/HIGHENTROPYVA:NO");
        println!("cargo:rustc-link-arg-bin=orbit4=/STACK:0x800000");
        println!("cargo:rerun-if-changed=src/icon.ico");
        println!("cargo:rerun-if-changed=build.rs");
        let res = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("icon.res");
        std::fs::write(&res, icon(&std::fs::read("src/icon.ico").unwrap())).unwrap();
        println!("cargo:rustc-link-arg-bins={}", res.display());
    }
}
