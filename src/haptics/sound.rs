//! The pad's sound output (its actuators): the 4-channel sink of a wired DualSense, through
//! `libpulse.so.0`, loaded as it is needed.
#![allow(dead_code)]

use std::cell::Cell;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// One thread's way to the system's sound.
pub(super) struct Sounds(Rc<Api>);

/// Why there is no output of the pad's.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Missing {
    /// No DualSense about.
    NoPad,
    /// One is, but it is no sound output: over Bluetooth, or it is switched off there.
    NoOutput,
    /// It has this many channels only: none for the actuators.
    Channels(u16),
    /// The system's error; after one a new `Sounds` may do better.
    Failed(i32),
}

impl Sounds {
    pub(super) fn new() -> Option<Self> {
        Api::load().map(|api| Self(Rc::new(api)))
    }

    /// The 4-channel sink of the wired DualSense.
    pub(super) fn find(&self, _pid: u16) -> Result<Output, Missing> {
        let pad = crate::hidraw::find().filter(|d| d.is_dualsense()).ok_or(Missing::NoPad)?;
        let card = crate::hidraw::usb_card(std::path::Path::new("/sys"), &pad).ok_or(Missing::NoOutput)?;
        let link = Link::connect(self.0.clone()).ok_or(Missing::Failed(NO_SERVER))?;
        let sink = link.sink_of(card).map_err(Missing::Failed)?.ok_or(Missing::NoOutput)?;
        Ok(Output { link: Rc::new(link), card, sink: Rc::new(sink) })
    }
}

/// The sound sessions on an output but our own.
#[derive(Default, Clone, Copy, PartialEq, Debug)]
pub(super) struct Others {
    pub ours: u32,
    pub active: u32,
    pub peak: f32,
    pub speaker: f32,
    pub foreign: u32,
}

/// An error of our own: the pad has one volume for all its channels, so the actuators cannot be opened with the speaker shut.
pub(super) const ONE_FOR_ALL: i32 = 0xA004_0001_u32 as i32;

/// An output's volume (0 to 1): muted or not, the master's and each channel's (none where they are not told).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Volume {
    pub mute: bool,
    pub master: f32,
    pub channels: usize,
    pub levels: [f32; 8],
}

/// What `open_up` did: the volume as it was, and as it left it (the same where nothing was to be done).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Opened {
    pub was: Volume,
    pub left: Volume,
}

impl Volume {
    /// As good as all the way open, or the same: a pad may have small steps.
    const STEP: f32 = 0.02;

    fn levels(&self) -> &[f32] {
        &self.levels[..self.channels.min(8)]
    }

    /// How loud the actuators are: the lower of the two, 0 where all is muted.
    fn felt(&self) -> f32 {
        match self.levels() {
            _ if self.mute => 0.0,
            [_, _, left, right, ..] => left.min(*right),
            _ => self.master,
        }
    }

    /// The actuators open and nothing muted; the other channels no louder than they are now with the mute.
    fn opened(&self) -> Option<Self> {
        let mut open = Self { mute: false, master: 1.0, ..*self };
        if self.mute {
            open.levels = [0.0; 8];
        }
        open.levels[2..4].fill(1.0);
        (self.channels >= 4).then_some(open)
    }

    /// The master does not count where there are channels.
    fn is_like(&self, other: &Self) -> bool {
        let near = |a: &f32, b: &f32| (a - b).abs() < Self::STEP;
        let same = self.levels().iter().zip(other.levels()).all(|(a, b)| near(a, b));
        self.mute == other.mute && self.channels == other.channels && if self.channels > 0 { same } else { near(&self.master, &other.master) }
    }

}

/// The pad's sound output.
pub(super) struct Output {
    link: Rc<Link>,
    card: u32,
    sink: Rc<Sink>,
}

impl Output {
    pub(super) fn about(&self) -> String {
        format!("ALSA card {}, sink {}", self.card, self.sink.name.to_string_lossy())
    }
    /// The system's volume is the user's: not read.
    pub(super) fn felt(&self) -> Option<f32> {
        None
    }
    /// A stream has its own volume: the system's is left as it is.
    pub(super) fn open_up(&self, _speaker_shut: bool) -> Result<Opened, i32> {
        let same = Volume { mute: false, master: 1.0, channels: 0, levels: [0.0; 8] };
        Ok(Opened { was: same, left: same })
    }
    pub(super) fn put_back(&self, _opened: &Opened) {}
    pub(super) fn is_default(&self) -> bool {
        false
    }
    pub(super) fn id(&self) -> Option<String> {
        Some(self.sink.name.to_string_lossy().into_owned())
    }
    /// The other streams playing on this sink.
    pub(super) fn others(&self) -> Others {
        let active = self.link.others_on(self.sink.index);
        Others { active, foreign: active, ..Others::default() }
    }
    pub(super) fn open(&self) -> Result<Stream, i32> {
        let api = &self.link.api;
        let spec = SampleSpec { format: FLOAT32LE, rate: RATE, channels: 4 };
        let attributes = BufferAttr { maxlength: u32::MAX, tlength: 1024 * 16, prebuf: 256 * 16, minreq: 256 * 16, fragsize: u32::MAX };
        // SAFETY: a ready context; the arguments live over the calls.
        let handle = unsafe { (api.pa_stream_new)(self.link.context, c"Enhanced Triggers haptics".as_ptr(), &spec, &self.sink.map) };
        if handle.is_null() {
            return Err(NO_STREAM);
        }
        let stream = Stream { link: self.link.clone(), sink: self.sink.clone(), handle, block: Vec::new(), wide: Vec::new() };
        // SAFETY: our own new stream; dropped by `stream` on every way out.
        unsafe {
            if (api.pa_stream_connect_playback)(handle, self.sink.name.as_ptr(), &attributes, FLAGS, std::ptr::null(), std::ptr::null_mut()) < 0
                || !self.link.wait(STREAM_READY, || (api.pa_stream_get_state)(handle))
            {
                return Err(NO_STREAM);
            }
            self.link.own.set((api.pa_stream_get_index)(handle));
        }
        Ok(stream)
    }
}

/// Our sound on the pad.
pub(super) struct Stream {
    link: Rc<Link>,
    sink: Rc<Sink>,
    handle: *mut c_void,
    block: Vec<[f32; 2]>,
    wide: Vec<[f32; 4]>,
}

/// The actuators are channels 2 and 3; the speaker's 0 and 1 stay silent.
fn widen(from: &[[f32; 2]], to: &mut Vec<[f32; 4]>) {
    to.clear();
    to.extend(from.iter().map(|&[l, r]| [0.0, 0.0, l, r]));
}

impl Stream {
    /// Waits for room and writes one block; Ok(0): none within 200 ms.
    pub(super) fn turn(&mut self, fill: impl FnOnce(&mut [[f32; 2]])) -> Result<usize, i32> {
        let api = self.link.api.clone();
        let start = Instant::now();
        loop {
            self.link.drain()?;
            // SAFETY: our own connected stream, on its thread.
            let bytes = unsafe {
                if (api.pa_stream_get_state)(self.handle) != STREAM_READY || (api.pa_stream_get_device_index)(self.handle) != self.sink.index {
                    return Err(NO_STREAM);
                }
                (api.pa_stream_writable_size)(self.handle)
            };
            if bytes == usize::MAX {
                return Err(NO_STREAM);
            }
            let frames = bytes / std::mem::size_of::<[f32; 4]>();
            if frames >= 256 {
                self.block.clear();
                self.block.resize(frames.min(512), [0.0; 2]);
                fill(&mut self.block);
                widen(&self.block, &mut self.wide);
                // SAFETY: without a free callback libpulse copies the samples.
                let wrote = unsafe {
                    (api.pa_stream_write)(self.handle, self.wide.as_ptr().cast(), std::mem::size_of_val(&self.wide[..]), std::ptr::null(), 0, 0)
                };
                return if wrote < 0 { Err(NO_STREAM) } else { Ok(self.block.len()) };
            }
            if start.elapsed() >= Duration::from_millis(200) {
                return Ok(0);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    pub(super) fn info(&self) -> String {
        format!("4 channels, {RATE} Hz, on channels 2 and 3")
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: our own stream, not used after.
        unsafe {
            (self.link.api.pa_stream_disconnect)(self.handle);
            (self.link.api.pa_stream_unref)(self.handle);
        }
        self.link.own.set(u32::MAX);
    }
}

/// While it is held, this thread runs ahead of others.
pub(super) struct Hurry;

impl Hurry {
    pub(super) fn new() -> Option<Self> {
        None
    }
}

// ---- libpulse --------------------------------------------------------------

const RATE: u32 = 48_000;
const FLOAT32LE: c_int = 5;
const CONTEXT_READY: c_int = 4;
const STREAM_READY: c_int = 2;
const OPERATION_RUNNING: c_int = 0;
const OPERATION_DONE: c_int = 1;
const NOAUTOSPAWN: u32 = 0x1;
/// NO_REMAP_CHANNELS | DONT_MOVE | ADJUST_LATENCY.
const FLAGS: u32 = 0x10 | 0x200 | 0x2000;
const QUAD: [c_int; 4] = [1, 2, 5, 6];
const AUX: [c_int; 4] = [12, 13, 14, 15];
const NO_SERVER: i32 = -1;
const NO_STREAM: i32 = -2;

#[repr(C)]
struct SampleSpec {
    format: c_int,
    rate: u32,
    channels: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ChannelMap {
    channels: u8,
    positions: [c_int; 32],
}

#[repr(C)]
struct PaVolume {
    channels: u8,
    values: [u32; 32],
}

/// The start of `pa_sink_info`, as far as it is read.
#[repr(C)]
struct SinkInfo {
    name: *const c_char,
    index: u32,
    description: *const c_char,
    sample_spec: SampleSpec,
    channel_map: ChannelMap,
    owner_module: u32,
    volume: PaVolume,
    mute: c_int,
    monitor_source: u32,
    monitor_source_name: *const c_char,
    latency: u64,
    driver: *const c_char,
    flags: u32,
    proplist: *const c_void,
}

/// The start of `pa_sink_input_info`, as far as it is read.
#[repr(C)]
struct InputInfo {
    index: u32,
    name: *const c_char,
    owner_module: u32,
    client: u32,
    sink: u32,
    sample_spec: SampleSpec,
    channel_map: ChannelMap,
    volume: PaVolume,
    buffer_usec: u64,
    sink_usec: u64,
    resample_method: *const c_char,
    driver: *const c_char,
    mute: c_int,
    proplist: *const c_void,
    corked: c_int,
}

#[repr(C)]
struct BufferAttr {
    maxlength: u32,
    tlength: u32,
    prebuf: u32,
    minreq: u32,
    fragsize: u32,
}

type SinkCallback = unsafe extern "C" fn(*mut c_void, *const SinkInfo, c_int, *mut c_void);
type InputCallback = unsafe extern "C" fn(*mut c_void, *const InputInfo, c_int, *mut c_void);

macro_rules! pulse_api {
    ($($name:ident($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        /// The library's functions; it stays loaded.
        struct Api {
            $($name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
        }

        impl Api {
            fn load() -> Option<Self> {
                // SAFETY: an installed library, with private symbol visibility.
                let library = unsafe { libc::dlopen(c"libpulse.so.0".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
                if library.is_null() {
                    return None;
                }
                Some(Self {
                    $($name: {
                        // SAFETY: the handle is open and the name ends in a NUL.
                        let symbol = unsafe { libc::dlsym(library, concat!(stringify!($name), "\0").as_ptr().cast()) };
                        if symbol.is_null() {
                            return None;
                        }
                        // SAFETY: each is declared with its libpulse C signature.
                        unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn($($arg),*) $(-> $ret)?>(symbol) }
                    },)*
                })
            }
        }
    };
}

pulse_api! {
    pa_mainloop_new() -> *mut c_void;
    pa_mainloop_get_api(*mut c_void) -> *mut c_void;
    pa_mainloop_iterate(*mut c_void, c_int, *mut c_int) -> c_int;
    pa_mainloop_free(*mut c_void);
    pa_context_new(*mut c_void, *const c_char) -> *mut c_void;
    pa_context_connect(*mut c_void, *const c_char, u32, *const c_void) -> c_int;
    pa_context_get_state(*const c_void) -> c_int;
    pa_context_disconnect(*mut c_void);
    pa_context_unref(*mut c_void);
    pa_context_get_sink_info_list(*mut c_void, SinkCallback, *mut c_void) -> *mut c_void;
    pa_context_get_sink_input_info_list(*mut c_void, InputCallback, *mut c_void) -> *mut c_void;
    pa_operation_get_state(*const c_void) -> c_int;
    pa_operation_cancel(*mut c_void);
    pa_operation_unref(*mut c_void);
    pa_proplist_gets(*const c_void, *const c_char) -> *const c_char;
    pa_stream_new(*mut c_void, *const c_char, *const SampleSpec, *const ChannelMap) -> *mut c_void;
    pa_stream_connect_playback(*mut c_void, *const c_char, *const BufferAttr, u32, *const PaVolume, *mut c_void) -> c_int;
    pa_stream_get_state(*const c_void) -> c_int;
    pa_stream_get_index(*const c_void) -> u32;
    pa_stream_get_device_index(*const c_void) -> u32;
    pa_stream_writable_size(*const c_void) -> usize;
    pa_stream_write(*mut c_void, *const c_void, usize, *const c_void, i64, c_int) -> c_int;
    pa_stream_disconnect(*mut c_void) -> c_int;
    pa_stream_unref(*mut c_void);
}

struct Sink {
    name: CString,
    index: u32,
    map: ChannelMap,
}

/// A connection to the sound server, used by one thread.
struct Link {
    api: Rc<Api>,
    mainloop: *mut c_void,
    context: *mut c_void,
    /// Our stream's index (MAX: none), not counted among the others.
    own: Cell<u32>,
}

impl Link {
    fn connect(api: Rc<Api>) -> Option<Self> {
        let mut link = Self { api, mainloop: std::ptr::null_mut(), context: std::ptr::null_mut(), own: Cell::new(u32::MAX) };
        // SAFETY: libpulse owns these; `Drop` frees what was made.
        unsafe {
            link.mainloop = (link.api.pa_mainloop_new)();
            if link.mainloop.is_null() {
                return None;
            }
            link.context = (link.api.pa_context_new)((link.api.pa_mainloop_get_api)(link.mainloop), c"Enhanced Triggers".as_ptr());
            if link.context.is_null() || (link.api.pa_context_connect)(link.context, std::ptr::null(), NOAUTOSPAWN, std::ptr::null()) < 0 {
                return None;
            }
        }
        // SAFETY: our context.
        let ready = link.wait(CONTEXT_READY, || unsafe { (link.api.pa_context_get_state)(link.context) });
        ready.then_some(link)
    }

    fn drain(&self) -> Result<(), i32> {
        for _ in 0..256 {
            // SAFETY: our mainloop, without blocking.
            match unsafe { (self.api.pa_mainloop_iterate)(self.mainloop, 0, std::ptr::null_mut()) } {
                0 => break,
                n if n < 0 => return Err(NO_SERVER),
                _ => {}
            }
        }
        Ok(())
    }

    /// Runs the mainloop until `state` is `ready`; false after 2 s or past it.
    fn wait(&self, ready: c_int, state: impl Fn() -> c_int) -> bool {
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            let now = state();
            if now == ready {
                return true;
            }
            if now > ready || Instant::now() >= until || self.drain().is_err() {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Waits for `op`, then lets it go: its callbacks run no more.
    fn finish(&self, op: *mut c_void) -> bool {
        if op.is_null() {
            return false;
        }
        // SAFETY: the operation just made, let go only here.
        unsafe {
            let done = self.wait(OPERATION_DONE, || (self.api.pa_operation_get_state)(op));
            if (self.api.pa_operation_get_state)(op) == OPERATION_RUNNING {
                (self.api.pa_operation_cancel)(op);
            }
            (self.api.pa_operation_unref)(op);
            done
        }
    }

    fn sink_of(&self, card: u32) -> Result<Option<Sink>, i32> {
        let mut seek = Seek { api: &self.api, card, sink: None };
        // SAFETY: `seek` outlives the operation, which ends or is cancelled in `finish`.
        let op = unsafe { (self.api.pa_context_get_sink_info_list)(self.context, sink_info, (&raw mut seek).cast()) };
        if self.finish(op) { Ok(seek.sink) } else { Err(NO_SERVER) }
    }

    /// How many streams but ours play on sink `index`.
    fn others_on(&self, index: u32) -> u32 {
        let mut count = Count { sink: index, own: self.own.get(), n: 0 };
        // SAFETY: as in `sink_of`.
        let op = unsafe { (self.api.pa_context_get_sink_input_info_list)(self.context, input_info, (&raw mut count).cast()) };
        self.finish(op);
        count.n
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        // SAFETY: made in this order, with no other owners.
        unsafe {
            if !self.context.is_null() {
                (self.api.pa_context_disconnect)(self.context);
                (self.api.pa_context_unref)(self.context);
            }
            if !self.mainloop.is_null() {
                (self.api.pa_mainloop_free)(self.mainloop);
            }
        }
    }
}

struct Seek<'a> {
    api: &'a Api,
    card: u32,
    sink: Option<Sink>,
}

fn controller_layout(map: &ChannelMap) -> bool {
    map.channels == 4 && [QUAD, AUX].iter().any(|layout| layout == &map.positions[..4])
}

unsafe extern "C" fn sink_info(_: *mut c_void, info: *const SinkInfo, end: c_int, data: *mut c_void) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if end != 0 || info.is_null() || data.is_null() {
            return;
        }
        // SAFETY: the info is lent for this call; `data` is the caller's `Seek`.
        let (info, seek) = unsafe { (&*info, &mut *data.cast::<Seek<'_>>()) };
        if info.name.is_null() || info.proplist.is_null() || info.sample_spec.channels != 4 || !controller_layout(&info.channel_map) {
            return;
        }
        let card = [c"alsa.card", c"api.alsa.pcm.card"].into_iter().find_map(|key| {
            // SAFETY: the property list and its strings live for this call.
            let value = unsafe { (seek.api.pa_proplist_gets)(info.proplist, key.as_ptr()) };
            // SAFETY: not null, so a NUL-terminated string.
            (!value.is_null()).then(|| unsafe { CStr::from_ptr(value) }.to_str().ok()?.parse::<u32>().ok())?
        });
        if card == Some(seek.card) && seek.sink.is_none() {
            // SAFETY: not null (above).
            let name = unsafe { CStr::from_ptr(info.name) }.to_owned();
            seek.sink = Some(Sink { name, index: info.index, map: info.channel_map });
        }
    }));
}

struct Count {
    sink: u32,
    own: u32,
    n: u32,
}

unsafe extern "C" fn input_info(_: *mut c_void, info: *const InputInfo, end: c_int, data: *mut c_void) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if end != 0 || info.is_null() || data.is_null() {
            return;
        }
        // SAFETY: the info is lent for this call; `data` is the caller's `Count`.
        let (info, count) = unsafe { (&*info, &mut *data.cast::<Count>()) };
        if info.sink == count.sink && info.index != count.own && info.corked == 0 {
            count.n += 1;
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_actuators_are_fed() {
        let mut wide = vec![[1.0; 4]];
        widen(&[[0.5, -0.5]], &mut wide);
        assert_eq!(wide, [[0.0, 0.0, 0.5, -0.5]]);
    }
}
