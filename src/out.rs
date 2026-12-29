//! The way to the pad. The layer keeps writing its own reports; in them only
//! the trigger effects are changed. When the triggers are to change and the
//! layer has nothing to say, its last report is sent again with the new ones.
#![allow(dead_code)] // Parts serve a launcher's reports, which Linux has not: the tests use them.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicUsize, Ordering::*};
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

use crate::feel::{self, Bytes, FREE};
use crate::light::{self, Pedal};

const R2: u8 = 4;
const L2: u8 = 8;
/// A report's second flags: it sets the player lights.
const LEDS: u8 = 0x10;
/// The longest report to a DualSense (Bluetooth).
const LONGEST: usize = 547;

fn crc32(parts: &[&[u8]]) -> u32 {
    let mut crc = !0u32;
    for byte in parts.iter().flat_map(|p| p.iter()) {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

/// Where the part USB and Bluetooth share starts in a report that has the triggers.
fn common(r: &[u8]) -> Option<usize> {
    match (*r.first()?, r.len()) {
        (0x02, 33..=LONGEST) => Some(1),
        (0x31, 78..=LONGEST) => Some(3),
        _ => None,
    }
}

/// L2's and R2's effect in a report, where it sets one.
fn triggers(r: &[u8], c: usize) -> [Option<Bytes>; 2] {
    let get = |flag, at: usize| (r[c] & flag != 0).then(|| r[c + at..c + at + 11].try_into().unwrap());
    [get(L2, 21), get(R2, 10)]
}

fn set(r: &mut [u8], c: usize, to: [Option<Bytes>; 2]) {
    for (bytes, flag, at) in [(to[0], L2, 21), (to[1], R2, 10)] {
        if let Some(b) = bytes {
            r[c] |= flag;
            r[c + at..c + at + 11].copy_from_slice(&b);
        }
    }
    seal(r, c);
}

/// A Bluetooth report's checksum, after it was changed.
fn seal(r: &mut [u8], c: usize) {
    if c == 3 {
        let crc = crc32(&[&[0xA2], &r[..74]]);
        r[74..78].copy_from_slice(&crc.to_le_bytes());
    }
}

/// The light bar colour report `r` sets, if it sets one.
fn light_of(r: &[u8], c: usize) -> Option<[u8; 3]> {
    (r.len() >= c + 47 && r[c + 1] & 0x04 != 0).then(|| r[c + 44..c + 47].try_into().unwrap())
}

/// The player lights in a report long enough for them.
/// Their brightness ([`light::LEVEL`]) only where `level`: it stays on the pad until told anew.
fn put_leds(r: &mut [u8], c: usize, leds: u8, level: bool) {
    if r.len() >= c + 47 {
        r[c + 1] |= LEDS;
        r[c + 43] = leds & 0x3F;
        if level {
            r[c + 38] |= 0x01;
            r[c + 42] = leds >> light::LEVEL;
        }
        seal(r, c);
    }
}

/// The flags of the ordinary rumble in a report: the first ones, and the newer firmware's.
const RUMBLE: [u8; 2] = [0x03, 0x04];

/// Whether report `r` has the pad play its ordinary rumble: then it plays no haptics.
fn rumbles(r: &[u8], c: usize) -> bool {
    r[c] & RUMBLE[0] != 0 || r.get(c + 38).is_some_and(|f| f & RUMBLE[1] != 0)
}

/// The strengths report `r` gives the heavy left motor and the light right one, 0 to 1.
fn motors(r: &[u8], c: usize) -> [f32; 2] {
    let newer = r.get(c + 38).is_some_and(|f| f & RUMBLE[1] != 0);
    if !newer && r[c] & 0x01 == 0 {
        return [0.0; 2];
    }
    [r[c + 3], r[c + 2]].map(|m| f32::from(m) / 255.0)
}

/// Takes the ordinary rumble out of report `r`.
fn hush(r: &mut [u8], c: usize) {
    r[c] &= !RUMBLE[0];
    (r[c + 2], r[c + 3]) = (0, 0);
    if let Some(flags) = r.get_mut(c + 38) {
        *flags &= !RUMBLE[1];
    }
    seal(r, c);
}

/// A report's flag for how loud the pad's own speaker is, where that stands, and as loud as it goes
/// (below 0x3D it is silent).
const SPEAKER: u8 = 0x20;
const LOUD: usize = 5;
const LOUDEST: u8 = 0x64;

fn put_speaker(r: &mut [u8], c: usize, loud: u8) {
    r[c] |= SPEAKER;
    r[c + LOUD] = loud;
    seal(r, c);
}

/// Another colour in a report that sets one; nothing else of it changes.
fn put_light(r: &mut [u8], c: usize, rgb: [u8; 3]) {
    r[c + 44..c + 47].copy_from_slice(&rgb);
    seal(r, c);
}

/// The blink while a pedal is held full.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Blink {
    pedal: Pedal,
    /// In its dark half; how dark (as [`light::shade`]).
    dark: bool,
    level: u8,
    /// Its own colour, taken over in the dark; None: what is shown without it.
    lit: Option<[u8; 3]>,
}

/// What a report is made by, read once for it (tests give their own).
#[derive(Clone, Copy)]
struct By {
    at: Instant,
    now: feel::Now,
    /// What the title wants of the triggers, the layer's muting aside.
    want: [Option<Bytes>; 2],
    /// `full_pedal_light`, and the other mod that has the light bar.
    level: u8,
    owner: Option<&'static str>,
    /// The pedals' travel was read from the pad just now: else it is old, and nothing blinks.
    fresh: bool,
    /// The engine's speed, for the light bar (`rpm_light`).
    rev: Option<light::Rev>,
    look: light::Look,
    /// In a boat or in the air, by the throttle or as a beacon (its other choices are in `rev`).
    craft: Option<light::Craft>,
    /// The police, the flashlight, low health.
    seen: crate::watch::Seen,
    /// The light bar colour in water, if the player is in it, and whether the player is under water.
    water: Option<([u8; 3], bool)>,
    /// What the pad itself says its L2 and R2 play (see [`crate::pad::plays`]).
    plays: Option<[u8; 2]>,
    /// The player lights show the stars: none, all off (a player's number looks like one).
    starry: bool,
    /// The haptics play (haptics.rs), the rumble with them: none of it is asked of the pad.
    haptics: bool,
    /// The pad's speaker is to be silent: its sound output is open for the haptics.
    shut: bool,
}

/// What the pad has to say of an effect it was sent: its kind; None: not one of ours.
fn kind_of(effect: &Bytes) -> Option<u8> {
    match effect[0] {
        0x05 => Some(0),
        0x21 => Some(1),
        0x25 => Some(2),
        0x26 => Some(3),
        _ => None,
    }
}

/// Whether the pad still has our triggers, by its own word (see [`Out::listen`]).
struct Word {
    /// When it was last sent them.
    put: Option<Instant>,
    /// It has said since that it plays them, L2 and R2.
    heard: [bool; 2],
    /// How often it was right about each kind: only a word that proved right counts.
    right: [[u8; 4]; 2],
    /// They were sent again so often, and it has not said since that it plays them.
    vain: [u8; 2],
    /// Somebody let them go: again at once.
    gone: bool,
}

/// Neither trigger's effect, so that it is due again.
const GONE: Bytes = [!0; 11];
/// How often a trigger had lost ours.
static LOST: AtomicU32 = AtomicU32::new(0);

impl By {
    fn live(at: Instant) -> By {
        let now = crate::now();
        let want = feel::wanted(&now, crate::settings::style(), crate::settings::options());
        let engine = crate::telemetry::engine();
        let (flown, craft) = light::craft(&now, engine, crate::ride::speed_share(), crate::settings::craft_light(&now));
        let rev = light::rev(&now, engine, crate::settings::rpm_light()).or(flown);
        let seen = crate::watch::now();
        By { at, now, want, level: crate::settings::pedal_light(), owner: owner(), fresh: crate::pad::pulls_fresh(500), rev, look: crate::settings::light_look(), craft, seen, water: crate::settings::water_light(&now, seen.water), plays: crate::pad::plays(100).map(|p| p.map(|(kind, _)| kind)), starry: crate::settings::stars(), haptics: crate::haptics::plays(), shut: crate::haptics::shuts() }
    }
}

struct Out {
    /// The layer's handle, and one of our own to the same pad.
    layer: usize,
    own: usize,
    last: Vec<u8>,
    /// Handles done with: only the sending thread closes them, so none it uses goes.
    old: Vec<usize>,
    /// What the layer itself last asked of L2 and R2, and what the pad has.
    asked: [Bytes; 2],
    has: [Option<Bytes>; 2],
    /// The layer let go of the triggers on its own (it ends, or is muted).
    muted: bool,
    /// Since when the pad has not had what it is to have.
    late: Option<Instant>,
    word: Word,
    pid: u16,
    /// The pad is known only from what the layer reads: it has written nothing yet.
    silent: bool,
    /// Such a handle that could not be written to.
    refused: usize,
    /// The layer's last light bar colour, and the one the pad last got: kept over a new
    /// handle, so the layer's colour comes back on it.
    theirs: Option<[u8; 3]>,
    /// That colour is only taken for theirs: the layer has set none (VODKA mostly).
    assumed: bool,
    /// The bar was taken over from the pad itself, which holds it until a first report does.
    set_up: bool,
    shown: Option<[u8; 3]>,
    /// The pad may not have `shown` (a new handle, a report it did not take): due again.
    redo: bool,
    blink: Option<Blink>,
    /// The engine speed whose colour is shown, and since when.
    tint: Option<(f32, Instant)>,
    /// The steady light near the redline of a vehicle without gears, and since when.
    flat: Option<(bool, Instant)>,
    /// The pedal held full.
    full: Option<Pedal>,
    /// How far L2 and R2 are pulled for the light, and when; which of them is shown, and
    /// since when. The beacon: since when, and its flashes.
    throttle: ([f32; 2], Option<Instant>),
    side: (usize, Option<Instant>),
    beacon: Option<(Instant, u64)>,
    /// When the blink last changed the colour (see [`light::APART`]).
    changed: Option<Instant>,
    /// What is shown instead of the driving, since when, and whether in its second half.
    alert: Option<(light::Alert, Instant, bool)>,
    /// What was shown before it.
    under: Option<[u8; 3]>,
    /// One waits to be shown (see [`light::APART`]), the driving's colour still on.
    waits: bool,
    /// The player lights as the layer last set them (0: never), ours while the pad has
    /// them, and since when the stars are shown so.
    leds_theirs: u8,
    leds: Option<u8>,
    /// Their brightness was ever told, or is not the full one: from then on it goes with them.
    dims: bool,
    stars: Option<(u8, bool, Instant)>,
    /// The colour last chosen for the bar, and whether no effect had anything to show.
    chosen: Option<[u8; 3]>,
    idle: bool,
    /// The bar without an effect, now: the default colour, None where it is the layer's own.
    bare: Option<[u8; 3]>,
    /// How much of the default colour a storm leaves (see [`light::calm`]), and when.
    calm: (f32, Option<Instant>),
    /// How much of the water's colour there is, and which it is (see [`By::water`]).
    wet: f32,
    water: ([u8; 3], bool),
    /// The last guard before the pad (see [`light::Turns`]), and when the bar was last to
    /// have a colour of ours.
    turns: light::Turns,
    mine: Option<Instant>,
    /// The end's own report went to the pad.
    bye: bool,
    /// The pad may play the ordinary rumble: its last report asked for it, or is not known.
    rumbling: bool,
    /// The launcher's rumble was taken out of what the pad got: it is due once the haptics end.
    hushed: bool,
    /// The pad's speaker is shut by us; how loud the launcher last had it (None: it never said).
    shut: bool,
    speaker: Option<u8>,
}

impl Out {
    const fn new() -> Out {
        Out {
            layer: 0,
            own: 0,
            last: Vec::new(),
            old: Vec::new(),
            asked: [FREE; 2],
            has: [None; 2],
            muted: false,
            late: None,
            word: Word { put: None, heard: [false; 2], right: [[0; 4]; 2], vain: [0; 2], gone: false },
            pid: 0,
            silent: false,
            refused: 0,
            theirs: None,
            assumed: false,
            set_up: false,
            shown: None,
            redo: false,
            blink: None,
            tint: None,
            flat: None,
            full: None,
            throttle: ([0.0; 2], None),
            side: (1, None),
            beacon: None,
            changed: None,
            alert: None,
            under: None,
            waits: false,
            leds_theirs: 0,
            dims: false,
            leds: None,
            stars: None,
            chosen: None,
            idle: false,
            bare: None,
            calm: (1.0, None),
            wet: 0.0,
            water: ([0; 3], false),
            turns: light::Turns::NEW,
            mine: None,
            bye: false,
            rumbling: true,
            hushed: false,
            shut: false,
            speaker: None,
        }
    }
}

static OUT: Mutex<Out> = Mutex::new(Out::new());
/// The program ends: nothing is changed or sent any more. Set with the lock held, where
/// it can be had, so nothing made under it before is sent after the end's own report.
static ENDED: AtomicBool = AtomicBool::new(false);
/// Reports made with the lock held that are not yet with the pad: ours, and the layer's
/// that are written without the lock. While there are, the end's report may come
/// before them, and the sending thread sends it again after them, as it ends.
static FLYING: AtomicU32 = AtomicU32::new(0);
static CHANGED: AtomicBool = AtomicBool::new(false);
/// For the log: the layer's reports changed and our own sent.
static COUNTS: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];
/// How often the layer let go of both triggers on its own while the title wanted
/// something, and ours waited for it (for the 30 s line).
static MUTES: AtomicU32 = AtomicU32::new(0);
/// Another mod that has the light bar: 1 DualSense PS5, 2 DualSense+ (looked for by
/// the sending thread, once a second).
static OWNER: AtomicU8 = AtomicU8::new(0);
/// Said once in the log: 1 the layer's first colour, 2 none from it yet, 4 another mod
/// has the bar, 8 the layer's colour is black.
static SAID: AtomicU8 = AtomicU8::new(0);

fn say_once(bit: u8) -> bool {
    SAID.fetch_or(bit, Relaxed) & bit == 0
}

fn owner() -> Option<&'static str> {
    match OWNER.load(Relaxed) {
        1 => light::owner(Some(1), false),
        2 => light::owner(None, true),
        _ => None,
    }
}

/// Which other mod has the light bar now (see [`OWNER`]).
fn look_for_owner() -> u8 {
    // The other light bar mods were Windows modules; none are looked for here.
    match light::owner(None, false) {
        Some("DualSense PS5") => 1,
        Some(_) => 2,
        None => 0,
    }
}

fn lock() -> MutexGuard<'static, Out> {
    OUT.lock().unwrap_or_else(|e| e.into_inner())
}

/// The lock, if it comes within about a millisecond: for the script thread, which must
/// not wait, and for the program's end, where a thread may have gone holding it.
fn lock_soon() -> Option<MutexGuard<'static, Out>> {
    let start = Instant::now();
    loop {
        match OUT.try_lock() {
            Ok(out) => return Some(out),
            Err(TryLockError::Poisoned(e)) => return Some(e.into_inner()),
            Err(TryLockError::WouldBlock) if start.elapsed() < Duration::from_millis(1) => std::thread::yield_now(),
            Err(TryLockError::WouldBlock) => return None,
        }
    }
}

/// The title asked something new of a trigger.
pub(crate) fn title_changed() {
    CHANGED.store(true, Release);
    wake();
}

impl Out {
    /// What the title wants of the triggers (`want`), unless the layer let go of them.
    fn wanted(&mut self, want: [Option<Bytes>; 2]) -> [Option<Bytes>; 2] {
        if CHANGED.swap(false, AcqRel) {
            self.muted = false;
        }
        if self.muted {
            return [None; 2];
        }
        want
    }

    /// What goes in the place of the layer's report `r`.
    fn take(&mut self, r: &mut [u8], c: usize, by: &By) {
        let layer = triggers(r, c);
        // Both let go although the title still wants something.
        let now = &by.now;
        let title = now.titles.iter().flatten().any(|t| *t != crate::trigger::Trigger::Off);
        CHANGED.store(false, Release);
        if layer == [Some(FREE); 2] && title && !now.wheel {
            if !self.muted {
                MUTES.fetch_add(1, Relaxed);
            }
            self.muted = true;
        } else if layer.iter().flatten().any(|b| *b != FREE) || !title {
            self.muted = false;
        }
        for i in 0..2 {
            if let Some(b) = layer[i] {
                self.asked[i] = b;
            }
        }
        self.silent = false;
        self.last.clear();
        self.last.extend_from_slice(r);
        crate::haptics::motors(motors(r, c));
        if r[c] & SPEAKER != 0 {
            self.speaker = Some(r[c + LOUD]);
        }
        let want = self.wanted(by.want);
        let to = std::array::from_fn(|i| match want[i] {
            Some(b) => Some(b),
            // The layer's own again, once ours has been on the pad.
            None => (layer[i].is_none() && self.has[i].is_some_and(|h| h != self.asked[i])).then_some(self.asked[i]),
        });
        if to != [None; 2] {
            set(r, c, to);
            COUNTS[0].fetch_add(1, Relaxed);
        }
        for i in 0..2 {
            self.has[i] = to[i].or(layer[i]).or(self.has[i]);
        }
        if to != [None; 2] || layer != [None; 2] {
            (self.word.put, self.word.heard, self.word.gone) = (Some(by.at), [false; 2], false);
        }
        // Its colour first: the blink is in it.
        if let Some(rgb) = light_of(r, c) {
            self.note(rgb);
        }
        let blink = self.blinking(by);
        self.light_in(r, c, blink, by.at);
        let (lights, level) = if r.len() >= c + 47 { (r[c + 1] & LEDS != 0, r[c + 38] & 0x01 != 0) } else { (false, false) };
        // Above 2 it is no brightness.
        if level && r[c + 42] < 3 {
            self.leds_theirs = self.leds_theirs & 0x3F | r[c + 42] << light::LEVEL;
            // Theirs is not the full one (LarpMoreBetter's): the stars have their own then.
            self.dims |= r[c + 42] != 0;
        }
        if lights {
            self.leds_theirs = self.leds_theirs & !0x3F | r[c + 43] & 0x3F;
        }
        // Its brightness alone would undo ours: with the lights then.
        if lights || level && self.dims && self.leds.is_some() {
            self.leds = self.starry(by);
            // The layer's own lights again where ours are gone; its brightness is not in it.
            if let Some(leds) = self.leds.or(self.dims.then_some(self.leds_theirs)) {
                put_leds(r, c, leds, self.dims);
            }
        }
        self.haptics_in(r, c, by);
    }

    /// What the haptics need of a report `r` that goes to the pad now: no ordinary rumble while they
    /// play, and the speaker shut where it has to be.
    fn haptics_in(&mut self, r: &mut [u8], c: usize, by: &By) {
        self.hushed = by.haptics && rumbles(r, c);
        if self.hushed {
            hush(r, c);
        }
        self.rumbling = rumbles(r, c);
        if by.shut && (!self.shut || r[c] & SPEAKER != 0) {
            put_speaker(r, c, 0);
        } else if self.shut && !by.shut && r[c] & SPEAKER == 0 {
            put_speaker(r, c, self.speaker.unwrap_or(LOUDEST));
        }
        self.shut = by.shut;
    }

    /// Whether the pad has to be told: no rumble any more, as the haptics play now, or the launcher's
    /// again, as they have ended; and the speaker likewise.
    fn haptics_due(&self, by: &By) -> bool {
        let Some(c) = common(&self.last) else { return false };
        by.shut != self.shut || if by.haptics { self.rumbling } else { self.hushed && motors(&self.last, c) != [0.0; 2] }
    }

    /// The player lights as `by` has them; None: the layer's own.
    fn starry(&mut self, by: &By) -> Option<u8> {
        let seen = by.seen;
        if self.own == 0 || by.owner.is_some() || by.now.paused || seen.stars == 0 {
            self.stars = None;
            return (self.own != 0 && by.owner.is_none() && by.starry).then_some(0x20);
        }
        let since = match self.stars {
            Some((n, lost, since)) if (n, lost) == (seen.stars, seen.lost) => since,
            _ => by.at,
        };
        self.stars = Some((seen.stars, seen.lost, since));
        // The pad keeps a level until it is told another one, also from a game that crashed.
        self.dims = true;
        Some(light::stars(seen.stars, seen.lost, by.at.saturating_duration_since(since)) | seen.dim << light::LEVEL)
    }

    /// The player lights a report of our own must carry, as [`Out::light_due`].
    fn leds_due(&self, ours: Option<u8>) -> Option<u8> {
        match ours {
            Some(leds) => (self.leds != Some(leds)).then_some(leds),
            None => self.leds.map(|_| self.leds_theirs),
        }
    }

    /// The layer's light bar colour.
    fn note(&mut self, rgb: [u8; 3]) {
        if (self.theirs.is_none() || self.assumed) && say_once(1) {
            tracing::info!("light bar: the layer's colour is {}, {}, {}", rgb[0], rgb[1], rgb[2]);
        }
        (self.theirs, self.assumed) = (Some(rgb), false);
    }

    /// The light bar's colour as `by` has it (None: the layer's own): that of the first
    /// effect, in the player's order, that has something to show, as bright as is chosen.
    fn blinking(&mut self, by: &By) -> Option<[u8; 3]> {
        let ours = self.own != 0 && by.owner.is_none();
        let base = self.base(by, ours);
        self.bare = base;
        if self.idle {
            // What comes now begins from the default colour as it is by now: a lightning
            // fades into the dark that the storm leaves, not into what was there before.
            self.chosen = base;
        }
        let effect = self.choose(by);
        self.idle = effect.is_none();
        self.chosen = effect.or(base);
        let dimmed = ours && by.look.bright < 100;
        if dimmed && self.theirs.is_none() {
            (self.theirs, self.assumed) = (Some(light::DEFAULT), true);
        }
        // Dimmed on the way out only: everything here goes by the colours as they are.
        let out = match self.chosen.or(self.theirs.filter(|_| dimmed)) {
            Some(rgb) if dimmed => Some(light::dim(rgb, by.look.bright)),
            _ => self.chosen,
        };
        if !ours || self.mine.is_none_or(|t| by.at.saturating_duration_since(t) > Duration::from_secs(1)) {
            // The layer's own colours are its own matter, however they flash.
            self.turns = light::Turns::none(self.shown.or(self.theirs));
            if !ours || out.is_none() {
                return out;
            }
        }
        self.mine = out.map(|_| by.at).or(self.mine);
        // What would flash too fast waits, whatever is behind it.
        match out.or(self.theirs) {
            Some(rgb) if self.turns.then(rgb, by.at).is_none() => self.shown,
            _ => out,
        }
    }

    /// The pad gets this colour.
    fn show(&mut self, rgb: [u8; 3], at: Instant) {
        self.turns = self.turns.then(rgb, at).unwrap_or(self.turns);
        self.shown = Some(rgb);
    }

    /// The light bar without an effect: the default colour, None where it is the layer's own; the water
    /// colour while the player is in water. Both go dark during a storm, if that is enabled, and return
    /// after it; a storm has no effect under water.
    fn base(&mut self, by: &By, ours: bool) -> Option<[u8; 3]> {
        let passed = self.calm.1.map_or(0.0, |t| by.at.saturating_duration_since(t).as_secs_f32());
        let calm = light::calm(self.calm.0, passed, by.seen.storm, by.seen.bolt.is_some());
        self.calm = (calm, Some(by.at));
        self.wet = light::soaked(self.wet, passed, by.water.is_some());
        self.water = by.water.unwrap_or(self.water);
        let base = by.look.base.filter(|_| ours);
        // In steps, as each is a report of our own.
        let [calm, wet] = [calm, self.wet].map(|v| (v * 16.0).round() / 16.0);
        let as_it_is = !ours || calm >= 1.0 && wet <= 0.0;
        if (base.is_some() || !as_it_is) && self.theirs.is_none() {
            // For when it is off again, or the mod leaves.
            (self.theirs, self.assumed) = (Some(light::DEFAULT), true);
        }
        if as_it_is {
            return base;
        }
        let lit = |rgb: [u8; 3], share: f32| rgb.map(|v| f32::from(v) * share);
        let land = lit(base.or(self.theirs).unwrap_or([0; 3]), calm);
        let (rgb, under) = self.water;
        Some(light::mix(land, lit(rgb, if under { 1.0 } else { calm }), wet))
    }

    fn choose(&mut self, by: &By) -> Option<[u8; 3]> {
        let alerts = self.own != 0 && by.owner.is_none() && !by.now.paused;
        // In the water its colour is there without an effect: nothing of what comes after it is.
        let order = by.look.order.split(|e| by.water.is_some() && *e == light::Effect::Water).next().unwrap_or(&[]);
        let drive = order.iter().position(|e| *e == light::Effect::Drive);
        let first = |of: &[light::Effect]| if alerts { of.iter().find_map(|e| light::Alert::of(*e, by.seen)) } else { None };
        let (before, after) = order.split_at(drive.unwrap_or(order.len()));
        let (before, after) = (first(before), first(after));
        // Their hands are the last: whatever else the bar has to show comes before them.
        let after = after.or(by.seen.hands.filter(|_| alerts).map(|_| light::Alert::Hands));
        if let Some(a) = before {
            return Some(self.alarm(by, a));
        }
        // Whatever comes next waits until a colour just changed has been there long enough.
        if (self.alert.is_some() || self.waits) && self.own != 0 && !self.may(by.at) {
            return after.map(|a| self.alarm(by, a)).or(self.chosen);
        }
        let waited = std::mem::take(&mut self.waits);
        if after.is_none() && (self.alert.take().is_some() || waited) {
            self.changed = Some(by.at);
        }
        if drive.is_none() {
            (self.blink, self.tint, self.beacon) = (None, None, None);
        } else if let Some(rgb) = self.driving(by) {
            if self.alert.take().is_some() {
                self.changed = Some(by.at);
            }
            return Some(rgb);
        }
        after.map(|a| self.alarm(by, a))
    }

    /// Whether the colour may change again (see [`light::APART`]).
    fn may(&self, at: Instant) -> bool {
        self.changed.is_none_or(|t| at.saturating_duration_since(t) >= light::APART)
    }

    /// The colour of `a`, which is shown now.
    fn alarm(&mut self, by: &By, a: light::Alert) -> [u8; 3] {
        // An alert that fades out gradually fades to what follows it. What was shown before may be the engine
        // colour of a car the player is no longer in, or the other character's colour, which persists.
        let next = (a.over() > 0 && self.alert.is_none_or(|(was, ..)| was != a)).then(|| self.driving(by).or(self.bare));
        // The driving's is over; it begins anew after this.
        (self.blink, self.tint, self.beacon) = (None, None, None);
        if self.theirs.is_none() {
            // For when it is over: what the bar goes back to.
            (self.theirs, self.assumed) = (Some(light::DEFAULT), true);
        }
        let (since, second) = match self.alert {
            Some((was, since, second)) if was.is(a) => {
                let turn = a.half().is_some_and(|half| self.changed.is_none_or(|t| by.at.saturating_duration_since(t) >= half));
                (since, second != turn)
            }
            // Another: not before what is shown has been there long enough.
            _ if !self.may(by.at) => {
                self.waits = self.alert.is_none();
                return self.chosen.or(self.theirs).unwrap_or([0; 3]);
            }
            was => {
                if let light::Alert::Flash(_, flash, long) = a {
                    static SAID: AtomicU32 = AtomicU32::new(0);
                    if SAID.fetch_add(1, Relaxed) < 200 {
                        tracing::info!("light bar: shows {flash:?}{}", if long { ", three times" } else { "" });
                    }
                }
                // One lightning after another, or one flash: what was there before them comes back.
                if !matches!((was, a), (Some((light::Alert::Bolt(..), ..)), light::Alert::Bolt(..)) | (Some((light::Alert::Flash(..), ..)), light::Alert::Flash(..))) {
                    self.under = self.chosen.or(self.theirs);
                }
                (by.at, false)
            }
        };
        self.waits = false;
        if let Some(next) = next {
            self.under = next.or(self.theirs);
        }
        if self.alert.is_none_or(|(was, _, half)| (was, half) != (a, second)) {
            self.changed = Some(by.at);
        }
        self.alert = Some((a, since, second));
        // In time with the heart in R2, not with when the bar came to it.
        let since = match by.seen.hands {
            Some(ms) if a == light::Alert::Hands => Duration::from_millis(ms),
            _ => by.at.saturating_duration_since(since),
        };
        a.colour(&by.look, second, since, self.under.unwrap_or([0; 3]))
    }

    /// In a boat and in the air: the throttle's colours over what the bar shows without it, or
    /// the beacon.
    fn craft(&mut self, by: &By, craft: light::Craft) -> Option<[u8; 3]> {
        if self.theirs.is_none() {
            (self.theirs, self.assumed) = (Some(light::DEFAULT), true);
        }
        let under = self.bare.or(self.theirs).unwrap_or([0; 3]);
        if craft == light::Craft::Beacon {
            let (since, flashes) = self.beacon.unwrap_or((by.at, 0));
            let ms = by.at.saturating_duration_since(since).as_millis() as u64;
            let now = ms / light::TURN + 1;
            if now != flashes {
                // What comes next leaves it its time.
                self.changed = Some(by.at);
            }
            self.beacon = Some((since, now));
            return Some(light::beacon(by.look.beacon, under, ms));
        }
        let pulls = if by.fresh { by.now.pulls } else { [0; 2] };
        let (was, at) = self.throttle;
        let pulled = light::pulled(was, pulls, at.map_or(0.0, |t| by.at.saturating_duration_since(t).as_secs_f32()));
        self.throttle = (pulled, Some(by.at));
        // The one pulled further; pulled in turn quickly, the colours do not flicker.
        let side = usize::from(pulls[1] > pulls[0]);
        if pulls[0] != pulls[1] && side != self.side.0 && self.side.1.is_none_or(|t| by.at.saturating_duration_since(t) >= light::SIDES) {
            self.side = (side, Some(by.at));
        }
        light::throttle(pulled, self.side.0, by.look.throttle, under)
    }

    /// The driving's: the blink's while there is one, else the engine speed's.
    fn driving(&mut self, by: &By) -> Option<[u8; 3]> {
        if let Some(craft) = by.craft.filter(|_| self.own != 0 && by.owner.is_none()) {
            return self.craft(by, craft);
        }
        (self.throttle, self.beacon) = (([0.0; 2], None), None);
        let rev = by.rev.filter(|_| self.own != 0 && by.owner.is_none());
        self.tint = rev.and_then(|r| r.t).map(|t| match self.tint {
            Some((was, at)) if (t - was).abs() < light::APART_T || by.at.saturating_duration_since(at) < light::STEP => (was, at),
            _ => (t, by.at),
        });
        if rev.is_some() && say_once(16) {
            tracing::info!("light bar: follows the engine's speed");
        }
        if rev.is_some() && self.theirs.is_none() {
            // For when it is over: what the bar goes back to.
            (self.theirs, self.assumed) = (Some(light::DEFAULT), true);
        }
        let was = self.flat.is_some_and(|f| f.0);
        self.flat = rev.and_then(|r| r.flat).map(|share| match self.flat {
            Some((on, at)) if on == light::over(share, was) || by.at.saturating_duration_since(at) < light::APART => (on, at),
            _ => (light::over(share, was), by.at),
        });
        let base = match self.flat {
            Some((true, _)) => Some(by.look.shift),
            _ => self.tint.map(|t| light::tint(t.0, by.look.revs)),
        };
        self.blink_over(by, rev, base.or(by.look.base)).or(base)
    }

    /// The light bar's colour while a pedal is held full or the engine is near its redline,
    /// over `base` (None: the layer's own), or None. The former as `by` has it (None: the
    /// layer's own). Not where another mod has the bar, nor where the layer has no colour
    /// to blink in, nor while the pedals are not read, nor without a handle of our own
    /// to put the colour back on. No two changes come closer than [`light::APART`]: the
    /// dark half lasts that long at least, even when the blink is to end.
    fn blink_over(&mut self, by: &By, rev: Option<light::Rev>, base: Option<[u8; 3]>) -> Option<[u8; 3]> {
        if self.own == 0 {
            self.blink = None;
            return None;
        }
        let p = if by.level == 0 || !by.fresh { None } else { light::pedal(&by.now, self.full) };
        self.full = p;
        // The engine's speed shown: full gas is no news beside it. The brake comes first.
        let p = p.filter(|p| *p != Pedal::Gas || rev.is_none());
        let shift = light::shift(rev, self.blink.is_some_and(|b| b.pedal == Pedal::Shift));
        let p = p.or(shift.then_some(Pedal::Shift));
        if p.is_some() && self.theirs.is_none() && by.owner.is_none() {
            if say_once(2) {
                tracing::info!("light bar: no colour from the layer, so it blinks in the pad's default blue");
            }
            (self.theirs, self.assumed) = (Some(light::DEFAULT), true);
        }
        // On a bar kept dark by choice, the launcher's colour is what the layer has.
        let dark = base == Some([0; 3]) && self.tint.is_none();
        let theirs = self.theirs.filter(|rgb| dark && *rgb != [0; 3]);
        let of = |p: Pedal| by.look.of(p).or(theirs);
        // What it blinks in: its own colour, else what is shown without it.
        let own = p.and_then(of).or(base).or(self.theirs);
        let theirs = own.filter(|rgb| *rgb != [0; 3]);
        let p = match (p, theirs, by.owner) {
            (Some(_), _, Some(owner)) => {
                if say_once(4) {
                    tracing::info!("light bar: {owner} has it, so it does not blink");
                }
                None
            }
            (Some(_), None, _) => {
                if say_once(8) {
                    tracing::info!("light bar: its colour is black, so it does not blink");
                }
                None
            }
            _ => p,
        };
        let since = self.changed.map(|t| by.at.saturating_duration_since(t));
        let may = since.is_none_or(|s| s >= light::APART);
        match (self.blink, p) {
            (None, None) => return None,
            (None, Some(_)) if !may => return None,
            (None, Some(pedal)) => {
                self.blink = Some(Blink { pedal, dark: of(pedal).is_none(), level: if pedal == Pedal::Shift { by.look.shift_level } else { by.level }, lit: of(pedal) });
                self.changed = Some(by.at);
            }
            // In the bright half the layer's colour is on: it ends without a change.
            (Some(b), None) if !b.dark && b.lit.is_none() => {
                self.blink = None;
                return None;
            }
            (Some(_), None) if may => {
                self.blink = None;
                self.changed = Some(by.at);
                return None;
            }
            (Some(_), None) => {}
            // How dark stays as it began, until the next blink.
            (Some(mut b), Some(pedal)) => {
                b.pedal = pedal;
                if since.is_none_or(|s| s >= light::half(pedal)) {
                    b.dark = !b.dark;
                    // Another pedal's colour with the change, not between two.
                    b.lit = of(pedal);
                    self.changed = Some(by.at);
                }
                self.blink = Some(b);
            }
        }
        let b = self.blink?;
        let lit = b.lit.or(base).or(self.theirs).unwrap_or([0; 3]);
        Some(light::shade(lit, b.level, b.dark))
    }

    /// The layer's own report `r`: where it sets the light bar, the blink's colour in it.
    fn light_in(&mut self, r: &mut [u8], c: usize, blink: Option<[u8; 3]>, at: Instant) {
        let Some(rgb) = light_of(r, c) else { return };
        if let Some(b) = blink.filter(|b| *b != rgb) {
            put_light(r, c, b);
        }
        self.show(blink.unwrap_or(rgb), at);
        self.redo = false;
    }

    /// The colour a report of our own must carry: the blink's, where the pad has
    /// another; the layer's again, once the blink is over.
    fn light_due(&self, blink: Option<[u8; 3]>) -> Option<[u8; 3]> {
        if self.redo {
            return blink.or(self.theirs);
        }
        match blink {
            Some(b) => (self.shown != Some(b)).then_some(b),
            None => self.theirs.filter(|t| self.shown.is_some_and(|s| s != *t)),
        }
    }

    /// Every report of the pad states what its triggers are playing. A report from another program may have
    /// cleared this mod's effects (observed under a parachute, where none was felt): they are then due again.
    fn listen(&mut self, by: &By) {
        // Time for the pad to have them and to say so; that it has them may be heard before.
        let wait = Duration::from_millis(if self.last.first() == Some(&0x31) { 40 } else { 15 });
        let Some((plays, put)) = by.plays.zip(self.word.put) else { return };
        let settled = by.at.saturating_duration_since(put) >= wait;
        for i in 0..2 {
            let Some(kind) = self.has[i].as_ref().and_then(kind_of).filter(|&kind| kind > 0 && by.want[i].is_some()) else { continue };
            if plays[i] == kind {
                if !std::mem::replace(&mut self.word.heard[i], true) {
                    let right = &mut self.word.right[i][usize::from(kind)];
                    *right = right.saturating_add(1);
                }
                self.word.vain[i] = 0;
            } else if settled && self.word.right[i][usize::from(kind)] >= 2 && self.word.vain[i] < 20 {
                self.has[i] = Some(GONE);
                self.word.gone = true;
                if LOST.fetch_add(1, Relaxed) == 0 {
                    tracing::info!("pad: {} let go of ours by itself (it was to have {kind}, it plays {}): sent again", ["L2", "R2"][i], plays[i]);
                }
            }
        }
    }

    /// The report to send on our own, when one is due.
    fn due(&mut self, by: &By) -> Option<Vec<u8>> {
        if ENDED.load(Acquire) || self.own == 0 || self.last.is_empty() {
            return None;
        }
        self.listen(by);
        let want = self.wanted(by.want);
        // On Linux (`self.silent`), no host HID report is intercepted so `self.asked` is
        // never populated; when `want[i]` is `None` ("unchanged" / game's own), forward
        // the title's decoded trigger effect instead of dropping back to `FREE`.
        let to: [Bytes; 2] = std::array::from_fn(|i| {
            want[i].unwrap_or_else(|| {
                if self.silent {
                    by.now.titles[i].map_or(FREE, crate::trigger::encode)
                } else {
                    self.asked[i]
                }
            })
        });
        let blink = self.blinking(by);
        let light = self.light_due(blink);
        let triggers = (0..2).any(|i| self.has[i].unwrap_or(FREE) != to[i]);
        let starry = self.starry(by);
        let leds = self.leds_due(starry).filter(|_| common(&self.last).is_some_and(|c| self.last.len() >= c + 47));
        let haptics = self.haptics_due(by);
        if !triggers && light.is_none() && leds.is_none() && !haptics {
            self.late = None;
            return None;
        }
        // The layer is given a moment: it mostly has the same news to tell. Not
        // while a car starts: its second click has to be there in time; and not on
        // Linux (`self.silent`), where no host report is intercepted.
        let hurry = self.silent || by.now.starting.is_some() || self.word.gone || haptics;
        if !hurry && by.at.saturating_duration_since(*self.late.get_or_insert(by.at)) < Duration::from_millis(10) {
            return None;
        }
        self.late = None;
        if let Some(rgb) = light {
            self.show(rgb, by.at);
            self.redo = false;
        }
        COUNTS[1].fetch_add(1, Relaxed);
        let mut r = if triggers {
            let gone = self.has.map(|h| h == Some(GONE));
            self.has = to.map(Some);
            R2_IS_WEAPON.store(to[1][0] == 0x25, Release);
            self.word.vain = std::array::from_fn(|i| if self.word.gone { self.word.vain[i] + u8::from(gone[i]) } else { 0 });
            (self.word.put, self.word.heard, self.word.gone) = (Some(by.at), [false; 2], false);
            self.again(to, true, light)
        } else {
            self.light_only(light, true)
        };
        if let Some(leds) = leds {
            self.leds = starry;
            put_leds(&mut r, common(&self.last).unwrap_or(1), leds, self.dims);
        }
        if light.is_some() && self.assumed && !std::mem::replace(&mut self.set_up, true) {
            // As VODKA and Linux do it once: the pad lets go of the bar, dark for a moment.
            let c = common(&r).unwrap_or(1);
            if r.len() >= c + 47 {
                r[c + 38] |= 0x02;
                r[c + 41] = 0x02;
                seal(&mut r, c);
            }
        }
        let c = common(&r).unwrap_or(1);
        self.haptics_in(&mut r, c, by);
        Some(r)
    }

    /// The layer's last report with other triggers, its lights left out but for
    /// the light bar's colour `light`, where one is given.
    fn again(&self, to: [Bytes; 2], motors: bool, light: Option<[u8; 3]>) -> Vec<u8> {
        let mut r = self.last.clone();
        let c = common(&r).unwrap_or(1);
        r[c] &= 3;
        r[c + 1] = 0;
        // The second set's light flags too (brightness, light bar setup): with them the
        // layer's setup was sent again, and a launcher's dynamic light went out (issue
        // #5). Its rumble flag (0x04, newer firmware) stays, with the motors.
        if let Some(flags) = r.get_mut(c + 38) {
            *flags &= !0x03;
        }
        if !motors {
            r[c + 2] = 0;
            r[c + 3] = 0;
        }
        if let Some(rgb) = light.filter(|_| r.len() >= c + 47) {
            r[c + 1] = 0x04;
            r[c + 44..c + 47].copy_from_slice(&rgb);
        }
        set(&mut r, c, to.map(Some));
        r
    }

    /// The layer's last report with nothing new in it but the light bar's colour `rgb`: no
    /// flag for the triggers or the other lights, so the pad leaves them as they are. With
    /// `motors` the rumble's own flags stay as the layer has them: without them the pad
    /// stops a rumble at once. Not as the mod leaves: nothing old is started again then.
    fn light_only(&self, rgb: Option<[u8; 3]>, motors: bool) -> Vec<u8> {
        let mut r = self.last.clone();
        let c = common(&r).unwrap_or(1);
        r[c] &= if motors { 3 } else { 0 };
        r[c + 1] = if rgb.is_some() { 0x04 } else { 0 };
        if let Some(flags) = r.get_mut(c + 38) {
            *flags &= if motors { !0x03 } else { !0x07 };
        }
        if let Some(rgb) = rgb.filter(|_| r.len() >= c + 47) {
            r[c + 44..c + 47].copy_from_slice(&rgb);
        }
        seal(&mut r, c);
        r
    }

    /// The report the mod ends with: both triggers let go (and the motors still, as
    /// before) where ours are on the pad; else only the layer's colour back, where it
    /// blinked, the motors left alone. None: nothing to put right.
    fn farewell(&self) -> Option<Vec<u8>> {
        if self.own == 0 || self.last.is_empty() {
            return None;
        }
        let light = self.light_due(None);
        let r = if self.has.iter().any(|h| h.is_some_and(|b| b != FREE)) {
            Some(self.with_leds(self.again([FREE; 2], false, light)))
        } else {
            self.lights_back()
        };
        // Where Windows still has the pad open, its speaker stays shut.
        if !self.shut || crate::haptics::shuts() {
            return r;
        }
        let mut r = r.unwrap_or_else(|| self.light_only(None, false));
        let c = common(&r).unwrap_or(1);
        put_speaker(&mut r, c, self.speaker.unwrap_or(LOUDEST));
        Some(r)
    }

    /// The layer's own colour and player lights, where the pad has ours; None: it has not.
    fn lights_back(&self) -> Option<Vec<u8>> {
        let light = self.light_due(None);
        (light.is_some() || self.leds.is_some()).then(|| self.with_leds(self.light_only(light, false)))
    }

    /// `r` with the layer's own player lights, where the pad has ours.
    fn with_leds(&self, mut r: Vec<u8>) -> Vec<u8> {
        if let Some(leds) = self.leds_due(None) {
            let c = common(&r).unwrap_or(1);
            put_leds(&mut r, c, leds, self.dims);
        }
        r
    }

    /// The pad has the farewell.
    fn said_bye(&mut self) {
        self.has = self.has.map(|h| h.map(|_| FREE));
        R2_IS_WEAPON.store(false, Release);
        (self.shown, self.redo) = (self.theirs.or(self.shown), false);
        (self.blink, self.alert, self.waits) = (None, None, false);
        (self.leds, self.shut) = (None, false);
    }

    /// The program ends, with the lock held: the report to end with, once (None: it had
    /// ended, or nothing is to be put right).
    fn ending(&mut self) -> Option<Vec<u8>> {
        if ENDED.swap(true, AcqRel) {
            return None;
        }
        self.farewell()
    }

    /// The end's report has gone to the pad (`sent`). While reports made before are still
    /// on their way, it may be overtaken: then nothing is taken as put right, and the
    /// sending thread sends what is still due after them (see [`FLYING`]).
    fn ended(&mut self, sent: bool) {
        self.bye = sent;
        if sent && FLYING.load(Acquire) == 0 {
            self.said_bye();
        }
    }

    /// What the sending thread sends as it ends, after the reports made before the end:
    /// the end's report where none went; else only the layer's colour, where it is still
    /// not on the pad. The triggers are not let go again so late: a new copy may have
    /// set them by then.
    fn last_word(&mut self) -> Option<Vec<u8>> {
        let r = match self.bye {
            false => self.farewell(),
            true if self.own != 0 && !self.last.is_empty() => self.lights_back(),
            true => None,
        };
        self.said_bye();
        r
    }

    /// Our report `r` may not be with the pad: what it set is due again on the next handle.
    fn lost(&mut self, r: &[u8]) {
        let Some(c) = common(r) else { return };
        if light_of(r, c).is_some() {
            self.redo = true;
        }
        if r[c + 1] & LEDS != 0 {
            self.leds = Some(!0);
        }
        if triggers(r, c) != [None; 2] {
            self.has = [Some([!0; 11]); 2];
        }
    }

    fn close(&mut self) {
        if self.own != 0 {
            self.old.push(self.own);
        }
        R2_IS_WEAPON.store(false, Release);
        HAS_PAD.store(false, Release);
        // The light bar's colours stay: the layer's comes back on the next handle, and ours
        // is due again on it.
        self.redo |= self.shown.is_some() && self.shown != self.theirs;
        (self.own, self.layer, self.asked, self.has, self.pid) = (0, 0, [FREE; 2], [None; 2], 0);
        self.set_up = false;
        self.leds = self.leds.map(|_| !0);
    }
}

// ---- The way to the pad on Linux (hidraw) ----------------------------------

pub(crate) fn name(pid: u16) -> &'static str {
    if pid == 0x0DF2 { "DualSense Edge" } else { "DualSense" }
}

/// Whether the pad's speaker is shut by us: in a report that is on its way.
pub(crate) fn shut() -> bool {
    lock().shut
}

/// Product of the pad in use (0: none yet) and whether it is on Bluetooth.
pub(crate) fn pad() -> (u16, bool) {
    let out = lock();
    (out.pid, out.last.first() == Some(&0x31))
}

/// The light bar and player light the pad is given back: what it has before anything sets them.
const DEFAULT_BAR: [u8; 3] = [0, 0, 64];
const DEFAULT_LEDS: u8 = 0x04;

/// A report that sets nothing: USB 0x02, or Bluetooth 0x31.
fn blank(bluetooth: bool) -> Vec<u8> {
    let mut r = vec![0; if bluetooth { 78 } else { 63 }];
    if bluetooth {
        (r[0], r[2]) = (0x31, 0x10);
    } else {
        r[0] = 0x02;
    }
    r
}

/// Numbers a Bluetooth report and seals it again; a USB one is left as it is.
fn number(r: &mut [u8], seq: &mut u8) {
    if r.first() == Some(&0x31) && r.len() >= 78 {
        r[1] = (*seq & 0x0f) << 4;
        *seq = seq.wrapping_add(1);
        seal(r, 3);
    }
}

impl Out {
    /// A pad was opened: nothing is known of it, and nothing is on it of ours.
    fn opened(&mut self, pid: u16, bluetooth: bool) {
        R2_IS_WEAPON.store(false, Release);
        HAS_PAD.store(true, Release);
        (self.own, self.pid, self.silent, self.last) = (1, pid, true, blank(bluetooth));
        (self.theirs, self.assumed, self.leds_theirs, self.dims) = (Some(DEFAULT_BAR), true, DEFAULT_LEDS, false);
        (self.asked, self.has, self.rumbling, self.hushed, self.shut) = ([FREE; 2], [None; 2], false, false, false);
    }

    fn gone(&mut self) {
        self.close();
        self.old.clear();
        self.last.clear();
    }
}

/// False while the host has the mod switched off.
static ACTIVE: AtomicBool = AtomicBool::new(true);
/// True while `out` has an open writable DualSense hidraw handle.
static HAS_PAD: AtomicBool = AtomicBool::new(false);
/// True while our latest report sent to the DualSense has a `0x25` Weapon effect on R2.
static R2_IS_WEAPON: AtomicBool = AtomicBool::new(false);

/// Whether the mod is currently enabled by the host.
pub(crate) fn active() -> bool {
    ACTIVE.load(Acquire)
}

/// Whether `out` currently holds an open writable DualSense handle.
pub(crate) fn has_pad() -> bool {
    HAS_PAD.load(Acquire)
}

/// Whether the DualSense currently has a `0x25` Weapon effect from us on R2.
pub(crate) fn r2_is_weapon() -> bool {
    R2_IS_WEAPON.load(Acquire)
}
static WAKE: (Mutex<bool>, std::sync::Condvar) = (Mutex::new(false), std::sync::Condvar::new());
static THREAD: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);

fn wake() {
    *WAKE.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
    WAKE.1.notify_all();
}

/// Switched off, the triggers and lights are let go once, and nothing is sent.
pub(crate) fn set_active(on: bool) {
    if ACTIVE.swap(on, AcqRel) != on {
        wake();
    }
}

fn nap() {
    let guard = WAKE.0.lock().unwrap_or_else(|e| e.into_inner());
    if let Ok((mut woken, _)) = WAKE.1.wait_timeout_while(guard, Duration::from_millis(5), |woken| !*woken) {
        *woken = false;
    }
}

fn write(file: &mut std::fs::File, mut r: Vec<u8>, seq: &mut u8) -> std::io::Result<()> {
    number(&mut r, seq);
    std::io::Write::write_all(file, &r)
}

/// The thread that writes to the pad.
fn run() {
    let mut open: Option<(crate::hidraw::Device, std::fs::File)> = None;
    let mut seq = 0u8;
    let mut looked: Option<Instant> = None;
    let mut owner_at: Option<Instant> = None;
    let mut was_active = true;
    let mut said = None;
    while !ENDED.load(Acquire) {
        if crate::settings::any_light() && owner_at.is_none_or(|at| at.elapsed() >= Duration::from_secs(1)) {
            owner_at = Some(Instant::now());
            OWNER.store(look_for_owner(), Relaxed);
        }
        if looked.is_none_or(|at| at.elapsed() >= Duration::from_secs(2)) {
            looked = Some(Instant::now());
            // Only write to USB DualSense pads: over Bluetooth, independent 0x31 sequence
            // counters can conflict with PengVIn's controller output thread, so Bluetooth
            // falls back to PengVIn's built-in `pad_effects` via `title::apply`.
            let best = crate::hidraw::find().filter(|d| d.is_dualsense() && d.bus == crate::hidraw::USB);
            if open.as_ref().map(|o| &o.0) != best.as_ref() {
                if let Some((old, _)) = open.take() {
                    tracing::info!("pad: lost {}", old.about());
                    lock().gone();
                }
                if let Some(device) = best {
                    match std::fs::OpenOptions::new().write(true).open(&device.path) {
                        Ok(file) => {
                            crate::milestone(&format!("pad: opened {} for writing", device.about()));
                            lock().opened(device.pid, device.bus == crate::hidraw::BLUETOOTH);
                            open = Some((device, file));
                            said = None;
                        }
                        Err(e) => {
                            if said.as_ref() != Some(&device.path) {
                                tracing::warn!("pad: {} cannot be written to: {e}", device.about());
                                said = Some(device.path);
                            }
                        }
                    }
                }
            }
        }
        nap();
        let active = ACTIVE.load(Acquire);
        if active {
            crate::swipe::keys();
        } else {
            crate::swipe::keys_up();
        }
        crate::fishing::listen();
        if crate::paused() {
            crate::menu::close_for_pause();
        }
        let due = {
            let mut out = lock();
            if out.own == 0 || out.last.is_empty() || ENDED.load(Acquire) {
                None
            } else if active {
                out.due(&By::live(Instant::now()))
            } else if was_active {
                let r = out.farewell();
                out.said_bye();
                r
            } else {
                None
            }
        };
        was_active = active;
        if let (Some(r), Some((device, file))) = (due, open.as_mut())
            && let Err(e) = write(file, r.clone(), &mut seq)
        {
            tracing::info!("pad: lost {}: {e}", device.about());
            let mut out = lock();
            out.lost(&r);
            out.gone();
            open = None;
        }
    }
    crate::swipe::keys_up();
    let last = lock().last_word();
    if let (Some(r), Some((_, file))) = (last, open.as_mut())
        && let Err(e) = write(file, r, &mut seq)
    {
        tracing::warn!("pad: its triggers were not let go: {e}");
    }
}

/// Starts the writing thread.
pub(crate) fn install() -> bool {
    let mut thread = THREAD.lock().unwrap_or_else(|e| e.into_inner());
    if thread.is_none() {
        *thread = std::thread::Builder::new().name("enhanced-triggers-hid".into()).spawn(run).ok();
    }
    thread.is_some()
}

/// The mod leaves: the thread lets both triggers go as it ends.
pub(crate) fn leave() {
    // With the lock where it can be had: nothing made under it is then sent after the end's.
    let _held = lock_soon();
    ENDED.store(true, Release);
    wake();
}

/// Waits for the writing thread to end, after `leave`.
pub(crate) fn join() {
    let thread = THREAD.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(thread) = thread {
        let _ = thread.join();
    }
}


#[cfg(test)]
mod linux_tests {
    use super::*;

    #[test]
    fn usb_and_bluetooth_reports_carry_the_triggers() {
        let _test_lock = crate::test_lock();
        let effect = [0x21, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        for (bluetooth, length, c) in [(false, 63, 1), (true, 78, 3)] {
            let mut out = Out::new();
            out.opened(0x0ce6, bluetooth);
            let mut r = out.again([effect, FREE], true, None);
            let mut seq = 0x13;
            number(&mut r, &mut seq);
            assert_eq!((r.len(), common(&r), seq), (length, Some(c), if bluetooth { 0x14 } else { 0x13 }));
            assert_eq!(r[c] & (L2 | R2), L2 | R2);
            assert_eq!((&r[c + 21..c + 32], &r[c + 10..c + 21]), (&effect[..], &FREE[..]));
            if bluetooth {
                assert_eq!((r[0], r[1], r[2]), (0x31, 0x30, 0x10));
                assert_eq!(r[74..78], crc32(&[&[0xA2], &r[..74]]).to_le_bytes());
            } else {
                assert_eq!(r[0], 0x02);
            }
        }
    }

    #[test]
    fn a_fresh_pad_needs_no_farewell_and_a_used_one_is_let_go() {
        let _test_lock = crate::test_lock();
        let mut out = Out::new();
        out.opened(0x0ce6, false);
        assert_eq!(out.farewell(), None);
        out.has = [Some([0x21; 11]); 2];
        let r = out.farewell().unwrap();
        assert_eq!((&r[11..22], &r[22..33]), (&FREE[..], &FREE[..]));
    }

    #[test]
    fn silent_linux_pad_sends_immediately_and_tracks_r2_weapon() {
        let _test_lock = crate::test_lock();
        let mut out = Out::new();
        out.opened(0x0ce6, false);
        assert!(!r2_is_weapon());
        let weapon = crate::trigger::encode(crate::trigger::Trigger::Weapon { start: 3, end: 7, strength: 5 });
        let mut by = By::live(Instant::now());
        by.want = [Some(FREE), Some(weapon)];
        // First call with no 10ms wait returns a report immediately on Linux (`self.silent`).
        let r = out.due(&by).expect("silent pad must not wait 10ms");
        assert_eq!(&r[11..22], &weapon[..]);
        assert!(r2_is_weapon());
        // Switching R2 to Vibration clears `r2_is_weapon()`.
        let vib = crate::trigger::encode(crate::trigger::Trigger::Vibration { position: 0, amplitude: 6, frequency: 10 });
        by.want = [Some(FREE), Some(vib)];
        let r = out.due(&by).expect("vibration switch must also send immediately");
        assert_eq!(&r[11..22], &vib[..]);
        assert!(!r2_is_weapon());
        // "Unchanged" / `Style::Game` (`want[i] == None`) forwards the title's own effect on Linux.
        let title_pull = crate::trigger::Trigger::Weapon { start: 2, end: 6, strength: 3 };
        let title_bytes = crate::trigger::encode(title_pull);
        by.now.titles = [None, Some(title_pull)];
        by.want = [None, None];
        let r = out.due(&by).expect("unchanged mode must forward title's own trigger");
        assert_eq!(&r[11..22], &title_bytes[..]);
        assert!(r2_is_weapon());
    }
}
