//! Call 911: dial 911 to send police to your location or to your map waypoint (a distraction).
//!
//! - Calling 911 is never a crime by itself (no wanted stars on dial).
//! - Units spawn 80–140 m away and drive to the reported scene.
//! - On arrival (`<= 25 m`), officers dismount and inspect the area for ~9 s:
//!   - **Real threat present**: any hostile / combat / armed non-cop criminal within 35 m is
//!     engaged while the player is left alone.
//!   - **Distraction / caller left**: the caller is `> 35 m` from the scene and nothing is found:
//!     officers clear the scene, no wanted level.
//!   - **False 911 report**: with the False Report Penalty on (default), nothing found and the caller
//!     still around (`< 30 m`) with 0 wanted stars: one wanted star. Never while on duty.
//! - On duty, a call to your own location radios for a Local Patrol backup unit instead.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use viper::{Blip, BlipType, DrivingStyle, Flow, Gait, Game, Result, ScriptHandle, TaskId, Vec3};

use crate::police::{self, UnitBlips, UnitSpec};
use crate::util::{self, is_alive, task_active};
use crate::{backup, duty, Shared};

pub const COOLDOWN_PRESETS_MS: [u64; 3] = [15_000, 30_000, 60_000];
const COOLDOWN_LABELS: [&str; 3] = ["15s", "30s", "60s"];
const DEFAULT_COOLDOWN_IDX: usize = 0; // 15s

const TICK_INTERVAL_MS: u64 = 500;

const SPAWN_MIN_DIST_M: f32 = 80.0;
const SPAWN_MAX_DIST_M: f32 = 140.0;
const ARRIVAL_RADIUS_M: f32 = 25.0;
const THREAT_SCAN_RADIUS_M: f32 = 35.0;
const FALSE_REPORT_CALLER_RADIUS_M: f32 = 30.0;
const DISTRACTION_AWAY_RADIUS_M: f32 = 35.0;

const APPROACH_TIMEOUT_MS: u64 = 30_000;
const INVESTIGATION_WINDOW_MS: u64 = 9_000;
const COMBAT_CLEAR_GRACE_MS: u64 = 6_000;
const UNIT_DESPAWN_GRACE_MS: u64 = 20_000;
const RECENT_SHOT_WINDOW_MS: u32 = 30_000;
const DRIVE_SPEED_MPS: f32 = 28.0;

/// Law enforcement and security models: never a criminal threat (every officer model but EMS).
fn is_leo_model(hash: u64) -> bool {
    duty::OFFICER_MODELS.iter().any(|e| e.hash == hash && e.role != "EMS")
}

// -------------------------------------------------------------------------------------------------
// Pure config, state machine & classification (host unit-tested)
// -------------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Call911Config {
    pub false_report_penalty: bool,
    pub units_per_call: u8,
    pub cooldown_idx: usize,
}

impl Default for Call911Config {
    fn default() -> Self {
        Self {
            false_report_penalty: true,
            units_per_call: 1,
            cooldown_idx: DEFAULT_COOLDOWN_IDX,
        }
    }
}

impl Call911Config {
    fn cooldown_ms(self) -> u64 {
        COOLDOWN_PRESETS_MS[self.cooldown_idx.min(COOLDOWN_PRESETS_MS.len() - 1)]
    }

    pub fn cooldown_label(self) -> &'static str {
        COOLDOWN_LABELS[self.cooldown_idx.min(COOLDOWN_LABELS.len() - 1)]
    }

    pub fn cycle_cooldown(&mut self) {
        self.cooldown_idx = (self.cooldown_idx + 1) % COOLDOWN_PRESETS_MS.len();
    }

    pub fn toggle_units(&mut self) {
        self.units_per_call = if self.units_per_call >= 2 { 1 } else { 2 };
    }

    pub fn units_label(self) -> &'static str {
        if self.units_per_call >= 2 {
            "2 Cruisers (4 Cops)"
        } else {
            "1 Cruiser (2 Cops)"
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallTarget {
    PlayerLocation,
    MapWaypoint,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClearReason {
    CallerLeft,
    NothingFound,
    ThreatNeutralized,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DispatchPhase {
    Idle,
    EnRoute {
        target_kind: CallTarget,
        scene: Vec3,
        dispatched_ms: u64,
        closest_dist_m: f32,
    },
    Investigating {
        target_kind: CallTarget,
        scene: Vec3,
        arrived_ms: u64,
    },
    EngagingCriminal {
        scene: Vec3,
        last_threat_ms: u64,
        threats_seen: u32,
    },
    FalseReport {
        scene: Vec3,
        triggered_ms: u64,
    },
    Cleared {
        scene: Vec3,
        cleared_ms: u64,
        reason: ClearReason,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DispatchAction {
    None,
    ArriveAndInvestigate,
    EngageThreat { first_contact: bool },
    TriggerFalseReport,
    ClearScene(ClearReason),
    CleanupUnits,
}

#[derive(Clone, Debug)]
pub struct DispatchMachine {
    phase: DispatchPhase,
    last_call_ms: Option<u64>,
}

impl Default for DispatchMachine {
    fn default() -> Self {
        Self {
            phase: DispatchPhase::Idle,
            last_call_ms: None,
        }
    }
}

impl DispatchMachine {
    pub fn cooldown_remaining_ms(&self, now_ms: u64, cfg: Call911Config) -> u64 {
        match self.last_call_ms {
            None => 0,
            Some(ts) => cfg.cooldown_ms().saturating_sub(now_ms.saturating_sub(ts)),
        }
    }

    pub fn can_dial(&self, now_ms: u64, cfg: Call911Config) -> core::result::Result<(), u64> {
        let rem = self.cooldown_remaining_ms(now_ms, cfg);
        if rem > 0 {
            Err(rem)
        } else {
            Ok(())
        }
    }

    pub fn start_call(&mut self, now_ms: u64, target_kind: CallTarget, scene: Vec3, initial_dist_m: f32) {
        self.last_call_ms = Some(now_ms);
        self.phase = DispatchPhase::EnRoute {
            target_kind,
            scene,
            dispatched_ms: now_ms,
            closest_dist_m: initial_dist_m,
        };
    }

    pub fn dismiss(&mut self) {
        self.phase = DispatchPhase::Idle;
    }

    pub fn scene(&self) -> Option<Vec3> {
        match self.phase {
            DispatchPhase::Idle => None,
            DispatchPhase::EnRoute { scene, .. }
            | DispatchPhase::Investigating { scene, .. }
            | DispatchPhase::EngagingCriminal { scene, .. }
            | DispatchPhase::FalseReport { scene, .. }
            | DispatchPhase::Cleared { scene, .. } => Some(scene),
        }
    }

    pub fn status_label(&self) -> String {
        match self.phase {
            DispatchPhase::Idle => String::from("Dispatch: Idle"),
            DispatchPhase::EnRoute { closest_dist_m, .. } => {
                format!("Dispatch: En Route ({:.0}m)", closest_dist_m.max(0.0))
            }
            DispatchPhase::Investigating { .. } => String::from("Dispatch: Investigating"),
            DispatchPhase::EngagingCriminal { .. } => String::from("Dispatch: Engaging Hostile"),
            DispatchPhase::FalseReport { .. } => String::from("Dispatch: False Report (1*)"),
            DispatchPhase::Cleared { .. } => String::from("Dispatch: Cleared"),
        }
    }

    /// Advances the dispatch lifecycle by one tick using pure inputs.
    pub fn step(
        &mut self,
        now_ms: u64,
        any_unit_alive: bool,
        closest_unit_dist_m: f32,
        threat_found: bool,
        caller_dist_m: f32,
        caller_wanted_level: u32,
        cfg: Call911Config,
    ) -> DispatchAction {
        match self.phase {
            DispatchPhase::Idle => DispatchAction::None,

            DispatchPhase::EnRoute {
                target_kind,
                scene,
                dispatched_ms,
                ..
            } => {
                if !any_unit_alive {
                    self.phase = DispatchPhase::Idle;
                    return DispatchAction::CleanupUnits;
                }
                let elapsed = now_ms.saturating_sub(dispatched_ms);
                if closest_unit_dist_m <= ARRIVAL_RADIUS_M || elapsed >= APPROACH_TIMEOUT_MS {
                    self.phase = DispatchPhase::Investigating {
                        target_kind,
                        scene,
                        arrived_ms: now_ms,
                    };
                    return DispatchAction::ArriveAndInvestigate;
                }
                self.phase = DispatchPhase::EnRoute {
                    target_kind,
                    scene,
                    dispatched_ms,
                    closest_dist_m: closest_unit_dist_m,
                };
                DispatchAction::None
            }

            DispatchPhase::Investigating {
                scene, arrived_ms, ..
            } => {
                if !any_unit_alive {
                    self.phase = DispatchPhase::Idle;
                    return DispatchAction::CleanupUnits;
                }
                if threat_found {
                    self.phase = DispatchPhase::EngagingCriminal {
                        scene,
                        last_threat_ms: now_ms,
                        threats_seen: 1,
                    };
                    return DispatchAction::EngageThreat {
                        first_contact: true,
                    };
                }
                if now_ms.saturating_sub(arrived_ms) >= INVESTIGATION_WINDOW_MS {
                    if cfg.false_report_penalty
                        && caller_dist_m < FALSE_REPORT_CALLER_RADIUS_M
                        && caller_wanted_level == 0
                    {
                        self.phase = DispatchPhase::FalseReport {
                            scene,
                            triggered_ms: now_ms,
                        };
                        return DispatchAction::TriggerFalseReport;
                    }
                    let reason = if caller_dist_m > DISTRACTION_AWAY_RADIUS_M {
                        ClearReason::CallerLeft
                    } else {
                        ClearReason::NothingFound
                    };
                    self.phase = DispatchPhase::Cleared {
                        scene,
                        cleared_ms: now_ms,
                        reason,
                    };
                    return DispatchAction::ClearScene(reason);
                }
                DispatchAction::None
            }

            DispatchPhase::EngagingCriminal {
                scene,
                last_threat_ms,
                threats_seen,
            } => {
                if !any_unit_alive {
                    self.phase = DispatchPhase::Idle;
                    return DispatchAction::CleanupUnits;
                }
                if threat_found {
                    self.phase = DispatchPhase::EngagingCriminal {
                        scene,
                        last_threat_ms: now_ms,
                        threats_seen: threats_seen.saturating_add(1),
                    };
                    return DispatchAction::EngageThreat {
                        first_contact: false,
                    };
                }
                if now_ms.saturating_sub(last_threat_ms) >= COMBAT_CLEAR_GRACE_MS {
                    self.phase = DispatchPhase::Cleared {
                        scene,
                        cleared_ms: now_ms,
                        reason: ClearReason::ThreatNeutralized,
                    };
                    return DispatchAction::ClearScene(ClearReason::ThreatNeutralized);
                }
                DispatchAction::None
            }

            DispatchPhase::FalseReport { triggered_ms, .. } => {
                if !any_unit_alive || now_ms.saturating_sub(triggered_ms) >= UNIT_DESPAWN_GRACE_MS {
                    self.phase = DispatchPhase::Idle;
                    return DispatchAction::CleanupUnits;
                }
                DispatchAction::None
            }

            DispatchPhase::Cleared { cleared_ms, .. } => {
                if !any_unit_alive || now_ms.saturating_sub(cleared_ms) >= UNIT_DESPAWN_GRACE_MS {
                    self.phase = DispatchPhase::Idle;
                    return DispatchAction::CleanupUnits;
                }
                DispatchAction::None
            }
        }
    }
}

/// Pure threat evaluation for a nearby human ped at the reported scene.
#[derive(Clone, Copy, Debug)]
struct ThreatSignals {
    is_player: bool,
    is_dispatched_officer: bool,
    is_alive: bool,
    is_human: bool,
    is_leo_model: bool,
    friendly_to_cops: bool,
    in_combat_task: bool,
    hates_player: bool,
    fired_recently: bool,
    is_armed: bool,
}

fn is_criminal_threat(s: ThreatSignals) -> bool {
    if s.is_player
        || s.is_dispatched_officer
        || !s.is_alive
        || !s.is_human
        || s.is_leo_model
        || s.friendly_to_cops
    {
        return false;
    }
    s.in_combat_task || s.hates_player || s.fired_recently || s.is_armed
}

// -------------------------------------------------------------------------------------------------
// Live state
// -------------------------------------------------------------------------------------------------

pub struct DispatchedUnit {
    pub vehicle: Option<ScriptHandle>,
    pub officers: Vec<ScriptHandle>,
    blips: Vec<Blip>,
    dismounted: bool,
}

#[derive(Default)]
pub struct Call911State {
    pub config: Call911Config,
    pub machine: DispatchMachine,
    pub units: Vec<DispatchedUnit>,
    scene_blip: Option<Blip>,
    tick_task: Option<TaskId>,
    generation: u64,
}

// -------------------------------------------------------------------------------------------------
// Dialing
// -------------------------------------------------------------------------------------------------

/// The `call_911` key / the menu. On duty, a call to your own location radios for backup instead.
pub fn dial(g: &Game<'_>, state: &Shared, target_kind: CallTarget) -> Result<()> {
    let (on_duty, duty_enabled, enabled) = {
        let st = state.borrow();
        (st.on_duty, st.duty_enabled, st.call911_enabled)
    };
    if on_duty && duty_enabled && target_kind == CallTarget::PlayerLocation {
        let _ = g.notify("LFR: Officer requesting backup...");
        return backup::call_backup_unit(g, state, false);
    }
    if !enabled {
        crate::feature_off(g, "Call 911");
        return Ok(());
    }
    dial_911(g, state, target_kind)
}

fn dial_911(g: &Game<'_>, state: &Shared, target_kind: CallTarget) -> Result<()> {
    let me = g.player()?;
    if !me.is_alive() {
        return Ok(());
    }
    let my_pos = me.position()?;
    let my_heading = me.heading().unwrap_or(0.0);
    let now = g.now_ms();

    // Check the cooldown before clearing anything.
    {
        let st = state.borrow();
        if let Err(rem_ms) = st.call911.machine.can_dial(now, st.call911.config) {
            let secs = rem_ms.div_ceil(1000);
            let _ = g.notify(&format!("911 Dispatch: Lines busy — wait {secs}s before calling again."));
            return Ok(());
        }
    }

    let scene = match target_kind {
        CallTarget::PlayerLocation => my_pos,
        CallTarget::MapWaypoint => {
            let Some((wx, wy)) = g.waypoint() else {
                let _ = g.notify("911 Dispatch: Set a map waypoint first to place a distraction call.");
                return Ok(());
            };
            Vec3::new(wx, wy, util::resolve_ground_z(g, wx, wy, my_pos.z))
        }
    };

    // A new call replaces the previous one.
    cleanup_dispatch(g, state, false);

    let (unit_count, generation, r1, r2) = {
        let mut st = state.borrow_mut();
        let r1 = st.next_rand(now);
        let r2 = st.next_rand(r1);
        let c = &mut st.call911;
        c.generation = c.generation.wrapping_add(1);
        let count = c.config.units_per_call.clamp(1, 2) as usize;
        c.machine.start_call(now, target_kind, scene, 110.0);
        (count, c.generation, r1, r2)
    };

    if let Ok(ab) = g.add_radius_blip(BlipType::RADIUS, scene, ARRIVAL_RADIUS_M) {
        let _ = g.set_blip_style(ab, BlipType::BLUE, true);
        let _ = g.set_blip_name(ab, "911 Reported Scene");
        state.borrow_mut().call911.scene_blip = Some(ab);
    }

    let target_desc = match target_kind {
        CallTarget::PlayerLocation => "your location",
        CallTarget::MapWaypoint => "reported waypoint",
    };
    let unit_str = if unit_count > 1 { "2 units" } else { "Unit" };
    let _ = g.notify(&format!("911 Dispatch: {unit_str} en route to {target_desc}..."));
    let _ = g.subtitle(&format!("911 Dispatch: {unit_str} responding to {target_desc}."), 4000);

    let blips = UnitBlips {
        vehicle: Some("911 Police Unit"),
        officer: "911 Officer",
        officer_style: BlipType::BLUE,
        officers_always: false,
    };
    for unit_idx in 0..unit_count {
        let salt = r1.wrapping_add((unit_idx as u64).wrapping_mul(0x517C_C1B7_2722_0A95)) ^ r2;
        let span = SPAWN_MAX_DIST_M - SPAWN_MIN_DIST_M;
        let dist = SPAWN_MIN_DIST_M + ((salt % 100) as f32 / 100.0) * span;
        let base_angle = my_heading + core::f32::consts::PI + if unit_idx == 0 { -0.35 } else { 0.55 };
        let jitter = (((salt >> 8) % 80) as f32 - 40.0) * (core::f32::consts::PI / 180.0);
        let spawn = police::spawn_point(g, scene, base_angle + jitter, dist);

        let mut spec = UnitSpec::new(g, false, salt, spawn, scene, blips);
        spec.group = util::cop_group(g);
        spec.accuracy = 75;
        spec.drive_speed = DRIVE_SPEED_MPS;
        spec.on_foot_gait = Gait::Run;

        let st_wanted = state.clone();
        let st_done = state.clone();
        police::spawn_unit(
            g,
            spec,
            move || st_wanted.borrow().call911.generation == generation,
            move |_, unit| {
                if !unit.officers.is_empty() || unit.vehicle.is_some() {
                    st_done.borrow_mut().call911.units.push(DispatchedUnit {
                        dismounted: unit.vehicle.is_none(),
                        vehicle: unit.vehicle,
                        officers: unit.officers,
                        blips: unit.blips,
                    });
                }
            },
        );
    }

    ensure_dispatch_watcher(g, state);
    Ok(())
}

fn ensure_dispatch_watcher(g: &Game<'_>, state: &Shared) {
    if state.borrow().call911.tick_task.is_some() {
        return;
    }
    let st = state.clone();
    let id = g.every(TICK_INTERVAL_MS, move |g| tick_dispatch(g, &st));
    state.borrow_mut().call911.tick_task = Some(id);
}

fn officer_handles(state: &Shared) -> Vec<ScriptHandle> {
    let st = state.borrow();
    st.call911.units.iter().flat_map(|u| u.officers.iter().copied()).collect()
}

/// The closest active criminal within `THREAT_SCAN_RADIUS_M` of `scene`.
fn find_nearest_criminal(
    g: &Game<'_>,
    scene: Vec3,
    officer_handles: &[ScriptHandle],
    now_ms: u64,
) -> Option<ScriptHandle> {
    let me = g.player().ok()?;
    let my_addr = me.address();
    let sample_officer = officer_handles
        .iter()
        .find_map(|&h| g.ped_from_handle(h).filter(|p| p.is_alive()));

    let mut best: Option<(f32, ScriptHandle)> = None;
    for ped in g.peds() {
        let Ok(pos) = ped.position() else { continue };
        let dist = pos.distance(scene);
        if dist > THREAT_SCAN_RADIUS_M {
            continue;
        }
        let Ok(h) = ped.handle() else { continue };
        let alive = is_alive(&ped);
        if !alive || ped.address() == my_addr || officer_handles.contains(&h) {
            continue;
        }

        let model_hash = ped.entity().model().map(|m| m.hash()).unwrap_or(0);
        let friendly_to_cops = sample_officer
            .as_ref()
            .and_then(|cop| util::ped_relationship_to(g, cop, &ped))
            .is_some_and(|rel| matches!(rel, util::REL_COMPANION | util::REL_RESPECT | util::REL_LIKE));
        let last_fired = ped.last_fired_ms().unwrap_or(0);
        let signals = ThreatSignals {
            is_player: false,
            is_dispatched_officer: false,
            is_alive: alive,
            is_human: util::is_ped_human(g, &ped),
            is_leo_model: is_leo_model(model_hash),
            friendly_to_cops,
            in_combat_task: util::is_ped_in_combat(g, &ped),
            hates_player: util::ped_relationship_to(g, &ped, &me) == Some(util::REL_HATE),
            fired_recently: last_fired != 0
                && (now_ms as u32).wrapping_sub(last_fired) <= RECENT_SHOT_WINDOW_MS,
            is_armed: ped.is_armed().unwrap_or(false),
        };

        if is_criminal_threat(signals) && best.is_none_or(|(d, _)| dist < d) {
            best = Some((dist, h));
        }
    }
    best.map(|(_, h)| h)
}

fn order_units_dismount_and_inspect(g: &Game<'_>, state: &Shared, scene: Vec3) {
    let to_dismount: Vec<(Option<ScriptHandle>, Vec<ScriptHandle>)> = {
        let mut st = state.borrow_mut();
        st.call911
            .units
            .iter_mut()
            .filter(|u| !u.dismounted)
            .map(|u| {
                u.dismounted = true;
                (u.vehicle, u.officers.clone())
            })
            .collect()
    };
    for (veh, officers) in to_dismount {
        police::dismount(g, veh, &officers);
    }

    // After a short dismount delay, officers walk to the reported scene to inspect it.
    let st = state.clone();
    g.after(1200, move |g| {
        for (i, oh) in officer_handles(&st).into_iter().enumerate() {
            if let Some(p) = g.ped_from_handle(oh).filter(|p| p.is_alive()) {
                let offset_x = if i % 2 == 0 { 2.5 } else { -2.5 };
                let offset_y = if i < 2 { 2.0 } else { -2.0 };
                let _ = p.go_to(Vec3::new(scene.x + offset_x, scene.y + offset_y, scene.z), Gait::Run);
            }
        }
        Ok(())
    });
}

fn order_officers_engage(g: &Game<'_>, officers: &[ScriptHandle], target_h: ScriptHandle) {
    let Some(target) = g.ped_from_handle(target_h) else { return };
    for &oh in officers {
        let Some(p) = g.ped_from_handle(oh).filter(|p| p.is_alive()) else { continue };
        if let Ok(Some(v)) = p.vehicle() {
            let _ = p.leave_vehicle(&v);
        }
        if !task_active(g, &p, viper::TaskKind::FIGHT) {
            let _ = p.fight(&target);
        }
    }
}

fn order_officers_depart(g: &Game<'_>, state: &Shared) {
    let units: Vec<(Option<ScriptHandle>, Vec<ScriptHandle>)> = {
        let st = state.borrow();
        st.call911.units.iter().map(|u| (u.vehicle, u.officers.clone())).collect()
    };
    for (veh_h, officers) in units {
        for oh in officers {
            let Some(p) = g.ped_from_handle(oh).filter(|p| p.is_alive()) else { continue };
            if let Some(v) = veh_h.and_then(|h| g.vehicle_from_handle(h)) {
                if p.vehicle().ok().flatten().is_some() {
                    let _ = p.cruise(&v, 20.0, DrivingStyle::NORMAL);
                    continue;
                }
            }
            let _ = p.wander();
        }
    }
}

fn tick_dispatch(g: &Game<'_>, state: &Shared) -> Result<Flow> {
    let now = g.now_ms();
    let (phase, mut cfg, unit_count, on_duty) = {
        let st = state.borrow();
        (st.call911.machine.phase, st.call911.config, st.call911.units.len(), st.on_duty)
    };
    // No false report penalty for an officer on duty.
    cfg.false_report_penalty &= !on_duty;

    let Some(scene) = state.borrow().call911.machine.scene() else {
        state.borrow_mut().call911.tick_task = None;
        return Ok(Flow::Stop);
    };

    // While the spawn sequences still stream models (first few seconds), wait.
    if unit_count == 0 {
        if let DispatchPhase::EnRoute { dispatched_ms, .. } = phase {
            if now.saturating_sub(dispatched_ms) < 8_000 {
                return Ok(Flow::Continue);
            }
        }
    }

    // Closest live unit to the scene.
    let mut any_unit_alive = false;
    let mut closest_dist = f32::MAX;
    {
        let st = state.borrow();
        for unit in &st.call911.units {
            let mut unit_alive = false;
            for &oh in &unit.officers {
                if let Some(p) = g.ped_from_handle(oh).filter(is_alive) {
                    unit_alive = true;
                    if let Ok(pos) = p.position() {
                        closest_dist = closest_dist.min(pos.distance(scene));
                    }
                }
            }
            if unit_alive {
                any_unit_alive = true;
                if let Some(pos) = unit
                    .vehicle
                    .and_then(|vh| g.vehicle_from_handle(vh))
                    .and_then(|v| v.position().ok())
                {
                    closest_dist = closest_dist.min(pos.distance(scene));
                }
            }
        }
    }

    let officers = officer_handles(state);

    // Scan for criminals only once on scene.
    let nearest_criminal = match phase {
        DispatchPhase::Investigating { .. } | DispatchPhase::EngagingCriminal { .. } => {
            find_nearest_criminal(g, scene, &officers, now)
        }
        _ => None,
    };

    let (caller_dist, caller_wanted) = match g.player() {
        Ok(me) => (
            me.position().map(|p| p.distance(scene)).unwrap_or(f32::MAX),
            me.wanted_level().unwrap_or(0),
        ),
        Err(_) => (f32::MAX, 0),
    };

    let action = state.borrow_mut().call911.machine.step(
        now,
        any_unit_alive,
        closest_dist,
        nearest_criminal.is_some(),
        caller_dist,
        caller_wanted,
        cfg,
    );

    match action {
        DispatchAction::None => {}
        DispatchAction::ArriveAndInvestigate => {
            let _ = g.notify("911 Dispatch: Police arrived on scene — inspecting area...");
            order_units_dismount_and_inspect(g, state, scene);
        }
        DispatchAction::EngageThreat { first_contact } => {
            if first_contact {
                let _ = g.notify("911 Dispatch: Hostile suspect spotted — officers engaging!");
            }
            if let Some(target_h) = nearest_criminal {
                order_officers_engage(g, &officers, target_h);
            }
        }
        DispatchAction::TriggerFalseReport => {
            if let Ok(me) = g.player() {
                let _ = me.set_wanted_level(1);
            }
            let msg = "False 911 report! Officers issued a 1-star wanted level.";
            let _ = g.notify(msg);
            let _ = g.subtitle(msg, 5000);
        }
        DispatchAction::ClearScene(reason) => {
            let _ = g.notify(match reason {
                ClearReason::CallerLeft => "911 Dispatch: Nothing found at scene — units clearing.",
                ClearReason::NothingFound => "911 Dispatch: Scene inspected, no threats found — units clearing.",
                ClearReason::ThreatNeutralized => "911 Dispatch: Area secured — officers clearing scene.",
            });
            let blip = state.borrow_mut().call911.scene_blip.take();
            if let Some(sb) = blip {
                let _ = g.remove_blip(sb);
            }
            order_officers_depart(g, state);
        }
        DispatchAction::CleanupUnits => {
            cleanup_dispatch(g, state, false);
            return Ok(Flow::Stop);
        }
    }

    Ok(Flow::Continue)
}

/// Cancels the active call and deletes its units.
pub fn cleanup_dispatch(g: &Game<'_>, state: &Shared, notify: bool) {
    let (units, scene_blip, task_id) = {
        let mut st = state.borrow_mut();
        let c = &mut st.call911;
        c.generation = c.generation.wrapping_add(1);
        c.machine.dismiss();
        (core::mem::take(&mut c.units), c.scene_blip.take(), c.tick_task.take())
    };
    if let Some(id) = task_id {
        g.cancel(id);
    }
    if let Some(b) = scene_blip {
        let _ = g.remove_blip(b);
    }
    for unit in units {
        let vehicles: Vec<ScriptHandle> = unit.vehicle.into_iter().collect();
        police::delete_all(g, &unit.officers, &vehicles, unit.blips);
    }
    if notify {
        let _ = g.notify("911 Dispatch: Active dispatch dismissed.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifecycle_idle_enroute_investigating_engaging_then_cleared() {
        let mut dm = DispatchMachine::default();
        let cfg = Call911Config::default();
        let scene = Vec3::new(100.0, 200.0, 10.0);

        assert_eq!(dm.phase, DispatchPhase::Idle);
        assert!(dm.can_dial(1_000, cfg).is_ok());

        // Place call — never triggers wanted or immediate arrival.
        dm.start_call(1_000, CallTarget::PlayerLocation, scene, 110.0);
        assert!(matches!(dm.phase, DispatchPhase::EnRoute { .. }));

        // Still approaching (60m away).
        let a1 = dm.step(5_000, true, 60.0, false, 5.0, 0, cfg);
        assert_eq!(a1, DispatchAction::None);
        assert_eq!(dm.status_label(), "Dispatch: En Route (60m)");

        // Arrives within 25m -> Investigating.
        let a2 = dm.step(10_000, true, 22.0, false, 5.0, 0, cfg);
        assert_eq!(a2, DispatchAction::ArriveAndInvestigate);
        assert!(matches!(dm.phase, DispatchPhase::Investigating { .. }));

        // Threat spotted during investigation -> EngagingCriminal!
        let a3 = dm.step(13_000, true, 12.0, true, 5.0, 0, cfg);
        assert_eq!(a3, DispatchAction::EngageThreat { first_contact: true });
        assert!(matches!(dm.phase, DispatchPhase::EngagingCriminal { .. }));

        // Threat still active -> keeps engaging.
        let a4 = dm.step(16_000, true, 10.0, true, 5.0, 0, cfg);
        assert_eq!(a4, DispatchAction::EngageThreat { first_contact: false });

        // Threat neutralized -> waits grace window, then clears scene.
        let a5 = dm.step(20_000, true, 10.0, false, 5.0, 0, cfg);
        assert_eq!(a5, DispatchAction::None);
        let a6 = dm.step(22_500, true, 10.0, false, 5.0, 0, cfg);
        assert_eq!(a6, DispatchAction::ClearScene(ClearReason::ThreatNeutralized));
        assert!(matches!(dm.phase, DispatchPhase::Cleared { .. }));

        // Despawn grace expires -> CleanupUnits & Idle.
        let a7 = dm.step(43_000, true, 10.0, false, 5.0, 0, cfg);
        assert_eq!(a7, DispatchAction::CleanupUnits);
        assert_eq!(dm.phase, DispatchPhase::Idle);
    }

    #[test]
    fn false_report_triggers_one_star_when_caller_stays_with_no_threat() {
        let mut dm = DispatchMachine::default();
        let cfg = Call911Config::default(); // false_report_penalty = true
        let scene = Vec3::new(0.0, 0.0, 0.0);

        dm.start_call(1_000, CallTarget::PlayerLocation, scene, 100.0);
        assert_eq!(
            dm.step(6_000, true, 20.0, false, 8.0, 0, cfg),
            DispatchAction::ArriveAndInvestigate
        );

        // Before 9s investigation window finishes -> still investigating.
        assert_eq!(
            dm.step(14_000, true, 10.0, false, 8.0, 0, cfg),
            DispatchAction::None
        );

        // After 9s investigation window with caller < 30m and 0 wanted -> FalseReport!
        assert_eq!(
            dm.step(15_500, true, 10.0, false, 12.0, 0, cfg),
            DispatchAction::TriggerFalseReport
        );
        assert!(matches!(dm.phase, DispatchPhase::FalseReport { .. }));
    }

    #[test]
    fn false_report_toggle_off_clears_without_wanted_level() {
        let mut dm = DispatchMachine::default();
        let cfg = Call911Config {
            false_report_penalty: false,
            ..Call911Config::default()
        };
        let scene = Vec3::new(0.0, 0.0, 0.0);

        dm.start_call(1_000, CallTarget::PlayerLocation, scene, 100.0);
        assert_eq!(
            dm.step(6_000, true, 18.0, false, 5.0, 0, cfg),
            DispatchAction::ArriveAndInvestigate
        );

        // Caller stayed right at the scene, but False Report Penalty is OFF -> Cleared, no star!
        assert_eq!(
            dm.step(16_000, true, 10.0, false, 5.0, 0, cfg),
            DispatchAction::ClearScene(ClearReason::NothingFound)
        );
        assert!(matches!(dm.phase, DispatchPhase::Cleared { .. }));
    }

    #[test]
    fn distraction_call_or_caller_left_clears_without_wanted_level() {
        let mut dm = DispatchMachine::default();
        let cfg = Call911Config::default(); // false_report_penalty = true
        let waypoint_scene = Vec3::new(500.0, 500.0, 10.0);

        dm.start_call(2_000, CallTarget::MapWaypoint, waypoint_scene, 120.0);
        assert_eq!(
            dm.step(10_000, true, 24.0, false, 180.0, 0, cfg),
            DispatchAction::ArriveAndInvestigate
        );

        // Investigation finishes with caller 180m away (> 35m) -> Cleared (CallerLeft), NO wanted!
        assert_eq!(
            dm.step(19_500, true, 15.0, false, 180.0, 0, cfg),
            DispatchAction::ClearScene(ClearReason::CallerLeft)
        );
        assert!(matches!(
            dm.phase,
            DispatchPhase::Cleared {
                reason: ClearReason::CallerLeft,
                ..
            }
        ));
    }

    #[test]
    fn cooldown_gating_respects_presets() {
        let mut dm = DispatchMachine::default();
        let mut cfg = Call911Config::default(); // 15s default
        let scene = Vec3::ZERO;

        assert!(dm.can_dial(10_000, cfg).is_ok());
        dm.start_call(10_000, CallTarget::PlayerLocation, scene, 95.0);

        assert_eq!(dm.can_dial(15_000, cfg), Err(10_000));
        assert_eq!(dm.can_dial(24_999, cfg), Err(1));
        assert!(dm.can_dial(25_000, cfg).is_ok());

        // Cycle to 30s preset.
        cfg.cycle_cooldown();
        assert_eq!(cfg.cooldown_label(), "30s");
        assert_eq!(dm.can_dial(25_000, cfg), Err(15_000));
        assert!(dm.can_dial(40_000, cfg).is_ok());

        // Cycle to 60s preset.
        cfg.cycle_cooldown();
        assert_eq!(cfg.cooldown_label(), "60s");
        assert_eq!(dm.can_dial(40_000, cfg), Err(30_000));
        assert!(dm.can_dial(70_000, cfg).is_ok());
    }

    #[test]
    fn criminal_threat_classification_excludes_cops_and_player() {
        let base = ThreatSignals {
            is_player: false,
            is_dispatched_officer: false,
            is_alive: true,
            is_human: true,
            is_leo_model: false,
            friendly_to_cops: false,
            in_combat_task: false,
            hates_player: false,
            fired_recently: false,
            is_armed: false,
        };

        // Unarmed peaceful civilian is NOT a threat.
        assert!(!is_criminal_threat(base));

        // Armed non-cop is a threat.
        assert!(is_criminal_threat(ThreatSignals {
            is_armed: true,
            ..base
        }));

        // Combat / hostile / recent shooter is a threat.
        assert!(is_criminal_threat(ThreatSignals {
            in_combat_task: true,
            ..base
        }));
        assert!(is_criminal_threat(ThreatSignals {
            hates_player: true,
            ..base
        }));
        assert!(is_criminal_threat(ThreatSignals {
            fired_recently: true,
            ..base
        }));

        // Armed player or armed cop is NEVER flagged as a criminal threat.
        assert!(!is_criminal_threat(ThreatSignals {
            is_player: true,
            is_armed: true,
            in_combat_task: true,
            ..base
        }));
        assert!(!is_criminal_threat(ThreatSignals {
            is_dispatched_officer: true,
            is_armed: true,
            in_combat_task: true,
            ..base
        }));
        assert!(!is_criminal_threat(ThreatSignals {
            is_leo_model: true,
            is_armed: true,
            ..base
        }));
        assert!(!is_criminal_threat(ThreatSignals {
            friendly_to_cops: true,
            is_armed: true,
            ..base
        }));
    }

    #[test]
    fn leo_models_cover_officers_but_not_ems() {
        assert!(is_leo_model(0x38F7_2C47_5916_5F35)); // s_m_m_dirtycops_00
        assert!(is_leo_model(0x15F5_FCD0_2A72_293B)); // s_f_x_aa_securityguard_00
        assert!(!is_leo_model(0x9039_78ED_51A7_B94A)); // s_m_x_aa_emt_00
        assert!(!is_leo_model(0xF469_F100_A0C9_9134)); // a criminal
    }
}
