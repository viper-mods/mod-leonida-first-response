//! 3-Stage Emergency Lighting & Siren Controller for Leonida First Response.
//!
//! Uses GTA VI 1.0.2.1's native vehicle lightbar parts component (`CMD_SET_LIGHT_MODE`,
//! `CMD_SET_LIGHT_GROUP2_A/B`), deferred siren audio controller (`PartsComp_SetLightModeAndSiren`,
//! `Siren_SyncAudio`, `Siren_Start`/`Siren_Stop`), `audVehicleSiren` tone flags (Wail / Yelp /
//! Priority), horn commands (`CMD_HORN_HOLD` / `CMD_HORN_PATTERN` with Horn-Over-Siren audio
//! ducking), and `TASK_VEHICLE_TEMP_ACTION` for Stage 3 Code-3 traffic pull-over clearing.

use alloc::format;
use alloc::string::String;

use viper::controls::{self, Control};
use viper::{Game, Result, ScriptHandle, Vec3, Vehicle};
use viper_rt::command::Args;

use crate::util::{approx_cos, approx_sin, classify_emergency_vehicle, forward_2d};
use crate::Shared;

// -------------------------------------------------------------------------------------------------
// Verified GTA VI 1.0.2.1 script command hashes
// -------------------------------------------------------------------------------------------------

/// `(Handle veh, u32 mode 0..5, u32 sub 0..2, i32 arg)`: sets visual emergency lightbar pattern
/// without enabling siren audio (used for Stage 1 silent lights & Stage 3 fast-flash patterns).
const CMD_SET_LIGHT_MODE: u64 = 0x23E8_2748_BCEE_97B8;
/// `(Handle veh, u32 mode, i32 flag, u32 sub, i32 arg)`: secondary emergency light group (group A).
const CMD_SET_LIGHT_GROUP2_A: u64 = 0x322D_BCF7_D628_E999;
/// `(Handle veh, u32 mode, i32 flag, u32 sub, i32 arg)`: secondary emergency light group (group B).
const CMD_SET_LIGHT_GROUP2_B: u64 = 0xE4DD_7ADC_A161_102B;
/// `(Handle veh) -> bool`: true when emergency lightbar mode != 0.
const CMD_IS_LIGHT_MODE_ON: u64 = 0x2BD8_340A_7E06_12F6;
/// `(Handle veh) -> bool`: true when emergency siren audio is active and unmuted.
const CMD_IS_SIREN_AUDIO_ON: u64 = 0xC320_47AE_EAF9_E21B;
/// `(Handle veh, i32 ms)`: holds the vehicle's horn/airhorn for `ms` milliseconds (`-1` default).
const CMD_HORN_HOLD: u64 = 0x7301_8455_AC00_2583;
/// `(Handle veh, u32 pattern_hash)`: plays a named horn pattern (`joaat("helddown")`).
const CMD_HORN_PATTERN: u64 = 0x78E4_9D9A_E5D8_99D9;
/// `joaat("helddown")`: continuous horn / airhorn pattern.
const HORN_PATTERN_HELDDOWN: u32 = 0x8395_04CB;
/// `(Handle driver, Handle veh, i32 action, i32 timeMs)`: temporary steering/braking manoeuvre.
const CMD_TASK_VEHICLE_TEMP_ACTION: u64 = 0x4CC6_1ED6_3BD6_2311;

const INPUT_VEH_HORN: Control = Control::named("INPUT_VEH_HORN");

/// Short airhorn tap duration (ms).
pub const AIRHORN_BURST_MS: u64 = 300;
/// Manual siren wind-up chirp duration (ms).
pub const WINDUP_BURST_MS: u64 = 460;
/// Fast-flash phase period for Stage 3 Code-3 lightbar pattern & reflections (ms).
const CODE3_FLASH_PERIOD_MS: u64 = 220;
/// Interval between Stage 3 Code-3 traffic pull-over pulses (ms).
const YIELD_PULSE_MS: u64 = 350;
/// Subtle HUD slide-switch refresh cadence while lights are active (ms).
const HUD_REFRESH_MS: u64 = 3200;

// -------------------------------------------------------------------------------------------------
// Pure 3-Stage Emergency Lighting & Siren State Machine (host-testable)
// -------------------------------------------------------------------------------------------------

/// 3-position slide-switch emergency lighting & siren stages.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum SirenStage {
    /// Stage 0: All emergency lights and siren audio off.
    #[default]
    Off = 0,
    /// Stage 1: Emergency lights only (silent approach / muted siren).
    Stage1LightsOnly = 1,
    /// Stage 2: Emergency lights + primary siren (Wail by default).
    Stage2Wail = 2,
    /// Stage 3: Full Code-3 — fast-flash pattern, Yelp/Priority tone, enhanced reflections,
    /// and aggressive NPC traffic pull-over clearing.
    Stage3Code3 = 3,
}

impl SirenStage {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Stage1LightsOnly,
            2 => Self::Stage2Wail,
            3 => Self::Stage3Code3,
            _ => Self::Off,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Stage 0 — Off",
            Self::Stage1LightsOnly => "Stage 1 — Lights Only (Silent)",
            Self::Stage2Wail => "Stage 2 — Lights + Primary Siren",
            Self::Stage3Code3 => "Stage 3 — Full Code-3",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Off => "OFF",
            Self::Stage1LightsOnly => "STAGE 1: LIGHTS ONLY (SILENT)",
            Self::Stage2Wail => "STAGE 2: LIGHTS + SIREN",
            Self::Stage3Code3 => "STAGE 3: CODE-3",
        }
    }

    pub fn next_up(self) -> Self {
        match self {
            Self::Off => Self::Stage1LightsOnly,
            Self::Stage1LightsOnly => Self::Stage2Wail,
            Self::Stage2Wail => Self::Stage3Code3,
            Self::Stage3Code3 => Self::Off,
        }
    }

    pub fn next_down(self) -> Self {
        match self {
            Self::Off => Self::Off,
            Self::Stage1LightsOnly => Self::Off,
            Self::Stage2Wail => Self::Stage1LightsOnly,
            Self::Stage3Code3 => Self::Stage2Wail,
        }
    }
}

/// Selectable siren tone profiles.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SirenTone {
    /// Classic sweeping primary siren.
    #[default]
    Wail = 0,
    /// Rapid intersection / pursuit tone.
    Yelp = 1,
    /// High-urgency phaser / priority tone.
    Priority = 2,
}

impl SirenTone {
    pub fn next(self) -> Self {
        match self {
            Self::Wail => Self::Yelp,
            Self::Yelp => Self::Priority,
            Self::Priority => Self::Wail,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Wail => "Wail",
            Self::Yelp => "Yelp",
            Self::Priority => "Priority",
        }
    }
}

/// Computed desired output for a single controller tick (pure, deterministic, testable).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SirenOutput {
    /// Native lightbar pattern (`0` = off, `1..=5` = GTA VI emergency patterns).
    pub light_mode: u32,
    /// Secondary flasher group active (Stage 3 enhanced reflections).
    pub secondary_flash: bool,
    /// Whether siren audio should be audible right now (`false` during Stage 1 or horn override).
    pub audio_on: bool,
    /// Whether vehicle should be registered in the active-siren AI traffic yield list.
    pub yield_registered: bool,
    /// Whether active Stage 3 Code-3 NPC traffic clearing boost should run.
    pub code3_yield_boost: bool,
    /// Active tone when `audio_on` is true.
    pub tone: SirenTone,
    /// True when airhorn / horn-over-siren is overriding the siren.
    pub horn_override: bool,
    /// True when manual siren wind-up chirp is active.
    pub windup_active: bool,
}

/// Per-session state of the 3-Stage Emergency Lighting & Siren Controller.
#[derive(Clone, Debug)]
pub struct SirenController {
    pub stage: SirenStage,
    pub tone: SirenTone,
    pub hud_enabled: bool,
    pub yield_boost_enabled: bool,
    pub active_vehicle: Option<ScriptHandle>,
    pub horn_override_until_ms: u64,
    pub windup_until_ms: u64,
    pub horn_held: bool,
    pub last_applied_mode: u32,
    pub last_applied_audio: bool,
    pub last_applied_yield: bool,
    pub last_applied_tone: Option<SirenTone>,
    pub last_yield_ms: u64,
    pub last_hud_ms: u64,
    pub hud_dirty: bool,
}

impl Default for SirenController {
    fn default() -> Self {
        Self {
            stage: SirenStage::Off,
            tone: SirenTone::Wail,
            hud_enabled: true,
            yield_boost_enabled: true,
            active_vehicle: None,
            horn_override_until_ms: 0,
            windup_until_ms: 0,
            horn_held: false,
            last_applied_mode: 0,
            last_applied_audio: false,
            last_applied_yield: false,
            last_applied_tone: None,
            last_yield_ms: 0,
            last_hud_ms: 0,
            hud_dirty: false,
        }
    }
}

impl SirenController {
    /// Sets the slide-switch stage directly and chooses the standard tone for that stage.
    pub fn set_stage(&mut self, stage: SirenStage) {
        self.stage = stage;
        match stage {
            SirenStage::Off | SirenStage::Stage1LightsOnly => {}
            SirenStage::Stage2Wail => {
                self.tone = SirenTone::Wail;
            }
            SirenStage::Stage3Code3 => {
                if self.tone == SirenTone::Wail {
                    self.tone = SirenTone::Yelp;
                }
            }
        }
        self.hud_dirty = true;
    }

    /// Steps the 3-position slide switch upward (`0 -> 1 -> 2 -> 3 -> 0`).
    pub fn step_up(&mut self) -> SirenStage {
        let next = self.stage.next_up();
        self.set_stage(next);
        next
    }

    /// Steps the 3-position slide switch downward (`3 -> 2 -> 1 -> 0`).
    pub fn step_down(&mut self) -> SirenStage {
        let next = self.stage.next_down();
        self.set_stage(next);
        next
    }

    /// Cycles the manual siren tone (`Wail -> Yelp -> Priority -> Wail`).
    /// If currently in Stage 0 or Stage 1, promotes to Stage 2 so the tone plays immediately.
    pub fn cycle_tone(&mut self) -> SirenTone {
        if matches!(self.stage, SirenStage::Off | SirenStage::Stage1LightsOnly) {
            self.stage = SirenStage::Stage2Wail;
        }
        self.tone = self.tone.next();
        self.hud_dirty = true;
        self.tone
    }

    /// Triggers a short airhorn tap (automatically ducks siren audio for Horn-Over-Siren).
    pub fn trigger_airhorn(&mut self, now_ms: u64) {
        self.horn_override_until_ms = now_ms.saturating_add(AIRHORN_BURST_MS);
        self.hud_dirty = true;
    }

    /// Triggers a manual siren wind-up chirp.
    pub fn trigger_windup(&mut self, now_ms: u64) {
        self.windup_until_ms = now_ms.saturating_add(WINDUP_BURST_MS);
        self.hud_dirty = true;
    }

    /// Updates live horn-held state (from `INPUT_VEH_HORN`). Returns `true` on rising edge.
    pub fn update_horn_held(&mut self, held: bool) -> bool {
        let rising = held && !self.horn_held;
        if held != self.horn_held {
            self.horn_held = held;
            self.hud_dirty = true;
        }
        rising
    }

    /// Resets transient vehicle state when exiting a cruiser or going off duty.
    pub fn reset_vehicle(&mut self) {
        self.stage = SirenStage::Off;
        self.tone = SirenTone::Wail;
        self.active_vehicle = None;
        self.horn_override_until_ms = 0;
        self.windup_until_ms = 0;
        self.horn_held = false;
        self.last_applied_mode = 0;
        self.last_applied_audio = false;
        self.last_applied_yield = false;
        self.last_applied_tone = None;
        self.hud_dirty = false;
    }

    /// Computes exact lightbar, siren audio, tone, reflection, and yield outputs at `now_ms`.
    pub fn evaluate(&self, now_ms: u64) -> SirenOutput {
        let horn_override = self.horn_held || now_ms < self.horn_override_until_ms;
        let windup_active = !horn_override && now_ms < self.windup_until_ms;

        let light_mode = match self.stage {
            SirenStage::Off => {
                if windup_active {
                    1
                } else {
                    0
                }
            }
            SirenStage::Stage1LightsOnly => 1,
            SirenStage::Stage2Wail => 2,
            SirenStage::Stage3Code3 => {
                // Rapid alternating high-intensity Code-3 lightbar pattern (modes 3, 4, 5).
                match (now_ms / CODE3_FLASH_PERIOD_MS) % 4 {
                    0 => 3,
                    1 => 4,
                    2 => 3,
                    _ => 5,
                }
            }
        };

        let secondary_flash = self.stage == SirenStage::Stage3Code3;
        let base_audio = matches!(self.stage, SirenStage::Stage2Wail | SirenStage::Stage3Code3);
        let audio_on = !horn_override && (base_audio || windup_active);
        let yield_registered =
            matches!(self.stage, SirenStage::Stage2Wail | SirenStage::Stage3Code3) || windup_active;
        let code3_yield_boost =
            self.stage == SirenStage::Stage3Code3 && self.yield_boost_enabled;

        let tone = if windup_active {
            SirenTone::Priority
        } else {
            self.tone
        };

        SirenOutput {
            light_mode,
            secondary_flash,
            audio_on,
            yield_registered,
            code3_yield_boost,
            tone,
            horn_override,
            windup_active,
        }
    }

    /// Formats the compact 3-position slide-switch status indicator for HUD / menu display.
    pub fn slide_switch_text(&self, now_ms: u64) -> String {
        let out = self.evaluate(now_ms);
        let bar = match self.stage {
            SirenStage::Off => "[0 | . . .]",
            SirenStage::Stage1LightsOnly => "[1 | # . .]",
            SirenStage::Stage2Wail => "[2 | # # .]",
            SirenStage::Stage3Code3 => "[3 | # # #]",
        };
        if out.horn_override {
            return format!("LFR {bar} {} [AIRHORN]", self.stage.short_label());
        }
        if out.windup_active {
            return format!("LFR {bar} {} [WIND-UP]", self.stage.short_label());
        }
        match self.stage {
            SirenStage::Off => format!("LFR {bar} LIGHTS OFF"),
            SirenStage::Stage1LightsOnly => format!("LFR {bar} STAGE 1: LIGHTS ONLY (SILENT)"),
            SirenStage::Stage2Wail => {
                format!("LFR {bar} STAGE 2: LIGHTS + {}", out.tone.label().to_ascii_uppercase())
            }
            SirenStage::Stage3Code3 => {
                let yield_tag = if self.yield_boost_enabled { " + YIELD" } else { "" };
                format!(
                    "LFR {bar} STAGE 3: CODE-3 [{}{yield_tag}]",
                    out.tone.label().to_ascii_uppercase()
                )
            }
        }
    }
}

/// Evaluates whether a civilian vehicle at `civ_pos` relative to a cruiser at `cruiser_pos`
/// heading `cruiser_heading` should receive a Code-3 yield/pull-over action, returning
/// `Some(temp_action)` (`8` = steer right & slow, `7` = steer left, `6` = brake).
pub fn compute_yield_action(
    cruiser_pos: Vec3,
    cruiser_heading: f32,
    civ_pos: Vec3,
) -> Option<i32> {
    let dx = civ_pos.x - cruiser_pos.x;
    let dy = civ_pos.y - cruiser_pos.y;
    let dz = (civ_pos.z - cruiser_pos.z).abs();
    if dz > 6.0 {
        return None;
    }
    let dist_sq = dx * dx + dy * dy;
    if !(16.0..=1764.0).contains(&dist_sq) {
        // Ignore cars < 4 m or > 42 m away.
        return None;
    }
    let fwd = forward_2d(cruiser_heading);
    // Right vector in GTA Z-up coordinates (heading 0 = +Y north -> right = +X east).
    let right_x = approx_cos(cruiser_heading);
    let right_y = approx_sin(cruiser_heading);

    let forward_proj = dx * fwd.x + dy * fwd.y;
    let lateral_proj = dx * right_x + dy * right_y;

    // Must be ahead of cruiser (5 m .. 42 m) and within traffic corridor (<= 11 m lateral).
    if !(5.0..=42.0).contains(&forward_proj) || lateral_proj.abs() > 11.0 {
        return None;
    }

    if forward_proj < 14.0 && lateral_proj.abs() < 3.5 {
        // Directly in front at close range: brake and yield right.
        Some(8)
    } else if lateral_proj >= -1.2 {
        // Right lane or center: swerve right toward shoulder.
        Some(8)
    } else {
        // Clearly left of cruiser: pull slightly left / brake to open center lane.
        Some(6)
    }
}

// -------------------------------------------------------------------------------------------------
// Verified GTA VI 1.0.2.1 native siren audio & tone bridge (signature-guarded)
// -------------------------------------------------------------------------------------------------

#[cfg(not(test))]
mod native {
    use core::sync::atomic::{AtomicU8, Ordering};
    use viper_rt::link::game_addr;
    use super::SirenTone;

    /// `CEntity::m_nEntityId` (`*(u32*)(veh + 0x9C)`, verified GTA VI 1.0.2.1).
    const ENT_ID_OFFSET: usize = 0x9C;

    const GET_PARTS_RVA: u32 = 0x04E9_DBE0;
    const GET_PARTS_SIG: &[u8] = &[
        0x89, 0xC8, 0x25, 0x00, 0x00, 0x3E, 0x00, 0x3D,
        0x00, 0x00, 0x04, 0x00, 0x75, 0x3A, 0x81, 0xE1,
    ];
    const GET_COMP9_RVA: u32 = 0x04EC_34B0;
    const GET_COMP9_SIG: &[u8] = &[
        0x89, 0xC8, 0x25, 0x00, 0x00, 0x3E, 0x00, 0x3D,
        0x00, 0x00, 0x04, 0x00, 0x75, 0x3A, 0x81, 0xE1,
    ];
    const ATTACH_PARTS_RVA: u32 = 0x00E4_AE60;
    const ATTACH_PARTS_SIG: &[u8] = &[
        0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC,
        0x28, 0x44, 0x89, 0xC0, 0x4D, 0x89, 0xCE, 0x44,
    ];
    const PARTS_MGR_RVA: u32 = 0x0995_AB78;
    const SIREN_SYNC_AUDIO_RVA: u32 = 0x019B_83C0;
    const SIREN_SYNC_AUDIO_SIG: &[u8] = &[
        0x48, 0x83, 0xEC, 0x58, 0x8A, 0x05, 0x62, 0x7B,
        0x47, 0x08, 0x4C, 0x8D, 0x44, 0x24, 0x28, 0x4C,
    ];
    const SIREN_START_RVA: u32 = 0x019B_8420;
    const SIREN_START_SIG: &[u8] = &[
        0x48, 0x83, 0xEC, 0x58, 0x48, 0x8D, 0x05, 0xD5,
        0xFE, 0x82, 0x08, 0x4C, 0x8D, 0x44, 0x24, 0x28,
    ];
    const SIREN_STOP_RVA: u32 = 0x019B_8F10;
    const SIREN_STOP_SIG: &[u8] = &[
        0x48, 0x83, 0xEC, 0x58, 0x48, 0x8D, 0x05, 0xE5,
        0xF3, 0x82, 0x08, 0x4C, 0x8D, 0x44, 0x24, 0x28,
    ];
    const ENTITY_GET_AUDIO_RVA: u32 = 0x0506_C3D0;
    const ENTITY_GET_AUDIO_SIG: &[u8] = &[0xE9, 0x4B, 0x6D, 0xD6, 0xFF];
    const GET_SIREN_SOUND_RVA: u32 = 0x0455_56B0;
    const GET_SIREN_SOUND_SIG: &[u8] = &[
        0x48, 0x83, 0xEC, 0x28, 0x48, 0x85, 0xC9, 0x74,
        0x1A, 0x48, 0x8B, 0x01, 0xFF, 0x90, 0x60, 0x01,
    ];

    static SIG_STATE: AtomicU8 = AtomicU8::new(0);
    static AUDIO_SIG_STATE: AtomicU8 = AtomicU8::new(0);

    #[inline]
    fn plausible(p: usize) -> bool {
        (0x0001_0000..0x0000_7FFF_FFFF_FFFF).contains(&p)
    }

    #[inline]
    unsafe fn sig_ok(rva: u32, sig: &[u8]) -> bool {
        let addr = game_addr(rva);
        plausible(addr) && core::slice::from_raw_parts(addr as *const u8, sig.len()) == sig
    }

    fn core_sigs_verified() -> bool {
        match SIG_STATE.load(Ordering::Relaxed) {
            1 => true,
            2 => false,
            _ => {
                let ok = unsafe {
                    sig_ok(GET_PARTS_RVA, GET_PARTS_SIG)
                        && sig_ok(GET_COMP9_RVA, GET_COMP9_SIG)
                        && sig_ok(ATTACH_PARTS_RVA, ATTACH_PARTS_SIG)
                        && sig_ok(SIREN_SYNC_AUDIO_RVA, SIREN_SYNC_AUDIO_SIG)
                        && sig_ok(SIREN_START_RVA, SIREN_START_SIG)
                        && sig_ok(SIREN_STOP_RVA, SIREN_STOP_SIG)
                };
                SIG_STATE.store(if ok { 1 } else { 2 }, Ordering::Relaxed);
                ok
            }
        }
    }

    fn audio_sigs_verified() -> bool {
        match AUDIO_SIG_STATE.load(Ordering::Relaxed) {
            1 => true,
            2 => false,
            _ => {
                let ok = unsafe {
                    sig_ok(ENTITY_GET_AUDIO_RVA, ENTITY_GET_AUDIO_SIG)
                        && sig_ok(GET_SIREN_SOUND_RVA, GET_SIREN_SOUND_SIG)
                };
                AUDIO_SIG_STATE.store(if ok { 1 } else { 2 }, Ordering::Relaxed);
                ok
            }
        }
    }

    /// Ensures the vehicle has a `CVehiclePartsComponent` attached (spawned cruisers may attach
    /// it lazily on first light-mode change).
    pub fn ensure_parts_component(veh_ptr: usize) {
        if !core_sigs_verified() || !plausible(veh_ptr) {
            return;
        }
        unsafe {
            let ecs_id = *((veh_ptr + ENT_ID_OFFSET) as *const u32);
            let get_parts: extern "C" fn(u32) -> usize =
                core::mem::transmute(game_addr(GET_PARTS_RVA));
            let parts = get_parts(ecs_id);
            if !plausible(parts) {
                let attach: extern "C" fn(usize, usize, u32, usize) -> usize =
                    core::mem::transmute(game_addr(ATTACH_PARTS_RVA));
                let _ = attach(game_addr(PARTS_MGR_RVA), veh_ptr, ecs_id, 0);
            }
        }
    }

    /// Sets or clears GTA VI's native siren-muted flag (`VehicleEcs_GetComp9(ecs_id)+28`, bit 2).
    /// When set, `IS_VEHICLE_SIREN_AUDIO_ON` returns false and the audio engine stays silent while
    /// the emergency lightbar keeps flashing (Stage 1 silent approach & Horn-Over-Siren).
    pub fn set_siren_muted(veh_ptr: usize, muted: bool) {
        if !core_sigs_verified() || !plausible(veh_ptr) {
            return;
        }
        unsafe {
            let ecs_id = *((veh_ptr + ENT_ID_OFFSET) as *const u32);
            let get_comp9: extern "C" fn(u32) -> usize =
                core::mem::transmute(game_addr(GET_COMP9_RVA));
            let comp9 = get_comp9(ecs_id);
            if !plausible(comp9) {
                return;
            }
            let flags = (comp9 + 28) as *mut u32;
            if muted {
                *flags |= 0x04;
            } else {
                *flags &= !0x04;
            }
        }
    }

    /// Starts or stops the vehicle's siren audio via GTA VI's thread-safe deferred audio closure.
    pub fn sync_siren_audio(veh_ptr: usize, on: bool) {
        if !core_sigs_verified() || !plausible(veh_ptr) {
            return;
        }
        unsafe {
            let sync: extern "C" fn(usize, u8) -> usize =
                core::mem::transmute(game_addr(SIREN_SYNC_AUDIO_RVA));
            let _ = sync(veh_ptr, u8::from(on));
        }
    }

    /// Registers or unregisters the vehicle in the engine's active-siren traffic-yield list.
    pub fn set_siren_yield_registered(veh_ptr: usize, on: bool) {
        if !core_sigs_verified() || !plausible(veh_ptr) {
            return;
        }
        unsafe {
            let ecs_id = *((veh_ptr + ENT_ID_OFFSET) as *const u32);
            if on {
                let start: extern "C" fn(u32) -> usize =
                    core::mem::transmute(game_addr(SIREN_START_RVA));
                let _ = start(ecs_id);
            } else {
                let stop: extern "C" fn(u32) -> usize =
                    core::mem::transmute(game_addr(SIREN_STOP_RVA));
                let _ = stop(ecs_id);
            }
        }
    }

    /// Sets the `audVehicleSiren` tone flags so the game's audio thread selects Wail / Yelp /
    /// Priority cleanly without cross-thread races.
    pub fn apply_siren_tone_flags(veh_ptr: usize, tone: SirenTone) {
        if !audio_sigs_verified() || !plausible(veh_ptr) {
            return;
        }
        unsafe {
            let ecs_id = *((veh_ptr + ENT_ID_OFFSET) as *const u32);
            let get_audio: extern "C" fn(u32) -> usize =
                core::mem::transmute(game_addr(ENTITY_GET_AUDIO_RVA));
            let audio = get_audio(ecs_id);
            if !plausible(audio) {
                return;
            }
            let get_siren: extern "C" fn(usize) -> usize =
                core::mem::transmute(game_addr(GET_SIREN_SOUND_RVA));
            let siren_obj = get_siren(audio);
            if !plausible(siren_obj) {
                return;
            }
            let yelp_ptr = (siren_obj + 185) as *mut u8;
            let prio_ptr = (audio + 1664) as *mut u8;
            match tone {
                SirenTone::Wail => {
                    *yelp_ptr = 0;
                    *prio_ptr &= !0x08;
                }
                SirenTone::Yelp => {
                    *yelp_ptr = 1;
                    *prio_ptr &= !0x08;
                }
                SirenTone::Priority => {
                    *yelp_ptr = 0;
                    *prio_ptr |= 0x08;
                }
            }
        }
    }
}

#[cfg(test)]
mod native {
    use super::SirenTone;
    pub fn ensure_parts_component(_veh_ptr: usize) {}
    pub fn set_siren_muted(_veh_ptr: usize, _muted: bool) {}
    pub fn sync_siren_audio(_veh_ptr: usize, _on: bool) {}
    pub fn set_siren_yield_registered(_veh_ptr: usize, _on: bool) {}
    pub fn apply_siren_tone_flags(_veh_ptr: usize, _tone: SirenTone) {}
}

// -------------------------------------------------------------------------------------------------
// Script command wrappers
// -------------------------------------------------------------------------------------------------

fn call_set_light_mode(g: &Game<'_>, vh: ScriptHandle, mode: u32, sub: u32) {
    let mut a = Args::new();
    a.handle(vh).u32(mode.min(5)).u32(sub.min(2)).i32(0);
    // SAFETY: verified GTA VI 1.0.2.1 command `CMD_SET_LIGHT_MODE` `(Handle, u32, u32, i32)`.
    unsafe {
        let _ = g.call_by_hash(CMD_SET_LIGHT_MODE, &a, 0);
    }
}

fn call_set_secondary_flash(g: &Game<'_>, vh: ScriptHandle, mode: u32, active: bool) {
    let mut a = Args::new();
    a.handle(vh).u32(mode.min(5)).i32(i32::from(active)).u32(0).i32(0);
    // SAFETY: verified GTA VI 1.0.2.1 secondary light-group command `(Handle, u32, i32, u32, i32)`.
    unsafe {
        let _ = g.call_by_hash(CMD_SET_LIGHT_GROUP2_A, &a, 0);
        if !active {
            let _ = g.call_by_hash(CMD_SET_LIGHT_GROUP2_B, &a, 0);
        }
    }
}

fn call_horn_hold(g: &Game<'_>, vh: ScriptHandle, ms: i32) {
    let mut a = Args::new();
    a.handle(vh).i32(ms);
    // SAFETY: verified GTA VI 1.0.2.1 command `CMD_HORN_HOLD` `(Handle, i32)`.
    unsafe {
        let _ = g.call_by_hash(CMD_HORN_HOLD, &a, 0);
    }
}

fn call_horn_pattern(g: &Game<'_>, vh: ScriptHandle, pattern: u32) {
    let mut a = Args::new();
    a.handle(vh).u32(pattern);
    // SAFETY: verified GTA VI 1.0.2.1 command `CMD_HORN_PATTERN` `(Handle, u32)`.
    unsafe {
        let _ = g.call_by_hash(CMD_HORN_PATTERN, &a, 0);
    }
}

pub fn query_light_mode_on(g: &Game<'_>, vh: ScriptHandle) -> bool {
    let mut a = Args::new();
    a.handle(vh);
    // SAFETY: verified GTA VI 1.0.2.1 command `CMD_IS_LIGHT_MODE_ON` `(Handle) -> bool`.
    unsafe { g.call_by_hash(CMD_IS_LIGHT_MODE_ON, &a, 1) }.is_some_and(|r| r.bool())
}

pub fn query_siren_audio_on(g: &Game<'_>, vh: ScriptHandle) -> bool {
    let mut a = Args::new();
    a.handle(vh);
    // SAFETY: verified GTA VI 1.0.2.1 command `CMD_IS_SIREN_AUDIO_ON` `(Handle) -> bool`.
    unsafe { g.call_by_hash(CMD_IS_SIREN_AUDIO_ON, &a, 1) }.is_some_and(|r| r.bool())
}

/// Returns true if the vehicle is an official emergency vehicle (or matches catalog emergency list).
pub fn is_emergency_vehicle(g: &Game<'_>, veh: &Vehicle<'_>) -> bool {
    let Ok(model) = veh.entity().model() else {
        return false;
    };
    let Some(vm) = g.vehicle_models().into_iter().find(|m| m.model == model) else {
        return false;
    };
    classify_emergency_vehicle(&vm.label()).is_some()
}

/// Returns the player's current emergency vehicle handle if on duty and seated inside one.
fn player_emergency_vehicle_handle(g: &Game<'_>, state: &Shared) -> Option<ScriptHandle> {
    if !state.borrow().on_duty {
        return None;
    }
    let me = g.player().ok()?;
    let veh = me.vehicle().ok()??;
    if is_emergency_vehicle(g, &veh) {
        return veh.handle().ok();
    }
    None
}

// -------------------------------------------------------------------------------------------------
// Public Actions (Menu / Hotkeys / Quicktest)
// -------------------------------------------------------------------------------------------------

pub fn set_stage(g: &Game<'_>, state: &Shared, stage: SirenStage) -> Result<()> {
    let Some(vh) = player_emergency_vehicle_handle(g, state) else {
        let _ = g.notify("LFR: Enter an emergency vehicle while on duty to control lights & sirens.");
        return Ok(());
    };
    let Some(veh) = g.vehicle_from_handle(vh) else {
        return Ok(());
    };
    let now = g.now_ms();
    {
        let mut st = state.borrow_mut();
        st.siren.active_vehicle = Some(vh);
        st.siren.set_stage(stage);
    }
    apply_current(g, state, &veh, now);
    Ok(())
}

pub fn step_stage_up(g: &Game<'_>, state: &Shared) -> Result<()> {
    let Some(vh) = player_emergency_vehicle_handle(g, state) else {
        let _ = g.notify("LFR: Enter an emergency vehicle while on duty to control lights & sirens.");
        return Ok(());
    };
    let Some(veh) = g.vehicle_from_handle(vh) else {
        return Ok(());
    };
    let now = g.now_ms();
    {
        let mut st = state.borrow_mut();
        st.siren.active_vehicle = Some(vh);
        st.siren.step_up();
    }
    apply_current(g, state, &veh, now);
    Ok(())
}

pub fn step_stage_down(g: &Game<'_>, state: &Shared) -> Result<()> {
    let Some(vh) = player_emergency_vehicle_handle(g, state) else {
        let _ = g.notify("LFR: Enter an emergency vehicle while on duty to control lights & sirens.");
        return Ok(());
    };
    let Some(veh) = g.vehicle_from_handle(vh) else {
        return Ok(());
    };
    let now = g.now_ms();
    {
        let mut st = state.borrow_mut();
        st.siren.active_vehicle = Some(vh);
        st.siren.step_down();
    }
    apply_current(g, state, &veh, now);
    Ok(())
}

pub fn cycle_tone(g: &Game<'_>, state: &Shared) -> Result<()> {
    let Some(vh) = player_emergency_vehicle_handle(g, state) else {
        let _ = g.notify("LFR: Enter an emergency vehicle while on duty to cycle siren tones.");
        return Ok(());
    };
    let Some(veh) = g.vehicle_from_handle(vh) else {
        return Ok(());
    };
    let now = g.now_ms();
    {
        let mut st = state.borrow_mut();
        st.siren.active_vehicle = Some(vh);
        st.siren.cycle_tone();
    }
    apply_current(g, state, &veh, now);
    Ok(())
}

pub fn trigger_airhorn(g: &Game<'_>, state: &Shared) -> Result<()> {
    let Some(vh) = player_emergency_vehicle_handle(g, state) else {
        let _ = g.notify("LFR: Enter an emergency vehicle while on duty to use the airhorn.");
        return Ok(());
    };
    let Some(veh) = g.vehicle_from_handle(vh) else {
        return Ok(());
    };
    let now = g.now_ms();
    {
        let mut st = state.borrow_mut();
        st.siren.active_vehicle = Some(vh);
        st.siren.trigger_airhorn(now);
    }
    apply_current(g, state, &veh, now);
    call_horn_hold(g, vh, AIRHORN_BURST_MS as i32);
    Ok(())
}

pub fn trigger_windup(g: &Game<'_>, state: &Shared) -> Result<()> {
    let Some(vh) = player_emergency_vehicle_handle(g, state) else {
        let _ = g.notify("LFR: Enter an emergency vehicle while on duty for manual siren wind-up.");
        return Ok(());
    };
    let Some(veh) = g.vehicle_from_handle(vh) else {
        return Ok(());
    };
    let now = g.now_ms();
    {
        let mut st = state.borrow_mut();
        st.siren.active_vehicle = Some(vh);
        st.siren.trigger_windup(now);
    }
    apply_current(g, state, &veh, now);
    Ok(())
}

/// Turns off lights & siren cleanly on the currently tracked emergency vehicle.
pub fn shut_down(g: &Game<'_>, state: &Shared) {
    let prev = state.borrow().siren.active_vehicle;
    if let Some(vh) = prev {
        if let Some(veh) = g.vehicle_from_handle(vh) {
            let ptr = veh.address();
            native::set_siren_muted(ptr, false);
            native::sync_siren_audio(ptr, false);
            native::set_siren_yield_registered(ptr, false);
            call_set_secondary_flash(g, vh, 0, false);
            call_set_light_mode(g, vh, 0, 0);
        }
    }
    state.borrow_mut().siren.reset_vehicle();
}

// -------------------------------------------------------------------------------------------------
// Fast 100 ms Runtime Tick (lights, fast-flash, horn-over-siren, Stage 3 traffic yield)
// -------------------------------------------------------------------------------------------------

pub fn tick_siren(g: &Game<'_>, state: &Shared) {
    let on_duty = state.borrow().on_duty;
    if !on_duty {
        if state.borrow().siren.active_vehicle.is_some() {
            shut_down(g, state);
        }
        return;
    }

    let Some(vh) = player_emergency_vehicle_handle(g, state) else {
        // Player exited the cruiser: keep Stage 1/2/3 lightbar flashing if they left lights on
        // (classic traffic-stop scene safety!), but silence siren audio if they stepped out.
        let prev = state.borrow().siren.active_vehicle;
        if let Some(prev_h) = prev {
            let mut st = state.borrow_mut();
            if st.siren.last_applied_audio {
                if let Some(v) = g.vehicle_from_handle(prev_h) {
                    native::sync_siren_audio(v.address(), false);
                }
                st.siren.last_applied_audio = false;
            }
            st.siren.horn_held = false;
        }
        return;
    };
    let Some(veh) = g.vehicle_from_handle(vh) else {
        return;
    };
    let now = g.now_ms();

    // Detect if the officer switched into a different emergency vehicle.
    {
        let mut st = state.borrow_mut();
        if st.siren.active_vehicle != Some(vh) {
            st.siren.active_vehicle = Some(vh);
            st.siren.last_applied_mode = u32::MAX;
            st.siren.last_applied_audio = false;
            st.siren.last_applied_yield = false;
            st.siren.last_applied_tone = None;
        }
    }

    // Horn-over-siren: detect player holding INPUT_VEH_HORN while siren is running!
    let horn_down = controls::pressed(g, INPUT_VEH_HORN);
    let stage = state.borrow().siren.stage;
    let horn_rising = if matches!(stage, SirenStage::Stage2Wail | SirenStage::Stage3Code3) {
        state.borrow_mut().siren.update_horn_held(horn_down)
    } else {
        state.borrow_mut().siren.update_horn_held(false)
    };

    apply_current(g, state, &veh, now);

    if horn_rising || (horn_down && matches!(stage, SirenStage::Stage2Wail | SirenStage::Stage3Code3)) {
        call_horn_pattern(g, vh, HORN_PATTERN_HELDDOWN);
    }

    // Stage 3 Code-3 faster NPC traffic pull-over / yield clearing.
    let should_yield = {
        let st = state.borrow();
        st.siren.stage == SirenStage::Stage3Code3
            && st.siren.yield_boost_enabled
            && now >= st.siren.last_yield_ms.saturating_add(YIELD_PULSE_MS)
    };
    if should_yield {
        state.borrow_mut().siren.last_yield_ms = now;
        yield_nearby_traffic(g, state, &veh, vh);
    }
}

fn apply_current(g: &Game<'_>, state: &Shared, veh: &Vehicle<'_>, now: u64) {
    let Ok(vh) = veh.handle() else { return };
    let ptr = veh.address();
    native::ensure_parts_component(ptr);

    let (out, mode_changed, audio_changed, yield_changed, tone_changed, hud_text) = {
        let mut st = state.borrow_mut();
        let out = st.siren.evaluate(now);
        let mode_changed = out.light_mode != st.siren.last_applied_mode;
        let audio_changed = out.audio_on != st.siren.last_applied_audio;
        let yield_changed = out.yield_registered != st.siren.last_applied_yield;
        let tone_changed = out.audio_on && st.siren.last_applied_tone != Some(out.tone);

        let show_hud = st.siren.hud_enabled
            && (st.siren.hud_dirty
                || (st.siren.stage != SirenStage::Off
                    && now >= st.siren.last_hud_ms.saturating_add(HUD_REFRESH_MS)));
        let hud_text = if show_hud {
            st.siren.hud_dirty = false;
            st.siren.last_hud_ms = now;
            Some(st.siren.slide_switch_text(now))
        } else {
            None
        };

        st.siren.last_applied_mode = out.light_mode;
        st.siren.last_applied_audio = out.audio_on;
        st.siren.last_applied_yield = out.yield_registered;
        if out.audio_on {
            st.siren.last_applied_tone = Some(out.tone);
        }
        (out, mode_changed, audio_changed, yield_changed, tone_changed, hud_text)
    };

    if mode_changed {
        let sub = if out.secondary_flash { 1 } else { 0 };
        call_set_light_mode(g, vh, out.light_mode, sub);
        call_set_secondary_flash(g, vh, out.light_mode, out.secondary_flash);
    }
    // Keep GTA VI's native siren-muted bit synchronized: muted in Stage 1 or Horn-Over-Siren,
    // unmuted in Stages 2/3 or Stage 0 (restoring stock state).
    let should_mute = out.light_mode != 0 && !out.audio_on;
    native::set_siren_muted(ptr, should_mute);
    if tone_changed {
        native::apply_siren_tone_flags(ptr, out.tone);
    }
    if audio_changed || (mode_changed && !out.audio_on) {
        native::sync_siren_audio(ptr, out.audio_on);
    }
    if yield_changed {
        native::set_siren_yield_registered(ptr, out.yield_registered);
    }
    if let Some(hud) = hud_text {
        let _ = g.subtitle(&hud, 3000);
    }
}

fn yield_nearby_traffic(g: &Game<'_>, state: &Shared, cruiser: &Vehicle<'_>, cruiser_h: ScriptHandle) {
    let Ok(c_pos) = cruiser.position() else { return };
    let Ok(c_head) = cruiser.entity().heading() else { return };
    let vel = cruiser.entity().velocity().unwrap_or(Vec3::ZERO);
    let speed_sq = vel.x * vel.x + vel.y * vel.y;
    if speed_sq < 6.0 {
        // Cruiser is nearly stationary; don't push parked traffic around.
        return;
    }

    let police_vehs = state.borrow().police_vehicles();
    let stopped_veh = state.borrow().traffic_stop.as_ref().map(|t| t.vehicle);
    let mut nudged = 0usize;

    for v in g.vehicles() {
        if nudged >= 4 {
            break;
        }
        let Ok(vh) = v.handle() else { continue };
        if vh == cruiser_h || Some(vh) == stopped_veh || police_vehs.contains(&vh) {
            continue;
        }
        let Ok(v_pos) = v.position() else { continue };
        let Some(action) = compute_yield_action(c_pos, c_head, v_pos) else {
            continue;
        };
        let Ok(Some(driver)) = v.driver() else { continue };
        let Ok(dh) = driver.handle() else { continue };
        let mut a = Args::new();
        a.handle(dh).handle(vh).i32(action).i32(950);
        // SAFETY: verified GTA VI 1.0.2.1 `TASK_VEHICLE_TEMP_ACTION` `(Handle, Handle, i32, i32)`.
        unsafe {
            let _ = g.call_by_hash(CMD_TASK_VEHICLE_TEMP_ACTION, &a, 0);
        }
        nudged += 1;
    }
}

// -------------------------------------------------------------------------------------------------
// Unit Tests
// -------------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_stage_cycle_and_defaults() {
        let mut c = SirenController::default();
        assert_eq!(c.stage, SirenStage::Off);
        assert_eq!(c.evaluate(1000).light_mode, 0);
        assert!(!c.evaluate(1000).audio_on);

        // Stage 1: silent lights only.
        assert_eq!(c.step_up(), SirenStage::Stage1LightsOnly);
        let o1 = c.evaluate(1000);
        assert_eq!(o1.light_mode, 1);
        assert!(!o1.audio_on);
        assert!(!o1.yield_registered);
        assert!(!o1.secondary_flash);

        // Stage 2: lights + primary Wail siren.
        assert_eq!(c.step_up(), SirenStage::Stage2Wail);
        let o2 = c.evaluate(1000);
        assert_eq!(o2.light_mode, 2);
        assert!(o2.audio_on);
        assert!(o2.yield_registered);
        assert!(!o2.code3_yield_boost);
        assert_eq!(o2.tone, SirenTone::Wail);

        // Stage 3: full Code-3 fast flash + Yelp + secondary flash + traffic yield boost.
        assert_eq!(c.step_up(), SirenStage::Stage3Code3);
        let o3a = c.evaluate(0);
        let o3b = c.evaluate(CODE3_FLASH_PERIOD_MS);
        let o3c = c.evaluate(CODE3_FLASH_PERIOD_MS * 3);
        assert_eq!(o3a.light_mode, 3);
        assert_eq!(o3b.light_mode, 4);
        assert_eq!(o3c.light_mode, 5);
        assert!(o3a.audio_on);
        assert!(o3a.secondary_flash);
        assert!(o3a.code3_yield_boost);
        assert_eq!(o3a.tone, SirenTone::Yelp);

        // Wraps back to Off on step_up, and steps cleanly downward.
        assert_eq!(c.step_up(), SirenStage::Off);
        c.set_stage(SirenStage::Stage3Code3);
        assert_eq!(c.step_down(), SirenStage::Stage2Wail);
        assert_eq!(c.step_down(), SirenStage::Stage1LightsOnly);
        assert_eq!(c.step_down(), SirenStage::Off);
    }

    #[test]
    fn tone_cycling_and_horn_over_siren() {
        let mut c = SirenController::default();
        // Cycling tone from Stage 1 promotes to Stage 2 and advances Wail -> Yelp.
        c.set_stage(SirenStage::Stage1LightsOnly);
        assert_eq!(c.cycle_tone(), SirenTone::Yelp);
        assert_eq!(c.stage, SirenStage::Stage2Wail);
        assert_eq!(c.cycle_tone(), SirenTone::Priority);
        assert_eq!(c.cycle_tone(), SirenTone::Wail);

        // Airhorn temporarily ducks siren audio (Horn-Over-Siren) while keeping lights flashing!
        c.trigger_airhorn(5000);
        let during = c.evaluate(5100);
        assert!(during.horn_override);
        assert!(!during.audio_on);
        assert_eq!(during.light_mode, 2);
        assert!(c.slide_switch_text(5100).contains("[AIRHORN]"));

        // After airhorn burst ends, siren resumes automatically.
        let after = c.evaluate(5000 + AIRHORN_BURST_MS + 10);
        assert!(!after.horn_override);
        assert!(after.audio_on);
        assert_eq!(after.tone, SirenTone::Wail);
    }

    #[test]
    fn manual_windup_and_held_horn_override() {
        let mut c = SirenController::default();
        c.trigger_windup(2000);
        let w = c.evaluate(2100);
        assert!(w.windup_active);
        assert!(w.audio_on);
        assert_eq!(w.light_mode, 1);
        assert_eq!(w.tone, SirenTone::Priority);

        // Holding horn overrides siren in Stage 3 and clears on release.
        c.set_stage(SirenStage::Stage3Code3);
        assert!(c.update_horn_held(true));
        assert!(!c.update_horn_held(true));
        assert!(!c.evaluate(3000).audio_on);
        assert!(!c.update_horn_held(false));
        assert!(c.evaluate(3000).audio_on);
    }

    #[test]
    fn code3_traffic_yield_geometry() {
        let cruiser = Vec3::new(0.0, 0.0, 10.0);
        // Heading 0 = facing +Y (north).
        // Civilian directly ahead at +20 m north, +2 m east -> pull right (8).
        assert_eq!(compute_yield_action(cruiser, 0.0, Vec3::new(2.0, 20.0, 10.0)), Some(8));
        // Civilian ahead-left at -3 m west, +22 m north -> brake/yield left (6).
        assert_eq!(compute_yield_action(cruiser, 0.0, Vec3::new(-3.0, 22.0, 10.0)), Some(6));
        // Civilian behind cruiser -> ignored.
        assert_eq!(compute_yield_action(cruiser, 0.0, Vec3::new(0.0, -15.0, 10.0)), None);
        // Civilian far off to the side -> ignored.
        assert_eq!(compute_yield_action(cruiser, 0.0, Vec3::new(25.0, 20.0, 10.0)), None);
        // Civilian on overpass 12 m above -> ignored.
        assert_eq!(compute_yield_action(cruiser, 0.0, Vec3::new(0.0, 20.0, 22.0)), None);
    }
}
