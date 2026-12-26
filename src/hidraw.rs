//! The PlayStation pads among the system's HID devices, found through sysfs.

use std::path::{Path, PathBuf};

const SONY: u16 = 0x054c;
pub(crate) const USB: u16 = 0x0003;
pub(crate) const BLUETOOTH: u16 = 0x0005;

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Device {
    /// `/dev/hidrawN`.
    pub path: PathBuf,
    /// `/sys/class/hidraw/hidrawN`.
    pub sys: PathBuf,
    pub pid: u16,
    pub bus: u16,
}

impl Device {
    /// A DualSense or an Edge: the only pads written to.
    pub(crate) fn is_dualsense(&self) -> bool {
        matches!(self.pid, 0x0ce6 | 0x0df2)
    }

    pub(crate) fn about(&self) -> String {
        let name = match self.pid {
            0x0ce6 => "DualSense",
            0x0df2 => "DualSense Edge",
            _ => "DualShock 4",
        };
        let how = if self.bus == BLUETOOTH { "Bluetooth" } else { "USB" };
        format!("{name} (054C:{:04X}) at {} on {how}", self.pid, self.path.display())
    }
}

/// Bus and product of a PlayStation pad from its `uevent` (`HID_ID=BBBB:VVVVVVVV:PPPPPPPP`).
pub(crate) fn parse_uevent(uevent: &str) -> Option<(u16, u16)> {
    let id = uevent.lines().find_map(|l| l.strip_prefix("HID_ID="))?;
    let mut n = id.trim().split(':').map(|n| u32::from_str_radix(n, 16).ok());
    let (bus, vendor, product) = (n.next()??, n.next()??, n.next()??);
    let (bus, product) = (u16::try_from(bus).ok()?, u16::try_from(product).ok()?);
    let known = matches!(product, 0x0ce6 | 0x0df2 | 0x05c4 | 0x09cc | 0x0ba0);
    (vendor == u32::from(SONY) && known && matches!(bus, USB | BLUETOOTH)).then_some((bus, product))
}

/// All PlayStation pads, the one to use first: a DualSense before others, then USB before Bluetooth.
pub(crate) fn scan(sys: &Path, dev: &Path) -> Vec<Device> {
    let Ok(entries) = std::fs::read_dir(sys.join("class/hidraw")) else { return Vec::new() };
    let mut found: Vec<Device> = entries
        .flatten()
        .filter_map(|entry| {
            let (bus, pid) = parse_uevent(&std::fs::read_to_string(entry.path().join("device/uevent")).ok()?)?;
            Some(Device { path: dev.join(entry.file_name()), sys: entry.path(), pid, bus })
        })
        .collect();
    found.sort_by_key(|d| (!d.is_dualsense(), d.bus != USB, d.path.clone()));
    found
}

/// The pad to use. Tests never touch a real one.
pub(crate) fn find() -> Option<Device> {
    if cfg!(test) {
        return None;
    }
    scan(Path::new("/sys"), Path::new("/dev")).into_iter().next()
}

fn usb_device(below: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(below).ok()?.ancestors().find(|p| p.join("idVendor").is_file() && p.join("idProduct").is_file()).map(Path::to_path_buf)
}

/// The ALSA card of a wired DualSense: the one on the same USB device.
pub(crate) fn usb_card(sys: &Path, pad: &Device) -> Option<u32> {
    if pad.bus != USB || !pad.is_dualsense() {
        return None;
    }
    let usb = usb_device(&pad.sys.join("device"))?;
    std::fs::read_dir(sys.join("class/sound"))
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let card = entry.file_name().to_str()?.strip_prefix("card")?.parse::<u32>().ok()?;
            (usb_device(&entry.path().join("device")).as_ref() == Some(&usb)).then_some(card)
        })
        .min()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uevent(id: &str) -> String {
        format!("DRIVER=playstation\nHID_ID={id}\nHID_NAME=pad\n")
    }

    #[test]
    fn only_playstation_pads_are_taken() {
        for (id, want) in [
            ("0003:0000054C:00000CE6", Some((USB, 0x0ce6))),
            ("0005:0000054C:00000CE6", Some((BLUETOOTH, 0x0ce6))),
            ("0003:0000054C:00000DF2", Some((USB, 0x0df2))),
            ("0005:0000054C:000009CC", Some((BLUETOOTH, 0x09cc))),
            ("0003:000028DE:00001205", None),
            ("0003:0000054C:00000001", None),
            ("0006:0000054C:00000CE6", None),
            ("garbage", None),
        ] {
            assert_eq!(parse_uevent(&uevent(id)), want, "{id}");
        }
    }

    #[test]
    fn a_dualsense_comes_first_and_the_wired_one_before_all() {
        let root = std::env::temp_dir().join(format!("et-hidraw-{}", std::process::id()));
        for (node, id) in [("hidraw0", "0005:0000054C:00000CE6"), ("hidraw1", "0003:0000054C:000005C4"), ("hidraw2", "0003:0000054C:00000DF2"), ("hidraw3", "0003:0000046D:0000C52B")] {
            let dir = root.join("class/hidraw").join(node).join("device");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("uevent"), uevent(id)).unwrap();
        }
        let got: Vec<_> = scan(&root, Path::new("/dev")).into_iter().map(|d| d.path.display().to_string()).collect();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(got, ["/dev/hidraw2", "/dev/hidraw0", "/dev/hidraw1"]);
    }
}
