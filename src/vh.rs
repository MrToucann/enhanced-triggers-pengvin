//! ViceHook's table of functions, filled from PengVIn's host (ABI v1.6).

use std::ffi::{CStr, CString, c_char, c_void};
use std::sync::OnceLock;

use pengvin_mod::native_watch::NativeWatchDesc;
use pengvin_mod::{Host, LogLevel};

/// What ViceHook took as the plugin's module; unused on PengVIn.
pub(crate) type HMODULE = *mut c_void;

pub(crate) type KeyHandler = unsafe extern "C" fn(u32, u16, u8, i32, i32, i32, i32);
pub(crate) type Script = unsafe extern "C" fn();

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Pad {
    pub buttons: u16,
    pub triggers: [u8; 2],
    pub sticks: [i16; 4],
}

pub(crate) const BLOCK_KEYBOARD: u32 = 1;
pub(crate) const BLOCK_PAD_NAV: u32 = 2;

/// (id, what it was given, how many cells, what it gave back)
pub(crate) type Watcher = unsafe extern "C" fn(u64, *const u64, i32, *const u64);

pub(crate) struct Api {
    pub module: HMODULE,
    pub script_register: unsafe extern "C" fn(HMODULE, Script),
    pub script_unregister: unsafe extern "C" fn(HMODULE),
    script_wait: unsafe extern "C" fn(u32),
    pub key_register: unsafe extern "C" fn(KeyHandler),
    pub key_unregister: unsafe extern "C" fn(KeyHandler),
    block_input: unsafe extern "C" fn(u32),
    block_key: Option<unsafe extern "C" fn(i32)>,
    pad_state: unsafe extern "C" fn(*mut Pad) -> i32,
    draw_rect: unsafe extern "C" fn(f32, f32, f32, f32, u32),
    draw_text: unsafe extern "C" fn(*const c_char, f32, f32, f32, u32, i32),
    notify: unsafe extern "C" fn(*const c_char),
    log_line: unsafe extern "C" fn(*const c_char),
    game_version: unsafe extern "C" fn() -> u32,
    hook_version: unsafe extern "C" fn() -> u32,
    game_base: unsafe extern "C" fn() -> *mut c_void,
    native: (unsafe extern "C" fn(u64), unsafe extern "C" fn(u64), unsafe extern "C" fn() -> *const u64),
    exists: Option<unsafe extern "C" fn(u64) -> i32>,
    /// Since ViceHook 0.9.1: whether the game is visible to the player.
    in_view: Option<unsafe extern "C" fn() -> i32>,
    /// Since ViceHook 0.10.0: a function to run before a reload unloads the plugin.
    pub unload_register: Option<unsafe extern "C" fn(HMODULE, unsafe extern "C" fn())>,
    /// Since ViceHook 0.10.0: a function that hears of each call of the game's own scripts.
    native_watch: Option<unsafe extern "C" fn(u64, Watcher) -> i32>,
}

// SAFETY: plain function addresses and a module handle.
unsafe impl Send for Api {}
unsafe impl Sync for Api {}

static HOST: OnceLock<Host> = OnceLock::new();
static API: OnceLock<Api> = OnceLock::new();

/// From `NativeMod::init`, before anything asks for `api()`.
pub(crate) fn bind(host: Host) {
    let _ = HOST.set(host);
}

pub(crate) fn host() -> Option<Host> {
    HOST.get().copied()
}

/// The table; `None` before `bind`.
pub(crate) fn api() -> Option<&'static Api> {
    HOST.get()?;
    Some(API.get_or_init(|| Api {
        module: std::ptr::null_mut(),
        // PengVIn drives the mod through `NativeMod`: no script thread of its own to
        // register or wait on, and keys and unloading arrive as trait calls.
        script_register: shim::script_register,
        script_unregister: shim::module,
        script_wait: shim::number,
        key_register: shim::key,
        key_unregister: shim::key,
        block_input: shim::block_input,
        block_key: Some(shim::block_key),
        pad_state: shim::pad_state,
        draw_rect: shim::draw_rect,
        draw_text: shim::draw_text,
        notify: shim::notify,
        log_line: shim::log_line,
        game_version: shim::game_version,
        hook_version: shim::hook_version,
        game_base: shim::game_base,
        native: (shim::native_init, shim::native_push, shim::native_call),
        exists: Some(shim::native_exists),
        in_view: Some(shim::in_view),
        unload_register: None,
        native_watch: Some(shim::native_watch),
    }))
}

/// ViceHook's text (parts of the window; `size` is the em as a part of its height) as PengVIn's:
/// pixels, and a multiple of its 16 px font, which it has grown for tall pictures already.
/// PengVIn's `y` is the top of the capitals, ViceHook's the top of the line.
fn text_place(x: f32, y: f32, size: f32, vw: f32, vh: f32) -> (f32, f32, f32) {
    let rows = vh as u64;
    let font = [2000_u64, 1333].into_iter().find(|&milli| rows * 1000 + 999 >= milli * 1080).unwrap_or(1000);
    let em = size * vh;
    ((x * vw).round(), (y * vh + 0.15 * em).round(), em / (16.0 * font as f32 / 1000.0))
}

/// ViceHook's shapes on top of the host. All need `bind` first.
mod shim {
    use std::cell::RefCell;

    use pengvin_mod::input as pv;

    use super::*;

    fn host() -> Host {
        *HOST.get().expect("vh::bind first")
    }

    pub(super) unsafe extern "C" fn script_register(_: HMODULE, _: Script) {}
    pub(super) unsafe extern "C" fn module(_: HMODULE) {}
    pub(super) unsafe extern "C" fn number(_: u32) {}
    pub(super) unsafe extern "C" fn key(_: KeyHandler) {}

    pub(super) unsafe extern "C" fn block_input(mask: u32) {
        // BLOCK_KEYBOARD and BLOCK_PAD_NAV have PengVIn's values.
        host().input().block_title(mask);
    }
    pub(super) unsafe extern "C" fn block_key(vk: i32) {
        if let Ok(vk) = u8::try_from(vk) {
            host().input_ext().block_key(vk);
        }
    }

    /// PengVIn's pad in XInput's units and button bits.
    pub(super) unsafe extern "C" fn pad_state(out: *mut Pad) -> i32 {
        let Some(p) = (0..4).find_map(|slot| host().input().pad_state(slot)) else {
            return 0;
        };
        let buttons = [
            (pv::PAD_DPAD_UP, 0x0001),
            (pv::PAD_DPAD_DOWN, 0x0002),
            (pv::PAD_DPAD_LEFT, 0x0004),
            (pv::PAD_DPAD_RIGHT, 0x0008),
            (pv::PAD_MENU, 0x0010),
            (pv::PAD_VIEW, 0x0020),
            (pv::PAD_LEFT_THUMB, 0x0040),
            (pv::PAD_RIGHT_THUMB, 0x0080),
            (pv::PAD_LEFT_SHOULDER, 0x0100),
            (pv::PAD_RIGHT_SHOULDER, 0x0200),
            (pv::PAD_A, 0x1000),
            (pv::PAD_B, 0x2000),
            (pv::PAD_X, 0x4000),
            (pv::PAD_Y, 0x8000),
        ]
        .iter()
        .filter(|(theirs, _)| p.buttons & theirs != 0)
        .fold(0u16, |all, (_, ours)| all | ours);
        let trigger = |v: f32| (v.clamp(0.0, 1.0) * 255.0) as u8;
        // PengVIn's Y axes point up, as XInput's do.
        let stick = |v: f32| (v.clamp(-1.0, 1.0) * 32767.0) as i16;
        // SAFETY: the caller's `Pad`.
        unsafe {
            *out = Pad {
                buttons,
                triggers: [trigger(p.left_trigger), trigger(p.right_trigger)],
                sticks: [stick(p.left_x), stick(p.left_y), stick(p.right_x), stick(p.right_y)],
            }
        };
        1
    }

    /// # Safety
    /// `text` is a NUL-terminated string.
    unsafe fn text<'a>(text: *const c_char) -> std::borrow::Cow<'a, str> {
        unsafe { CStr::from_ptr(text) }.to_string_lossy()
    }

    /// The picture's size in pixels: what PengVIn's `draw2d` counts in.
    fn view() -> (f32, f32) {
        match host().memory_ext().output_size() {
            (width, height) if width > 0 && height > 0 => (width as f32, height as f32),
            _ => (1920.0, 1080.0),
        }
    }
    pub(super) unsafe extern "C" fn draw_rect(x: f32, y: f32, w: f32, h: f32, rgba: u32) {
        let (vw, vh) = view();
        // Both edges to whole pixels, so that neighbours leave no seam; nothing thinner than one.
        let (left, top) = ((x * vw).round(), (y * vh).round());
        let (right, bottom) = (((x + w) * vw).round(), ((y + h) * vh).round());
        host().draw2d().rect(left, top, (right - left).max(1.0), (bottom - top).max(1.0), rgba);
    }
    pub(super) unsafe extern "C" fn draw_text(t: *const c_char, x: f32, y: f32, size: f32, rgba: u32, align: i32) {
        let (vw, vh) = view();
        let (x, y, scale) = text_place(x, y, size, vw, vh);
        host().draw2d().text(&unsafe { text(t) }, x, y, scale, rgba, align);
    }
    pub(super) unsafe extern "C" fn notify(t: *const c_char) {
        host().toast(&unsafe { text(t) }, 4000);
    }
    pub(super) unsafe extern "C" fn log_line(t: *const c_char) {
        host().log(LogLevel::Info, &unsafe { text(t) });
    }

    /// The title's PE timestamp: what `BUILD` in `lib.rs` is.
    pub(super) unsafe extern "C" fn game_version() -> u32 {
        host().title_timestamp()
    }
    /// Only ever logged; ABI 1.6 in ViceHook's packing.
    pub(super) unsafe extern "C" fn hook_version() -> u32 {
        0x0001_0600
    }
    pub(super) unsafe extern "C" fn game_base() -> *mut c_void {
        host().title_base() as *mut c_void
    }

    thread_local! {
        /// The call being built: id and cells.
        static CALL: RefCell<(u64, Vec<u64>)> = const { RefCell::new((0, Vec::new())) };
        static RESULT: std::cell::Cell<[u64; 2]> = const { std::cell::Cell::new([0; 2]) };
    }

    pub(super) unsafe extern "C" fn native_init(id: u64) {
        CALL.with_borrow_mut(|call| {
            call.0 = id;
            call.1.clear();
        });
    }
    pub(super) unsafe extern "C" fn native_push(cell: u64) {
        CALL.with_borrow_mut(|call| call.1.push(cell));
    }
    /// Zeros off the script thread.
    pub(super) unsafe extern "C" fn native_call() -> *const u64 {
        let natives = host().natives();
        let mut got = [0u64; 2];
        if natives.on_script_thread() {
            // Taken out, so a watcher that runs inside the call can make its own.
            let (id, cells) = CALL.with_borrow_mut(|call| (call.0, std::mem::take(&mut call.1)));
            // SAFETY: the ids and cells are the callers', as they were under ViceHook.
            if !unsafe { natives.invoke(id, &cells, &mut got) } {
                got = [0; 2];
            }
        }
        RESULT.with(|r| {
            r.set(got);
            r.as_ptr().cast::<u64>().cast_const()
        })
    }
    pub(super) unsafe extern "C" fn native_exists(id: u64) -> i32 {
        host().natives().exists(id) as i32
    }
    pub(super) unsafe extern "C" fn in_view() -> i32 {
        host().input().window_focused() as i32
    }

    /// `user` is the `Watcher` given to `native_watch`.
    unsafe extern "C" fn watched(user: usize, hash: u64, args: *const u64, argc: u32, results: *const u64) {
        // SAFETY: set from a `Watcher` below.
        let by = unsafe { std::mem::transmute::<usize, Watcher>(user) };
        let _ = std::panic::catch_unwind(|| unsafe { by(hash, args, argc as i32, results) });
    }
    pub(super) unsafe extern "C" fn native_watch(id: u64, by: Watcher) -> i32 {
        static REGISTERED: std::sync::Mutex<Vec<(u64, usize)>> = std::sync::Mutex::new(Vec::new());
        let key = (id, by as usize);
        let mut reg = REGISTERED.lock().unwrap_or_else(|e| e.into_inner());
        if reg.contains(&key) {
            return 1;
        }
        let api = host().raw().native_watch;
        let desc = NativeWatchDesc {
            size: size_of::<NativeWatchDesc>() as u32,
            hash: id,
            pre: None,
            post: Some(watched),
            user: by as usize,
        };
        // SAFETY: the description is lent for the call only.
        let ok = unsafe { (api.watch)(api.ctx, &desc) } != 0;
        if ok {
            reg.push(key);
        }
        i32::from(ok)
    }
}

fn c(text: &str) -> CString {
    CString::new(text.replace('\0', "")).unwrap_or_default()
}

/// Everything below: from the script (or a key handler) only.
impl Api {
    pub fn wait(&self) {
        unsafe { (self.script_wait)(0) }
    }
    pub fn rect(&self, x: f32, y: f32, w: f32, h: f32, rgba: u32) {
        unsafe { (self.draw_rect)(x, y, w, h, rgba) }
    }
    /// `align`: 0 left, 1 centre, 2 right.
    pub fn text(&self, text: &str, x: f32, y: f32, size: f32, rgba: u32, align: i32) {
        unsafe { (self.draw_text)(c(text).as_ptr(), x, y, size, rgba, align) }
    }
    pub fn notify(&self, text: &str) {
        unsafe { (self.notify)(c(text).as_ptr()) }
    }
    pub fn log(&self, text: &str) {
        unsafe { (self.log_line)(c(text).as_ptr()) }
    }
    /// All its pads as one; None when it has none.
    pub fn pad(&self) -> Option<Pad> {
        let mut pad = Pad::default();
        (unsafe { (self.pad_state)(&mut pad) } != 0).then_some(pad)
    }
    /// Keeps the menu's keys and pad buttons from the game this frame.
    pub fn block(&self, keys: &[i32]) {
        unsafe {
            match self.block_key {
                Some(block_key) => {
                    keys.iter().for_each(|&k| block_key(k));
                    (self.block_input)(BLOCK_PAD_NAV);
                }
                None => (self.block_input)(BLOCK_KEYBOARD | BLOCK_PAD_NAV),
            }
        }
    }
    /// Keeps the pad's d-pad, A and B from the game this frame.
    pub fn block_pad(&self) {
        unsafe { (self.block_input)(BLOCK_PAD_NAV) }
    }
    /// Calls a native that only reads. Every value is 8-byte cells; an entity
    /// (the player's ped) is two of them.
    pub fn ask(&self, id: u64, cells: &[u64]) -> [u64; 2] {
        unsafe {
            (self.native.0)(id);
            cells.iter().for_each(|&c| (self.native.1)(c));
            let ret = (self.native.2)();
            if ret.is_null() { [0; 2] } else { [*ret, *ret.add(1)] }
        }
    }
    /// From now on `by` hears of each call that the game's own scripts make to `id`: on their
    /// thread, just after it. From the script only; a reload forgets it. False: it cannot.
    pub(crate) fn watch(&self, id: u64, by: Watcher) -> bool {
        // SAFETY: ViceHook's export, with a function of this module.
        self.native_watch.is_some_and(|f| unsafe { f(id, by) } != 0)
    }
    pub fn has(&self, id: u64) -> bool {
        self.exists.is_none_or(|f| unsafe { f(id) } != 0)
    }
    /// Whether the game is in front (or in plain view); true where ViceHook does not tell.
    pub fn in_view(&self) -> bool {
        self.in_view.is_none_or(|f| unsafe { f() } != 0)
    }
    pub fn game_version(&self) -> u32 {
        unsafe { (self.game_version)() }
    }
    pub fn hook_version(&self) -> u32 {
        unsafe { (self.hook_version)() }
    }
    pub fn game_base(&self) -> usize {
        unsafe { (self.game_base)() as usize }
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::sync::Mutex;

    /// What was drawn: `R x y w h rgba` and `T x y size rgba align text`.
    pub(crate) static DRAWN: Mutex<Vec<String>> = Mutex::new(Vec::new());

    unsafe extern "C" fn rect(x: f32, y: f32, w: f32, h: f32, c: u32) {
        DRAWN.lock().unwrap().push(format!("R 0 {x} {y} {w} {h} {c:08x}"));
    }
    unsafe extern "C" fn text(t: *const c_char, x: f32, y: f32, s: f32, c: u32, a: i32) {
        let t = unsafe { std::ffi::CStr::from_ptr(t) }.to_str().unwrap();
        DRAWN.lock().unwrap().push(format!("T 0 {x} {y} {s} {c:08x} {a} {t}"));
    }
    unsafe extern "C" fn no_pad(_: *mut Pad) -> i32 {
        0
    }
    unsafe extern "C" fn a(_: HMODULE, _: Script) {}
    unsafe extern "C" fn b(_: HMODULE) {}
    unsafe extern "C" fn u(_: u32) {}
    unsafe extern "C" fn k(_: KeyHandler) {}
    unsafe extern "C" fn t(_: *const c_char) {}
    unsafe extern "C" fn v() -> u32 {
        0
    }
    unsafe extern "C" fn p() -> *mut c_void {
        std::ptr::null_mut()
    }

    unsafe extern "C" fn c64(_: u64) {}
    unsafe extern "C" fn none() -> *const u64 {
        std::ptr::null()
    }

    /// A game that answers: what each native says, by its id and what it was given (None: zeros).
    pub(crate) type Says = Box<dyn Fn(u64, &[u64]) -> Option<[u64; 2]> + Send>;
    static GAME: Mutex<Option<Says>> = Mutex::new(None);
    static ASKED: Mutex<(u64, Vec<u64>)> = Mutex::new((0, Vec::new()));

    unsafe extern "C" fn begins(id: u64) {
        *ASKED.lock().unwrap() = (id, Vec::new());
    }
    unsafe extern "C" fn given(cell: u64) {
        ASKED.lock().unwrap().1.push(cell);
    }
    unsafe extern "C" fn says() -> *const u64 {
        static SAID: Mutex<[u64; 2]> = Mutex::new([0; 2]);
        let (id, cells) = ASKED.lock().unwrap().clone();
        let said = GAME.lock().unwrap().as_ref().and_then(|says| says(id, &cells)).unwrap_or([0; 2]);
        let mut to = SAID.lock().unwrap();
        *to = said;
        to.as_ptr()
    }

    pub(crate) fn game(says_what: Says) -> Api {
        *GAME.lock().unwrap() = Some(says_what);
        Api { native: (begins, given, says), ..api() }
    }

    static WATCHER: Mutex<Option<(u64, Watcher)>> = Mutex::new(None);
    unsafe extern "C" fn watched(id: u64, by: Watcher) -> i32 {
        *WATCHER.lock().unwrap() = Some((id, by));
        1
    }
    /// The game's own scripts call `id`.
    pub(crate) fn call(id: u64, cells: &[u64]) {
        if let Some((_, by)) = WATCHER.lock().unwrap().filter(|w| w.0 == id) {
            // SAFETY: as many cells as it is told.
            unsafe { by(id, cells.as_ptr(), cells.len() as i32, std::ptr::null()) };
        }
    }

    pub(crate) fn with_pad(pad_state: unsafe extern "C" fn(*mut Pad) -> i32) -> Api {
        Api { pad_state, ..api() }
    }

    pub(crate) fn api() -> Api {
        Api {
            module: std::ptr::null_mut(),
            script_register: a,
            script_unregister: b,
            script_wait: u,
            key_register: k,
            key_unregister: k,
            block_input: u,
            block_key: None,
            pad_state: no_pad,
            draw_rect: rect,
            draw_text: text,
            notify: t,
            log_line: t,
            game_version: v,
            hook_version: v,
            game_base: p,
            native: (c64, c64, none),
            exists: None,
            in_view: None,
            unload_register: None,
            native_watch: Some(watched),
        }
    }
}

#[cfg(test)]
mod draw_tests {
    use super::text_place;

    #[test]
    fn text_is_placed_in_pixels_at_every_height() {
        let at = |vw, vh| text_place(0.5, 0.25, 0.02, vw, vh);
        assert_eq!(at(1920.0, 1080.0), (960.0, 273.0, 1.35));
        for (got, want) in [(at(2560.0, 1440.0), 1.35), (at(3840.0, 2160.0), 1.35)] {
            assert!((got.2 - want).abs() < 0.01, "{got:?}");
        }
    }
}
