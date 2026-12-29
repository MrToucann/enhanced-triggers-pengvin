//! Hooks and patches in the running title. Code is changed through the host
//! (`host.raw().code`); without one (tests) through `mprotect`.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::*};

use pengvin_mod::code::{CODE_OK, CodePatch};

const PAGE_READWRITE: u32 = 0x04;
const PAGE_EXECUTE_READ: u32 = 0x20;
/// How often the host tries to stop the title's threads for a patch.
const ATTEMPTS: u32 = 100;
/// What near blocks are aligned to.
const STEP: usize = 0x1_0000;

/// The plain data at `at`, read so that unmapped memory results in an error, not a fault.
pub(crate) fn peek<T: Copy>(at: usize) -> Option<T> {
    if at <= 0xFFFF {
        return None;
    }
    crate::cost::CHECKS.fetch_add(1, Relaxed);
    let _timed = crate::cost::Timed::start(crate::cost::Site::Check);
    let mut to = std::mem::MaybeUninit::<T>::zeroed();
    // SAFETY: room for a `T`, zeroed, as bytes.
    let bytes = unsafe { std::slice::from_raw_parts_mut(to.as_mut_ptr().cast::<u8>(), size_of::<T>()) };
    // SAFETY: filled whole, and T is plain data.
    crate::os::read(at, bytes).then(|| unsafe { to.assume_init() })
}

/// Whether `len` bytes at `addr` can be read (they lie in one region).
pub(crate) fn readable(addr: usize, len: usize) -> bool {
    addr.checked_add(len).is_some_and(|end| region(addr).is_some_and(|(_, hi)| end <= hi))
}

/// How long the result of a memory region query stays valid (ms).
const KNOWN_MS: u64 = 1000;

thread_local! {
    /// Regions found readable lately on this thread: `[start, end)` and when.
    static KNOWN: std::cell::Cell<[(usize, usize, u64); 8]> = const { std::cell::Cell::new([(0, 0, 0); 8]) };
    static NEXT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The mapping around `addr`: `[start, end)` and its `mprotect` flags.
fn mapping(addr: usize) -> Option<(usize, usize, i32)> {
    let maps = std::fs::read_to_string("/proc/self/maps").ok()?;
    maps.lines().find_map(|line| {
        let mut parts = line.split_ascii_whitespace();
        let (lo, hi) = parts.next()?.split_once('-')?;
        let (lo, hi) = (usize::from_str_radix(lo, 16).ok()?, usize::from_str_radix(hi, 16).ok()?);
        if addr < lo || addr >= hi {
            return None;
        }
        let perms = parts.next()?.as_bytes();
        let flag = |i: usize, c: u8, f: i32| if perms.get(i) == Some(&c) { f } else { 0 };
        Some((lo, hi, flag(0, b'r', libc::PROT_READ) | flag(1, b'w', libc::PROT_WRITE) | flag(2, b'x', libc::PROT_EXEC)))
    })
}

/// The readable region around `addr`, `[start, end)`.
pub(crate) fn region(addr: usize) -> Option<(usize, usize)> {
    let ms = crate::os::tick_ms();
    let mut known = KNOWN.get();
    if let Some(&(lo, hi, _)) = known.iter().find(|&&(lo, hi, at)| lo <= addr && addr < hi && ms.wrapping_sub(at) < KNOWN_MS) {
        return Some((lo, hi));
    }
    crate::cost::CHECKS.fetch_add(1, Relaxed);
    let timed = crate::cost::Timed::start(crate::cost::Site::Check);
    let found = mapping(addr).filter(|m| m.2 & libc::PROT_READ != 0).map(|m| (m.0, m.1));
    drop(timed);
    let found = found?;
    let next = NEXT.get();
    known[next % known.len()] = (found.0, found.1, ms);
    KNOWN.set(known);
    NEXT.set(next.wrapping_add(1));
    Some(found)
}

/// The size of the mapped image at `base`, from the host when available or from its header (0: none).
pub(crate) fn image_size(base: usize) -> usize {
    if let Some(host) = crate::vh::host() {
        let size = host.title_image_size() as usize;
        if size > 0 {
            return size;
        }
    }
    // SAFETY: each read is checked first.
    unsafe {
        if !readable(base, 0x40) || *(base as *const u16) != 0x5A4D {
            return 0;
        }
        let nt = base + *((base + 0x3C) as *const u32) as usize;
        if !readable(nt, 0x54) || *(nt as *const u32) != 0x4550 {
            return 0;
        }
        *((nt + 0x50) as *const u32) as usize
    }
}

/// Zeroed writable pages within reach of a call at `near`, from a multiple of 64 KB.
pub(crate) fn near_alloc(near: usize, len: usize) -> Option<usize> {
    if let Some(host) = crate::vh::host() {
        let code = &host.raw().code;
        // SAFETY: the host's own table; its blocks reach the whole title.
        let at = unsafe { (code.near_alloc)(code.ctx, len + STEP, PAGE_READWRITE) };
        return (at != 0).then(|| at.next_multiple_of(STEP));
    }
    let near = near & !(STEP - 1);
    (1..0x7000usize).flat_map(|i| [near.checked_sub(i * STEP), near.checked_add(i * STEP)]).flatten().find_map(|at| {
        let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED_NOREPLACE;
        // SAFETY: asks for free memory only.
        let p = unsafe { libc::mmap(at as *mut libc::c_void, len, libc::PROT_READ | libc::PROT_WRITE, flags, -1, 0) };
        (p != libc::MAP_FAILED).then_some(p as usize)
    })
}

/// Makes a block of `near_alloc` run, no longer writable.
pub(crate) fn near_exec(at: usize, len: usize) -> bool {
    if let Some(host) = crate::vh::host() {
        let code = &host.raw().code;
        // SAFETY: a block of this mod's.
        return unsafe { (code.near_protect)(code.ctx, at, len, PAGE_EXECUTE_READ) };
    }
    // `mprotect` takes whole pages.
    // SAFETY: a plain query.
    let start = at & !(unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as usize - 1);
    // SAFETY: a mapping of this module's.
    unsafe { libc::mprotect(start as *mut libc::c_void, at + len - start, libc::PROT_READ | libc::PROT_EXEC) == 0 }
}

/// Writes `new` over `old` in the title's image or a near block, if `old` is there.
///
/// # Safety
/// `at` is mapped; `old` and `new` are as long, and whole instructions or a slot.
unsafe fn write(at: usize, old: &[u8], new: &[u8]) -> Result<(), String> {
    if old.is_empty() || old.len() != new.len() || (at & 7) + old.len() > 8 {
        return Err("the bytes do not fit one store".to_owned());
    }
    if let Some(host) = crate::vh::host() {
        let code = &host.raw().code;
        let patch = CodePatch {
            size: CodePatch::SIZE_V1_6,
            len: old.len() as u32,
            addr: at,
            expected: old.as_ptr(),
            bytes: new.as_ptr(),
            out_previous: std::ptr::null_mut(),
        };
        // SAFETY: the patch and its bytes are lent for the call.
        let done = unsafe { (code.patch_paused)(code.ctx, &patch, 1, ATTEMPTS) };
        return if done == CODE_OK { Ok(()) } else { Err(format!("not patched (code {done})")) };
    }
    let word = at & !7;
    let shift = at - word;
    let was = mapping(at).ok_or("not mapped")?.2;
    // SAFETY: the page `at` is in.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as usize;
    let start = (at & !(page - 1)) as *mut libc::c_void;
    // SAFETY: mapped, by contract; made writable and given its protection back.
    unsafe {
        if libc::mprotect(start, page, was | libc::PROT_READ | libc::PROT_WRITE) != 0 {
            return Err("the code cannot be made writable".to_owned());
        }
        let cell = AtomicU64::from_ptr(word as *mut u64);
        let mut bytes = cell.load(Acquire).to_ne_bytes();
        let same = bytes[shift..shift + old.len()] == *old;
        if same {
            bytes[shift..shift + new.len()].copy_from_slice(new);
            cell.store(u64::from_ne_bytes(bytes), Release);
        }
        libc::mprotect(start, page, was);
        if same { Ok(()) } else { Err("other code there".to_owned()) }
    }
}

/// What this module changed, to put back when it leaves a running game.
enum Change {
    /// A function slot: where, what we put there, what it held.
    Slot { at: usize, ours: usize, was: usize },
    /// Code: where, the title's bytes, ours.
    Code { at: usize, old: Vec<u8>, new: Vec<u8> },
}

static CHANGES: Mutex<Vec<Change>> = Mutex::new(Vec::new());

fn note(change: Change) {
    CHANGES.lock().unwrap_or_else(|e| e.into_inner()).push(change);
}

/// Puts back what this module changed, the newest first. False where another mod has
/// changed it again since (its hook over ours): that stays as it is.
///
/// # Safety
/// Nothing else of this module changes code or slots meanwhile.
pub(crate) unsafe fn undo() -> bool {
    let Ok(mut changes) = CHANGES.try_lock() else { return false };
    let mut clean = true;
    while let Some(change) = changes.pop() {
        clean &= match change {
            // SAFETY: a slot this module wrote.
            Change::Slot { at, ours, was } => unsafe { write(at, &ours.to_ne_bytes(), &was.to_ne_bytes()) }.is_ok(),
            // SAFETY: code this module wrote, the same instruction.
            Change::Code { at, old, new } => unsafe { write(at, &new, &old) }.is_ok(),
        };
    }
    clean
}

/// Writes `new` over `old` in one store and notes it, to be put back when the mod leaves.
///
/// # Safety
/// `at` is mapped code and both are the same whole instruction's bytes.
pub(crate) unsafe fn patch(at: usize, old: &[u8], new: &[u8]) -> Result<(), String> {
    unsafe { write(at, old, new) }?;
    note(Change::Code { at, old: old.to_vec(), new: new.to_vec() });
    Ok(())
}

/// Points `slot` at `to` and notes it, to be put back when the mod leaves.
///
/// # Safety
/// `slot` is a function slot; `to` has the function's signature and stays loaded
/// while the slot leads to it.
pub(crate) unsafe fn redirect(slot: usize, to: usize, original: &AtomicUsize) -> bool {
    let Some(held) = peek::<usize>(slot) else { return false };
    original.store(held, Release);
    // SAFETY: a slot, by contract.
    if unsafe { write(slot, &held.to_ne_bytes(), &to.to_ne_bytes()) }.is_err() {
        return false;
    }
    note(Change::Slot { at: slot, ours: to, was: held });
    true
}

/// Tests only: writable and runnable zeroed memory that stands for a title.
#[cfg(test)]
pub(crate) fn test_map(len: usize) -> usize {
    let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
    // SAFETY: new memory.
    let p = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC, flags, -1, 0) };
    assert_ne!(p, libc::MAP_FAILED);
    p as usize
}

#[cfg(test)]
pub(crate) fn test_unmap(at: usize, len: usize) {
    // SAFETY: what `test_map` gave.
    unsafe { libc::munmap(at as *mut libc::c_void, len) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_changed_goes_back_unless_changed_again() {
        let _test_lock = crate::test_lock();
        // A slot, and a call in code: changed, then put back.
        let slot: &'static mut usize = Box::leak(Box::new(0x1111));
        let at = slot as *mut usize as usize;
        let code: &'static mut u64 = Box::leak(Box::new(u64::from_le_bytes([0xE8, 1, 2, 3, 4, 0x90, 0x90, 0x90])));
        let code_at = code as *mut u64 as usize;
        static WAS: AtomicUsize = AtomicUsize::new(0);
        unsafe {
            assert!(redirect(at, 0x2222, &WAS));
            patch(code_at, &[0xE8, 1, 2, 3, 4], &[0xE8, 9, 9, 9, 9]).unwrap();
            assert_eq!((*(at as *const usize), WAS.load(Acquire)), (0x2222, 0x1111));
            assert_eq!(*(code_at as *const [u8; 5]), [0xE8, 9, 9, 9, 9]);
            assert!(undo());
            assert_eq!(*(at as *const usize), 0x1111);
            assert_eq!(*(code_at as *const [u8; 8]), [0xE8, 1, 2, 3, 4, 0x90, 0x90, 0x90]);
            // Another mod's hook over ours stays, and says so.
            assert!(redirect(at, 0x2222, &WAS));
            *(at as *mut usize) = 0x3333;
            assert!(!undo());
            assert_eq!(*(at as *const usize), 0x3333);
            assert!(undo(), "nothing left to put back");
        }
    }
}

#[cfg(test)]
mod known_tests {
    use super::*;

    #[test]
    fn a_region_asked_about_is_known_for_a_while() {
        let _test_lock = crate::test_lock();
        let data = Box::new([7u8; 64]);
        let at = data.as_ptr() as usize;
        let before = crate::cost::CHECKS.load(Relaxed);
        assert!(readable(at, 64) && readable(at + 8, 8));
        let (lo, hi) = region(at).unwrap();
        assert!(lo <= at && at + 64 <= hi);
        // One question to Windows for all three.
        assert_eq!(crate::cost::CHECKS.load(Relaxed) - before, 1);
        assert!(!readable(0x10, 8) && !readable(usize::MAX - 2, 8));
    }
}

#[cfg(test)]
mod peek_tests {
    use super::*;

    #[test]
    fn peek_reads_what_is_there_and_nothing_where_nothing_is() {
        let _test_lock = crate::test_lock();
        let data = Box::new(0x1122_3344_5566_7788u64);
        assert_eq!(peek::<u64>(&*data as *const u64 as usize), Some(0x1122_3344_5566_7788));
        assert_eq!(peek::<u32>(0x10), None);
        assert_eq!(peek::<u64>(0x7FFF_FFFF_0000), None);
    }
}
