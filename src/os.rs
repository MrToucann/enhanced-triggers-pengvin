//! The few Windows calls the portable modules made, on Linux.

/// `GetTickCount64`: milliseconds since boot.
pub(crate) fn tick_ms() -> u64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: a plain out-parameter; CLOCK_MONOTONIC always exists.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    t.tv_sec as u64 * 1000 + t.tv_nsec as u64 / 1_000_000
}

/// `ReadProcessMemory` on this process: false, not a fault, on an unmapped address.
pub(crate) fn read(addr: usize, out: &mut [u8]) -> bool {
    let local = libc::iovec { iov_base: out.as_mut_ptr().cast(), iov_len: out.len() };
    let remote = libc::iovec { iov_base: addr as *mut libc::c_void, iov_len: out.len() };
    // SAFETY: the kernel checks `remote`; `local` is `out`.
    let got = unsafe { libc::process_vm_readv(libc::getpid(), &local, 1, &remote, 1, 0) };
    got == out.len() as isize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_is_mapped_and_refuses_what_is_not() {
        let from = [1u8, 2, 3, 4];
        let mut to = [0u8; 4];
        assert!(read(from.as_ptr() as usize, &mut to));
        assert_eq!(to, from);
        assert!(!read(8, &mut to));
    }

    #[test]
    fn ticks_forward() {
        let a = tick_ms();
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert!(tick_ms() > a);
    }
}
