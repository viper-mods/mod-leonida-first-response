//! Leonida First Response (LFR): full law enforcement gameplay for GTA VI, with
//! 3-stage emergency lights & sirens, patrol stations, 10-code radio dispatch,
//! scored traffic stops, prisoner transport, court docket, and civilian 911 calls built in.
//!
//! Two feature groups, each with its own switch in the menu (LFR -> Features):
//! - **Law Enforcement**: On / Off Duty (wanted level suppression, officer loadout & armor, optional
//!   automatic officer model swap), 3-stage emergency lighting & siren controller, Leonida patrol
//!   stations, emergency vehicles, law enforcement models, scored traffic stops, detain / escort /
//!   prisoner transport / precinct booking / court docket, 10-code dispatch callouts and AI backup.
//! - **Bodycam** (part of Law Enforcement, off by default; idea: Anna): a police body-camera look
//!   with a camera-feed filter, a REC / BODY CAM / date-time / unit-ID overlay and an optional
//!   chest-mounted camera (`bodycam.rs`).
//! - **Call 911**: dial 911 (9) to send a patrol car to you; 9 again within 3 s (or the menu)
//!   sends it to your map waypoint. Calling never gives you wanted stars; officers engage real
//!   threats and leave when there is nothing to find.
//!
//! Both use one police spawn system (`police.rs`). On duty, 9 radios for a Local Patrol backup
//! unit instead of placing a civilian call.
//!
//! Key bindings: the menu uses `m.mod_menu(...)` (the launcher assigns a free F5–F12 key);
//! `call_911` defaults to 9 (the digit-row 9; Alt+9 before 0.3.1); quick actions (`toggle_bodycam`, `traffic_stop`,
//! `detain_ped`, `toggle_duty`, `request_callout`, `call_911_waypoint`, `siren_stage_up`,
//! `siren_stage_down`, `siren_tone_cycle`, `siren_airhorn`, `siren_windup`) are unbound so players
//! can bind them in the launcher.

#![cfg_attr(not(test), no_std)]
#![cfg_attr(test, allow(dead_code))]

extern crate alloc;

mod arrest;
mod backup;
mod bodycam;
mod call911;
mod callouts;
mod career;
mod duty;
mod font;
mod hotkeys;
mod menu;
mod police;
mod siren;
mod traffic;
mod util;

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use viper::{Chord, Game, Key, Mod, Result, ScriptHandle, TaskId};
use viper_rt::config::Config;
use viper_rt::sys;

#[cfg(not(test))]
viper::register!(register);

// -------------------------------------------------------------------------------------------------
// Settings keys (`mods\viper-lfr\settings.toml`, `[mod]`)
// -------------------------------------------------------------------------------------------------

const SETTING_AUTO_EQUIP_MODEL: &str = "auto_equip_officer_model";
const SETTING_OFFICER_MODEL: &str = "officer_model";
const SETTING_FEATURE_DUTY: &str = "features.law_enforcement";
const SETTING_FEATURE_911: &str = "features.call_911";
const SETTING_911_UNITS: &str = "call_911.units_per_call";
const SETTING_911_COOLDOWN: &str = "call_911.cooldown_idx";
const SETTING_MIGRATED_911: &str = "migrated.call_911";
const SETTING_STATION_IDX: &str = "station_idx";
const SETTING_SIREN_HUD: &str = "siren.hud_enabled";
const SETTING_SIREN_YIELD_BOOST: &str = "siren.yield_boost";
const SETTING_CAREER_REP: &str = "career.reputation";
const SETTING_CAREER_STOPS_GOOD: &str = "career.stops_good";
const SETTING_CAREER_STOPS_BAD: &str = "career.stops_bad";
const SETTING_CAREER_WARNINGS: &str = "career.warnings_issued";
const SETTING_CAREER_CITATIONS: &str = "career.citations_issued";
const SETTING_CAREER_BOOKINGS: &str = "career.bookings_completed";
const SETTING_CAREER_CONVICTIONS: &str = "career.convictions";
const SETTING_CAREER_DISMISSALS: &str = "career.dismissals";
const SETTING_CAREER_CALLOUTS: &str = "career.callouts_resolved";
const SETTING_CAREER_NEXT_CASE: &str = "career.next_case_id";
const SETTING_DOCKET_CASES: &str = "docket.cases";
const SETTING_BODYCAM_ON: &str = "bodycam.enabled";
const SETTING_BODYCAM_FILTER: &str = "bodycam.filter";
const SETTING_BODYCAM_DUTY_ONLY: &str = "bodycam.duty_only";
const SETTING_BODYCAM_MOUNT: &str = "bodycam.mount";
const SETTING_BODYCAM_BADGE: &str = "bodycam.badge";

/// The absorbed Call 911 mod: its package (store folder) and DLL stem.
const OLD_911_PACKAGE: &str = "viper-call-911";
const OLD_911_STEM: &str = "viper_call_911";
const OWN_STEM: &str = "viper_lfr";

/// A plain key (see `hotkeys`): Keyboard and Mouse Settings uses Alt to switch shoulders.
const DEFAULT_KEY_CALL_911: &str = "9";

// -------------------------------------------------------------------------------------------------
// State
// -------------------------------------------------------------------------------------------------

#[derive(Default, Clone, Copy)]
pub struct ShiftStats {
    pub stops_conducted: u32,
    pub citations_issued: u32,
    pub arrests_booked: u32,
    pub callouts_resolved: u32,
}

pub struct LfrState {
    /// The Call 911 key as the player reads it (their binding, else the default).
    pub call_key: String,
    /// Feature group switches.
    pub duty_enabled: bool,
    pub call911_enabled: bool,

    pub on_duty: bool,
    pub auto_dispatch: bool,
    pub auto_equip_officer_model: bool,
    pub officer_model_hash: u64,
    pub settings_loaded: bool,
    pub next_dispatch_ms: u64,
    rng_state: u64,
    pub duty_task: Option<TaskId>,
    pub siren_task: Option<TaskId>,
    pub station_idx: usize,
    pub siren: siren::SirenController,
    pub career: career::CareerProfile,
    pub bodycam: bodycam::Bodycam,
    pub docket: career::CourtDocket,
    pub traffic_stop: Option<traffic::TrafficStop>,
    pub detained: Option<arrest::DetainedSuspect>,
    pub callout: Option<callouts::ActiveCallout>,
    pub backup: backup::BackupUnits,
    pub call911: call911::Call911State,
    pub stats: ShiftStats,
    /// Optional launcher-UI (`viper_lfr.toml` `[mod]`) overrides captured on registration.
    pub launcher_station_idx: Option<usize>,
    pub launcher_siren_hud: Option<bool>,
    pub launcher_siren_yield: Option<bool>,
    pub launcher_auto_dispatch: Option<bool>,
    /// Cached catalog views for the vehicle picker.
    pub emergency_vehicles: Vec<util::EmergencyVehicleEntry>,
    pub filtered_emergency_vehicles: Vec<util::EmergencyVehicleEntry>,
}

impl Default for LfrState {
    fn default() -> Self {
        Self {
            call_key: String::from(DEFAULT_KEY_CALL_911),
            duty_enabled: true,
            call911_enabled: true,
            on_duty: false,
            auto_dispatch: true,
            auto_equip_officer_model: true,
            officer_model_hash: duty::DEFAULT_OFFICER_MODEL_HASH,
            settings_loaded: false,
            next_dispatch_ms: 0,
            rng_state: 0x4C46_5230_3230_9E37,
            duty_task: None,
            siren_task: None,
            station_idx: 0,
            siren: siren::SirenController::default(),
            career: career::CareerProfile::default(),
            bodycam: bodycam::Bodycam::default(),
            docket: career::CourtDocket::default(),
            traffic_stop: None,
            detained: None,
            callout: None,
            backup: backup::BackupUnits::default(),
            call911: call911::Call911State::default(),
            stats: ShiftStats::default(),
            launcher_station_idx: None,
            launcher_siren_hud: None,
            launcher_siren_yield: None,
            launcher_auto_dispatch: None,
            emergency_vehicles: Vec::new(),
            filtered_emergency_vehicles: Vec::new(),
        }
    }
}

impl LfrState {
    pub fn active_station(&self) -> &'static career::PatrolStation {
        career::station_by_index(self.station_idx)
    }

    pub fn next_rand(&mut self, salt: u64) -> u64 {
        let mut x = self.rng_state ^ salt.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng_state = x.wrapping_add(0x6A09_E667_F3BC_C909);
        self.rng_state
    }

    /// Every officer this mod spawned (backup, prisoner transport, and 911 units): never a traffic stop or arrest target.
    pub fn police_peds(&self) -> Vec<ScriptHandle> {
        let mut out = self.backup.peds.clone();
        if let Some(tr) = self.detained.as_ref().and_then(|d| d.transport.as_ref()) {
            out.push(tr.driver);
        }
        for u in &self.call911.units {
            out.extend_from_slice(&u.officers);
        }
        out
    }

    /// Every police vehicle this mod spawned for its AI units.
    pub fn police_vehicles(&self) -> Vec<ScriptHandle> {
        let mut out = self.backup.vehicles.clone();
        if let Some(tr) = self.detained.as_ref().and_then(|d| d.transport.as_ref()) {
            out.push(tr.vehicle);
        }
        out.extend(self.call911.units.iter().filter_map(|u| u.vehicle));
        out
    }
}

pub type Shared = Rc<RefCell<LfrState>>;

/// Short notice when a feature group is switched off.
pub fn feature_off(g: &Game<'_>, what: &str) {
    let _ = g.notify(&alloc::format!("LFR: {what} is turned off (LFR menu -> Features)."));
}

// -------------------------------------------------------------------------------------------------
// Settings persistence & migration
// -------------------------------------------------------------------------------------------------

pub fn ensure_settings_loaded(g: &Game<'_>, state: &Shared) {
    if state.borrow().settings_loaded {
        return;
    }
    migrate_call_911_settings(g);

    let s = g.settings();
    let mut st = state.borrow_mut();
    st.auto_equip_officer_model = s.get_bool(SETTING_AUTO_EQUIP_MODEL).unwrap_or(true);
    st.officer_model_hash = s
        .get_u64(SETTING_OFFICER_MODEL)
        .filter(|&h| duty::OFFICER_MODELS.iter().any(|e| e.hash == h))
        .unwrap_or(duty::DEFAULT_OFFICER_MODEL_HASH);
    st.duty_enabled = s.get_bool(SETTING_FEATURE_DUTY).unwrap_or(true);
    st.call911_enabled = s.get_bool(SETTING_FEATURE_911).unwrap_or(true);
    let cfg = &mut st.call911.config;
    if let Some(v) = s.get_i64(SETTING_911_UNITS) {
        cfg.units_per_call = if v >= 2 { 2 } else { 1 };
    }
    if let Some(idx) = s.get_i64(SETTING_911_COOLDOWN) {
        if (0..call911::COOLDOWN_PRESETS_MS.len() as i64).contains(&idx) {
            cfg.cooldown_idx = idx as usize;
        }
    }
    if let Some(idx) = s.get_i64(SETTING_STATION_IDX) {
        if idx >= 0 {
            st.station_idx = (idx as usize) % career::STATIONS.len();
        }
    }
    if let Some(v) = s.get_bool(SETTING_SIREN_HUD) {
        st.siren.hud_enabled = v;
    }
    if let Some(v) = s.get_bool(SETTING_SIREN_YIELD_BOOST) {
        st.siren.yield_boost_enabled = v;
    }
    if let Some(v) = s.get_i64(SETTING_CAREER_REP) {
        st.career.reputation = v.clamp(-100, 10_000) as i32;
    }
    if let Some(v) = s.get_i64(SETTING_CAREER_STOPS_GOOD) {
        st.career.stops_good = v.max(0) as u32;
    }
    if let Some(v) = s.get_i64(SETTING_CAREER_STOPS_BAD) {
        st.career.stops_bad = v.max(0) as u32;
    }
    if let Some(v) = s.get_i64(SETTING_CAREER_WARNINGS) {
        st.career.warnings_issued = v.max(0) as u32;
    }
    if let Some(v) = s.get_i64(SETTING_CAREER_CITATIONS) {
        st.career.citations_issued = v.max(0) as u32;
    }
    if let Some(v) = s.get_i64(SETTING_CAREER_BOOKINGS) {
        st.career.bookings_completed = v.max(0) as u32;
    }
    if let Some(v) = s.get_i64(SETTING_CAREER_CONVICTIONS) {
        st.career.convictions = v.max(0) as u32;
    }
    if let Some(v) = s.get_i64(SETTING_CAREER_DISMISSALS) {
        st.career.dismissals = v.max(0) as u32;
    }
    if let Some(v) = s.get_i64(SETTING_CAREER_CALLOUTS) {
        st.career.callouts_resolved = v.max(0) as u32;
    }
    if let Some(v) = s.get_i64(SETTING_CAREER_NEXT_CASE) {
        st.career.next_case_id = v.max(101) as u32;
    }
    if let Some(v) = s.get_bool(SETTING_BODYCAM_ON) {
        st.bodycam.enabled = v;
    }
    if let Some(v) = s.get_bool(SETTING_BODYCAM_FILTER) {
        st.bodycam.filter = v;
    }
    if let Some(v) = s.get_bool(SETTING_BODYCAM_DUTY_ONLY) {
        st.bodycam.duty_only = v;
    }
    if let Some(v) = s.get_i64(SETTING_BODYCAM_MOUNT) {
        st.bodycam.mount = bodycam::Mount::from_i64(v);
    }
    if let Some(v) = s.get_i64(SETTING_BODYCAM_BADGE) {
        if (1000..=9999).contains(&v) {
            st.bodycam.badge = v as u32;
        }
    }
    if let Some(raw) = s.get(SETTING_DOCKET_CASES) {
        st.docket = career::CourtDocket::deserialize(&raw, g.now_ms());
    }

    // Apply any explicit overrides set via the VIper Launcher UI (`viper_lfr.toml` `[mod]`).
    if let Some(idx) = st.launcher_station_idx {
        st.station_idx = idx % career::STATIONS.len();
    }
    if let Some(v) = st.launcher_siren_hud {
        st.siren.hud_enabled = v;
    }
    if let Some(v) = st.launcher_siren_yield {
        st.siren.yield_boost_enabled = v;
    }
    if let Some(v) = st.launcher_auto_dispatch {
        st.auto_dispatch = v;
    }

    st.settings_loaded = true;
}

pub fn save_settings(g: &Game<'_>, state: &Shared) {
    let s = g.settings();
    {
        let st = state.borrow();
        let _ = s.set(SETTING_AUTO_EQUIP_MODEL, st.auto_equip_officer_model);
        let _ = s.set(SETTING_OFFICER_MODEL, alloc::format!("{:#018x}", st.officer_model_hash));
        let _ = s.set(SETTING_FEATURE_DUTY, st.duty_enabled);
        let _ = s.set(SETTING_FEATURE_911, st.call911_enabled);
        let cfg = st.call911.config;
        let _ = s.set(SETTING_911_UNITS, cfg.units_per_call as i64);
        let _ = s.set(SETTING_911_COOLDOWN, cfg.cooldown_idx as i64);
        let _ = s.set(SETTING_STATION_IDX, st.station_idx as i64);
        let _ = s.set(SETTING_SIREN_HUD, st.siren.hud_enabled);
        let _ = s.set(SETTING_SIREN_YIELD_BOOST, st.siren.yield_boost_enabled);
        let _ = s.set(SETTING_CAREER_REP, st.career.reputation as i64);
        let _ = s.set(SETTING_CAREER_STOPS_GOOD, st.career.stops_good as i64);
        let _ = s.set(SETTING_CAREER_STOPS_BAD, st.career.stops_bad as i64);
        let _ = s.set(SETTING_CAREER_WARNINGS, st.career.warnings_issued as i64);
        let _ = s.set(SETTING_CAREER_CITATIONS, st.career.citations_issued as i64);
        let _ = s.set(SETTING_CAREER_BOOKINGS, st.career.bookings_completed as i64);
        let _ = s.set(SETTING_CAREER_CONVICTIONS, st.career.convictions as i64);
        let _ = s.set(SETTING_CAREER_DISMISSALS, st.career.dismissals as i64);
        let _ = s.set(SETTING_CAREER_CALLOUTS, st.career.callouts_resolved as i64);
        let _ = s.set(SETTING_CAREER_NEXT_CASE, st.career.next_case_id as i64);
        let _ = s.set(SETTING_DOCKET_CASES, st.docket.serialize());
        let _ = s.set(SETTING_BODYCAM_ON, st.bodycam.enabled);
        let _ = s.set(SETTING_BODYCAM_FILTER, st.bodycam.filter);
        let _ = s.set(SETTING_BODYCAM_DUTY_ONLY, st.bodycam.duty_only);
        let _ = s.set(SETTING_BODYCAM_MOUNT, st.bodycam.mount.as_i64());
        if st.bodycam.badge != 0 {
            let _ = s.set(SETTING_BODYCAM_BADGE, st.bodycam.badge as i64);
        }
    }
    if let Err(e) = s.save() {
        viper::log!("LFR: failed to save settings: {e}");
    }
}

/// The settings the absorbed Call 911 mod kept in its store (`mods\viper-call-911\store.txt`).
#[derive(Default, Debug, PartialEq, Eq)]
struct Old911Settings {
    /// Read but not carried: the false report penalty is gone (callers never get wanted stars).
    #[allow(dead_code)]
    false_report_penalty: Option<bool>,
    units_per_call: Option<i64>,
    cooldown_idx: Option<i64>,
}

/// Parses a VIper store file (`key<TAB>value` lines after a `#` header) for the Call 911 keys.
fn parse_old_911_store(text: &str) -> Old911Settings {
    let mut out = Old911Settings::default();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('\t') else { continue };
        let v = v.trim();
        match k {
            "call_911.false_report_penalty" => out.false_report_penalty = viper_rt::config::parse_bool(v),
            "call_911.units_per_call" => out.units_per_call = v.parse().ok(),
            "call_911.cooldown_idx" => out.cooldown_idx = v.parse().ok(),
            _ => {}
        }
    }
    out
}

/// First run: carry the Call 911 mod's saved settings over, once.
fn migrate_call_911_settings(g: &Game<'_>) {
    let s = g.settings();
    if s.get_bool(SETTING_MIGRATED_911) == Some(true) {
        return;
    }
    let old = g
        .read_other_mod_text(OLD_911_PACKAGE, viper::storage::STORE_FILE)
        .map(|t| parse_old_911_store(&t))
        .unwrap_or_default();
    let mut carried = 0;
    if let Some(v) = old.units_per_call.filter(|_| s.get(SETTING_911_UNITS).is_none()) {
        let _ = s.set(SETTING_911_UNITS, v);
        carried += 1;
    }
    if let Some(v) = old.cooldown_idx.filter(|_| s.get(SETTING_911_COOLDOWN).is_none()) {
        let _ = s.set(SETTING_911_COOLDOWN, v);
        carried += 1;
    }
    let _ = s.set(SETTING_MIGRATED_911, true);
    match s.save() {
        Ok(()) if carried > 0 => viper::log!("LFR: carried over {carried} Call 911 setting(s)"),
        Ok(()) => {}
        Err(e) => viper::log!("LFR: failed to save migrated settings: {e}"),
    }
}

// -------------------------------------------------------------------------------------------------
// Launcher key bindings (`mods\viper_lfr.toml` `[keys]`)
// -------------------------------------------------------------------------------------------------

/// Adds `keys.call_911` to our key file when it has none: the binding the player gave the Call 911
/// mod (in its `viper_call_911.toml`) unless that is the old Alt+9 default, else 9. Never
/// overwrites a binding already there.
fn seed_call_911_key(own: &str, old: Option<&str>) -> Option<String> {
    let (mut cfg, _) = Config::parse(own);
    if cfg.get("keys.call_911").is_some() {
        return None;
    }
    let carried = old.and_then(|t| {
        let (c, _) = Config::parse(t);
        c.get("keys.call_911").map(String::from)
    });
    let value = carried
        .as_deref()
        .filter(|v| !v.trim().is_empty() && !hotkeys::is_old_default("call_911", v))
        .unwrap_or(DEFAULT_KEY_CALL_911);
    cfg.set("keys.call_911", value);
    Some(cfg.to_toml())
}

fn read_text(path: &sys::WidePath) -> Option<String> {
    sys::read_file(path, 64 * 1024).and_then(|b| String::from_utf8(b).ok())
}

fn seed_keys_in_dir(base: &[u16]) {
    if base.is_empty() || sys::file_attributes(&sys::WidePath::join(&[base], "mods")).is_none() {
        return;
    }
    let own_path = sys::WidePath::join(&[base], &alloc::format!("mods\\{OWN_STEM}.toml"));
    let old_path = sys::WidePath::join(&[base], &alloc::format!("mods\\{OLD_911_STEM}.toml"));
    let own = read_text(&own_path).unwrap_or_default();
    let old = read_text(&old_path);
    if let Some(updated) = seed_call_911_key(&own, old.as_deref()) {
        let _ = sys::write_file_atomic(&own_path, updated.as_bytes());
    }
}

fn parent_dir(dir: &[u16]) -> Option<Vec<u16>> {
    let sep = |c: u16| c == b'\\' as u16 || c == b'/' as u16;
    let mut len = dir.len();
    while len > 0 && sep(dir[len - 1]) {
        len -= 1;
    }
    let cut = dir[..len].iter().rposition(|&c| sep(c))?;
    Some(dir[..=cut].to_vec())
}

/// Seeds the key file next to the game, and next to a hot-reload folder's parent install.
fn ensure_launcher_keys_seeded() {
    let dir = sys::exe_dir();
    if dir.is_empty() {
        return;
    }
    seed_keys_in_dir(&dir);
    if let Some(parent) = parent_dir(&dir) {
        let dll = sys::WidePath::join(&[&parent], &alloc::format!("mods\\{OWN_STEM}.dll"));
        if sys::file_attributes(&dll).is_some() {
            seed_keys_in_dir(&parent);
        }
    }
}

// -------------------------------------------------------------------------------------------------
// Registration
// -------------------------------------------------------------------------------------------------

fn register(m: &mut Mod) {
    m.author("Leonida First Response")
        .description("Full law enforcement career for GTA VI: 3-stage lights & sirens, patrol stations, 10-code dispatch, scored stops, prisoner transport, court docket & civilian 911 calls");

    let state: Shared = Rc::new(RefCell::new(LfrState::default()));
    let quick_test = m.setting_bool("quick_test_input").unwrap_or(false);
    {
        let mut st = state.borrow_mut();
        st.launcher_station_idx = m.setting_u64("station_idx").map(|v| v as usize);
        st.launcher_siren_hud = m.setting_bool("siren_hud");
        st.launcher_siren_yield = m.setting_bool("siren_yield_boost");
        st.launcher_auto_dispatch = m.setting_bool("auto_dispatch");
    }

    let st = state.clone();
    m.on_start(move |g| {
        ensure_launcher_keys_seeded();
        ensure_settings_loaded(g, &st);
        bodycam::sync(g, &st);
        if quick_test {
            let qt = st.clone();
            g.every(500, move |g| {
                run_quick_test(g, &qt);
                Ok(viper::Flow::Continue)
            });
        }
        Ok(())
    });

    // One menu for everything (the launcher assigns a free F5–F12 key).
    m.mod_menu(menu::LfrMenu::new(state.clone()));

    // Call 911: 9 (Alt+9 in the Call 911 mod and before 0.3.1; the one-time move off it runs
    // first, so a moved key works from this start on). On duty it radios for backup. The key the
    // Call 911 mod had is carried over on start (`seed_call_911_key`); an Alt+9 there becomes 9.
    let keys = hotkeys::load_and_migrate();
    state.borrow_mut().call_key = hotkeys::key_label(
        hotkeys::key_now(m, keys.as_ref(), "call_911").or(m.key_setting("call_911")),
        DEFAULT_KEY_CALL_911,
    );
    let st = state.clone();
    hotkeys::action_now(m, keys.as_ref(), "call_911", Chord::new(Key::D9), move |g| {
        ensure_settings_loaded(g, &st);
        call911::dial(g, &st, call911::CallTarget::PlayerLocation)
    });
    let st = state.clone();
    m.unbound_action("call_911_waypoint", move |g| {
        ensure_settings_loaded(g, &st);
        call911::dial(g, &st, call911::CallTarget::MapWaypoint)
    });

    // Law enforcement quick actions, unbound (rebindable in the launcher's Key Bindings).
    let st = state.clone();
    m.unbound_action("traffic_stop", move |g| {
        ensure_settings_loaded(g, &st);
        if !st.borrow().duty_enabled {
            feature_off(g, "Law Enforcement");
            return Ok(());
        }
        traffic::initiate_traffic_stop(g, &st)
    });
    let st = state.clone();
    m.unbound_action("detain_ped", move |g| {
        ensure_settings_loaded(g, &st);
        if !st.borrow().duty_enabled {
            feature_off(g, "Law Enforcement");
            return Ok(());
        }
        arrest::detain_nearest_ped(g, &st)
    });
    let st = state.clone();
    m.unbound_action("toggle_duty", move |g| {
        ensure_settings_loaded(g, &st);
        if !st.borrow().duty_enabled {
            feature_off(g, "Law Enforcement");
            return Ok(());
        }
        let currently_on = st.borrow().on_duty;
        duty::set_duty(g, &st, !currently_on)
    });
    let st = state.clone();
    m.unbound_action("request_callout", move |g| {
        ensure_settings_loaded(g, &st);
        if !st.borrow().duty_enabled {
            feature_off(g, "Law Enforcement");
            return Ok(());
        }
        callouts::start_random_callout(g, &st)
    });

    // Bodycam on / off (unbound; bindable in the launcher).
    let st = state.clone();
    m.unbound_action("toggle_bodycam", move |g| {
        ensure_settings_loaded(g, &st);
        if !st.borrow().duty_enabled {
            feature_off(g, "Law Enforcement");
            return Ok(());
        }
        let on = !st.borrow().bodycam.enabled;
        bodycam::set_enabled(g, &st, on);
        Ok(())
    });

    // 3-Stage Emergency Lighting & Siren Controller quick actions (unbound; bindable in Launcher).
    let st = state.clone();
    m.unbound_action("siren_stage_up", move |g| {
        ensure_settings_loaded(g, &st);
        siren::step_stage_up(g, &st)
    });
    let st = state.clone();
    m.unbound_action("siren_stage_down", move |g| {
        ensure_settings_loaded(g, &st);
        siren::step_stage_down(g, &st)
    });
    let st = state.clone();
    m.unbound_action("siren_tone_cycle", move |g| {
        ensure_settings_loaded(g, &st);
        siren::cycle_tone(g, &st)
    });
    let st = state.clone();
    m.unbound_action("siren_airhorn", move |g| {
        ensure_settings_loaded(g, &st);
        siren::trigger_airhorn(g, &st)
    });
    let st = state.clone();
    m.unbound_action("siren_windup", move |g| {
        ensure_settings_loaded(g, &st);
        siren::trigger_windup(g, &st)
    });

    // Clean hot-reload unload: remove all blips, delete spawned entities, restore model & wanted.
    let st = state;
    m.on_unload(move |g| {
        bodycam::unload(g, &st);
        duty::cleanup_all(g, &st)
    });
}

/// Off-by-default test hook (`[mod] quick_test_input = true`): every 500 ms reads and deletes
/// `mods\\viper_lfr.quicktest` and runs its lines through the functions the keys and menu call.
fn run_quick_test(g: &Game<'_>, state: &Shared) {
    let dir = sys::exe_dir();
    if dir.is_empty() {
        return;
    }
    let path = sys::WidePath::join(&[&dir], "mods\\viper_lfr.quicktest");
    let Some(bytes) = sys::read_file(&path, 4096) else { return };
    let _ = sys::delete_file(&path);
    let text = String::from_utf8_lossy(&bytes).into_owned();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        viper::log!("LFR: quicktest {line}");
        let mut w = line.split_whitespace();
        let r = match (w.next(), w.next(), w.next()) {
            (Some("call"), _, _) => call911::dial(g, state, call911::CallTarget::PlayerLocation),
            (Some("callwp"), _, _) => call911::dial(g, state, call911::CallTarget::MapWaypoint),
            (Some("dismiss"), _, _) => {
                call911::cleanup_dispatch(g, state, true);
                Ok(())
            }
            (Some("dump"), _, _) => {
                call911::dump(g, state);
                Ok(())
            }
            (Some("wp"), Some(x), Some(y)) => match (x.parse::<f32>(), y.parse::<f32>()) {
                (Ok(x), Ok(y)) => g.set_waypoint(viper::Vec3::new(x, y, 0.0)),
                _ => Ok(()),
            },
            (Some("station"), Some(idx), _) => match idx.parse::<usize>() {
                Ok(i) => duty::select_station(g, state, i),
                Err(_) => Ok(()),
            },
            (Some("duty_on"), _, _) => duty::set_duty(g, state, true),
            (Some("duty_off"), _, _) => duty::set_duty(g, state, false),
            (Some("spawn_cruiser"), _, _) => duty::spawn_station_cruiser(g, state),
            (Some("siren_stage"), Some(s), _) => match s.parse::<u8>() {
                Ok(v) => siren::set_stage(g, state, siren::SirenStage::from_u8(v)),
                Err(_) => Ok(()),
            },
            (Some("siren_tone"), _, _) => siren::cycle_tone(g, state),
            (Some("siren_airhorn"), _, _) => siren::trigger_airhorn(g, state),
            (Some("siren_windup"), _, _) => siren::trigger_windup(g, state),
            (Some("siren_status"), _, _) => {
                let now = g.now_ms();
                let (text, stage, tone, active_v) = {
                    let st = state.borrow();
                    (
                        st.siren.slide_switch_text(now),
                        st.siren.stage as u8,
                        st.siren.tone.label(),
                        st.siren.active_vehicle,
                    )
                };
                let (light_on, audio_on) = match active_v {
                    Some(vh) => (siren::query_light_mode_on(g, vh), siren::query_siren_audio_on(g, vh)),
                    None => (false, false),
                };
                viper::log!(
                    "LFR: SIREN_STATUS stage={stage} tone={tone} light_native={light_on} audio_native={audio_on} hud=\"{text}\""
                );
                Ok(())
            }
            (Some("stop_eval"), Some(inf), Some(dec)) => {
                let infraction = match inf {
                    "expired" => career::StopInfraction::ExpiredRegistration,
                    "warrant" => career::StopInfraction::ActiveWarrant,
                    _ => career::StopInfraction::Clean,
                };
                let decision = match dec {
                    "cite" => career::StopDecision::Citation,
                    "arrest" => career::StopDecision::Arrest,
                    _ => career::StopDecision::Warning,
                };
                let eval = career::evaluate_stop_decision(infraction, decision);
                {
                    let mut st = state.borrow_mut();
                    st.career.record_stop_evaluation(decision, eval);
                }
                save_settings(g, state);
                viper::log!(
                    "LFR: STOP_EVAL delta={} good={} rep={} rank={}",
                    eval.rep_delta,
                    eval.is_good,
                    state.borrow().career.reputation,
                    state.borrow().career.rank()
                );
                Ok(())
            }
            (Some("book_now"), _, _) => {
                let case = arrest::quick_book_test_case(g, state, career::ChargeKind::FelonyWarrant);
                viper::log!(
                    "LFR: BOOKED case_id={} suspect=\"{}\" charge=\"{}\" pending={}",
                    case.id,
                    case.suspect,
                    case.charge.label(),
                    state.borrow().docket.pending_count()
                );
                Ok(())
            }
            (Some("docket_resolve"), _, _) => {
                let resolved = {
                    let now = g.now_ms();
                    let mut st = state.borrow_mut();
                    for c in &mut st.docket.cases {
                        if c.outcome.is_none() {
                            c.resolve_ms = now;
                        }
                    }
                    let seed = st.next_rand(now ^ 0x55AA);
                    let mut career_copy = st.career.clone();
                    let res = st.docket.tick(&mut career_copy, now, seed);
                    st.career = career_copy;
                    res
                };
                save_settings(g, state);
                for c in &resolved {
                    viper::log!("LFR: DOCKET_RESOLVED {}", c.status_line());
                }
                viper::log!(
                    "LFR: DOCKET_SUMMARY resolved={} pending={} convictions={} rep={}",
                    resolved.len(),
                    state.borrow().docket.pending_count(),
                    state.borrow().career.convictions,
                    state.borrow().career.reputation
                );
                Ok(())
            }
            (Some("bodycam"), Some(v), _) => {
                match v {
                    "on" => bodycam::set_enabled(g, state, true),
                    "off" => bodycam::set_enabled(g, state, false),
                    "chest" | "gameplay" => {
                        state.borrow_mut().bodycam.mount =
                            if v == "chest" { bodycam::Mount::Chest } else { bodycam::Mount::Gameplay };
                        save_settings(g, state);
                    }
                    "filter_on" | "filter_off" => {
                        state.borrow_mut().bodycam.filter = v == "filter_on";
                        save_settings(g, state);
                    }
                    _ => {}
                }
                Ok(())
            }
            (Some("bodycam_status"), _, _) => {
                let line = state.borrow().bodycam.status(g);
                viper::log!("LFR: BODYCAM_STATUS {line}");
                Ok(())
            }
            (Some("career_dump"), _, _) => {
                let st = state.borrow();
                let s = st.active_station();
                viper::log!(
                    "LFR: CAREER_DUMP station={} callsign={} on_duty={} rank=\"{}\" rep={} good={} bad={} bookings={} convictions={} cases={}",
                    s.agency_tag,
                    s.callsign,
                    st.on_duty,
                    st.career.rank(),
                    st.career.reputation,
                    st.career.stops_good,
                    st.career.stops_bad,
                    st.career.bookings_completed,
                    st.career.convictions,
                    st.docket.cases.len()
                );
                Ok(())
            }
            _ => {
                viper::log!("LFR: quicktest: unknown line");
                Ok(())
            }
        };
        if let Err(e) = r {
            viper::log!("LFR: quicktest {line}: {e:?}");
        }
    }
}

/// Switches a feature group on or off, cleaning up what it had running, and saves.
pub fn set_feature(g: &Game<'_>, state: &Shared, duty_group: bool, on: bool) -> Result<()> {
    if duty_group {
        let was_on_duty = state.borrow().on_duty;
        if !on && was_on_duty {
            duty::set_duty(g, state, false)?;
        }
        if !on {
            traffic::clear_traffic_stop(g, state, true);
            arrest::clear_detained(g, state, true);
            callouts::clear_callout(g, state, false);
            backup::dismiss_all_backup(g, state, false);
        }
        state.borrow_mut().duty_enabled = on;
        // The bodycam's timer notices the switch and stands down on its own.
    } else {
        if !on {
            call911::cleanup_dispatch(g, state, false);
        }
        state.borrow_mut().call911_enabled = on;
    }
    save_settings(g, state);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_911_store_is_parsed() {
        let text = "# VIper store 1\ncall_911.false_report_penalty\tfalse\ncall_911.units_per_call\t2\r\ncall_911.cooldown_idx\t2\nother\tx\n";
        assert_eq!(
            parse_old_911_store(text),
            Old911Settings {
                false_report_penalty: Some(false),
                units_per_call: Some(2),
                cooldown_idx: Some(2),
            }
        );
        assert_eq!(parse_old_911_store(""), Old911Settings::default());
    }

    #[test]
    fn call_911_key_is_seeded_or_carried_over() {
        // Nothing anywhere: 9.
        let seeded = seed_call_911_key("[keys]\nmenu = \"F7\"\n", None).unwrap();
        let (cfg, _) = Config::parse(&seeded);
        assert_eq!(cfg.get("keys.menu"), Some("F7"));
        assert_eq!(cfg.get("keys.call_911"), Some("9"));
        assert!(seed_call_911_key(&seeded, None).is_none());

        // The player rebound it in the old mod: carried over.
        let old = "[keys]\nmenu = \"F9\"\ncall_911 = \"Ctrl+9\"\n";
        let carried = seed_call_911_key("", Some(old)).unwrap();
        let (cfg, _) = Config::parse(&carried);
        assert_eq!(cfg.get("keys.call_911"), Some("Ctrl+9"));
        assert_eq!(cfg.get("keys.menu"), None);

        // The Call 911 mod's own default is not carried over: the new default applies.
        let carried = seed_call_911_key("", Some("[keys]\ncall_911 = \"alt+9\"\n")).unwrap();
        assert_eq!(Config::parse(&carried).0.get("keys.call_911"), Some("9"));

        // Our own binding is never overwritten.
        assert!(seed_call_911_key("[keys]\ncall_911 = \"F11\"\n", Some(old)).is_none());
    }
}
