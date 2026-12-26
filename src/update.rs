//! The port has no update check: no network, no notice.

use std::time::Duration;

use crate::vh::Api;

/// Still in the language files, and drawn by the menu's tests.
pub(crate) const NOTICE: &str = "Enhanced Triggers {} is out. You have {}.";

pub(crate) fn start() {
    tracing::info!("update check: disabled in the PengVIn port");
}

pub(crate) fn poll(_: &Api) {}

pub(crate) fn leave() {}

pub(crate) fn join(_: Duration) -> bool {
    true
}

/// "1.2.3", "v1.2" or "1": the numbers, missing ones 0. Nothing after them ("-rc1").
/// The settings file is still read with it.
pub(crate) fn parse(tag: &str) -> Option<[u32; 3]> {
    let tag = tag.strip_prefix(['v', 'V']).unwrap_or(tag);
    let mut out = [0; 3];
    let mut parts = tag.split('.');
    for slot in &mut out {
        match parts.next() {
            Some(p) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => *slot = p.parse().ok()?,
            Some(_) => return None,
            None => break,
        }
    }
    parts.next().is_none().then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_read() {
        assert_eq!(parse("v0.2.1"), Some([0, 2, 1]));
        assert_eq!(parse("1"), Some([1, 0, 0]));
        for bad in ["", "v", "0.2.0-rc1", "1.2.3.4", "1..2", "+1"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }
}
