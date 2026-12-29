//! Enhanced Triggers for GTA VI (Xbox Series build 1.0.2.1) with a DualSense,
//! as a PengVIn mod: the Enhanced trigger style of the VODKA pull request
//! #2443, with a menu of its own.
#![allow(non_snake_case)]
#![cfg_attr(test, allow(dead_code))]

mod abs;
mod ammo;
mod berserk;
mod case;
mod chute;
mod cost;
mod cover;
mod feel;
mod fire;
mod fishing;
mod ground;
mod gym;
mod hands;
mod haptics;
mod hidraw;
mod hits;
mod inputs;
mod lang;
mod light;
mod loader;
mod love;
mod menu;
mod os;
mod out;
mod models;
mod pace;
mod pad;
mod rain;
mod ride;
mod settings;
mod steps;
mod swipe;
mod telemetry;
mod title;
mod top;
mod trigger;
mod unload;
mod update;
mod vh;
mod watch;

/// Serializes unit tests that share global static state (settings, cost, mock natives, pad).
#[cfg(test)]
pub(crate) fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Tests only: how much memory this program has in use, by its allocations.
#[cfg(test)]
pub(crate) mod heap {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicIsize, Ordering::Relaxed};

    pub static LIVE: AtomicIsize = AtomicIsize::new(0);
    struct Counted;
    // SAFETY: the system's own, counted.
    unsafe impl GlobalAlloc for Counted {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            LIVE.fetch_add(layout.size() as isize, Relaxed);
            unsafe { System.alloc(layout) }
        }
        unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
            LIVE.fetch_sub(layout.size() as isize, Relaxed);
            unsafe { System.dealloc(at, layout) }
        }
    }
    #[global_allocator]
    static ALL: Counted = Counted;
}

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};

use crate::os::tick_ms;
use pengvin_mod::actions::{ActionId, KeyChord};
use pengvin_mod::config::ConfigId;
use pengvin_mod::input::{Pad, VK_F3};
use pengvin_mod::{Host, NativeMod, declare_mod};

const NAME: &str = "EnhancedTriggers";
/// The title's PE timestamp in build 1.0.2.1.
const BUILD: u32 = 1_794_606_036;

/// Why the mod does not run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Problem {
    OtherBuild,
    Failed,
}

/// When the script last ran (ms; 0: not yet). The pause menu, the map in it, holds scripts.
static RAN: AtomicU64 = AtomicU64::new(0);
/// After this long without a frame of the script (ms) the game is paused.
const PAUSE: u64 = 400;

fn paused() -> bool {
    let ran = RAN.load(Relaxed);
    ran != 0 && tick_ms().wrapping_sub(ran) > PAUSE
}

/// What the triggers are to go by now.
pub(crate) fn now() -> feel::Now {
    let (wheel, pulls) = pad::for_triggers();
    let now = title::now(pulls);
    let o = settings::options();
    let zone = match now.kind {
        _ if !now.in_vehicle => None,
        crate::ride::Kind::Other if o.notch > 0 && o.kickdown > 0 => Some(o.notch_zone),
        // A motorcycle: full gas (93%) is past the last zone.
        // With a notch on its grip, past the notch as in a car.
        crate::ride::Kind::Motorcycle if o.bike_kickdown > 0 => Some(if o.bike_notch > 0 { o.bike_zone } else { 8 }),
        _ => None,
    };
    let ms = tick_ms();
    let kickdown = feel::KICK.lock().unwrap_or_else(|e| e.into_inner()).step(pulls[1], zone, ms);
    let (chute, opens) = chute::now();
    let (hands, beat) = hands::now(wheel, pulls);
    feel::Now { paused: paused(), wheel, kickdown, chute, opens, hands, beat, gym: gym::now(now.titles, now.in_vehicle, pulls), hit: gym::hit(), fishing: fishing::now(now.titles, now.in_vehicle, pulls), ..now }
}

/// Whether the title's own part runs: without it, the weapon in the player's hand is not known.
static RUNS: AtomicBool = AtomicBool::new(false);
/// The title has been hooked, or found unfit for it (once).
static STARTED: AtomicBool = AtomicBool::new(false);
/// The menu key or the host's action was pressed.
static TOGGLE: AtomicBool = AtomicBool::new(false);
static TOGGLED_AT: AtomicU64 = AtomicU64::new(0);
/// The host's "enabled" setting (0: none).
static ENABLED: AtomicU64 = AtomicU64::new(0);

unsafe extern "C" fn toggle_action(_: usize, _: ActionId) {
    TOGGLE.store(true, Relaxed);
}

fn start_log(host: Host) -> std::path::PathBuf {
    let dir = match host.data_dir() {
        "" => std::path::PathBuf::from(".pengvin/logs"),
        dir => dir.into(),
    };
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(file) = std::fs::File::create(dir.join(format!("{NAME}.log"))) {
        let _ = tracing_subscriber::fmt().with_writer(std::sync::Mutex::new(file)).with_ansi(false).with_target(false).try_init();
    }
    dir
}

/// A startup milestone: in the mod's own log and in PengVIn's.
pub(crate) fn milestone(text: &str) {
    tracing::info!("{text}");
    if let Some(api) = vh::api() {
        api.log(text);
    }
}

/// Once, on the script thread, when the title is there.
fn start(api: &vh::Api, host: Host) {
    let base = host.title_base();
    let problem = if host.title_timestamp() != BUILD {
        milestone(&format!("build check: unknown title build {:#010x}", host.title_timestamp()));
        Some(Problem::OtherBuild)
    } else {
        milestone("build check: the known title build");
        if !pad::install() {
            tracing::warn!("pad: it cannot be read: no weapon wheel on PlayStation pads");
        }
        if !out::install() {
            tracing::warn!("pad: nothing can be written to it");
        }
        // SAFETY: the mapped title of the build the offsets are for, on its script
        // thread. The hooks come out again in `shutdown`.
        let title = unsafe { title::install(base) }.map_err(|e| tracing::warn!("title: {e}")).err().map(|()| Problem::Failed);
        milestone(if title.is_none() { "title: hooked" } else { "title: not hooked" });
        if title.is_none() {
            let engine = telemetry::install(base);
            milestone(&format!("telemetry: {}", if engine { "the engine's own numbers are read" } else { "not read here: no rev limiter" }));
            let wheels = abs::install(base);
            milestone(&format!("abs: {}", if wheels { "the wheels are read" } else { "the wheels are not read here, only how fast a car slows" }));
        }
        title
    };
    menu::set_problem(problem);
    RUNS.store(problem.is_none(), Relaxed);
    let state = problem.map_or("running".to_owned(), |p| format!("not running ({p:?})"));
    milestone(&format!("{NAME} {}: {state}", env!("CARGO_PKG_VERSION")));
    api.notify(&format!(
        "Enhanced Triggers{}   {}",
        if problem.is_some() { format!(": {}", lang::tr("NOT running")) } else { String::new() },
        menu::opened_by(),
    ));
    update::start();
}

/// One frame of the script. Without a player (`ready` false) the game's world is not asked about.
fn frame(api: &vh::Api, ready: bool) {
    let _timed = cost::Timed::start(cost::Site::Script);
    RAN.store(tick_ms(), Relaxed);
    let part = cost::Timed::start(cost::Site::Menu);
    menu::frame(api);
    drop(part);
    if RUNS.load(Relaxed) {
        haptics::poll();
    }
    if ready {
        world(api);
    }
    update::poll(api);
}

/// What asks about the player, their vehicle and their surroundings.
fn world(api: &vh::Api) {
    let (weapon, gun) = title::gun();
    let part = cost::Timed::start(cost::Site::Ammo);
    ammo::poll(api, weapon, gun);
    pace::poll(api, gun);
    drop(part);
    let part = cost::Timed::start(cost::Site::Ride);
    ride::poll(api, title::driving());
    drop(part);
    let part = cost::Timed::start(cost::Site::Gym);
    gym::poll(api);
    drop(part);
    let part = cost::Timed::start(cost::Site::Fishing);
    fishing::poll(api, weapon);
    drop(part);
    chute::poll(api, title::driving());
    if RUNS.load(Relaxed) {
        hands::poll(api, weapon, title::driving());
        rain::poll(api);
        steps::poll(api, title::driving());
    }
    watch::poll(api);
    hits::poll(api);
    swipe::poll(api);
}

struct EnhancedTriggersMod {
    host: Host,
}

impl NativeMod for EnhancedTriggersMod {
    const HAS_OVERLAY: bool = true;
    const HAS_KEY_LISTENER: bool = true;
    const HAS_GAMEPAD_LISTENER: bool = true;

    fn init(host: Host) -> Result<Self, String> {
        vh::bind(host);
        let dir = start_log(host);
        tracing::info!("{NAME} {} on PengVIn", env!("CARGO_PKG_VERSION"));
        settings::load(dir.join(format!("{NAME}.ini")));
        fire::lives_in(&dir);
        Ok(Self { host })
    }

    fn register(&self, host: Host) -> Result<(), String> {
        let enabled = host.config().register_bool("enabled", "Enable Enhanced Triggers", "Trigger effects and the mod's menu.", true, None, 0);
        ENABLED.store(enabled.map_or(0, u64::from), Relaxed);
        host.actions()
            .action("toggle_menu", "Toggle Enhanced Triggers Menu")
            .default_key(KeyChord::key(VK_F3))
            .on_trigger(toggle_action, 0);
        Ok(())
    }

    fn tick(&self, _frame: u32, _dt: f64, player_ready: bool) {
        let Some(api) = vh::api() else { return };
        let id = ENABLED.load(Relaxed);
        let on = id == 0 || self.host.config().get_bool(id as ConfigId);
        out::set_active(on);
        if !on {
            haptics::off();
            return;
        }
        if !STARTED.load(Relaxed) {
            // Also on the landing screen: the menu and the pad are there before a player is.
            if self.host.title_base() == 0 {
                return;
            }
            STARTED.store(true, Relaxed);
            start(api, self.host);
        }
        let now = tick_ms();
        // The key listener and the host's action may both tell of one press.
        if TOGGLE.swap(false, Relaxed) && now.saturating_sub(TOGGLED_AT.swap(now, Relaxed)) > 150 {
            menu::toggle();
        }
        frame(api, player_ready);
    }

    fn on_key(&self, vk: u8, down: bool, repeats: u16, _modifiers: u8) -> bool {
        let id = ENABLED.load(Relaxed);
        if id != 0 && !self.host.config().get_bool(id as ConfigId) {
            return false;
        }
        menu::key(u32::from(vk), down && repeats > 0, !down);
        false
    }

    /// Touchpad swipes are pressed here, and the open menu's buttons kept from the game.
    fn on_gamepad(&self, _slot: u32, connected: bool, pad: &mut Pad) -> u32 {
        let id = ENABLED.load(Relaxed);
        if !connected || (id != 0 && !self.host.config().get_bool(id as ConfigId)) {
            return 0;
        }
        pad::on_gamepad(pad)
    }

    fn shutdown(&self) {
        unload::run();
    }
}

declare_mod!(EnhancedTriggersMod);
