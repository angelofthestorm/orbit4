use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

const KINDS: usize = 64;
const KEPT: usize = 64;
struct Kept { n: [u8; KINDS], at: [[*mut u8; KEPT]; KINDS] }
thread_local!(static LISTS: Cell<*mut Kept> = const { Cell::new(std::ptr::null_mut()) });
fn lists<'a>() -> Option<&'a mut Kept> { unsafe { LISTS.try_with(|l| l.get()).unwrap_or(std::ptr::null_mut()).as_mut() } }
pub fn keep() { if lists().is_none() { LISTS.with(|l| l.set(unsafe { System.alloc_zeroed(Layout::new::<Kept>()) as *mut Kept })); } }
pub struct Heap;
fn kind(l: &Layout) -> Option<usize> { (l.size() != 0 && l.size() <= KINDS * 16 && l.align() <= 16).then(|| (l.size() - 1) / 16) }
fn whole(k: usize) -> Layout { unsafe { Layout::from_size_align_unchecked((k + 1) * 16, 16) } }
unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let Some(k) = kind(&l) else { return System.alloc(l) };
        if let Some(s) = lists().filter(|s| s.n[k] > 0) { s.n[k] -= 1; return s.at[k][s.n[k] as usize]; }
        System.alloc(whole(k))
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        let Some(k) = kind(&l) else { return System.dealloc(p, l) };
        if let Some(s) = lists().filter(|s| (s.n[k] as usize) < KEPT) { s.at[k][s.n[k] as usize] = p; s.n[k] += 1; return; }
        System.dealloc(p, whole(k))
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        if kind(&l).is_none() { return System.alloc_zeroed(l); }
        let p = self.alloc(l);
        if !p.is_null() { p.write_bytes(0, l.size()); }
        p
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 {
        let new = Layout::from_size_align_unchecked(size, l.align());
        match (kind(&l), kind(&new)) {
            (None, None) => System.realloc(p, l, size),
            (a, b) if a == b => p,
            _ => {
                let q = self.alloc(new);
                if !q.is_null() { std::ptr::copy_nonoverlapping(p, q, l.size().min(size)); self.dealloc(p, l); }
                q
            }
        }
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn objects_keep_their_contents() {
        super::keep();
        let mut all: Vec<Vec<u8>> = vec![];
        for i in 0..20000usize {
            let n = i * 7 % 1300;
            let mut v = vec![0u8; n];
            assert!(v.iter().all(|b| *b == 0));
            v.fill(i as u8);
            v.extend([i as u8; 9]);
            all.push(v);
            if i % 3 == 0 { let k = i * 31 % all.len(); let v = all.swap_remove(k); assert!(v.iter().all(|b| *b == v[0])); }
        }
        let rest = std::thread::spawn(move || { for v in &all { assert!(v.iter().all(|b| *b == v[0])); } all.len() }).join().unwrap();
        assert!(rest > 0);
    }
}
