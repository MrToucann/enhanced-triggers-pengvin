//! The companion mod Berserk has no PengVIn port: never there. Outside tests nothing
//! lends functions, so `berserk.rs` stays inactive.

use std::path::Path;

/// Where the mods are.
pub(crate) fn lives_in(_: &Path) {}

/// The key that switches berserk on and off; none without that mod.
pub(crate) fn key() -> Option<u32> {
    None
}

/// From the script, each frame.
pub(crate) fn frame(_: u64, _: bool) {}

/// Whether the mod is there and at work.
pub(crate) fn runs() -> bool {
    lends().is_some()
}

/// The functions it lends (`berserk.rs`).
pub(crate) fn lends() -> Option<[usize; 2]> {
    #[cfg(test)]
    return *tests::LENT.lock().unwrap_or_else(|e| e.into_inner());
    #[cfg(not(test))]
    None
}

/// Asks for the next fire rate, or the one before; whether anyone is there to do it.
pub(crate) fn rate(_: bool) -> bool {
    false
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Mutex;

    pub(crate) static LENT: Mutex<Option<[usize; 2]>> = Mutex::new(None);

    /// These two functions lent, its last frame so many ms ago; None: it has left.
    pub(crate) fn lent(what: Option<(usize, usize, u64)>) {
        let still = what.filter(|&(a, b, ago)| a != 0 && b != 0 && ago < 2000);
        *LENT.lock().unwrap_or_else(|e| e.into_inner()) = still.map(|(a, b, _)| [a, b]);
    }
}
