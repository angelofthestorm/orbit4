use super::*;
use std::fmt::Write;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, PartialEq)]
enum S {
    Zero, Known(u16), Mask,
    Counter,
    Var(u16),
    Lost,
}
type Save = Vec<(usize, u16)>;
#[derive(Clone)]
enum Cond { Always, Constant(Option<u16>, bool), Pixel }
#[derive(Clone)]
enum Step {
    Run(Inst, u64, Save),
    Compare(Inst, u16, u16),
    Enter(u32),
    Fall { edge: u32, to: u32 },
    Jump { cond: Cond, to: u32, next: u32, e_to: u32, e_next: u32 },
    Phi { block: u32, slot: u16, from: Vec<(u32, Option<u16>)> },
    Trap,
}
pub struct Shader {
    _program: Arc<Program>,
    pub body: String,
    start: Save,
    steps: Vec<Step>,
    pub slots: usize,
    pub images: Vec<[u16; 8]>, pub samplers: Vec<[u16; 4]>, pub buffers: Vec<[u16; 4]>,
    pub stores: Vec<[u16; 8]>,
    pub attrs: Vec<u32>, pub exports: u64, pub highest: usize,
    pub flat: u64,
    pub leveled: u64, pub mips: u64,
}
const SCC: usize = 128;
type R<T> = Result<T, String>;

struct Maker { out: String, st: [S; 130], full: [bool; 130], slots: u16, start: Save, steps: Vec<Step>, images: Vec<[u16; 8]>, samplers: Vec<[u16; 4]>, buffers: Vec<[u16; 4]>, attrs: Vec<u32>, exports: u64, highest: usize, user: usize, flat: u64, leveled: u64, mips: u64, cur: (Inst, u64), vertex: bool, compute: bool, vars: u16, stores: Vec<[u16; 8]> }

fn inline(c: u32, lit: u32) -> Option<u32> {
    Some(match c {
        128..=192 => c - 128, 193..=208 => (192 - c as i32) as u32,
        240..=247 => [0.5f32, -0.5, 1.0, -1.0, 2.0, -2.0, 4.0, -4.0][c as usize - 240].to_bits(),
        255 => lit, _ => return None,
    })
}
impl Maker {
    fn slot(&mut self) -> u16 { self.slots += 1; self.slots - 1 }
    fn konst(s: u16) -> String { format!("k[{}].{}", s / 4, ["x", "y", "z", "w"][s as usize % 4]) }
    fn state(&mut self, r: usize) -> S {
        if self.st[r] == S::Zero && r < self.user { let s = self.slot(); self.start.push((r, s)); self.st[r] = S::Known(s); }
        self.st[r]
    }
    fn u(&mut self, c: u32, lit: u32) -> R<String> {
        if c >= 256 { self.highest = self.highest.max(c as usize - 256); return Ok(format!("v{}", c - 256)); }
        if let Some(v) = inline(c, lit) { return Ok(format!("{v:#x}u")); }
        if c > 127 { return Err(format!("scalar source {c}")); }
        match self.state(c as usize) { S::Zero => Ok("0u".into()), S::Known(s) => Ok(Self::konst(s)), S::Counter => Ok(format!("s{c}")), S::Var(g) => Ok(format!("g{g}")), _ => Err(format!("s{c} is not a plain value here")) }
    }
    fn mask(&mut self, c: u32) -> R<String> {
        if let Some(v) = inline(c, 0) { return if c == 128 { Ok("false".into()) } else if v == !0 { Ok("true".into()) } else { Err("odd mask constant".into()) }; }
        if c > 126 { return Err(format!("mask source {c}")); }
        match self.state(c as usize) { S::Mask => Ok(format!("b{c}")), S::Known(s) => Ok(format!("({} != 0)", Self::konst(s))), S::Zero => Ok("false".into()), S::Lost | S::Counter | S::Var(_) => Err(format!("mask s{c} is lost")) }
    }
    fn known(&mut self, c: u32, wide: bool) -> bool {
        if c < 128 { let ok = |s: S| matches!(s, S::Zero | S::Known(_)); return ok(self.state(c as usize)) && (!wide || c == 127 || ok(self.state(c as usize + 1))); }
        if c == 253 { return matches!(self.st[SCC], S::Zero | S::Known(_)); }
        inline(c, 0).is_some()
    }
    fn varies(&mut self, c: u32) -> bool { c < 126 && matches!(self.state(c as usize), S::Var(_)) }
    fn set_var(&mut self, d: usize, e: &str, scc: bool) -> R<()> {
        if d > 125 { return Err("a group's number goes to a special register".into()); }
        let g = self.vars;
        self.vars += 1;
        let _ = writeln!(self.out, "g{g} = {e};");
        self.st[d] = S::Var(g); self.full[d] = false;
        if scc { self.set_scc(&format!("g{g} != 0")); }
        Ok(())
    }
    fn is_mask(&mut self, c: u32) -> bool { c < 127 && self.state(c as usize) == S::Mask }
    fn set_mask(&mut self, d: usize, e: &str, full: bool) -> R<()> {
        if d > 126 { return Err("mask destination".into()); }
        let _ = writeln!(self.out, "b{d} = {e};");
        self.st[d] = S::Mask; self.st[d + 1] = S::Lost; self.full[d] = full;
        Ok(())
    }
    fn set_scc(&mut self, e: &str) { let _ = writeln!(self.out, "scc = {e};"); self.st[SCC] = S::Mask; }
    fn step(&mut self, _i: usize, d: usize, n: usize, scc: bool) {
        let mut save = vec![];
        for r in (d..(d + n).min(128)).chain(scc.then_some(SCC)) { let s = self.slot(); save.push((r, s)); self.st[r] = S::Known(s); self.full[r] = false; }
        self.steps.push(Step::Run(self.cur.0, self.cur.1, save));
    }
    fn put(&mut self, d: u32, e: &str) {
        self.highest = self.highest.max(d as usize);
        let _ = if self.full[EXEC] { writeln!(self.out, "v{d} = {e};") } else { writeln!(self.out, "if (b126) v{d} = {e};") };
    }
    fn group<const N: usize>(&mut self, r: usize) -> R<[u16; N]> {
        let mut a = [0; N];
        for k in 0..N {
            a[k] = match if r + k < 128 { self.state(r + k) } else { S::Zero } { S::Known(s) => s, S::Zero => u16::MAX, _ => return Err(format!("descriptor in s{} is not known", r + k)) };
        }
        Ok(a)
    }
}
fn index<T: PartialEq>(v: &mut Vec<T>, t: T) -> usize { v.iter().position(|x| *x == t).unwrap_or_else(|| { v.push(t); v.len() - 1 }) }

fn merge(a: &mut ([S; 130], [bool; 130]), b: &([S; 130], [bool; 130])) {
    for r in 0..130 {
        if a.0[r] != b.0[r] { a.0[r] = if a.0[r] == S::Zero { b.0[r] } else if b.0[r] == S::Zero { a.0[r] } else { S::Lost }; }
        a.1[r] &= b.1[r];
    }
}

const UNROLL: u32 = 32;
const TRAP: u16 = 0x7e;
fn unroll(src: &[Inst]) -> R<Vec<Inst>> {
    let jumps = |n: &Inst| n.f == F::Sopp && matches!(n.op, 2 | 4..=9);
    let target = |n: &Inst| (n.next as i64 + (n.w as u16 as i16) as i64) as u32;
    let aim = |n: &mut Inst, to: u32| -> R<()> {
        let d = to as i64 - n.next as i64;
        if !(0..0x8000).contains(&d) { return Err("an unrolled loop is too long".into()); }
        n.w = n.w & !0xffff | d as u32;
        Ok(())
    };
    let mut v = src.to_vec();
    while let Some(bi) = v.iter().position(|n| jumps(n) && n.w & 0x8000 != 0) {
        let b = v[bi];
        let t = target(&b);
        let ti = v.iter().position(|n| n.at == t).ok_or("a jump back into an instruction")?;
        if v[ti..=bi].iter().any(|n| n.f == F::Sop1 && matches!(n.op, 31 | 33)) { return Err("a loop reads its own address".into()); }
        let l = b.next - t;
        let delta = UNROLL * l + 1 - l;
        let outside = |a: u32| if a < t { a } else { a + delta };
        let mut out: Vec<Inst> = Vec::with_capacity(v.len() + (UNROLL as usize) * (bi - ti + 1));
        for n in v[..ti].iter().chain(&v[bi + 1..]) {
            if jumps(n) { let to = target(n); if to > t && to < b.next { return Err("a jump into a loop".into()); } }
        }
        for n in &v[..ti] {
            let mut n = *n;
            if jumps(&n) { let to = target(&n); aim(&mut n, outside(to))?; }
            out.push(n);
        }
        for k in 0..UNROLL {
            for (j, n) in v[ti..=bi].iter().enumerate() {
                let mut c = *n;
                c.at += k * l; c.next += k * l;
                if ti + j == bi {
                    if b.op == 2 { c.op = 0; c.w = 0xbf80_0000; }
                    else { c.op ^= 1; c.w ^= 1 << 16; aim(&mut c, outside(b.next))?; }
                } else if jumps(n) {
                    let to = target(n);
                    aim(&mut c, if to >= t && to < b.next { to + k * l } else { outside(to) })?;
                }
                out.push(c);
            }
        }
        let at = t + UNROLL * l;
        out.push(Inst { f: F::Sopp, op: TRAP, w: 0xbf80_0000 | (TRAP as u32) << 16, x: 0, lit: 0, at, next: at + 1 });
        for n in &v[bi + 1..] {
            let mut n = *n;
            let to = target(&n);
            n.at += delta; n.next += delta;
            if jumps(&n) { aim(&mut n, outside(to))?; }
            out.push(n);
        }
        if out.len() > 30000 { return Err("loops too long to unroll".into()); }
        v = out;
    }
    Ok(v)
}

pub fn translate(program: &Arc<Program>, user: usize) -> R<Shader> { translate_stage(program, None, user, false) }
pub fn translate_stage(program: &Arc<Program>, fetch: Option<&Arc<Program>>, user: usize, vertex: bool) -> R<Shader> {
    if let Ok(loops) = find_loops(&program.insts) {
        if !loops.is_empty() {
            let mut carried = Carried::new();
            for _ in 0..200 {
                let known = carried.len() + carried.values().filter(|c| !**c).count();
                match build(program, fetch, user, vertex, None, &loops, &mut carried) {
                    Ok(s) => return Ok(s),
                    Err(_) if carried.len() + carried.values().filter(|c| !**c).count() > known => {}
                    Err(_) => break,
                }
            }
        }
    }
    build(program, fetch, user, vertex, None, &[], &mut Carried::new())
}
pub fn translate_compute(program: &Arc<Program>, user: usize, ids: [Option<usize>; 3], lost: Option<usize>) -> R<Shader> {
    let loops = find_loops(&program.insts)?;
    let mut carried = Carried::new();
    for _ in 0..200 {
        let known = carried.len() + carried.values().filter(|c| !**c).count();
        match build(program, None, user, true, Some((ids, lost)), &loops, &mut carried) {
            Err(_) if carried.len() + carried.values().filter(|c| !**c).count() > known => {}
            r => return r,
        }
    }
    Err("too many registers differ between turns".into())
}
struct Loop { top: u32, back: u32, end: u32, exits: usize }
type Carried = BTreeMap<(u32, usize), bool>;
fn find_loops(v: &[Inst]) -> R<Vec<Loop>> {
    let jumps = |n: &Inst| n.f == F::Sopp && matches!(n.op, 2 | 4..=9);
    let target = |n: &Inst| (n.next as i64 + (n.w as u16 as i16) as i64) as u32;
    let mut all: Vec<Loop> = vec![];
    for b in v.iter().filter(|n| jumps(n) && n.w & 0x8000 != 0) {
        let (top, end) = (target(b), b.next);
        let inside = |a: u32| a >= top && a < end;
        if top == v[0].at || b.op == 8 || all.iter().any(|l| top < l.end) || !v.iter().any(|n| n.at == top) || !v.iter().any(|n| n.at == end) { return Err("an unusual loop".into()); }
        if v.iter().any(|n| jumps(n) && !inside(n.at) && target(n) > top && target(n) < end) { return Err("a jump into a loop".into()); }
        let out = v.iter().filter(|n| jumps(n) && inside(n.at) && !inside(target(n))).count();
        all.push(Loop { top, back: b.at, end, exits: out + (b.op != 2) as usize });
    }
    Ok(all)
}
const TURNS: u32 = 1024;
fn build(program: &Arc<Program>, fetch: Option<&Arc<Program>>, user: usize, vertex: bool, compute: Option<([Option<usize>; 3], Option<usize>)>, loops: &[Loop], carried: &mut Carried) -> R<Shader> {
    let first = *program.insts.first().ok_or("empty program")?;
    let mut m = Maker { out: String::new(), st: [S::Zero; 130], full: [false; 130], slots: 0, start: vec![], steps: vec![], images: vec![], samplers: vec![], buffers: vec![], attrs: vec![], exports: 0, highest: 0, user, flat: 0, leveled: 0, mips: 0, cur: (first, program.base), vertex, compute: compute.is_some(), vars: 3, stores: vec![] };
    m.st[EXEC] = S::Mask; m.st[EXEC + 1] = S::Lost; m.full[EXEC] = true;
    if let Some((ids, lost)) = compute {
        for (d, r) in ids.iter().enumerate() { if let Some(r) = r { m.st[*r] = S::Var(d as u16); } }
        if let Some(r) = lost { m.st[r] = S::Lost; }
    }
    let jump = |n: &Inst| n.f == F::Sopp && matches!(n.op, 2 | 4..=7) && n.w & 0x8000 == 0;
    let insts = if loops.is_empty() { unroll(&program.insts)? } else { program.insts.clone() };
    let mut starts: BTreeSet<u32> = insts.iter().filter(|n| jump(n)).flat_map(|n| [n.next + (n.w & 0xffff), n.next]).collect();
    starts.extend(loops.iter().flat_map(|l| [l.top, l.end]));
    let mut within: Option<(&Loop, ([S; 130], [bool; 130]), bool, usize)> = None;
    let mut block = first.at;
    type Way = (u32, ([S; 130], [bool; 130]), bool);
    let mut into: BTreeMap<u32, Vec<Way>> = BTreeMap::new();
    let mut skips: BTreeSet<u32> = BTreeSet::new();
    let mut flags: BTreeSet<u32> = BTreeSet::new();
    let (mut alive, mut open, mut whole) = (true, false, true);
    let mut left = false;
    let mut edges = 0u32;
    for (i, n) in insts.iter().enumerate() {
        if i > 0 && starts.contains(&n.at) {
            if alive {
                let _ = writeln!(m.out, "r{} = true;", n.at);
                edges += 1;
                m.steps.push(Step::Fall { edge: edges, to: n.at });
                into.entry(n.at).or_default().push((edges, (m.st, m.full), whole));
            }
            if open { m.out += "}\n"; }
            if within.as_ref().is_some_and(|w| w.0.end == n.at) {
                let (l, _, _, from) = within.take().unwrap();
                if !vertex && ["Sample(", "SampleBias(", "lod("].iter().any(|t| m.out[from..].contains(t)) { return Err("a texture's level depends on neighbouring pixels inside a loop".into()); }
                let reset: String = flags.range(l.top + 1..l.end).map(|f| format!("r{f} = false; ")).collect();
                m.out.insert_str(from, &reset);
                m.out += "}\n}\n";
            }
            block = n.at;
            let Some(ways) = into.remove(&n.at) else { alive = false; open = false; continue };
            m.steps.push(Step::Enter(n.at));
            let mut e = ways[ways.len() - 1].1;
            for w in ways.iter().rev().skip(1) {
                let later = e.0;
                merge(&mut e, &w.1);
                if skips.contains(&w.0) { for r in 0..130 { if e.0[r] == S::Lost && matches!((later[r], w.1 .0[r]), (S::Known(_), S::Known(_))) { e.0[r] = later[r]; } } }
            }
            whole = ways.iter().all(|w| w.2);
            if whole && ways.len() > 1 {
                for r in 0..130 {
                    let all: Vec<S> = ways.iter().map(|w| w.1 .0[r]).collect();
                    if all.iter().all(|s| *s == all[0]) || !all.iter().all(|s| matches!(s, S::Known(_) | S::Zero)) || r == EXEC || r == EXEC + 1 { continue; }
                    let mut from = vec![];
                    for w in &ways {
                        from.push((w.0, match w.1 .0[r] {
                            S::Known(s) => Some(s),
                            _ if r < m.user => { let s = m.slot(); m.start.push((r, s)); Some(s) }
                            _ => None,
                        }));
                    }
                    let slot = m.slot();
                    m.steps.push(Step::Phi { block: n.at, slot, from });
                    e.0[r] = S::Known(slot); e.1[r] = false;
                }
            }
            (m.st, m.full) = e;
            flags.insert(n.at);
            let _ = writeln!(m.out, "if (r{}) {{", n.at);
            if let Some(l) = loops.iter().find(|l| l.top == n.at) {
                for (&(_, r), &counter) in carried.range((l.top, 0)..(l.top, 130)) {
                    if counter {
                        let v = m.u(r as u32, 0)?;
                        let _ = writeln!(m.out, "uint s{r} = {v};");
                        m.st[r] = S::Counter;
                    } else if m.st[r] != S::Mask { m.st[r] = S::Lost; }
                    m.full[r] = false;
                }
                let _ = writeln!(m.out, "[loop] for (uint n{0} = 0; n{0} < {TURNS}; n{0}++) {{", l.top);
                within = Some((l, (m.st, m.full), whole, m.out.len()));
                m.out += "{\n";
            }
            (alive, open) = (true, true);
        }
        if !alive { continue; }
        let leaves = within.as_ref().filter(|w| n.f == F::Sopp && matches!(n.op, 2 | 4..=9) && (n.at == w.0.back || n.w & 0x8000 == 0 && n.next + (n.w & 0xffff) >= w.0.end));
        let mut here = (m.st, m.full);
        if leaves.is_some() { for s in here.0.iter_mut() { if *s == S::Counter { *s = S::Lost; } } }
        let out_whole = leaves.is_some_and(|w| w.0.exits == 1 && w.2);
        let leaves = leaves.map(|w| (w.0.top, w.0.back, w.0.end, w.1));
        if let Some((top, back, end, before)) = leaves.filter(|l| n.at == l.1 || matches!(n.op, 8 | 9)) {
            let to = if n.at == back { end } else { n.next + (n.w & 0xffff) };
            if n.at == back {
                let news: Vec<usize> = (0..130).filter(|&r| before.0[r] != m.st[r] || before.1[r] != m.full[r])
                    .filter(|&r| !(before.0[r] == S::Zero && m.start.iter().any(|&(q, s)| q == r && m.st[r] == S::Known(s)))).collect();
                let mut learnt = false;
                for r in news {
                    let counts = insts.iter().any(|c| c.at >= top && c.at < back && c.f == F::Sop2 && matches!(c.op, 0 | 2) && (c.w >> 16 & 127) as usize == r && (c.w & 255) as usize == r);
                    match carried.get(&(top, r)) {
                        None => { carried.insert((top, r), counts); learnt = true; }
                        Some(true) => { carried.insert((top, r), false); learnt = true; }
                        Some(false) if before.0[r] == S::Mask && m.st[r] != S::Mask => return Err("a mask turns into something else in a loop".into()),
                        Some(false) => {}
                    }
                }
                if learnt { return Err("registers differ between turns".into()); }
            }
            let stay = match n.op {
                2 => None,
                8 => Some(m.mask(EXEC as u32)?),
                9 if n.at == back => Some(m.mask(EXEC as u32)?),
                4 | 5 if m.st[SCC] == S::Mask => Some(if n.op == 5 { "scc".into() } else { "!scc".into() }),
                6 | 7 if m.is_mask(106) => Some(format!("{}{}", if n.op == 6 { "!" } else { "" }, m.mask(106)?)),
                _ => return Err("a loop ends in an unusual way".into()),
            };
            if let Some(c) = stay {
                let _ = writeln!(m.out, "if (!({c})) {{ r{to} = true; break; }}");
                flags.insert(to);
                m.steps.push(Step::Jump { cond: Cond::Pixel, to, next: n.next, e_to: edges + 1, e_next: edges + 2 });
                into.entry(to).or_default().push((edges + 1, here, out_whole));
                edges += 2;
            }
            if n.at == back { alive = false; }
            continue;
        }
        if n.f == F::Sop2 && m.st[(n.w >> 16 & 127) as usize] == S::Counter {
            let r = n.w >> 16 & 127;
            if !matches!(n.op, 0 | 2) || n.w & 255 != r || within.as_ref().map(|w| w.0.top) != Some(block) { return Err("a loop counts in an unusual way".into()); }
            let v = m.u(n.w >> 8 & 255, n.lit)?;
            let _ = writeln!(m.out, "s{r} += {v};");
            m.st[SCC] = S::Lost;
            continue;
        }
        if jump(n) {
            let to = n.next + (n.w & 0xffff);
            let brk = if leaves.is_some() { "break; " } else { "" };
            flags.insert(to);
            let decided: Option<Option<u16>> = match (n.op, if n.op < 6 { m.st[SCC] } else { m.st[106] }) {
                (2, _) => Some(None),
                (_, S::Known(s)) => Some(Some(s)),
                (_, S::Zero) => Some(None),
                _ => None,
            };
            let sure = if leaves.is_some() { out_whole } else { whole && decided.is_some() };
            let (e_to, e_next) = (edges + 1, edges + 2);
            edges += 2;
            if n.op == 6 && m.st[106] == S::Mask { skips.insert(e_to); }
            m.steps.push(Step::Jump { cond: if n.op == 2 { Cond::Always } else { match decided { Some(k) if whole => Cond::Constant(k, n.op & 1 == 1), _ => Cond::Pixel } }, to, next: n.next, e_to, e_next });
            into.entry(to).or_default().push((e_to, here, sure));
            if n.op == 2 {
                let _ = writeln!(m.out, "r{to} = true; {brk}");
            } else {
                into.entry(n.next).or_default().push((e_next, (m.st, m.full), whole && decided.is_some()));
                let c = if n.op < 6 { match m.st[SCC] { S::Mask => "scc".to_string(), S::Known(s) => format!("({} != 0)", Maker::konst(s)), S::Zero => "false".into(), S::Lost | S::Counter | S::Var(_) => return Err(format!("not translated (instruction {:?} {:#x} at word {})", n.f, n.op, n.at)) } } else { m.mask(106)? };
                let _ = writeln!(m.out, "if ({}{c}) r{} = true; else {{ r{to} = true; {brk}}}", if n.op & 1 == 1 { "!" } else { "" }, n.next);
                starts.insert(n.next);
            }
            alive = false;
            continue;
        }
        if n.f == F::Sop1 && n.op == 33 {
            let f = fetch.ok_or("a call to another program")?;
            for (j, g) in f.insts.iter().enumerate() {
                if g.f == F::Sop1 && g.op == 32 { break; }
                if g.f == F::Sopp && matches!(g.op, 2 | 4..=9) { return Err("the fetch program branches".into()); }
                m.cur = (*g, f.base);
                one(&mut m, j, g, &mut left).map_err(|e| format!("{e} (fetch instruction {:?} {:#x} at word {})", g.f, g.op, g.at))?;
            }
            m.cur = (*n, program.base);
            m.step(i, (n.w >> 16 & 127) as usize, 2, false);
            continue;
        }
        m.cur = (*n, program.base);
        one(&mut m, i, n, &mut left).map_err(|e| format!("{e} (instruction {:?} {:#x} at word {})", n.f, n.op, n.at))?;
        if left { alive = false; left = false; }
    }
    if open { m.out += "}\n"; }
    if !into.is_empty() { return Err("a branch leaves the program".into()); }
    let decl: String = flags.iter().map(|f| format!("bool r{f} = false;\n")).collect();
    let vars: String = (3..m.vars).map(|g| format!("uint g{g} = 0;\n")).collect();
    m.out = decl + &vars + &m.out;
    if m.slots > 4000 || m.samplers.len() > 16 || m.images.len() > 64 { return Err("too many resources".into()); }
    Ok(Shader { _program: program.clone(), body: m.out, start: m.start, steps: m.steps, slots: m.slots as usize, images: m.images, samplers: m.samplers, buffers: m.buffers, stores: m.stores, attrs: m.attrs, exports: m.exports, highest: m.highest, flat: m.flat, leveled: m.leveled, mips: m.mips })
}

fn one(m: &mut Maker, i: usize, n: &Inst, left: &mut bool) -> R<()> {
    let w = n.w;
    let no = || Err("not translated".to_string());
    match n.f {
        F::Vop2 => vector(m, 256 + n.op as u32, w >> 17 & 255, 106, [w & 511, 256 + (w >> 9 & 255), 128], 0, 0, 0, false, n.lit, false),
        F::Vop1 => vector(m, 384 + n.op as u32, w >> 17 & 255, 106, [w & 511, 128, 128], 0, 0, 0, false, n.lit, false),
        F::Vopc => vector(m, n.op as u32, 0, 106, [w & 511, 256 + (w >> 9 & 255), 128], 0, 0, 0, false, n.lit, false),
        F::Vop3 => {
            let (op, x) = (n.op as u32, n.x);
            let carry = matches!(op, 293..=298 | 365 | 366);
            let sdst = if op < 256 { w & 255 } else if carry { w >> 8 & 127 } else { 106 };
            let (abs, clamp) = if carry { (0, false) } else { (w >> 8 & 7, w >> 11 & 1 == 1) };
            vector(m, op, w & 255, sdst as usize, [x & 511, x >> 9 & 511, x >> 18 & 511], abs, x >> 29, x >> 27 & 3, clamp, 0, true)
        }
        F::Interp => {
            let (d, attr, chan, src) = (w >> 18 & 255, w >> 10 & 63, w >> 8 & 3, w & 255);
            match n.op {
                0 => Ok(()),
                1 => { let a = index(&mut m.attrs, attr); m.put(d, &format!("asuint(a{a}[{chan}])")); Ok(()) }
                2 if src & 3 == 2 => { let a = index(&mut m.attrs, attr | 256); m.put(d, &format!("asuint(a{a}[{chan}])")); Ok(()) }
                _ => no(),
            }
        }
        F::Sopp => match n.op {
            1 => { m.out += "return;\n"; *left = true; Ok(()) }
            TRAP => { m.steps.push(Step::Trap); m.out += "return;\n"; *left = true; Ok(()) }
            8 if w & 0x8000 == 0 => Ok(()),
            2 | 4..=9 => no(),
            _ => Ok(()),
        },
        F::Sop1 => {
            let (c, d) = (w & 255, (w >> 16 & 127) as usize);
            let wide = matches!(n.op, 4 | 6 | 8 | 10 | 12 | 14 | 16 | 18 | 20 | 22 | 45);
            if n.op == 31 { m.step(i, d, 2, false); return Ok(()); }
            if d != EXEC && !matches!(n.op, 32.. if n.op != 45 && n.op != 52) && m.known(c, wide) && (!matches!(n.op, 5 | 6) || (m.known(253, false) && m.known(d as u32, wide))) {
                m.step(i, d, if matches!(n.op, 4 | 6 | 8 | 10 | 12 | 45) { 2 } else { 1 }, matches!(n.op, 7..=10 | 13..=16 | 45 | 52));
                return Ok(());
            }
            if m.varies(c) {
                let v = m.u(c, n.lit)?;
                return match n.op { 3 => m.set_var(d, &v, false), 7 => m.set_var(d, &format!("~{v}"), true), _ => no() };
            }
            let full = m.is_mask(c) && m.full[c as usize] || c == 193;
            let e = m.mask(c)?;
            match n.op {
                4 => m.set_mask(d, &e, full), 8 => { m.set_mask(d, &format!("!{e}"), false)?; m.set_scc(&format!("b{d}")); Ok(()) }
                10 => { m.set_mask(d, &e, full)?; m.set_scc(&e); Ok(()) }
                36..=43 => {
                    let f = match n.op { 36 => format!("{e} && b126"), 37 => format!("{e} || b126"), 38 => format!("{e} != b126"), 39 => format!("{e} && !b126"), 40 => format!("{e} || !b126"), 41 => format!("!({e} && b126)"), 42 => format!("!({e} || b126)"), _ => format!("{e} == b126") };
                    let _ = writeln!(m.out, "t0 = {f};");
                    let was = m.full[EXEC];
                    m.set_mask(d, "b126", was)?;
                    m.set_mask(EXEC, "t0", false)?;
                    m.set_scc("t0");
                    Ok(())
                }
                _ => no(),
            }
        }
        F::Sop2 => {
            let (a, b, d) = (w & 255, w >> 8 & 255, (w >> 16 & 127) as usize);
            let logic = matches!(n.op, 15 | 17 | 19 | 21 | 23 | 25 | 27 | 29);
            let wide = logic || matches!(n.op, 11 | 31 | 33 | 35 | 37 | 41);
            if d != EXEC && m.known(a, wide) && m.known(b, logic || n.op == 11) && (!matches!(n.op, 4 | 5 | 10 | 11) || m.known(253, false)) {
                m.step(i, d, if wide { 2 } else { 1 }, !matches!(n.op, 10 | 11 | 36..=38));
                return Ok(());
            }
            if m.varies(a) || m.varies(b) {
                let (x, y) = (m.u(a, n.lit)?, m.u(b, n.lit)?);
                let (e, scc) = match n.op {
                    0 | 2 => (format!("{x} + {y}"), false), 1 | 3 => (format!("{x} - {y}"), false),
                    7 => (format!("min({x}, {y})"), false), 9 => (format!("max({x}, {y})"), false),
                    6 => (format!("(uint)min((int){x}, (int){y})"), false), 8 => (format!("(uint)max((int){x}, (int){y})"), false),
                    14 => (format!("{x} & {y}"), true), 16 => (format!("{x} | {y}"), true), 18 => (format!("{x} ^ {y}"), true),
                    30 => (format!("{x} << ({y} & 31)"), true), 32 => (format!("{x} >> ({y} & 31)"), true), 34 => (format!("(uint)((int){x} >> ({y} & 31))"), true),
                    38 => (format!("(uint)((int){x} * (int){y})"), false), 39 => (format!("bfe({x}, {y} & 31, min({y} >> 16 & 127, 32))"), true),
                    _ => return no(),
                };
                m.set_var(d, &e, scc)?;
                if !scc && n.op != 38 { m.st[SCC] = S::Lost; }
                return Ok(());
            }
            if n.op == 15 && d < 126 && (a == 126 || b == 126) {
                let o = if a == 126 { b } else { a };
                if o < 126 && m.known(o, true) {
                    let (lo, hi) = (m.state(o as usize), m.state(o as usize + 1));
                    m.st[d] = lo; m.st[d + 1] = hi; m.full[d] = false; m.st[SCC] = S::Lost;
                    return Ok(());
                }
            }
            if n.op == 11 && d < 126 {
                let c = match m.st[SCC] { S::Mask => "scc".to_string(), S::Known(s) => format!("({} != 0)", Maker::konst(s)), S::Zero => "false".into(), S::Lost | S::Counter | S::Var(_) => return no() };
                let (x, y) = (m.mask(a)?, m.mask(b)?);
                return m.set_mask(d, &format!("({c} ? {x} : {y})"), false);
            }
            if !logic { return no(); }
            let full = n.op == 15 && m.is_mask(a) && m.is_mask(b) && m.full[a as usize] && m.full[b as usize];
            let (a, b) = (m.mask(a)?, m.mask(b)?);
            let f = match n.op { 15 => format!("{a} && {b}"), 17 => format!("{a} || {b}"), 19 => format!("{a} != {b}"), 21 => format!("{a} && !{b}"), 23 => format!("{a} || !{b}"), 25 => format!("!({a} && {b})"), 27 => format!("!({a} || {b})"), _ => format!("{a} == {b}") };
            m.set_mask(d, &f, full)?;
            m.set_scc(&format!("b{d}"));
            Ok(())
        }
        F::Sopk => {
            let d = (w >> 16 & 127) as usize;
            match n.op {
                0 => m.step(i, d, 1, false),
                2 | 15 | 16 if m.known(d as u32, false) && (n.op != 2 || m.known(253, false)) => m.step(i, d, 1, n.op == 15),
                3..=14 if m.known(d as u32, false) => m.step(i, 0, 0, true),
                19 | 21 => {}
                _ => return no(),
            }
            Ok(())
        }
        F::Sopc if n.op < 12 && (m.varies(w & 255) || m.varies(w >> 8 & 255)) => {
            let (x, y) = (m.u(w & 255, n.lit)?, m.u(w >> 8 & 255, n.lit)?);
            let c = ["==", "!=", ">", ">=", "<", "<="][n.op as usize % 6];
            m.set_scc(&if n.op < 6 { format!("(int){x} {c} (int){y}") } else { format!("{x} {c} {y}") });
            Ok(())
        }
        F::Sopc => { if m.known(w & 255, matches!(n.op, 14 | 15)) && m.known(w >> 8 & 255, false) { m.step(i, 0, 0, true); Ok(()) } else { no() } }
        F::Smrd => {
            let base = (w >> 9 & 63) * 2;
            let off = w >> 8 & 1 == 1 || w & 255 == 255 || m.known(w & 255, false);
            if n.op > 12 || n.op & 7 > 4 || !off || !m.known(base, true) || (n.op >= 8 && !m.known(base + 2, true)) { return no(); }
            m.step(i, (w >> 15 & 127) as usize, 1 << (n.op & 7), false);
            Ok(())
        }
        F::Exp => {
            let (x, t) = (n.x, w >> 4 & 63);
            if w & 15 == 0 { return Ok(()); }
            if !matches!(t, 0..=7 | 12..=15 | 32..=63) { return no(); }
            let r = [x & 255, x >> 8 & 255, x >> 16 & 255, x >> 24];
            let half = w >> 10 & 1 == 1;
            let c: Vec<String> = (0..4).map(|k| if w >> k & 1 == 0 { Ok("0u".into()) } else if half { m.u(256 + r[k / 2], 0).map(|v| if k % 2 == 0 { format!("({v} & 0xffffu)") } else { format!("({v} >> 16)") }) } else { m.u(256 + r[k], 0) }).collect::<R<_>>()?;
            let _ = writeln!(m.out, "x{t} = uint4({}); w{t} = b126;", c.join(", "));
            m.exports |= 1 << t;
            Ok(())
        }
        F::Mtbuf | F::Mubuf => buffer(m, n),
        F::Mimg => image(m, n),
        F::Other => no(),
    }
}

#[allow(clippy::too_many_arguments)]
fn vector(m: &mut Maker, op: u32, d: u32, sdst: usize, c: [u32; 3], abs: u32, neg: u32, omod: u32, clamp: bool, lit: u32, e64: bool) -> R<()> {
    if op == 384 || op == 449 { return Ok(()); }
    let three = (320..384).contains(&op);
    let mut u = [String::new(), String::new(), String::new()];
    let mut f = [String::new(), String::new(), String::new()];
    for k in 0..3 {
        if k == 2 && !three || k == 1 && op >= 384 { break; }
        let mut s = m.u(c[k], lit)?;
        if abs >> k & 1 == 1 { s = format!("({s} & 0x7fffffffu)"); }
        if neg >> k & 1 == 1 { s = format!("({s} ^ 0x80000000u)"); }
        f[k] = format!("asfloat({s})");
        u[k] = s;
    }
    let ([a, b, z], [fa, fb, fz]) = (&u, &f);
    let (ia, ib, iz) = (format!("(int){a}"), format!("(int){b}"), format!("(int){z}"));
    if op < 256 && op & 16 == 0 && m.full[EXEC] && sdst < 126 && (0..2).all(|k| c[k] < 256 && c[k] != 254 && m.known(c[k], false)) {
        let (lo, hi) = (m.slot(), m.slot());
        m.steps.push(Step::Compare(m.cur.0, lo, hi));
        m.st[sdst] = S::Known(lo); m.st[sdst + 1] = S::Known(hi); m.full[sdst] = false;
        return Ok(());
    }
    if op < 256 {
        let x = op & 15;
        let e = match (op >> 4, x) {
            (0 | 1 | 4 | 5, 0) | (8 | 9 | 12 | 13, 0) => "false".to_string(),
            (0 | 1 | 4 | 5, 15) | (8 | 9 | 12 | 13, 7) => "true".into(),
            (0 | 1 | 4 | 5, 1..=4 | 6) => format!("{fa} {} {fb}", ["<", "==", "<=", ">", "", ">="][x as usize - 1]),
            (0 | 1 | 4 | 5, 5) => format!("({fa} < {fb} || {fa} > {fb})"),
            (0 | 1 | 4 | 5, 7) => format!("!(isnan({fa}) || isnan({fb}))"), (0 | 1 | 4 | 5, 8) => format!("(isnan({fa}) || isnan({fb}))"),
            (0 | 1 | 4 | 5, 10) => format!("!({fa} < {fb} || {fa} > {fb})"),
            (0 | 1 | 4 | 5, 13) => format!("!({fa} == {fb})"),
            (0 | 1 | 4 | 5, _) => format!("!({fa} {} {fb})", match x { 9 => ">=", 11 => ">", 12 => "<=", _ => "<" }),
            (8 | 9, 1..=6) => format!("{ia} {} {ib}", ["<", "==", "<=", ">", "!=", ">="][x as usize - 1]),
            (12 | 13, 1..=6) => format!("{a} {} {b}", ["<", "==", "<=", ">", "!=", ">="][x as usize - 1]),
            _ => return Err("comparison not translated".into()),
        };
        let e = if m.full[EXEC] { e } else { format!("b126 && ({e})") };
        m.set_mask(sdst.min(126), &e, false)?;
        if op & 16 != 0 && sdst != EXEC { m.set_mask(EXEC, &format!("b{}", sdst.min(126)), false)?; }
        return Ok(());
    }
    let mut float = true;
    let s24 = |v: &str| format!("((int)({v} << 8) >> 8)");
    let fr = |e: String| format!("asuint({e})");
    let r = match op {
        256 => { float = false; let k = if e64 { c[2] } else { 106 }; let k = m.mask(k)?; format!("({k} ? {b} : {a})") }
        259 => fr(format!("{fa} + {fb}")), 260 => fr(format!("{fa} - {fb}")), 261 => fr(format!("{fb} - {fa}")),
        262 => fr(format!("mul0({fa}, {fb}) + asfloat(v{d})")), 263 => fr(format!("mul0({fa}, {fb})")), 264 => fr(format!("{fa} * {fb}")),
        265 => { float = false; format!("(uint)({} * {})", s24(a), s24(b)) } 267 => { float = false; format!("(({a} & 0xffffffu) * ({b} & 0xffffffu))") }
        269 | 271 => fr(format!("min({fa}, {fb})")), 270 | 272 => fr(format!("max({fa}, {fb})")),
        273 => { float = false; format!("(uint)min({ia}, {ib})") } 274 => { float = false; format!("(uint)max({ia}, {ib})") }
        275 => { float = false; format!("min({a}, {b})") } 276 => { float = false; format!("max({a}, {b})") }
        277 => { float = false; format!("({a} >> ({b} & 31))") } 278 => { float = false; format!("({b} >> ({a} & 31))") }
        279 => { float = false; format!("(uint)({ia} >> ({b} & 31))") } 280 => { float = false; format!("(uint)({ib} >> ({a} & 31))") }
        281 => { float = false; format!("({a} << ({b} & 31))") } 282 => { float = false; format!("({b} << ({a} & 31))") }
        283 => { float = false; format!("({a} & {b})") } 284 => { float = false; format!("({a} | {b})") } 285 => { float = false; format!("({a} ^ {b})") }
        286 => { float = false; format!("(((1u << ({a} & 31)) - 1) << ({b} & 31))") }
        287 => fr(format!("{fa} * {fb} + asfloat(v{d})")), 288 => fr(format!("{fa} * asfloat({lit:#x}u) + {fb}")), 289 => fr(format!("{fa} * {fb} + asfloat({lit:#x}u)")),
        290 => { float = false; format!("(countbits({a}) + {b})") }
        293 | 294 | 295 => {
            let (e, k) = match op { 293 => (format!("{a} + {b}"), format!("t1 < {a}")), 294 => (format!("{a} - {b}"), format!("{b} > {a}")), _ => (format!("{b} - {a}"), format!("{a} > {b}")) };
            let _ = writeln!(m.out, "t1 = {e}; t0 = {k};");
            let k = if m.full[EXEC] { "t0" } else { "b126 && t0" };
            m.put(d, "t1");
            return m.set_mask(sdst.min(126), k, false);
        }
        299 => fr(format!("{fa} * exp2((float)clamp({ib}, -280, 280))")),
        303 => { float = false; format!("(tohalf({fa}) | tohalf({fb}) << 16)") }
        302 => { float = false; format!("((uint)(saturate({fa}) * 65535.0 + 0.5) | (uint)(saturate({fb}) * 65535.0 + 0.5) << 16)") }
        320 => fr(format!("mul0({fa}, {fb}) + {fz}")), 321 | 331 => fr(format!("{fa} * {fb} + {fz}")),
        322 => { float = false; format!("((uint)({} * {}) + {z})", s24(a), s24(b)) } 323 => { float = false; format!("(({a} & 0xffffffu) * ({b} & 0xffffffu) + {z})") }
        324..=327 => fr(format!("cube({}u, {fa}, {fb}, {fz})", op - 324)),
        328 => { float = false; format!("({a} >> ({b} & 31) & ((1u << ({z} & 31)) - 1))") } 329 => { float = false; format!("bfe({a}, {b} & 31, {z} & 31)") }
        330 => { float = false; format!("({a} & {b} | ~{a} & {z})") }
        337 => fr(format!("min(min({fa}, {fb}), {fz})")), 340 => fr(format!("max(max({fa}, {fb}), {fz})")), 343 => fr(format!("min(max({fa}, {fb}), max(min({fa}, {fb}), {fz}))")),
        338 => { float = false; format!("(uint)min(min({ia}, {ib}), {iz})") } 341 => { float = false; format!("(uint)max(max({ia}, {ib}), {iz})") }
        339 => { float = false; format!("min(min({a}, {b}), {z})") } 342 => { float = false; format!("max(max({a}, {b}), {z})") }
        344 => { float = false; format!("(uint)min(max({ia}, {ib}), max(min({ia}, {ib}), {iz}))") } 345 => { float = false; format!("min(max({a}, {b}), max(min({a}, {b}), {z}))") }
        349 => { float = false; format!("(max({a}, {b}) - min({a}, {b}) + {z})") }
        361 | 363 => { float = false; format!("({a} * {b})") }
        385 | 393 => { float = e64; a.clone() }
        389 => fr(format!("(float){ia}")), 390 => fr(format!("(float){a}")), 391 => { float = false; format!("(uint){fa}") } 392 => { float = false; format!("(uint)(int){fa}") }
        394 => { float = false; format!("tohalf({fa})") } 395 => fr(format!("f16tof32({a})")),
        396 => { float = false; format!("(uint)(int)floor({fa} + 0.5)") } 397 => { float = false; format!("(uint)(int)floor({fa})") }
        398 => fr(format!("(float)((int)({a} << 28) >> 28) / 16.0")), 401..=404 => fr(format!("(float)({a} >> {} & 255)", (op - 401) * 8)),
        416 => fr(format!("frac({fa})")), 417 => fr(format!("trunc({fa})")), 418 => fr(format!("ceil({fa})")), 419 => fr(format!("round({fa})")), 420 => fr(format!("floor({fa})")),
        421 => fr(format!("exp2({fa})")), 422 => fr(format!("max(log2({fa}), -3.402823466e38)")), 423 => fr(format!("log2({fa})")),
        424 => fr(format!("clamp(1.0 / {fa}, -3.402823466e38, 3.402823466e38)")), 425 => fr(format!("({fa} == 0 ? 0.0 : 1.0 / {fa})")), 426 | 427 => fr(format!("1.0 / {fa}")),
        428 => fr(format!("min(rsqrt({fa}), 3.402823466e38)")), 430 => fr(format!("rsqrt({fa})")), 435 => fr(format!("sqrt({fa})")),
        437 => fr(format!("sin({fa} * 6.283185307)")), 438 => fr(format!("cos({fa} * 6.283185307)")),
        439 => { float = false; format!("(~{a})") } 440 => { float = false; format!("reversebits({a})") }
        _ => return Err("not translated".into()),
    };
    let mut r = r;
    if float && (omod != 0 || clamp) {
        r = format!("asfloat({r}) * {}", ["1.0", "2.0", "4.0", "0.5"][omod as usize]);
        r = format!("asuint({})", if clamp { format!("saturate({r})") } else { r });
    }
    if matches!(op, 262 | 287) { m.highest = m.highest.max(d as usize); }
    m.put(d, &r);
    Ok(())
}

fn buffer(m: &mut Maker, n: &Inst) -> R<()> {
    let (w, x, op) = (n.w, n.x, n.op as u32);
    let typed = n.f == F::Mtbuf;
    if op <= 3 && !(typed && matches!((w >> 19 & 15, w >> 23 & 7), (4 | 11 | 13 | 14, 4 | 5 | 7))) { return formatted(m, n); }
    let count = match (typed, op) {
        (true, 0..=3) => op + 1,
        (false, 12) => 1, (false, 13) => 2, (false, 14) => 4, (false, 15) => 3,
        _ => return Err("buffer access not translated".into()),
    };
    let have = if typed { match w >> 19 & 15 { 4 => 1, 11 => 2, 13 => 3, _ => 4 } } else { count };
    let g = m.group::<4>((x >> 16 & 31) as usize * 4)?;
    let q = index(&mut m.buffers, g);
    let (offen, idxen) = (w >> 12 & 1 == 1, w >> 13 & 1 == 1);
    let (addr, data) = (x & 255, x >> 8 & 255);
    let idx = if idxen { m.u(256 + addr, 0)? } else { "0u".into() };
    let off = if offen { m.u(256 + addr + idxen as u32, 0)? } else { "0u".into() };
    let base = m.u(x >> 24, 0)?;
    let _ = writeln!(m.out, "t2 = {idx}; t1 = {}u + {base} + {off} + t2 * bi[{q}].x; t0 = (bi[{q}].x == 0 || t2 < bi[{q}].y) && t1 + {} <= max(bi[{q}].z, {});", w & 0xfff, have * 4, have * 4);
    for k in 0..count {
        let e = if k < have { format!("(t0 ? q{q}[(t1 + bo[{q}].x) / 4 + {k}] : 0u)") } else if k == 3 { if w >> 23 & 7 == 7 { "0x3f800000u".into() } else { "1u".into() } } else { "0u".into() };
        let _ = writeln!(m.out, "l[{k}] = {e};");
    }
    for k in 0..count { m.put(data + k & 255, &format!("l[{k}]")); }
    Ok(())
}
fn formatted(m: &mut Maker, n: &Inst) -> R<()> {
    let (w, x, op) = (n.w, n.x, n.op as u32);
    let typed = n.f == F::Mtbuf;
    let g = m.group::<4>((x >> 16 & 31) as usize * 4)?;
    let q = index(&mut m.buffers, g);
    let (offen, idxen) = (w >> 12 & 1 == 1, w >> 13 & 1 == 1);
    let (addr, data) = (x & 255, x >> 8 & 255);
    let idx = if idxen { m.u(256 + addr, 0)? } else { "0u".into() };
    let off = if offen { m.u(256 + addr + idxen as u32, 0)? } else { "0u".into() };
    let base = m.u(x >> 24, 0)?;
    let (f, n_) = if typed { (format!("{}u", w >> 19 & 15), format!("{}u", w >> 23 & 7)) } else { (format!("(bi[{q}].w >> 15 & 15)"), format!("(bi[{q}].w >> 12 & 7)")) };
    let _ = writeln!(m.out, "t2 = {idx}; t1 = {}u + {base} + {off} + t2 * bi[{q}].x; l = fetchf(q{q}, t1, bo[{q}].x, {f}, {n_}, (bi[{q}].x == 0 || t2 < bi[{q}].y), bi[{q}].z);", w & 0xfff);
    if !typed { let _ = writeln!(m.out, "l = pick(l, bi[{q}].w, {n_});"); }
    for k in 0..op + 1 { m.put(data + k & 255, &format!("l[{k}]")); }
    Ok(())
}
fn image(m: &mut Maker, n: &Inst) -> R<()> {
    let (w, x, op) = (n.w, n.x, n.op as u32);
    let (r, q) = ((x >> 16 & 31) as usize * 4, (x >> 21 & 31) as usize * 4);
    if w >> 15 & 1 == 1 { return Err("short image descriptor".into()); }
    let g = m.group::<8>(r)?;
    let (dmask, data) = (w >> 8 & 15, x >> 8 & 255);
    let a = x & 255;
    if op == 8 && m.compute {
        let t = index(&mut m.stores, g);
        let (u, v) = (m.u(256 + a, 0)?, m.u(256 + (a + 1 & 255), 0)?);
        let (mut c, mut k) = (vec![], 0);
        for i in 0..4 { c.push(if dmask >> i & 1 == 1 { k += 1; m.u(256 + (data + k - 1 & 255), 0)? } else { "0u".into() }); }
        let _ = writeln!(m.out, "l = uint4({}); if (b126 && {u} < ud[{t}].x && {v} < ud[{t}].y) U{t}[uint2({u}, {v})] = P{t}(l);", c.join(", "));
        return Ok(());
    }
    let t = index(&mut m.images, g);
    let f = |m: &mut Maker, k: u32| m.u(256 + (a + k & 255), 0).map(|v| format!("asfloat({v})"));
    if op == 1 && t >= 64 { return Err("too many pictures".into()); }
    if matches!(op, 0 | 1 | 0x60) && t < 64 { m.flat |= 1 << t; }
    if op == 1 { m.mips |= 1 << t; }
    if matches!(op, 36 | 52) && t < 64 { m.leveled |= 1 << t; }
    let e = match op {
        0 => { let (u, v) = (m.u(256 + a, 0)?, m.u(256 + (a + 1 & 255), 0)?); format!("T{t}.Load(int3({u}, {v}, 0))") }
        1 => { let (u, v, l) = (m.u(256 + a, 0)?, m.u(256 + (a + 1 & 255), 0)?, m.u(256 + (a + 2 & 255), 0)?); format!("T{t}.Load(int3({u}, {v}, {l}))") }
        32 | 36 | 37 | 39 | 48 | 52 | 55 => {
            let g = m.group::<4>(q)?;
            let s = index(&mut m.samplers, g);
            let (off, kind) = (op >> 4 & 1 == 1, op & 7);
            let mut at = 0;
            let o = if off { at += 1; Some(m.u(256 + a, 0)?) } else { None };
            let bias = if kind == 5 { at += 1; Some(f(m, at - 1)?) } else { None };
            let (u, v, z) = (f(m, at)?, f(m, at + 1)?, f(m, at + 2)?);
            let mut uv = format!("N{s}(float2({u}, {v}), ti[{t}].xy)");
            if let Some(o) = o { uv = format!("({uv} + float2((int)({o} << 26) >> 26, (int)({o} << 18) >> 26) / ti[{t}].xy)"); }
            let uv = format!("D{t}({uv}, {z})");
            match kind {
                0 | 5 if m.vertex => format!("T{t}.SampleLevel(S{s}, {uv}, 0)"),
                0 => format!("T{t}.Sample(S{s}, {uv})"), 5 => format!("T{t}.SampleBias(S{s}, {uv}, {})", bias.unwrap()),
                4 => { let l = f(m, at + 3)?; format!("T{t}.SampleLevel(S{s}, {uv}, L{t}({z}, {l}))") } _ => format!("T{t}.SampleLevel(S{s}, {uv}, 0)"),
            }
        }
        0x60 if m.vertex => return Err("level of detail in a vertex program".into()),
        0x60 => {
            let g = m.group::<4>(q)?;
            let s = index(&mut m.samplers, g);
            let (u, v) = (f(m, 0)?, f(m, 1)?);
            format!("lod(float2({u}, {v}), ti[{t}].xy, ti[{t}].z, si[{s}].xyz)")
        }
        _ => return Err("image access not translated".into()),
    };
    let _ = writeln!(m.out, "l = asuint({e});");
    if op != 0x60 { let _ = writeln!(m.out, "l = W{t}(l);"); }
    let mut k = 0;
    for i in 0..4 { if dmask >> i & 1 == 1 { m.put(data + k & 255, &format!("l[{i}]")); k += 1; } }
    Ok(())
}

impl Shader {
    pub unsafe fn constants(&self, w: &mut Wave, user: &[u32]) -> R<Vec<u32>> {
        w.guest.reset();
        w.s = [0; 130];
        w.s[..user.len()].copy_from_slice(user);
        w.scc = false;
        let mut k = vec![0u32; self.slots];
        for &(r, s) in &self.start { k[s as usize] = w.s[r]; }
        let (mut live, mut came) = (true, std::collections::HashMap::<u32, u32>::new());
        let mut regs = std::collections::HashMap::<u32, ([u32; 130], bool)>::new();
        let read = |k: &[u32], c: &Option<u16>| c.map_or(0, |s| k[s as usize]);
        for step in &self.steps {
            let (n, base, save) = match step {
                Step::Run(n, base, save) => (*n, *base, save),
                Step::Enter(b) => { live = came.contains_key(b); if let Some(r) = regs.get(b) { (w.s, w.scc) = *r; } continue }
                _ if !live => continue,
                Step::Compare(n, lo, hi) => { let t = if w.compare(*n) { !0 } else { 0 }; (k[*lo as usize], k[*hi as usize]) = (t, t); continue }
                Step::Fall { edge, to } => { came.insert(*to, *edge); regs.insert(*to, (w.s, w.scc)); continue }
                Step::Jump { cond, to, next, e_to, e_next } => {
                    match cond {
                        Cond::Always => { came.insert(*to, *e_to); regs.insert(*to, (w.s, w.scc)); }
                        Cond::Constant(c, nonzero) => {
                            let b = if (read(&k, c) != 0) == *nonzero { came.insert(*to, *e_to); *to } else { came.insert(*next, *e_next); *next };
                            regs.insert(b, (w.s, w.scc));
                        }
                        Cond::Pixel => { came.insert(*to, *e_to); came.insert(*next, *e_next); regs.insert(*to, (w.s, w.scc)); regs.insert(*next, (w.s, w.scc)); }
                    }
                    continue;
                }
                Step::Trap => return Err("a loop runs more often than it was unrolled".into()),
                Step::Phi { block, slot, from } => {
                    let e = came.get(block).copied().unwrap_or(0);
                    k[*slot as usize] = from.iter().find(|f| f.0 == e).map_or(0, |f| read(&k, &f.1));
                    continue;
                }
            };
            if !live { continue; }
            let (c, d) = (n.w, (n.w >> 16 & 127) as usize);
            match n.f {
                F::Sop1 if n.op == 31 || n.op == 33 => w.set64(d, base + n.next as u64 * 4),
                F::Sop1 => w.sop1(n.op, d, c & 255, n.lit),
                F::Sop2 => w.sop2(n.op, d, c & 255, c >> 8 & 255, n.lit),
                F::Sopk => w.sopk(n.op, d, c as i16 as i32),
                F::Sopc => w.sopc(&n),
                F::Smrd => w.smrd(n.op, c, n.lit),
                _ => {}
            }
            for &(r, s) in save { k[s as usize] = if r == SCC { w.scc as u32 } else { w.s[r] }; }
        }
        Ok(k)
    }
}
pub fn source(s: &Shader, head: &str, init: &str, tail: &str) -> String {
    let mut t = String::from(head);
    let _ = writeln!(t, "cbuffer C : register(b0) {{ uint4 k[{}]; uint4 bi[{}]; float4 si[{}]; float4 ti[{}]; uint4 bo[{}]; }};", s.slots.div_ceil(4).max(1), s.buffers.len().max(1), s.samplers.len().max(1), s.images.len().max(1), s.buffers.len().max(1));
    if !s.stores.is_empty() { let n = t.rfind(" };").unwrap(); t.insert_str(n, &format!(" uint4 ud[{}];", s.stores.len())); }
    for i in 0..s.buffers.len() { let _ = writeln!(t, "Buffer<uint> q{i} : register(t{});", s.images.len() + i); }
    let mut bools: Vec<&str> = s.body.split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 1 && w.starts_with('b') && w[1..].bytes().all(|b| b.is_ascii_digit())).collect();
    bools.push("b126");
    bools.sort(); bools.dedup();
    for b in bools { let _ = writeln!(t, "static bool {b} = {};", b == "b126"); }
    for r in 0..=s.highest { let _ = writeln!(t, "static uint v{r} = 0;"); }
    for e in 0..64 { if s.exports >> e & 1 == 1 { let _ = writeln!(t, "static uint4 x{e} = 0; static bool w{e} = false;"); } }
    for a in 0..s.attrs.len() { let _ = writeln!(t, "static float4 a{a};"); }
    t += "static bool scc = false, t0; static uint t1, t2; static uint4 l;
float mul0(float a, float b) { return a == 0 || b == 0 ? 0.0 : a * b; }
uint tohalf(float f) { uint h = f32tof16(f); return h; }
uint bfe(uint a, uint o, uint n) { return n == 0 ? 0u : o + n >= 32 ? (uint)((int)a >> o) : (uint)((int)(a << (32 - o - n)) >> (32 - n)); }
uint rdw(Buffer<uint> q, uint a) { uint s = (a & 3) * 8, lo = q[a >> 2]; return s == 0 ? lo : lo >> s | q[(a >> 2) + 1] << (32 - s); }
uint4 fetchf(Buffer<uint> q, uint a, uint base, uint f, uint n, bool inside, uint total) {
    uint4 b = 0; uint c = 0;
    switch (f) {
    case 1: b = uint4(8, 0, 0, 0); c = 1; break; case 2: b = uint4(16, 0, 0, 0); c = 1; break; case 3: b = uint4(8, 8, 0, 0); c = 2; break;
    case 4: b = uint4(32, 0, 0, 0); c = 1; break; case 5: b = uint4(16, 16, 0, 0); c = 2; break; case 6: b = uint4(11, 11, 10, 0); c = 3; break;
    case 7: b = uint4(10, 11, 11, 0); c = 3; break; case 8: b = uint4(2, 10, 10, 10); c = 4; break; case 9: b = uint4(10, 10, 10, 2); c = 4; break;
    case 10: b = uint4(8, 8, 8, 8); c = 4; break; case 11: b = uint4(32, 32, 0, 0); c = 2; break; case 12: b = uint4(16, 16, 16, 16); c = 4; break;
    case 13: b = uint4(32, 32, 32, 0); c = 3; break; case 14: b = uint4(32, 32, 32, 32); c = 4; break;
    case 16: b = uint4(5, 6, 5, 0); c = 3; break; case 17: b = uint4(5, 5, 5, 1); c = 4; break; case 18: b = uint4(1, 5, 5, 5); c = 4; break;
    case 19: b = uint4(4, 4, 4, 4); c = 4; break;
    }
    bool integer = n == 4 || n == 5;
    uint4 o = uint4(0, 0, 0, integer ? 1u : 0x3f800000u);
    uint size = (b.x + b.y + b.z + b.w) / 8;
    if (c == 0 || !inside || a + size > max(total, size)) return c == 0 ? uint4(0, 0, 0, 0) : o;
    uint w0 = rdw(q, base + a), w1 = size > 4 ? rdw(q, base + a + 4) : 0;
    uint at = 0;
    [unroll] for (uint i = 0; i < 4; i++) {
        if (i >= c) break;
        uint m = b[i], raw;
        if (m == 32) raw = rdw(q, base + a + at / 8);
        else { raw = at >= 32 ? w1 >> (at - 32) : (at + m > 32 ? (w0 >> at | w1 << (32 - at)) : w0 >> at); raw &= (1u << m) - 1; }
        at += m;
        int sg = m == 32 ? (int)raw : (int)(raw << (32 - m)) >> (32 - m);
        float mx = m == 32 ? 4294967295.0 : (float)((1u << m) - 1);
        float v = 0;
        switch (n) {
        case 0: o[i] = asuint(raw / mx); break;
        case 1: o[i] = asuint(max(sg / (float)((1u << (m - 1)) - 1), -1.0)); break;
        case 2: o[i] = asuint((float)raw); break;
        case 3: o[i] = asuint((float)sg); break;
        case 4: o[i] = raw; break;
        case 5: o[i] = (uint)sg; break;
        case 9: v = raw / mx; o[i] = asuint(i < 3 ? (v <= 0.04045 ? v / 12.92 : pow((v + 0.055) / 1.055, 2.4)) : v); break;
        default: o[i] = m == 32 ? raw : m == 16 ? asuint(f16tof32(raw)) : asuint(f16tof32(raw << (15 - m))); break;
        }
    }
    return o;
}
uint4 pick(uint4 t, uint d, uint n) {
    uint one = n == 4 || n == 5 ? 1u : 0x3f800000u; uint4 o;
    [unroll] for (uint k = 0; k < 4; k++) { uint s = d >> (k * 3) & 7; o[k] = s == 1 ? one : s >= 4 ? t[s - 4] : 0u; }
    return o;
}
float cube(uint what, float x, float y, float z) {
    float ax = abs(x), ay = abs(y), az = abs(z); float4 r;
    if (az >= ax && az >= ay) r = z < 0 ? float4(5, -x, -y, z) : float4(4, x, -y, z);
    else if (ay >= ax) r = y < 0 ? float4(3, x, -z, y) : float4(2, x, z, y);
    else r = x < 0 ? float4(1, z, -y, x) : float4(0, -z, -y, x);
    return what == 3 ? r.w * 2 : r[what];
}
float4 lod(float2 c, float2 size, float levels, float3 s) {
    float2 a = ddx_coarse(c) * size, b = ddy_coarse(c) * size;
    float l = 0.5 * log2(max(dot(a, a), dot(b, b))) + s.z;
    return float4(min(min(max(l, s.x), max(s.x, s.y)), levels - 1), l, 0, 0);
}
void body() {\n";
    t += &s.body;
    t += "}\n";
    t += init;
    t += tail;
    t
}

#[cfg(test)]
mod tests {
    use super::*;
    fn program(words: &[u32]) -> Arc<Program> {
        static ARENA: std::sync::Once = std::sync::Once::new();
        ARENA.call_once(|| crate::mem::init().unwrap());
        let len = crate::mem::up(words.len() as u64 * 4 + 64, 0x4000);
        let at = crate::mem::map(0, len, 3, 0x4000, false, "test").unwrap();
        unsafe {
            std::ptr::copy_nonoverlapping(words.as_ptr(), at as *mut u32, words.len());
            Arc::new(Program::load(at).expect("a program"))
        }
    }
    #[test]
    fn a_loop_per_pixel() {
        let p = program(&[
            0xbe800380,
            0xbe82047e,
            0x7e000280,
            0x7da20200,
            0xbf880003,
            0x81008100,
            0x7e000200,
            0xbf82fffb,
            0xbefe0402,
            0xf800180f, 0x00000000,
            0xbf810000,
        ]);
        let s = translate(&p, 0).unwrap();
        assert!(s.body.contains("[loop]") && s.body.contains("s0 += 0x1u") && s.body.contains("break;"), "{}", s.body);
    }
    #[test]
    fn a_compute_fill() {
        let p = program(&[
            0x8f6a830c,
            0x4a00006a,
            0x8f6a830d,
            0x4a02026a,
            0x7e040280,
            0xf0200100, 0x00000200,
            0xbf810000,
        ]);
        let s = translate_compute(&p, 12, [Some(12), Some(13), None], None).unwrap();
        assert!(s.stores.len() == 1 && s.images.is_empty(), "{}", s.body);
        assert!(s.body.contains("g3 = g0 << (0x3u & 31);") && s.body.contains("g4 = g1 <<") && s.body.contains("U0[uint2(v0, v1)]"), "{}", s.body);
        assert!(translate_compute(&p, 12, [None, None, None], Some(12)).is_err());
    }
    #[test]
    fn a_compute_copy() {
        let p = program(&[
            0x7e040280,
            0xf0040f00, 0x00000300,
            0xf0200f00, 0x00020300,
            0xbf810000,
        ]);
        let s = translate_compute(&p, 16, [Some(16), Some(17), None], None).unwrap();
        assert!(s.stores.len() == 1 && s.images.len() == 1 && s.mips == 1 && s.flat == 1, "{}", s.body);
        assert!(s.body.contains("T0.Load(int3(v0, v1, v2))") && s.body.contains("U0[uint2(v0, v1)]"), "{}", s.body);
    }
    #[test]
    fn a_saved_program() {
        let Ok(f) = std::env::var("ORBIT4_SHADER") else { return };
        let b = std::fs::read(f).unwrap();
        let p = program(&b.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect::<Vec<_>>());
        let loops = find_loops(&p.insts).unwrap();
        println!("{} loops", loops.len());
        let mut c = Carried::new();
        for _ in 0..200 {
            let before = c.clone();
            match build(&p, None, 16, false, None, &loops, &mut c) {
                Ok(s) => { println!("{}", s.body); return; }
                Err(e) => { println!("{e}: {:?}", c.iter().filter(|(k, v)| before.get(k) != Some(v)).collect::<Vec<_>>()); if before == c { return; } }
            }
        }
    }
}
