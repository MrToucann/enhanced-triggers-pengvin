//! The pad for the menu.
//!
//! Xbox pads (and any pad a layer reads through SDL) come from ViceHook. VODKA
//! and others read PlayStation pads themselves, over HID, where ViceHook does not
//! see them: for those, the reports the layer has just read are looked at as they
//! come in (through its own imports of `ReadFile` and `GetOverlappedResultEx` or
//! `GetOverlappedResult`), and
//! while the menu has the pad its buttons are taken out of them. What a swipe over the
//! touchpad presses (swipe.rs) is put into them.

use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};

use crate::vh::Pad;
use pengvin_mod::input as pv;
use crate::os::tick_ms as GetTickCount64;

pub(crate) const UP: u32 = 1;
pub(crate) const DOWN: u32 = 2;
pub(crate) const LEFT: u32 = 4;
pub(crate) const RIGHT: u32 = 8;
/// A or cross; B or circle.
pub(crate) const A: u32 = 16;
pub(crate) const B: u32 = 32;
pub(crate) const L1: u32 = 64;
pub(crate) const R1: u32 = 128;
pub(crate) const L3: u32 = 256;
pub(crate) const R3: u32 = 512;
/// X or square; Y or triangle.
pub(crate) const X: u32 = 1 << 10;
pub(crate) const Y: u32 = 1 << 11;
pub(crate) const L2: u32 = 1 << 12;
pub(crate) const R2: u32 = 1 << 13;
pub(crate) const SHARE: u32 = 1 << 14;
pub(crate) const OPTIONS: u32 = 1 << 15;
pub(crate) const TOUCH: u32 = 1 << 16;
/// The buttons the menu uses.
pub(crate) const NAV: u32 = UP | DOWN | LEFT | RIGHT | A | B | X;
/// The combination that opens and closes the menu, as one press.
pub(crate) const TOGGLE: u32 = 1 << 31;

/// What is held and what is pressed to open the menu (high and low half).
static COMBO: AtomicU64 = AtomicU64::new(0);
/// The menu is open: its buttons are kept from the game.
static OPEN: AtomicBool = AtomicBool::new(false);
/// The menu waits for buttons to give to a swipe: all of them are kept from the game.
static ALL: AtomicBool = AtomicBool::new(false);
/// Presses seen on a PlayStation pad since the menu last looked.
static PRESSED: AtomicU32 = AtomicU32::new(0);
/// For the triggers: L1 held.
static L1_HELD: AtomicBool = AtomicBool::new(false);
static PULLS: [AtomicU32; 2] = [const { AtomicU32::new(0) }; 2];
/// When `PULLS` were last read from the pad (ms; 0: never).
static PULLS_AT: AtomicU64 = AtomicU64::new(0);
static HELD: AtomicU32 = AtomicU32::new(0);
/// What of it the menu keeps from the game (see [`Edges`]).
static KEPT: AtomicU32 = AtomicU32::new(0);
/// Every button held in a report since the menu last looked.
static SHOWN: AtomicU32 = AtomicU32::new(0);
/// When a PlayStation pad last reported (ms since start).
static SEEN: AtomicU64 = AtomicU64::new(0);
/// When the layer's own read last showed a PlayStation pad (ms).
static LAYER_AT: AtomicU64 = AtomicU64::new(0);
/// The buttons of the reports the mod reads itself.
static OWN_EDGES: std::sync::Mutex<Edges> = std::sync::Mutex::new(Edges { last: 0, hold_back: 0 });

/// The layer's own reads have shown a PlayStation pad within `ms`.
pub(crate) fn layer_reads(ms: u64) -> bool {
    unsafe { GetTickCount64() }.saturating_sub(LAYER_AT.load(Relaxed)) < ms
}

/// Any PlayStation pad report (layer or direct hidraw) was seen within `ms`.
pub(crate) fn seen_within(ms: u64) -> bool {
    let at = SEEN.load(Relaxed);
    at != 0 && crate::os::tick_ms().saturating_sub(at) < ms
}

/// How far L2 and R2 are pressed was read from the pad within `ms` (by the layer's
/// reads or the mod's own): else what [`for_triggers`] tells is old.
pub(crate) fn pulls_fresh(ms: u64) -> bool {
    let at = PULLS_AT.load(Relaxed);
    at != 0 && unsafe { GetTickCount64() }.saturating_sub(at) < ms
}

/// A report the mod has read itself, from its own handle to the pad (out.rs): taken only
/// while the layer's reads show none. What the menu keeps from the game is not
/// taken out of what the game reads.
pub(crate) fn own_report(pid: u16, report: &mut [u8]) {
    if !matches!(report.first(), Some(0x01 | 0x11 | 0x31)) || layer_reads(500) {
        return;
    }
    // After a while without (the layer's reads took them), held buttons are no new presses.
    static OWN_AT: AtomicU64 = AtomicU64::new(0);
    let now = unsafe { GetTickCount64() };
    let mut edges = OWN_EDGES.lock().unwrap_or_else(|e| e.into_inner());
    if now.saturating_sub(OWN_AT.swap(now, Relaxed)) > 500 {
        edges.last = read_buttons_of(pid, report).unwrap_or(0);
        edges.hold_back = 0;
    }
    // Pass non-zero `layer` (1) on PengVIn so pad-button swipes populate `SWIPE_PUT`,
    // which `pad::on_gamepad` injects into the host's `Pad`.
    on_report(pid, report, &mut edges, true, 1);
}

/// One pad's buttons turned into presses, the combination included.
#[derive(Clone, Copy, Default)]
struct Edges {
    last: u32,
    /// Kept from the game until let go.
    hold_back: u32,
}

impl Edges {
    /// Takes the buttons held now; returns (presses, what to keep from the game).
    fn step(&mut self, now: u32, open: bool, combo: (u32, u32)) -> (u32, u32) {
        let new = now & !self.last;
        let (hold, press) = combo;
        let all = hold | press;
        let full = all != 0 && now & all == all;
        let toggled = full && new & press != 0;
        self.last = now;
        self.hold_back &= now;
        let mut pressed = new;
        if toggled {
            pressed = TOGGLE;
            self.hold_back |= press;
        }
        if open {
            self.hold_back |= now & NAV;
        }
        (pressed, self.hold_back)
    }
}

/// What the menu should know before each of its frames.
pub(crate) fn set(open: bool, (hold, press): (u32, u32)) {
    OPEN.store(open, Relaxed);
    COMBO.store(u64::from(hold) << 32 | u64::from(press), Relaxed);
}

/// The menu is open.
pub(crate) fn menu_open() -> bool {
    OPEN.load(Relaxed)
}

/// Whether every button is kept from the game, not only the menu's.
pub(crate) fn keep_all(all: bool) {
    ALL.store(all, Relaxed);
}

/// The mod's own reads have ended: ViceHook is asked at once, not after half a second.
pub(crate) fn own_ended() {
    if !layer_reads(500) {
        SEEN.store(0, Relaxed);
    }
}

/// When cross, square or triangle was last pressed on a PlayStation pad (ms).
static FACE_AT: AtomicU64 = AtomicU64::new(0);
/// Which of them: cross, square or triangle.
static FACE: AtomicU32 = AtomicU32::new(0);

/// When cross, square or triangle was last pressed, and which.
pub(crate) fn face_pressed() -> (u64, u32) {
    (FACE_AT.load(Relaxed), FACE.load(Relaxed))
}

/// L1 is held; how far L2 and R2 are pressed.
pub(crate) fn for_triggers() -> (bool, [u8; 2]) {
    (L1_HELD.load(Relaxed), [0, 1].map(|i| PULLS[i].load(Relaxed) as u8))
}

/// The buttons of the PlayStation pad held now.
pub(crate) fn held() -> u32 {
    HELD.load(Relaxed)
}

fn combo() -> (u32, u32) {
    let both = COMBO.load(Relaxed);
    ((both >> 32) as u32, both as u32)
}

/// The buttons held on ViceHook's pad; a trigger from a quarter of its way on.
fn buttons_of(pad: &Pad) -> u32 {
    const XINPUT: [(u32, u32); 14] = [
        (1, UP), (2, DOWN), (4, LEFT), (8, RIGHT), (0x1000, A), (0x2000, B), (0x4000, X), (0x8000, Y), (0x100, L1), (0x200, R1),
        (0x40, L3), (0x80, R3), (0x20, SHARE), (0x10, OPTIONS),
    ];
    let x = u32::from(pad.buttons);
    let now = XINPUT.iter().filter(|&&(bit, _)| x & bit != 0).fold(0, |all, &(_, to)| all | to);
    pad.triggers.into_iter().zip([L2, R2]).filter(|&(pulled, _)| pulled > PULLED).fold(now, |all, (_, bit)| all | bit)
}

/// A trigger of ViceHook's pad pulled further than this (of 255) is held.
const PULLED: u8 = 64;
/// While ViceHook is not asked every frame, it is looked this often (ms)...
const LOOK: u64 = 1000;
/// ...or this often beside a PlayStation pad, where it had none: a look without an answer
/// is several questions...
const LOOK_BESIDE: u64 = 4000;
/// ...for this long, unless it answers sooner (ms). VISE since 0.9.8 tells what it
/// sampled last and samples anew: after a while without a question, or a slow frame, its
/// first answer is "no pad".
const PATIENCE: u64 = 100;
/// So many frames in a row make another pad beside the PlayStation one certain.
const SURE: u8 = 4;
/// That long after it was last played with it is asked about every frame (ms).
const BESIDE: u64 = 60_000;

/// What a PlayStation pad's own reports tell, while they come.
#[derive(Clone, Copy, Default)]
struct Own {
    held: u32,
    /// What the menu keeps from the game.
    kept: u32,
    /// Every button it had held since the frame before.
    shown: u32,
}

/// The pads ViceHook tells of: Xbox pads, and those a layer reads through SDL.
///
/// Up to 0.9.7, VISE's ViceHook takes 0.2 ms to answer (four places for Xbox pads, then
/// SDL's pads), about a hundredth of a frame. So it is asked every frame only while one
/// of those is the pad played with; once a second while there is none, and while a
/// PlayStation pad's own reports tell its buttons. That pad is then left out of what
/// ViceHook tells (it sees it too where the layer reads it through SDL, up to a frame
/// later): else each press would count twice, and the menu close as it opens.
struct Others {
    edges: Edges,
    /// The edges are of the frame before: what they have not is newly pressed.
    known: bool,
    /// A look goes on; when it began or, once over, ended (ms).
    looking: bool,
    at: u64,
    /// The last look found no pad.
    none: bool,
    /// What the PlayStation pad had held in the last frames (None: its reports did not come).
    shown: Option<[u32; 4]>,
    /// Frames in a row with something pressed there that was not on the PlayStation pad.
    strange: u8,
    /// Another pad is played with beside that one: asked every frame until then (ms).
    until: u64,
}

impl Others {
    const fn new() -> Self {
        Self { edges: Edges { last: 0, hold_back: 0 }, known: false, looking: false, at: 0, none: true, shown: None, strange: 0, until: 0 }
    }

    /// One frame of the script: the presses, the buttons held, and whether the d-pad, A
    /// and B are to be kept from the game. `own`: the PlayStation pad's reports' part.
    fn frame(&mut self, ms: u64, own: Option<Own>, open: bool, combo: (u32, u32), ask: impl FnOnce() -> Option<Pad>) -> (u32, u32, bool) {
        if own.is_some() != self.shown.is_some() {
            // Its buttons are left out from now on, or are not any more.
            (self.known, self.strange) = (false, 0);
        }
        self.shown = own.map(|own| {
            let [a, b, c, _] = self.shown.unwrap_or_default();
            [own.held | own.shown, a, b, c]
        });
        let every = if own.is_some() { ms < self.until } else { !self.none };
        let mut told = (0, 0, false);
        let look = if own.is_some() && self.none { LOOK_BESIDE } else { LOOK };
        if every || self.looking || self.strange > 0 || ms.saturating_sub(self.at) >= look {
            if !self.looking {
                (self.looking, self.at) = (true, ms);
            }
            match ask() {
                Some(pad) => {
                    (self.looking, self.at, self.none) = (false, ms, false);
                    let now = buttons_of(&pad) & !self.shown.iter().flatten().fold(0, |all, held| all | held);
                    if !self.known {
                        // Not told in the frame before: what is held by now is no new press.
                        self.edges = Edges { last: now, hold_back: 0 };
                        self.known = true;
                    }
                    let (new, hold_back) = self.edges.step(now, open, combo);
                    if every {
                        // ViceHook cannot keep X from the game, so on those pads it is not the menu's.
                        told = (new & !X, now, hold_back != 0);
                    }
                    self.strange = if own.is_some() && now != 0 { (self.strange + 1).min(SURE) } else { 0 };
                    // Asked every frame already, quick taps are enough to go on.
                    if self.strange == SURE || every && self.strange > 1 {
                        self.until = ms + BESIDE;
                    }
                }
                None if ms.saturating_sub(self.at) < PATIENCE => {
                    if every && self.known {
                        told = (0, self.edges.last, self.edges.hold_back != 0);
                    }
                }
                None => (self.looking, self.at, self.none, self.known, self.strange) = (false, ms, true, false, 0),
            }
        } else {
            self.known = false;
        }
        // Where the layer has that pad through SDL, nothing can be taken out of its reads.
        told.2 |= !self.none && own.is_some_and(|own| own.kept != 0);
        told
    }
}

/// The presses since the last call and the buttons held now, all pads together.
/// Script thread only.
pub(crate) fn poll(api: &crate::vh::Api) -> (u32, u32) {
    // Not thread-local: the script is a fiber and can move between threads.
    static OTHERS: std::sync::Mutex<Others> = std::sync::Mutex::new(Others::new());
    let ms = unsafe { GetTickCount64() };
    let shown = SHOWN.swap(0, Relaxed);
    let own = (ms.saturating_sub(SEEN.load(Relaxed)) < 500).then(|| {
        // The triggers by how far they are: ViceHook does not call them held as the pad does.
        let pulls = if pulls_fresh(500) { for_triggers().1 } else { [u8::MAX; 2] };
        let pulled = |i: usize, bit| if pulls[i] >= PULLED / 4 { bit } else { 0 };
        Own { held: HELD.load(Relaxed), kept: KEPT.load(Relaxed), shown: shown | pulled(0, L2) | pulled(1, R2) }
    });
    let (pressed, held, block) =
        OTHERS.lock().unwrap_or_else(|e| e.into_inner()).frame(ms, own, OPEN.load(Relaxed), combo(), || api.pad());
    if block {
        api.block_pad();
    }
    (pressed | PRESSED.swap(0, Relaxed), held | own.map_or(0, |_| HELD.load(Relaxed)))
}

// ---- PlayStation pads ------------------------------------------------------

/// Where the three button bytes are in a report of `got` bytes from product `pid`.
fn buttons_at(pid: u16, report: &[u8]) -> Option<usize> {
    let at = match (pid, *report.first()?, report.len()) {
        (0x0CE6 | 0x0DF2, 0x01, 64) => 8,
        (0x0CE6 | 0x0DF2, 0x31, _) => 9,
        (0x0CE6 | 0x0DF2, 0x01, _) => 5,
        (0x05C4 | 0x09CC | 0x0BA0, 0x01, _) => 5,
        (0x05C4 | 0x09CC | 0x0BA0, 0x11, _) => 7,
        _ => return None,
    };
    (at + 3 <= report.len()).then_some(at)
}

/// The d-pad's eight directions, clockwise from up; 8 is centred.
const HAT: [u32; 9] = [UP, UP | RIGHT, RIGHT, RIGHT | DOWN, DOWN, DOWN | LEFT, LEFT, LEFT | UP, 0];

/// The other buttons: the byte, its bit, and ours.
const BITS: [(usize, u8, u32); 13] = [
    (0, 0x10, X), (0, 0x20, A), (0, 0x40, B), (0, 0x80, Y), (1, 0x01, L1), (1, 0x02, R1), (1, 0x04, L2), (1, 0x08, R2),
    (1, 0x10, SHARE), (1, 0x20, OPTIONS), (1, 0x40, L3), (1, 0x80, R3), (2, 0x02, TOUCH),
];

/// The buttons held in a whole report of product `pid`.
fn read_buttons_of(pid: u16, report: &[u8]) -> Option<u32> {
    buttons_at(pid, report).filter(|&at| report.len() >= at + 3).map(|at| read_buttons(&report[at..at + 3]))
}

fn read_buttons(b: &[u8]) -> u32 {
    let mut now = HAT[usize::from(b[0] & 15).min(8)];
    for (byte, mask, to) in BITS {
        if b[byte] & mask != 0 {
            now |= to;
        }
    }
    now
}

/// Takes `keep` out of the button bytes.
fn take_out(b: &mut [u8], keep: u32) {
    let left = read_buttons(b) & !keep & (UP | DOWN | LEFT | RIGHT);
    let hat = HAT.iter().position(|&h| h == left).unwrap_or(8) as u8;
    b[0] = (b[0] & 0xF0) | hat;
    for (byte, mask, bit) in BITS {
        if keep & bit != 0 {
            b[byte] &= !mask;
        }
    }
}

/// Puts the buttons `add` into a report whose button bytes are at `at`. Up and down (left and
/// right) at once is no direction: the one put in goes before the one held.
fn put_in(report: &mut [u8], at: usize, add: u32) {
    const DPAD: u32 = UP | DOWN | LEFT | RIGHT;
    // How far they are is told beside: L2 three bytes before the buttons, then R2.
    for (bit, pull) in [(L2, 3), (R2, 2)] {
        if add & bit != 0 && at >= 8 {
            report[at - pull] = u8::MAX;
        }
    }
    let b = &mut report[at..at + 3];
    let new = add & DPAD;
    if new != 0 {
        let against = (new & (UP | LEFT)) << 1 | (new & (DOWN | RIGHT)) >> 1;
        let all = read_buttons(b) & DPAD & !against | new;
        let hat = HAT.iter().position(|&h| h == all).or_else(|| HAT.iter().position(|&h| h == new)).unwrap_or(8);
        b[0] = (b[0] & 0xF0) | hat as u8;
    }
    for (byte, mask, bit) in BITS {
        if add & bit != 0 {
            b[byte] |= mask;
        }
    }
}

/// What the pad itself says of its triggers in every full report: each one's kind of effect,
/// R2's and L2's in four bits each, then R2's status byte and L2's; the top bit: it was told.
static PLAYS: AtomicU32 = AtomicU32::new(0);

/// What L2 and R2 play by the pad's own word, in a report within `ms`: 0 nothing, 1 a
/// resistance, 2 a weapon's pull, 3 a vibration; and the status (of a resistance: 1 while the
/// finger pushes against it). None: it has not told.
pub(crate) fn plays(ms: u64) -> Option<[(u8, u8); 2]> {
    let told = PLAYS.load(Relaxed);
    let four = |at: u32| (told >> at & 15) as u8;
    (told >> 31 != 0 && pulls_fresh(ms)).then(|| [(four(4), four(20)), (four(0), four(12))])
}

/// The four bytes as they came, for the log.
pub(crate) fn plays_raw() -> u32 {
    PLAYS.load(Relaxed) & 0xFF_FFFF
}

/// `ours`: of the pad the mod writes to; `layer`: the handle the layer has read it on (0: the mod
/// has, by itself).
fn on_report(pid: u16, report: &mut [u8], edges: &mut Edges, ours: bool, layer: usize) {
    let Some(at) = buttons_at(pid, report) else { return };
    // The full reports have L2 three bytes before the buttons.
    let whole = matches!(pid, 0x0CE6 | 0x0DF2) && at >= 8;
    if whole {
        PULLS[0].store(u32::from(report[at - 3]), Relaxed);
        PULLS[1].store(u32::from(report[at - 2]), Relaxed);
        PULLS_AT.store(unsafe { GetTickCount64() }, Relaxed);
        if ours && let (Some(&r2), Some(&l2), Some(&kinds)) = (report.get(at + 34), report.get(at + 35), report.get(at + 40)) {
            PLAYS.store(1 << 31 | u32::from(l2) << 16 | u32::from(r2) << 8 | u32::from(kinds), Relaxed);
        }
        crate::fishing::stick(report[at - 5], report[at - 4]);
    }
    let b = &mut report[at..at + 3];
    let now = read_buttons(b);
    let (pressed, mut keep) = edges.step(now, OPEN.load(Relaxed), combo());
    if ALL.load(Relaxed) {
        edges.hold_back |= now;
        keep = edges.hold_back;
    }
    if pressed != 0 {
        PRESSED.fetch_or(pressed, Relaxed);
    }
    if pressed & (A | X | Y) != 0 && pressed & TOGGLE == 0 {
        FACE.store(pressed & (A | X | Y), Relaxed);
        FACE_AT.store(unsafe { GetTickCount64() }, Relaxed);
    }
    if keep != 0 {
        take_out(b, keep);
        for (bit, pull) in [(L2, 3), (R2, 2)] {
            if keep & bit != 0 && whole {
                report[at - pull] = 0;
            }
        }
    }
    // What a swipe presses is the game's only: the menu has looked already.
    let put = if whole { crate::swipe::on_report(report, at, now, layer) } else { 0 };
    SWIPE_PUT.store(put, Relaxed);
    if put != 0 {
        put_in(report, at, put);
    }
    let now = now | put;
    HELD.store(now, Relaxed);
    KEPT.store(keep, Relaxed);
    SHOWN.fetch_or(now, Relaxed);
    L1_HELD.store(now & L1 != 0, Relaxed);
    SEEN.store(unsafe { GetTickCount64() }, Relaxed);
}

// ---- Reading the pad (hidraw) ----------------------------------------------

/// What a swipe holds down in the game now (our bits).
static SWIPE_PUT: AtomicU32 = AtomicU32::new(0);
static STOP: AtomicBool = AtomicBool::new(false);
static THREAD: std::sync::Mutex<Option<std::thread::JoinHandle<()>>> = std::sync::Mutex::new(None);

fn reader() {
    use std::io::Read;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;

    let mut open: Option<(crate::hidraw::Device, std::fs::File)> = None;
    let mut looked: Option<std::time::Instant> = None;
    let mut buf = [0u8; 128];
    while !STOP.load(Acquire) {
        if looked.is_none_or(|at| at.elapsed().as_secs() >= 2) {
            looked = Some(std::time::Instant::now());
            let best = crate::hidraw::find();
            if open.as_ref().map(|o| &o.0) != best.as_ref() {
                SWIPE_PUT.store(0, Relaxed);
                open = best.and_then(|device| {
                    let file = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC).open(&device.path);
                    match file {
                        Ok(file) => {
                            crate::milestone(&format!("pad: reading {}", device.about()));
                            Some((device, file))
                        }
                        Err(e) => {
                            tracing::debug!("pad: {} cannot be read: {e}", device.about());
                            None
                        }
                    }
                });
            }
        }
        let Some((device, file)) = open.as_mut() else {
            std::thread::sleep(std::time::Duration::from_millis(50));
            continue;
        };
        let mut wait = libc::pollfd { fd: file.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one descriptor of our own.
        let ready = unsafe { libc::poll(&mut wait, 1, 50) };
        if ready <= 0 {
            continue;
        }
        let mut lost = wait.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0;
        // One report a read; all that wait, but not without end.
        for _ in 0..64 {
            if lost {
                break;
            }
            match file.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => own_report(device.pid, &mut buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => lost = true,
            }
        }
        if lost {
            tracing::info!("pad: reads ended, lost {}", device.about());
            SWIPE_PUT.store(0, Relaxed);
            open = None;
        }
    }
    SWIPE_PUT.store(0, Relaxed);
}

/// Starts the reading thread.
pub(crate) fn install() -> bool {
    let mut thread = THREAD.lock().unwrap_or_else(|e| e.into_inner());
    if thread.is_none() {
        *thread = std::thread::Builder::new().name("enhanced-triggers-pad".into()).spawn(reader).ok();
    }
    thread.is_some()
}

/// Ends the reading thread and waits for it.
pub(crate) fn join() {
    STOP.store(true, Release);
    let thread = THREAD.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(thread) = thread {
        let _ = thread.join();
    }
}

/// PengVIn's buttons for ours (L2 and R2 are its triggers).
const HOST: [(u32, u32); 14] = [
    (UP, pv::PAD_DPAD_UP), (DOWN, pv::PAD_DPAD_DOWN), (LEFT, pv::PAD_DPAD_LEFT), (RIGHT, pv::PAD_DPAD_RIGHT),
    (A, pv::PAD_A), (B, pv::PAD_B), (X, pv::PAD_X), (Y, pv::PAD_Y), (L1, pv::PAD_LEFT_SHOULDER), (R1, pv::PAD_RIGHT_SHOULDER),
    (L3, pv::PAD_LEFT_THUMB), (R3, pv::PAD_RIGHT_THUMB), (SHARE, pv::PAD_VIEW), (OPTIONS, pv::PAD_MENU),
];

fn host_bits(ours: u32) -> u32 {
    HOST.iter().filter(|h| ours & h.0 != 0).fold(0, |all, h| all | h.1)
}

/// Puts what a swipe holds into the host's pad; returns the buttons to keep from the game.
fn give(pad: &mut pv::Pad, put: u32, kept: u32, open: bool) -> u32 {
    pad.buttons |= host_bits(put);
    if put & L2 != 0 {
        pad.left_trigger = 1.0;
    }
    if put & R2 != 0 {
        pad.right_trigger = 1.0;
    }
    let kept = if open { kept | NAV } else { kept };
    host_bits(kept & !put)
}

/// Maximum R2 value (0.0..=1.0) held back before the DualSense `0x25` Weapon bump
/// breaks; at or above this (fully bottomed out), always pass R2 through as a fail-safe.
const GATE_FAILSAFE: f32 = 0.95;

/// Holds `pad.right_trigger` at `0.0` while a gun's DualSense `0x25` Weapon effect is
/// active on R2 (`kind == 2`) and the hardware status reports the trigger has not yet
/// broken past the resistance bump (`status < 2`: 0 = before wall, 1 = against wall,
/// 2 = past bump).
///
/// Fail-open: leaves `pad.right_trigger` untouched when `plays` is stale/missing,
/// `kind != 2`, R2 is injected by a touchpad swipe, another controller is pulling R2
/// while the DualSense sits at rest (`ds_r2 <= 5 && pad.right_trigger >= 0.25`), or
/// R2 is bottomed out (`>= 0.95`).
fn gate_weapon_trigger(
    pad: &mut pv::Pad,
    put: u32,
    r2_weapon: bool,
    ds_r2: u8,
    plays: Option<[(u8, u8); 2]>,
) -> bool {
    if !r2_weapon || put & R2 != 0 || pad.right_trigger <= 0.0 || pad.right_trigger >= GATE_FAILSAFE {
        return false;
    }
    // DualSense untouched at rest while another controller (e.g. Xbox pad) pulls RT.
    if ds_r2 <= 5 && pad.right_trigger >= 0.25 {
        return false;
    }
    if let Some([_, (2, status)]) = plays && status < 2 {
        pad.right_trigger = 0.0;
        return true;
    }
    false
}

/// For the host's gamepad listener. Only while the mod reads a pad itself: the menu else takes
/// its buttons from the host's state, which must not lose them.
pub(crate) fn on_gamepad(pad: &mut pv::Pad) -> u32 {
    if unsafe { GetTickCount64() }.saturating_sub(SEEN.load(Relaxed)) >= 500 {
        return 0;
    }
    let put = SWIPE_PUT.load(Relaxed);
    let r2_weapon = crate::title::weapon_pull_active() && crate::out::r2_is_weapon();
    let before = pad.right_trigger;
    let ds_r2 = for_triggers().1[1];
    let state = plays(100);
    if gate_weapon_trigger(pad, put, r2_weapon, ds_r2, state) {
        static LOGGED: AtomicU32 = AtomicU32::new(0);
        if before >= 0.30 && LOGGED.fetch_add(1, Relaxed) < 10 {
            let (_, status) = state.map_or((0, 0), |p| p[1]);
            tracing::info!(
                "trigger gate: held R2 {:.2} before bump break (status={status}, weapon={:#010x})",
                before,
                crate::title::gun().0,
            );
        }
    }
    give(pad, put, KEPT.load(Relaxed), OPEN.load(Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;

    const C: (u32, u32) = (R1, LEFT);

    #[test]
    fn the_combination_opens_and_its_press_is_kept_back() {
        let _test_lock = crate::test_lock();
        let mut e = Edges::default();
        assert_eq!(e.step(LEFT, false, C), (LEFT, 0), "left alone is the game's");
        assert_eq!(e.step(LEFT | R1, false, C), (R1, 0), "left first, then R1: not the combination");
        e.step(R1, false, C);
        assert_eq!(e.step(R1 | LEFT, false, C), (TOGGLE, LEFT));
        assert_eq!(e.step(R1 | LEFT, true, C), (0, LEFT), "held: once");
        assert_eq!(e.step(0, true, C), (0, 0));
        assert_eq!(e.step(B, true, C), (B, B));
        assert_eq!(e.step(B, false, C), (0, B), "closed with B still down: B stays back");
        assert_eq!(e.step(0, false, C), (0, 0));
        assert_eq!(e.step(B, false, C), (B, 0), "then it is the game's again");
        assert_eq!(e.step(TOUCH, false, (0, TOUCH)), (TOGGLE, TOUCH), "one button alone");
        assert_eq!(e.step(0, false, (0, TOUCH)), (0, 0));
        assert_eq!(e.step(R1 | LEFT, false, (0, 0)).0 & TOGGLE, 0, "off");
    }

    /// How ViceHook answers: at once (its own, and VISE's up to 0.9.7), or as VISE's
    /// since 0.9.8, with what a thread sampled after the question before.
    #[derive(Clone, Copy, Debug)]
    enum Hook {
        AtOnce,
        Sampled { latest: Option<Pad>, at: u64 },
    }

    const HOOKS: [Hook; 2] = [Hook::AtOnce, Hook::Sampled { latest: None, at: 0 }];

    impl Hook {
        fn answer(&mut self, ms: u64, pad: Option<Pad>) -> Option<Pad> {
            match self {
                Hook::AtOnce => pad,
                Hook::Sampled { latest, at } => {
                    let (was, age) = (*latest, ms - *at);
                    if age >= if was.is_some() { 2 } else { 100 } {
                        (*latest, *at) = (pad, ms);
                    }
                    was.filter(|_| age <= 250)
                }
            }
        }
    }

    /// Frames of 30 ms through [`Others`], and how often ViceHook was asked.
    struct Run {
        o: Others,
        hook: Hook,
        ms: u64,
        asked: usize,
    }

    impl Run {
        fn new(hook: Hook) -> Self {
            Run { o: Others::new(), hook, ms: 100_000, asked: 0 }
        }
        fn frame(&mut self, own: Option<Own>, pad: Option<Pad>) -> (u32, u32, bool) {
            self.ms += 30;
            let (asked, hook, ms) = (&mut self.asked, &mut self.hook, self.ms);
            self.o.frame(ms, own, false, C, || {
                *asked += 1;
                hook.answer(ms, pad)
            })
        }
        /// So many frames alike: how often it was asked, and every press told, one by one.
        fn frames(&mut self, n: usize, own: Option<Own>, pad: Option<Pad>) -> (usize, Vec<u32>) {
            let from = self.asked;
            let pressed = (0..n).map(|_| self.frame(own, pad).0).filter(|&p| p != 0).collect();
            (self.asked - from, pressed)
        }
    }

    fn xbox(buttons: u16) -> Option<Pad> {
        Some(Pad { buttons, ..Pad::default() })
    }

    const fn own(held: u32) -> Option<Own> {
        Some(Own { held, kept: 0, shown: 0 })
    }

    const RB: u16 = 0x200;
    const PAD_LEFT: u16 = 4;
    const NOTHING: Vec<u32> = Vec::new();

    #[test]
    fn an_xbox_pad_is_asked_about_every_frame() {
        let _test_lock = crate::test_lock();
        let mut r = Run::new(Hook::AtOnce);
        assert_eq!(r.frame(None, xbox(RB)), (0, 0, false), "held as it is found: no press");
        assert_eq!(r.frame(None, xbox(RB)), (0, R1, false));
        assert_eq!(r.frame(None, xbox(RB | PAD_LEFT)), (TOGGLE, R1 | LEFT, true), "the combination, kept back");
        assert_eq!(r.frame(None, xbox(PAD_LEFT)), (0, LEFT, true));
        assert_eq!(r.frame(None, xbox(0)), (0, 0, false));
        assert_eq!(r.frame(None, xbox(0x4000)), (0, X, false), "X is not the menu's");
        assert_eq!(r.asked, 6);
        for hook in HOOKS {
            let mut r = Run::new(hook);
            r.frames(50, None, xbox(0));
            assert_eq!(r.frames(100, None, xbox(0)), (100, NOTHING), "{hook:?}");
            for _ in 0..3 {
                assert_eq!(r.frames(5, None, xbox(RB)).1, [R1], "{hook:?}");
                assert_eq!(r.frames(5, None, xbox(RB | PAD_LEFT)).1, [TOGGLE], "{hook:?}");
                assert_eq!(r.frames(5, None, xbox(0)).1, NOTHING, "{hook:?}");
            }
            // A slow frame, after which VISE 0.9.8 says once that there is no pad.
            assert_eq!(r.frames(5, None, xbox(RB)).1, [R1]);
            assert_eq!(r.frames(5, None, xbox(RB | PAD_LEFT)).1, [TOGGLE]);
            r.ms += 400;
            assert_eq!(r.frame(None, xbox(RB | PAD_LEFT)), (0, R1 | LEFT, true), "{hook:?}: still held");
            assert_eq!(r.frames(20, None, xbox(RB | PAD_LEFT)), (20, NOTHING), "{hook:?}: once");
        }
    }

    #[test]
    fn without_a_pad_it_is_looked_for_once_a_second() {
        let _test_lock = crate::test_lock();
        for hook in HOOKS {
            let mut r = Run::new(hook);
            let (asked, pressed) = r.frames(1000, None, None);
            assert!((25..=170).contains(&asked) && pressed.is_empty(), "{hook:?}: {asked} in 30 s");
            // Plugged in: found within a second or so, then every frame.
            assert_eq!(r.frames(45, None, xbox(RB)).1, NOTHING);
            assert_eq!(r.frames(3, None, xbox(RB | PAD_LEFT)).1, [TOGGLE], "{hook:?}");
            assert_eq!(r.frames(50, None, xbox(0)), (50, NOTHING));
            // And gone again.
            assert!(r.frames(1000, None, None).0 <= 175, "{hook:?}");
        }
    }

    /// As observed in game: the mod reads the DualSense itself, and VISE 0.9.7 detects no pad.
    #[test]
    fn beside_a_playstation_pad_none_is_seldom_looked_for() {
        let _test_lock = crate::test_lock();
        for hook in HOOKS {
            let mut r = Run::new(hook);
            r.frames(200, own(0), None);
            let asked = r.frames(1000, own(0), None).0;
            assert!((5..=40).contains(&asked), "{hook:?}: {asked} in 30 s");
            // One plugged in is still found, and works the menu.
            r.frames(150, own(0), xbox(0));
            r.frames(45, own(0), xbox(RB));
            assert_eq!(r.frames(5, own(0), xbox(RB | PAD_LEFT)).1, [TOGGLE], "{hook:?}");
        }
    }

    /// The DualSense as VISE sees it through SDL, a frame behind its own reports.
    #[test]
    fn a_playstation_pad_told_by_its_reports_is_not_told_again() {
        let _test_lock = crate::test_lock();
        for (hook, beside) in HOOKS.into_iter().flat_map(|h| [(h, false), (h, true)]) {
            let mut r = Run::new(hook);
            if beside {
                // Another pad was played with just now: asked every frame.
                r.frames(60, own(0), xbox(RB));
                r.frames(5, own(0), xbox(0));
            }
            let from = r.asked;
            let mut late = xbox(0);
            for i in 0..1000u32 {
                let (held, buttons) = match i % 7 {
                    0 | 1 => (R1, RB),
                    2 | 3 => (R1 | LEFT, RB | PAD_LEFT),
                    // Pressed and let go between two frames: only SDL's sample had it held.
                    5 => (0, 0x2000),
                    _ => (0, 0),
                };
                let pulls = [(i % 200) as u8, (i * 3 % 256) as u8];
                let shown = if i % 7 == 5 { B } else { 0 } | if pulls[0] >= 16 { L2 } else { 0 } | if pulls[1] >= 16 { R2 } else { 0 };
                assert_eq!(r.frame(Some(Own { held, kept: 0, shown }), late), (0, 0, false), "{hook:?} {beside} {i}");
                late = Some(Pad { buttons, triggers: pulls, ..Pad::default() });
            }
            let asked = r.asked - from;
            assert!(if beside { asked == 1000 } else { asked <= 70 }, "{hook:?} {beside}: {asked} in 30 s");
        }
    }

    #[test]
    fn what_the_menu_keeps_is_kept_where_vicehook_has_a_pad() {
        let _test_lock = crate::test_lock();
        let kept = Some(Own { held: B, kept: B, shown: B });
        for hook in HOOKS {
            let mut r = Run::new(hook);
            r.frames(100, own(0), xbox(0));
            assert_eq!(r.frame(kept, xbox(0x2000)), (0, 0, true), "{hook:?}");
            assert!((0..100).all(|_| r.frame(kept, xbox(0x2000)) == (0, 0, true)), "{hook:?}: as long as it is held");
            assert_eq!(r.frame(own(0), xbox(0)), (0, 0, false), "{hook:?}");
            let mut r = Run::new(hook);
            r.frames(100, own(0), None);
            assert_eq!(r.frame(kept, None), (0, 0, false), "{hook:?}: it has none, so nothing to keep");
        }
    }

    #[test]
    fn its_reports_stopped_vicehook_is_asked_again() {
        let _test_lock = crate::test_lock();
        for hook in HOOKS {
            for beside in [false, true] {
                let mut r = Run::new(hook);
                if beside {
                    r.frames(60, own(0), xbox(RB));
                }
                r.frames(100, own(R1 | LEFT), xbox(RB | PAD_LEFT));
                assert_eq!(r.frames(20, None, xbox(RB | PAD_LEFT)).1, NOTHING, "{hook:?}: held already, not the combination again");
                assert_eq!(r.frames(5, None, xbox(RB)).1, NOTHING);
                assert_eq!(r.frames(5, None, xbox(RB | PAD_LEFT)).1, [TOGGLE], "{hook:?}");
                // They come again, the same buttons held.
                assert_eq!(r.frames(50, own(R1 | LEFT), xbox(RB | PAD_LEFT)).1, NOTHING, "{hook:?}");
            }
        }
    }

    #[test]
    fn another_pad_beside_a_playstation_one_works_the_menu() {
        let _test_lock = crate::test_lock();
        for hook in HOOKS {
            let mut r = Run::new(hook);
            r.frames(100, own(0), xbox(0));
            // RB held on it for a little over a second, then left.
            assert_eq!(r.frames(45, own(0), xbox(RB)).1, NOTHING);
            assert_eq!(r.frames(5, own(0), xbox(RB | PAD_LEFT)).1, [TOGGLE], "{hook:?}");
            // The PlayStation pad's own presses in between are not told from here.
            assert_eq!(r.frames(5, own(A), xbox(0x1000)).1, NOTHING, "{hook:?}");
            assert_eq!(r.frames(5, own(0), xbox(0)).1, NOTHING);
            assert_eq!(r.frames(5, own(0), xbox(0x1000)).1, [A], "{hook:?}: the other's is");
            // Every frame for a minute after it was last used, then once a second.
            assert_eq!(r.frames(1980, own(0), xbox(0)).0, 1980, "{hook:?}");
            r.frames(30, own(0), xbox(0));
            assert!(r.frames(1000, own(0), xbox(0)).0 <= 70, "{hook:?}");
            // Driving with it: its trigger, the PlayStation pad's not pulled.
            let gas = Some(Pad { triggers: [0, 200], ..Pad::default() });
            r.frames(45, own(0), gas);
            assert_eq!(r.frames(100, own(0), gas).0, 100, "{hook:?}");
            // Quick taps, two frames each, keep it known for longer than that minute.
            r.frames(45, own(0), xbox(0x2000));
            for i in 0..1200 {
                assert_eq!(r.frames(2, own(0), xbox(0x1000)).1.len() + r.frames(2, own(0), xbox(0)).1.len(), 1, "{hook:?} {i}");
            }
            // One frame of difference is not another pad.
            let mut r = Run::new(hook);
            for _ in 0..300 {
                r.frame(own(0), xbox(RB));
                r.frame(own(0), xbox(0));
                r.frame(own(0), xbox(0));
            }
            assert!(r.asked < 100, "{hook:?}: {}", r.asked);
        }
    }

    /// Through [`poll`] itself, with a ViceHook that counts.
    #[test]
    fn poll_leaves_vicehook_alone_while_the_reports_come() {
        let _test_lock = crate::test_lock();
        static ASKED: AtomicU32 = AtomicU32::new(0);
        unsafe extern "C" fn counts(pad: *mut Pad) -> i32 {
            ASKED.fetch_add(1, Relaxed);
            unsafe { *pad = Pad { buttons: RB, ..Pad::default() } };
            1
        }
        let api = crate::vh::fake::with_pad(counts);
        set(false, C);
        SEEN.store(0, Relaxed);
        // Another test may have found no pad just now: then the next look is in a second.
        for _ in 0..300 {
            poll(&api);
            if ASKED.load(Relaxed) != 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        ASKED.store(0, Relaxed);
        for _ in 0..50 {
            poll(&api);
        }
        assert_eq!(ASKED.swap(0, Relaxed), 50, "no reports: every frame");
        PRESSED.store(0, Relaxed);
        let mut e = Edges::default();
        let mut r = vec![0u8; 64];
        (r[0], r[8], r[9]) = (1, 8, 0x02);
        on_report(0x0CE6, &mut r, &mut e, true, 1);
        for _ in 0..50 {
            assert_eq!(poll(&api).1, R1);
        }
        assert!(ASKED.swap(0, Relaxed) <= 1, "the reports come");
        PRESSED.store(0, Relaxed);
        // The combination on the pad: told once, by its report.
        (r[8], r[9]) = (6, 0x02);
        on_report(0x0CE6, &mut r, &mut e, true, 1);
        assert_eq!(poll(&api), (TOGGLE, R1 | LEFT));
        assert_eq!(poll(&api), (0, R1 | LEFT));
        (r[8], r[9]) = (8, 0);
        on_report(0x0CE6, &mut r, &mut e, true, 1);
        assert_eq!(poll(&api), (0, 0));
        SEEN.store(0, Relaxed);
    }

    /// While the menu waits for buttons to give to a swipe, none of them reaches the game: how far
    /// the triggers are neither.
    #[test]
    fn all_buttons_are_kept_while_the_menu_waits_for_one() {
        let _test_lock = crate::test_lock();
        crate::swipe::forget_fingers();
        crate::settings::reset();
        set(true, C);
        keep_all(true);
        let mut e = Edges::default();
        let mut r = vec![0u8; 64];
        (r[0], r[5], r[6], r[8], r[9], r[10], r[33], r[37]) = (1, 200, 180, 0x40 | 8, 0x01 | 0x04 | 0x08 | 0x20, 0x02, 0x80, 0x80);
        let held = read_buttons(&r[8..]);
        assert_eq!(held, B | L1 | L2 | R2 | OPTIONS | TOUCH);
        let pressed = r.clone();
        on_report(0x0DF2, &mut r, &mut e, true, 1);
        assert_eq!((read_buttons(&r[8..]), r[5], r[6], HELD.load(Relaxed)), (0, 0, 0, held));
        // It waits no more: what is still down stays back until it is let go.
        keep_all(false);
        set(false, C);
        let mut r = pressed.clone();
        on_report(0x0DF2, &mut r, &mut e, true, 1);
        assert_eq!((read_buttons(&r[8..]), r[5]), (0, 0));
        let mut r = vec![0u8; 64];
        (r[0], r[8], r[33], r[37]) = (1, 8, 0x80, 0x80);
        on_report(0x0DF2, &mut r, &mut e, true, 1);
        let mut r = pressed.clone();
        on_report(0x0DF2, &mut r, &mut e, true, 1);
        assert_eq!(r, pressed, "then all of it is the game's");
        PRESSED.store(0, Relaxed);
        SHOWN.store(0, Relaxed);
        SEEN.store(0, Relaxed);
        crate::swipe::forget_fingers();
    }

    #[test]
    fn a_swipes_buttons_are_put_in() {
        let _test_lock = crate::test_lock();
        for (id, len, at) in [(0x01u8, 64usize, 8usize), (0x31, 78, 9)] {
            let mut empty = vec![0u8; len];
            (empty[0], empty[at]) = (id, 8);
            for add in [UP, DOWN, LEFT, RIGHT, A, B, X, Y, L1, R1, L3, R3, SHARE, OPTIONS, TOUCH, L2, R2, RIGHT | R1, L3 | R3, L2 | X, UP | RIGHT | A] {
                let mut r = empty.clone();
                put_in(&mut r, at, add);
                assert_eq!(read_buttons(&r[at..]), add);
                assert_eq!([r[at - 3], r[at - 2]], [add & L2, add & R2].map(|b| if b != 0 { 255 } else { 0 }), "how far they are");
                assert!(r.iter().zip(&empty).enumerate().all(|(i, (a, b))| (at - 3..at + 3).contains(&i) || a == b));
            }
            // Beside what is held; up goes before down, and left before right.
            for (held, add, both) in [(A | L1, R1, A | L1 | R1), (LEFT, UP, LEFT | UP), (DOWN, UP, UP), (RIGHT | DOWN, LEFT, LEFT | DOWN), (UP | RIGHT, RIGHT, UP | RIGHT)] {
                let mut r = empty.clone();
                put_in(&mut r, at, held);
                put_in(&mut r, at, add);
                assert_eq!(read_buttons(&r[at..]), both, "{held:#x} {add:#x}");
            }
        }
    }

    /// A whole swipe through the layer's reports: the finger is gone from them, the button in; the
    /// mod's own menu sees nothing of it, the triggers see L1.
    #[test]
    fn a_swipe_goes_to_the_game_only() {
        let _test_lock = crate::test_lock();
        crate::swipe::forget_fingers();
        crate::settings::reset();
        crate::settings::read_for_tests("swipe_up = L1\r\n");
        set(false, C);
        PRESSED.store(0, Relaxed);
        SHOWN.store(0, Relaxed);
        let mut e = Edges::default();
        let mut game = 0;
        for t in 0..60i32 {
            let y = 700 - t * 8;
            let mut r = vec![0u8; 64];
            (r[0], r[8], r[33], r[34], r[35], r[36], r[37]) = (1, 8, 1, 0xC0, 0x03 | (y << 4) as u8, (y >> 4) as u8, 0x80);
            on_report(0x0DF2, &mut r, &mut e, true, 77);
            assert_eq!(r[33], 0x81, "no finger there for the layer");
            game |= read_buttons(&r[8..]);
        }
        assert_eq!((game, HELD.load(Relaxed), L1_HELD.load(Relaxed)), (L1, L1, true));
        assert_eq!((PRESSED.load(Relaxed), e.last), (0, 0));
        // Lifted: a moment later the button is up.
        for _ in 0..40 {
            let mut r = vec![0u8; 64];
            (r[0], r[8], r[33], r[37]) = (1, 8, 0x81, 0x80);
            on_report(0x0DF2, &mut r, &mut e, true, 77);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!((HELD.load(Relaxed), L1_HELD.load(Relaxed)), (0, false));
        crate::swipe::forget_fingers();
        crate::settings::reset();
        SHOWN.store(0, Relaxed);
        SEEN.store(0, Relaxed);
    }

    #[test]
    fn dualsense_reports_are_read_and_cleaned() {
        let _test_lock = crate::test_lock();
        set(true, C);
        for (id, len, at) in [(0x01u8, 64usize, 8usize), (0x31, 78, 9)] {
            let mut r = vec![0xAAu8; len];
            r[0] = id;
            r[at] = 0x20 | 0x80 | 3; // cross, triangle, right and down
            r[at + 1] = 0x02; // R1
            r[at + 2] = 0;
            let before = r.clone();
            assert_eq!(read_buttons(&r[at..]), A | Y | RIGHT | DOWN | R1);
            on_report(0x0DF2, &mut r, &mut Edges::default(), true, 1);
            assert_eq!((r[at], r[at + 1]), (0x80 | 8, 0x02), "only the menu's buttons go");
            assert!(r.iter().zip(&before).enumerate().all(|(i, (a, b))| i == at || a == b));
        }
        set(false, C);
        let mut r = vec![0u8; 64];
        r[0] = 1;
        r[8] = 0x40 | 6;
        let before = r.clone();
        on_report(0x0CE6, &mut r, &mut Edges::default(), true, 1);
        assert_eq!(r, before, "closed: the report is not touched");
        // A combination of other buttons is kept back too.
        set(false, (L1, TOUCH));
        let mut e = Edges::default();
        (r[8], r[9], r[10]) = (8, 0x01, 0);
        on_report(0x0CE6, &mut r, &mut e, true, 1);
        (r[9], r[10]) = (0x01, 0x03);
        on_report(0x0CE6, &mut r, &mut e, true, 1);
        assert_eq!((r[8], r[9], r[10]), (8, 0x01, 0x01));
        assert_eq!(buttons_at(0x0CE6, &[0x02; 64]), None);
        assert_eq!(buttons_at(0x0CE6, &[0x31, 0]), None);
        // What it says of its triggers (USB: bytes 42, 43 and 48; one further over Bluetooth):
        // R2 a resistance that the finger pushes against, L2 a vibration.
        for (id, len, more) in [(0x01u8, 64usize, 0), (0x31, 78, 1)] {
            let mut r = vec![0u8; len];
            (r[0], r[42 + more], r[43 + more], r[48 + more]) = (id, 0x19, 0x20, 0x31);
            on_report(0x0DF2, &mut r, &mut Edges::default(), true, 1);
            assert_eq!((plays(5000), plays_raw()), (Some([(3, 2), (1, 1)]), 0x20_1931));
        }
    }
}

#[cfg(test)]
mod linux_tests {
    use super::*;

    #[test]
    fn usb_and_bluetooth_input_reports_are_read() {
        let _test_lock = crate::test_lock();
        for (id, length, at) in [(0x01u8, 64usize, 8usize), (0x31, 78, 9)] {
            let mut r = vec![0u8; length];
            r[0] = id;
            (r[at - 3], r[at - 2]) = (200, 100);
            (r[at], r[at + 1]) = (0x28, 0x01); // no direction, cross, L1
            r[at + 34..at + 36].copy_from_slice(&[0x12, 0x34]);
            r[at + 40] = 0x21;
            // Two fingers: id 5 at (0x234, 0x156), and none.
            r[at + 25..at + 33].copy_from_slice(&[5, 0x34, 0x62, 0x15, 0x80, 0, 0, 0]);
            assert_eq!(buttons_at(0x0CE6, &r), Some(at));
            assert_eq!(read_buttons_of(0x0CE6, &r), Some(A | L1));
            on_report(0x0CE6, &mut r, &mut Edges::default(), true, 0);
            assert_eq!(for_triggers(), (true, [200, 100]));
            assert_eq!(plays_raw(), 0x34_12_21);
            assert_eq!(&r[at + 25..at + 29], &[5, 0x34, 0x62, 0x15]);
        }
    }

    #[test]
    fn swipes_are_put_into_the_hosts_pad_and_menu_buttons_kept() {
        let _test_lock = crate::test_lock();
        let mut pad = pv::Pad::default();
        assert_eq!(give(&mut pad, RIGHT | R1 | R2, 0, false), 0);
        assert_eq!((pad.buttons, pad.right_trigger, pad.left_trigger), (pv::PAD_DPAD_RIGHT | pv::PAD_RIGHT_SHOULDER, 1.0, 0.0));
        let kept = give(&mut pv::Pad::default(), 0, OPTIONS, true);
        assert_eq!(kept, host_bits(NAV | OPTIONS));
        assert_ne!(kept & pv::PAD_A, 0);
    }

    #[test]
    fn weapon_trigger_gate_holds_r2_until_bump_breaks() {
        let _test_lock = crate::test_lock();
        // Before wall (status 0) and pushing against wall (status 1): R2 is held at 0.0.
        for status in [0u8, 1] {
            let mut pad = pv::Pad { right_trigger: 0.65, ..pv::Pad::default() };
            assert!(gate_weapon_trigger(&mut pad, 0, true, 165, Some([(1, 1), (2, status)])));
            assert_eq!(pad.right_trigger, 0.0, "status {status} should hold R2");
        }
        // Broken over the bump (status 2): R2 passes through immediately.
        let mut pad = pv::Pad { right_trigger: 0.72, ..pv::Pad::default() };
        assert!(!gate_weapon_trigger(&mut pad, 0, true, 184, Some([(1, 1), (2, 2)])));
        assert_eq!(pad.right_trigger, 0.72);
        // Fail-open cases: vibration (kind 3), off (kind 0), stale/None plays, not a weapon,
        // swipe-injected R2, another pad pulling RT while DualSense sits at rest (ds_r2 <= 5),
        // or bottomed-out fail-safe (>= 0.95).
        for (rt, put, weapon, ds_r2, plays) in [
            (0.65, 0, true, 165, Some([(1, 1), (3, 1)])),
            (0.65, 0, true, 165, Some([(0, 0), (0, 0)])),
            (0.65, 0, true, 165, None),
            (0.65, 0, false, 165, Some([(1, 1), (2, 1)])),
            (0.65, R2, true, 165, Some([(1, 1), (2, 1)])),
            (0.65, 0, true, 0, Some([(1, 1), (2, 0)])),
            (0.96, 0, true, 245, Some([(1, 1), (2, 1)])),
        ] {
            let mut pad = pv::Pad { right_trigger: rt, ..pv::Pad::default() };
            assert!(!gate_weapon_trigger(&mut pad, put, weapon, ds_r2, plays));
            assert_eq!(pad.right_trigger, rt);
        }
    }
}
