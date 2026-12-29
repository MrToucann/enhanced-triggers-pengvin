# Enhanced Triggers (PengVIn Linux Port)

Native Linux PengVIn (ABI v1.6) port of [`kGierek/enhanced-triggers`](https://github.com/kGierek/enhanced-triggers) for **the title (build 1.0.2.1)** with a **Sony DualSense / DualSense Edge** controller.

## Features
- **Adaptive Triggers (USB):** Weapon-specific pulls with hardware-synced bump gating and auto-fire vibration synced to fire rate & Focus slow-mo, empty-ammo click, vehicle ignition, progressive gas/brake, wheel-slip ABS pulsing, rev limiter, gear-shift snaps, speed-limiter notch + kickdown, motorcycles, boats, planes, helicopters, parachute brake lines, gym machines, fishing rod tension, and hold-hands heartbeat.
- **Lightbar & Player LEDs:** Engine RPM shift-light, police chase / siren, wanted stars on the 5 touchpad LEDs, health/heal/death pulses, Jason/Lucia character colors, hit markers, relationship & criminal profile feedback, and real-time lightning flashes.
- **Touchpad Swipes:** 1-finger directional swipes over `/dev/hidraw*` mapped to pad combos or keyboard keys.
- **4-Channel USB Audio Haptics (PipeWire / PulseAudio):** Optional custom haptics mixer (loads `libpulse.so.0` at runtime) with 17 per-category sound-bank sliders, softness/priority ducking, and synthesized footsteps, puddles, rain, and snow. Automatically coexists with PengVIn's built-in haptics stream without doubling base-game haptics.
- **In-Game Menu & PengVIn Integration:** Full 30-page overlay menu (`F3` or `R1 + D-pad Down`, 5 themes, 17 languages, `EnhancedTriggers.ini`) plus master toggle & rebindable hotkey in **Pause → Settings → PengVIn → Mods**.

## Requirements
- **PengVIn** with native mod ABI `1.6` (v0.3.1+) and title build `1.0.2.1`
- **DualSense** (`054C:0CE6`) or **DualSense Edge** (`054C:0DF2`) with read/write access to `/dev/hidraw*`
  - **USB:** Full adaptive triggers, lightbar, touchpad swipes, and optional 4-channel USB audio haptics
  - **Bluetooth:** Touchpad swipes and menu navigation; adaptive triggers and lightbar automatically fall back to PengVIn's built-in controller output to avoid sequence-counter conflicts

## Usage
1. Install from the PengVIn Mod Browser (or place `enhanced-triggers/` in `~/.local/share/PengVIn/mods/`) and enable **Enhanced Triggers** in **PengVIn Launcher → Mods**.
2. Load into Story Mode and press **`F3`** or **`R1 + D-pad Down`** to open the menu.
3. Optional: To try synthesized footsteps/rain haptics over USB, open **`F3` → Haptics**, enable **Haptics** and **Footsteps** / **Rain**, and ensure your DualSense USB audio output volume is at 100% in your system mixer.
4. Logs and `EnhancedTriggers.ini` are stored in `~/.local/share/PengVIn/mods/.pengvin/data/enhanced-triggers/` (and startup summary in `.pengvin/logs/enhanced-triggers.log`).

## Credits & License
- Original Windows mod by **kGierek**: https://github.com/kGierek/enhanced-triggers
- Licensed under **GPL-3.0-or-later** (see `LICENSE` and `THIRD-PARTY.txt`).
