//! Call 911: dial 911 to send police to your location or to your map waypoint (a distraction).
//!
//! - Calling 911 never gives the caller a wanted level (not on dial, not after the visit).
//! - Units spawn on a road 60–150 m from the reported scene (next to traffic or parked cars, so
//!   on a street) and drive there, in legs of at most 150 m (the game's drive task ignores far
//!   targets). A unit that stops making progress is moved to a closer street, then its officers
//!   run the rest of the way.
//! - The call counts as answered only once a unit is really on scene (`<= 25 m`); officers then
//!   get out and inspect the area for ~9 s:
//!   - **Real threat present**: any hostile / combat / armed non-cop criminal within 35 m is
//!     engaged while the player is left alone.
//!   - **Nothing found**: officers clear the scene and drive off.
//! - Pressing the call key again within a few seconds sends the call to your map waypoint.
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

/// Units spawn this far from the scene, on a road.
const SPAWN_MIN_DIST_M: f32 = 60.0;
const SPAWN_MAX_DIST_M: f32 = 150.0;
/// A scene farther than this from the player isn't loaded: units start near the player instead
/// and drive there leg by leg.
const LOADED_RADIUS_M: f32 = 300.0;
const ARRIVAL_RADIUS_M: f32 = 25.0;
const THREAT_SCAN_RADIUS_M: f32 = 35.0;
const DISTRACTION_AWAY_RADIUS_M: f32 = 35.0;

/// Drive legs (the drive task ignores far targets).
const DRIVE_LEG_M: f32 = 150.0;
/// The driver's order is given again this often (a dropped task, the next leg).
const DRIVE_REORDER_MS: u64 = 4_000;
/// No progress (closer by `PROGRESS_STEP_M`) for this long: the unit is stuck.
const STUCK_MS: u64 = 15_000;
const PROGRESS_STEP_M: f32 = 5.0;
/// A stuck unit is moved to a closer road this many times, then its officers go on foot.
const MAX_REPOSITIONS: u32 = 1;
/// Pressing the call key again this soon sends the call to the map waypoint.
const REROUTE_WINDOW_MS: u64 = 3_000;
/// The call is given up when no unit got there: this long plus `GIVE_UP_MS_PER_M` per metre.
const GIVE_UP_BASE_MS: u64 = 90_000;
const GIVE_UP_MS_PER_M: u64 = 150;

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
    pub units_per_call: u8,
    pub cooldown_idx: usize,
}

impl Default for Call911Config {
    fn default() -> Self {
        Self {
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
    /// No unit got through (stuck or gone) in time.
    NoUnitArrived,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DispatchPhase {
    Idle,
    EnRoute {
        target_kind: CallTarget,
        scene: Vec3,
        dispatched_ms: u64,
        closest_dist_m: f32,
        give_up_ms: u64,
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

    /// `drive_dist_m`: how far the units have to drive (it sets when the call is given up).
    pub fn start_call(&mut self, now_ms: u64, target_kind: CallTarget, scene: Vec3, drive_dist_m: f32) {
        self.last_call_ms = Some(now_ms);
        self.phase = DispatchPhase::EnRoute {
            target_kind,
            scene,
            dispatched_ms: now_ms,
            closest_dist_m: drive_dist_m,
            give_up_ms: GIVE_UP_BASE_MS + drive_dist_m.max(0.0) as u64 * GIVE_UP_MS_PER_M,
        };
    }

    /// A call to the player's location made `within_ms` ago that units are still driving to.
    pub fn fresh_location_call(&self, now_ms: u64, within_ms: u64) -> bool {
        matches!(
            self.phase,
            DispatchPhase::EnRoute { target_kind: CallTarget::PlayerLocation, dispatched_ms, .. }
                if now_ms.saturating_sub(dispatched_ms) <= within_ms
        )
    }

    /// Lets the next call through at once (a re-route of the call just made).
    pub fn clear_cooldown(&mut self) {
        self.last_call_ms = None;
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
            DispatchPhase::Cleared { .. } => String::from("Dispatch: Cleared"),
        }
    }

    /// Advances the dispatch lifecycle by one tick using pure inputs. Nothing here ever gives the
    /// caller a wanted level.
    pub fn step(
        &mut self,
        now_ms: u64,
        any_unit_alive: bool,
        closest_unit_dist_m: f32,
        threat_found: bool,
        caller_dist_m: f32,
    ) -> DispatchAction {
        match self.phase {
            DispatchPhase::Idle => DispatchAction::None,

            DispatchPhase::EnRoute {
                target_kind,
                scene,
                dispatched_ms,
                give_up_ms,
                ..
            } => {
                if !any_unit_alive {
                    self.phase = DispatchPhase::Idle;
                    return DispatchAction::CleanupUnits;
                }
                // Answered only when a unit is really there.
                if closest_unit_dist_m <= ARRIVAL_RADIUS_M {
                    self.phase = DispatchPhase::Investigating {
                        target_kind,
                        scene,
                        arrived_ms: now_ms,
                    };
                    return DispatchAction::ArriveAndInvestigate;
                }
                if now_ms.saturating_sub(dispatched_ms) >= give_up_ms {
                    self.phase = DispatchPhase::Cleared {
                        scene,
                        cleared_ms: now_ms,
                        reason: ClearReason::NoUnitArrived,
                    };
                    return DispatchAction::ClearScene(ClearReason::NoUnitArrived);
                }
                self.phase = DispatchPhase::EnRoute {
                    target_kind,
                    scene,
                    dispatched_ms,
                    closest_dist_m: closest_unit_dist_m,
                    give_up_ms,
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
    /// The closest this unit has been to the scene, and when it last got closer.
    best_dist_m: f32,
    progress_ms: u64,
    last_order_ms: u64,
    repositions: u32,
    /// Parked at the street spot next to the scene: the unit is on scene.
    parked: bool,
}

#[derive(Default)]
pub struct Call911State {
    pub config: Call911Config,
    pub machine: DispatchMachine,
    pub units: Vec<DispatchedUnit>,
    scene_blip: Option<Blip>,
    /// Where the cars drive: a street spot next to the scene (the scene itself may be off the
    /// road network, where the drive task never starts). Officers walk the rest.
    drive_target: Option<Vec3>,
    tick_task: Option<TaskId>,
    generation: u64,
}

// -------------------------------------------------------------------------------------------------
// Where units start, and how they get there
// -------------------------------------------------------------------------------------------------

/// The end of the next drive leg from `from` toward `to`: `to` itself when it is close enough,
/// else `DRIVE_LEG_M` along the straight line.
pub(crate) fn next_leg_xy(from: Vec3, to: Vec3) -> (f32, f32) {
    let (dx, dy) = (to.x - from.x, to.y - from.y);
    let d2 = dx * dx + dy * dy;
    let lim = DRIVE_LEG_M + 20.0;
    if d2 <= lim * lim || d2 <= 1e-4 {
        return (to.x, to.y);
    }
    let d = sqrt(d2);
    (from.x + dx / d * DRIVE_LEG_M, from.y + dy / d * DRIVE_LEG_M)
}

fn sqrt(v: f32) -> f32 {
    if v <= 0.0 {
        return 0.0;
    }
    let mut x = if v > 1.0 { v * 0.5 } else { 1.0 };
    for _ in 0..16 {
        x = 0.5 * (x + v / x);
    }
    x
}

/// Picks the road candidate whose distance from the centre is closest to `ideal_m`, inside
/// `[min_m, max_m]` and at least `keep_away_m` from `avoid` (the player: no unit appears right
/// next to them) and 15 m from every spot in `used` (another unit's). Candidates are (position, heading) of cars already in the world.
pub(crate) fn pick_road_spot(
    candidates: &[(Vec3, f32)],
    center: Vec3,
    min_m: f32,
    max_m: f32,
    ideal_m: f32,
    avoid: Vec3,
    keep_away_m: f32,
    used: &[Vec3],
) -> Option<(Vec3, f32)> {
    candidates
        .iter()
        .copied()
        .filter(|(p, _)| {
            let d = p.distance(center);
            d >= min_m && d <= max_m && p.distance(avoid) >= keep_away_m && used.iter().all(|u| p.distance(*u) >= 15.0)
        })
        .min_by(|a, b| {
            let da = (a.0.distance(center) - ideal_m).abs();
            let db = (b.0.distance(center) - ideal_m).abs();
            da.partial_cmp(&db).unwrap_or(core::cmp::Ordering::Equal)
        })
}

/// A spot on a street `min_m..max_m` from `center`: next to a car already there (traffic and
/// parked cars stand on streets), 9 m behind it along its heading. `exclude`: our own cruisers.
fn road_spot(
    g: &Game<'_>,
    center: Vec3,
    min_m: f32,
    max_m: f32,
    avoid: Vec3,
    keep_away_m: f32,
    exclude: &[ScriptHandle],
    used: &[Vec3],
) -> Option<Vec3> {
    let mut candidates = Vec::new();
    for v in g.vehicles() {
        if v.handle().is_ok_and(|h| exclude.contains(&h)) {
            continue;
        }
        let (Ok(p), Ok(h)) = (v.position(), v.heading()) else { continue };
        if p.distance(center) > max_m + 10.0 {
            continue;
        }
        let back = util::forward_2d(h);
        candidates.push((Vec3::new(p.x - back.x * 9.0, p.y - back.y * 9.0, p.z), h));
        if candidates.len() >= 64 {
            break;
        }
    }
    let (p, _) = pick_road_spot(&candidates, center, min_m, max_m, (min_m + max_m) * 0.5, avoid, keep_away_m, used)?;
    Some(Vec3::new(p.x, p.y, util::resolve_ground_z(g, p.x, p.y, p.z)))
}

/// Where a unit starts: on a street near the scene when the scene is loaded (near the player),
/// else on a street near the player on the way there. Falls back to a point at a random angle.
fn unit_start(g: &Game<'_>, scene: Vec3, me_pos: Vec3, salt: u64, ours: &[ScriptHandle], used: &[Vec3]) -> Vec3 {
    let center = if me_pos.distance(scene) <= LOADED_RADIUS_M {
        scene
    } else {
        let (x, y) = next_leg_xy(me_pos, scene);
        Vec3::new(x, y, me_pos.z)
    };
    if let Some(p) = road_spot(g, center, SPAWN_MIN_DIST_M, SPAWN_MAX_DIST_M, me_pos, 35.0, ours, used) {
        return p;
    }
    let span = SPAWN_MAX_DIST_M - SPAWN_MIN_DIST_M;
    let dist = SPAWN_MIN_DIST_M + ((salt % 100) as f32 / 100.0) * span;
    let angle = ((salt >> 8) % 360) as f32 * (core::f32::consts::PI / 180.0);
    police::spawn_point(g, center, angle, dist)
}

/// Orders the unit's driver on toward the scene (the next leg).
fn order_drive(g: &Game<'_>, vehicle: ScriptHandle, driver: ScriptHandle, scene: Vec3) {
    let (Some(v), Some(d)) = (g.vehicle_from_handle(vehicle), g.ped_from_handle(driver).filter(is_alive)) else {
        return;
    };
    let Ok(from) = v.position() else { return };
    let (x, y) = next_leg_xy(from, scene);
    let at = if x == scene.x && y == scene.y {
        scene
    } else {
        Vec3::new(x, y, util::resolve_ground_z(g, x, y, from.z))
    };
    let _ = d.drive_to(&v, at, DRIVE_SPEED_MPS, DrivingStyle::NORMAL, 12.0);
}

// -------------------------------------------------------------------------------------------------
// Dialing
// -------------------------------------------------------------------------------------------------

/// The `call_911` key / the menu. On duty, a call to your own location radios for backup instead.
/// The key pressed again within a few seconds of a call to your location sends it to your map
/// waypoint instead.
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
    let now = g.now_ms();
    let reroute = target_kind == CallTarget::PlayerLocation
        && state.borrow().call911.machine.fresh_location_call(now, REROUTE_WINDOW_MS);
    if reroute {
        if g.waypoint().is_none() {
            let _ = g.notify("911 Dispatch: Set a map waypoint to send the police there.");
            return Ok(());
        }
        state.borrow_mut().call911.machine.clear_cooldown();
        return dial_911(g, state, CallTarget::MapWaypoint);
    }
    dial_911(g, state, target_kind)
}

fn dial_911(g: &Game<'_>, state: &Shared, target_kind: CallTarget) -> Result<()> {
    let me = g.player()?;
    if !me.is_alive() {
        return Ok(());
    }
    let my_pos = me.position()?;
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
                let _ = g.notify("911 Dispatch: Set a map waypoint first to send the police there.");
                return Ok(());
            };
            Vec3::new(wx, wy, util::resolve_ground_z(g, wx, wy, my_pos.z))
        }
    };

    // A new call replaces the previous one.
    cleanup_dispatch(g, state, false);

    let (unit_count, generation, r1, r2, call_key) = {
        let mut st = state.borrow_mut();
        let r1 = st.next_rand(now);
        let r2 = st.next_rand(r1);
        let call_key = st.call_key.clone();
        let c = &mut st.call911;
        c.generation = c.generation.wrapping_add(1);
        let count = c.config.units_per_call.clamp(1, 2) as usize;
        let drive = if my_pos.distance(scene) <= LOADED_RADIUS_M {
            SPAWN_MAX_DIST_M
        } else {
            my_pos.distance(scene)
        };
        c.machine.start_call(now, target_kind, scene, drive);
        (count, c.generation, r1, r2, call_key)
    };

    if let Ok(ab) = g.add_radius_blip(BlipType::RADIUS, scene, ARRIVAL_RADIUS_M) {
        let _ = g.set_blip_style(ab, BlipType::BLUE, true);
        let _ = g.set_blip_name(ab, "911 Reported Scene");
        state.borrow_mut().call911.scene_blip = Some(ab);
    }

    let unit_str = if unit_count > 1 { "2 units" } else { "A patrol car" };
    match target_kind {
        CallTarget::PlayerLocation => {
            let _ = g.subtitle(
                &format!("911: {unit_str} is on the way to you. Press {call_key} again to send it to your map waypoint instead."),
                4500,
            );
        }
        CallTarget::MapWaypoint => {
            let _ = g.subtitle(
                &format!("911: {unit_str} is on the way to your waypoint ({}m away).", my_pos.distance(scene) as u32),
                4500,
            );
        }
    }

    let blips = UnitBlips {
        vehicle: Some("911 Police Unit"),
        officer: "911 Officer",
        officer_style: BlipType::BLUE,
        officers_always: false,
    };
    let ours: Vec<ScriptHandle> = state.borrow().police_vehicles();
    // Cars drive to the street next to the scene (when the scene is loaded: a car parked or in
    // traffic within 40 m marks one); officers walk the rest.
    let drive_target = if my_pos.distance(scene) <= LOADED_RADIUS_M {
        road_spot(g, scene, 0.0, 40.0, scene, 0.0, &ours, &[]).unwrap_or(scene)
    } else {
        scene
    };
    state.borrow_mut().call911.drive_target = Some(drive_target);
    viper::log!("LFR: 911 cars drive to a spot {:.0}m from the scene", drive_target.distance(scene));
    let mut used: Vec<Vec3> = Vec::new();
    for unit_idx in 0..unit_count {
        let salt = r1.wrapping_add((unit_idx as u64).wrapping_mul(0x517C_C1B7_2722_0A95)) ^ r2;
        let spawn = unit_start(g, scene, my_pos, salt, &ours, &used);
        used.push(spawn);

        let mut spec = UnitSpec::new(g, false, salt, spawn, scene, blips);
        let (x, y) = next_leg_xy(spawn, drive_target);
        spec.target = Vec3::new(
            x,
            y,
            if x == drive_target.x && y == drive_target.y { drive_target.z } else { util::resolve_ground_z(g, x, y, spawn.z) },
        );
        spec.group = util::cop_group(g);
        spec.accuracy = 75;
        spec.drive_speed = DRIVE_SPEED_MPS;
        spec.on_foot_gait = Gait::Run;
        viper::log!(
            "LFR: 911 unit {unit_idx} starts {:.0}m from the scene ({:.0}m from the caller)",
            spawn.distance(scene),
            spawn.distance(my_pos)
        );

        let st_wanted = state.clone();
        let st_done = state.clone();
        police::spawn_unit(
            g,
            spec,
            move || st_wanted.borrow().call911.generation == generation,
            move |g, unit| {
                if !unit.officers.is_empty() || unit.vehicle.is_some() {
                    let now = g.now_ms();
                    st_done.borrow_mut().call911.units.push(DispatchedUnit {
                        dismounted: unit.vehicle.is_none(),
                        vehicle: unit.vehicle,
                        officers: unit.officers,
                        blips: unit.blips,
                        best_dist_m: f32::MAX,
                        progress_ms: now,
                        last_order_ms: now,
                        repositions: 0,
                        parked: false,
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

/// Keeps the units moving while they drive to the scene: the next leg now and then, and a stuck
/// unit moved to a closer street once, then its officers on foot.
fn drive_units_on(g: &Game<'_>, state: &Shared, scene: Vec3, now: u64) {
    let me_pos = g.player().ok().and_then(|p| p.position().ok()).unwrap_or(scene);
    let ours = state.borrow().police_vehicles();
    let n = state.borrow().call911.units.len();
    for i in 0..n {
        let (vehicle, officers, dismounted) = {
            let st = state.borrow();
            let u = &st.call911.units[i];
            (u.vehicle, u.officers.clone(), u.dismounted)
        };
        if dismounted || state.borrow().call911.units[i].parked {
            continue;
        }
        let Some(&driver) = officers.first() else { continue };
        let veh = vehicle.and_then(|h| g.vehicle_from_handle(h));
        let Some(veh) = veh else {
            // The cruiser is gone: whoever is left runs there.
            for &oh in &officers {
                if let Some(p) = g.ped_from_handle(oh).filter(is_alive) {
                    let _ = p.go_to(scene, Gait::Run);
                }
            }
            state.borrow_mut().call911.units[i].dismounted = true;
            continue;
        };
        let dist = veh.position().map(|p| p.distance(scene)).unwrap_or(f32::MAX);
        let target = state.borrow().call911.drive_target.unwrap_or(scene);
        let speed = veh.speed().unwrap_or(0.0);

        // At the street spot next to the scene: the unit is on scene (the officers get out and
        // walk over when the call is answered).
        let at_target = veh.position().map(|p| p.distance(target)).unwrap_or(f32::MAX) <= 15.0;
        if at_target {
            viper::log!("LFR: 911 unit {i} parked {:.0}m from the scene", dist);
            let _ = veh.entity().set_velocity(Vec3::new(0.0, 0.0, 0.0));
            state.borrow_mut().call911.units[i].parked = true;
            continue;
        }

        let (stuck, reorder, repositions) = {
            let mut st = state.borrow_mut();
            let u = &mut st.call911.units[i];
            if dist + PROGRESS_STEP_M < u.best_dist_m {
                u.best_dist_m = dist;
                u.progress_ms = now;
            }
            // Giving the drive task again restarts it: only when standing, or to move a far
            // trip on to its next leg.
            let since = now.saturating_sub(u.last_order_ms);
            let reorder = (speed < 1.0 && since >= DRIVE_REORDER_MS) || (dist > DRIVE_LEG_M + 20.0 && since >= 10_000);
            if reorder {
                u.last_order_ms = now;
            }
            (now.saturating_sub(u.progress_ms) >= STUCK_MS, reorder, u.repositions)
        };

        if stuck && repositions < MAX_REPOSITIONS {
            // Closer, on a street: 40-90 m from the scene, out of the caller's sight line.
            let spot = road_spot(g, scene, 40.0, 90.0, me_pos, 35.0, &ours, &[]);
            if let Some(spot) = spot {
                let _ = veh.entity().set_position(spot);
                let _ = veh.entity().set_heading(util::heading_toward(spot, scene));
                viper::log!("LFR: 911 unit {i} was stuck {:.0}m out; moved to a street {:.0}m from the scene", dist, spot.distance(scene));
            } else {
                viper::log!("LFR: 911 unit {i} was stuck {:.0}m out; no street spot nearer, officers go on foot", dist);
                go_on_foot(g, state, vehicle, &officers, scene);
            }
            let mut st = state.borrow_mut();
            let u = &mut st.call911.units[i];
            u.repositions += 1;
            u.progress_ms = now;
            u.best_dist_m = f32::MAX;
            if spot.is_none() {
                u.dismounted = true;
                continue;
            }
            drop(st);
            if let Some(h) = vehicle {
                order_drive(g, h, driver, target);
            }
            continue;
        }
        if stuck {
            viper::log!("LFR: 911 unit {i} still stuck {:.0}m out; officers go on foot", dist);
            go_on_foot(g, state, vehicle, &officers, scene);
            let mut st = state.borrow_mut();
            let u = &mut st.call911.units[i];
            u.dismounted = true;
            u.progress_ms = now;
            continue;
        }
        if reorder {
            if let Some(h) = vehicle {
                order_drive(g, h, driver, target);
            }
        }
    }
}

/// Gets a unit's officers out and sends them running to the scene.
fn go_on_foot(g: &Game<'_>, state: &Shared, vehicle: Option<ScriptHandle>, officers: &[ScriptHandle], scene: Vec3) {
    police::dismount(g, vehicle, officers);
    let st2 = state.clone();
    g.after(1200, move |g| {
        for oh in officer_handles(&st2) {
            if let Some(p) = g.ped_from_handle(oh).filter(is_alive) {
                if p.vehicle().ok().flatten().is_none() {
                    let _ = p.go_to(scene, Gait::Run);
                }
            }
        }
        Ok(())
    });
}

fn tick_dispatch(g: &Game<'_>, state: &Shared) -> Result<Flow> {
    let now = g.now_ms();
    let (phase, unit_count) = {
        let st = state.borrow();
        (st.call911.machine.phase, st.call911.units.len())
    };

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

    if matches!(phase, DispatchPhase::EnRoute { .. }) {
        drive_units_on(g, state, scene, now);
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
                if unit.parked {
                    closest_dist = closest_dist.min(ARRIVAL_RADIUS_M);
                }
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

    let caller_dist = g
        .player()
        .ok()
        .and_then(|me| me.position().ok())
        .map_or(f32::MAX, |p| p.distance(scene));

    let action = state.borrow_mut().call911.machine.step(
        now,
        any_unit_alive,
        closest_dist,
        nearest_criminal.is_some(),
        caller_dist,
    );

    match action {
        DispatchAction::None => {}
        DispatchAction::ArriveAndInvestigate => {
            let _ = g.notify("911 Dispatch: Police are on scene, checking the area...");
            viper::log!("LFR: 911 unit on scene ({closest_dist:.0}m from the reported spot)");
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
        DispatchAction::ClearScene(reason) => {
            let _ = g.notify(match reason {
                ClearReason::CallerLeft => "911 Dispatch: Nothing found at the scene — units clearing.",
                ClearReason::NothingFound => "911 Dispatch: Scene checked, no threats found — units clearing.",
                ClearReason::ThreatNeutralized => "911 Dispatch: Area secured — officers clearing scene.",
                ClearReason::NoUnitArrived => "911 Dispatch: Units couldn't get through. Call again.",
            });
            viper::log!("LFR: 911 call cleared ({reason:?}), closest unit {closest_dist:.0}m");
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

/// One log line about the call: phase, each unit's distance to the scene, the caller's stars
/// (test hook `dump`).
pub fn dump(g: &Game<'_>, state: &Shared) {
    let st = state.borrow();
    let scene = st.call911.machine.scene();
    let me = g.player().ok();
    let wanted = me.as_ref().and_then(|m| m.wanted_level().ok()).unwrap_or(0);
    let me_pos = me.as_ref().and_then(|m| m.position().ok());
    let mut units = String::new();
    for (i, u) in st.call911.units.iter().enumerate() {
        let veh = u.vehicle.and_then(|h| g.vehicle_from_handle(h));
        let vpos = veh.as_ref().and_then(|v| v.position().ok());
        let speed = veh.as_ref().and_then(|v| v.speed().ok()).unwrap_or(0.0);
        let alive = u.officers.iter().filter(|&&h| g.ped_from_handle(h).filter(is_alive).is_some()).count();
        let on_foot = u
            .officers
            .iter()
            .filter(|&&h| g.ped_from_handle(h).is_some_and(|p| p.vehicle().ok().flatten().is_none()))
            .count();
        let d = match (vpos, scene) {
            (Some(p), Some(s)) => p.distance(s),
            _ => -1.0,
        };
        units.push_str(&format!(
            " [unit {i}: car={} dist={d:.0}m speed={speed:.1} officers_alive={alive} on_foot={on_foot} repositions={} dismounted={}]",
            veh.is_some(),
            u.repositions,
            u.dismounted
        ));
    }
    viper::log!(
        "LFR: dump 911 {} scene={:?} caller_dist={:.0}m caller_wanted={wanted}{units}",
        st.call911.machine.status_label(),
        scene,
        match (me_pos, scene) {
            (Some(a), Some(b)) => a.distance(b),
            _ => -1.0,
        }
    );
}

/// Cancels the active call and deletes its units.
pub fn cleanup_dispatch(g: &Game<'_>, state: &Shared, notify: bool) {
    let (units, scene_blip, task_id) = {
        let mut st = state.borrow_mut();
        let c = &mut st.call911;
        c.generation = c.generation.wrapping_add(1);
        c.machine.dismiss();
        c.drive_target = None;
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
        let scene = Vec3::new(100.0, 200.0, 10.0);

        assert_eq!(dm.phase, DispatchPhase::Idle);
        assert!(dm.can_dial(1_000, Call911Config::default()).is_ok());

        // Place call — never triggers wanted or immediate arrival.
        dm.start_call(1_000, CallTarget::PlayerLocation, scene, 110.0);
        assert!(matches!(dm.phase, DispatchPhase::EnRoute { .. }));

        // Still approaching (60m away).
        let a1 = dm.step(5_000, true, 60.0, false, 5.0);
        assert_eq!(a1, DispatchAction::None);
        assert_eq!(dm.status_label(), "Dispatch: En Route (60m)");

        // Arrives within 25m -> Investigating.
        let a2 = dm.step(10_000, true, 22.0, false, 5.0);
        assert_eq!(a2, DispatchAction::ArriveAndInvestigate);
        assert!(matches!(dm.phase, DispatchPhase::Investigating { .. }));

        // Threat spotted during investigation -> EngagingCriminal!
        let a3 = dm.step(13_000, true, 12.0, true, 5.0);
        assert_eq!(a3, DispatchAction::EngageThreat { first_contact: true });
        assert!(matches!(dm.phase, DispatchPhase::EngagingCriminal { .. }));

        // Threat still active -> keeps engaging.
        let a4 = dm.step(16_000, true, 10.0, true, 5.0);
        assert_eq!(a4, DispatchAction::EngageThreat { first_contact: false });

        // Threat neutralized -> waits grace window, then clears scene.
        let a5 = dm.step(20_000, true, 10.0, false, 5.0);
        assert_eq!(a5, DispatchAction::None);
        let a6 = dm.step(22_500, true, 10.0, false, 5.0);
        assert_eq!(a6, DispatchAction::ClearScene(ClearReason::ThreatNeutralized));
        assert!(matches!(dm.phase, DispatchPhase::Cleared { .. }));

        // Despawn grace expires -> CleanupUnits & Idle.
        let a7 = dm.step(43_000, true, 10.0, false, 5.0);
        assert_eq!(a7, DispatchAction::CleanupUnits);
        assert_eq!(dm.phase, DispatchPhase::Idle);
    }

    #[test]
    fn caller_staying_at_an_empty_scene_never_gets_a_wanted_level() {
        let mut dm = DispatchMachine::default();
        let scene = Vec3::new(0.0, 0.0, 0.0);

        dm.start_call(1_000, CallTarget::PlayerLocation, scene, 100.0);
        assert_eq!(dm.step(6_000, true, 20.0, false, 8.0), DispatchAction::ArriveAndInvestigate);
        assert_eq!(dm.step(14_000, true, 10.0, false, 8.0), DispatchAction::None);
        // Nothing found with the caller right there: the units just clear (there is no penalty action).
        assert_eq!(
            dm.step(15_500, true, 10.0, false, 5.0),
            DispatchAction::ClearScene(ClearReason::NothingFound)
        );
        assert!(matches!(dm.phase, DispatchPhase::Cleared { .. }));
    }

    #[test]
    fn units_far_away_never_count_as_arrived() {
        let mut dm = DispatchMachine::default();
        let scene = Vec3::new(0.0, 0.0, 0.0);
        dm.start_call(1_000, CallTarget::PlayerLocation, scene, 150.0);
        // A minute in and still 80 m out: still en route (the old 30 s timeout declared arrival here).
        assert_eq!(dm.step(61_000, true, 80.0, false, 2.0), DispatchAction::None);
        assert!(matches!(dm.phase, DispatchPhase::EnRoute { .. }));
        assert_eq!(dm.status_label(), "Dispatch: En Route (80m)");
        // Arrives for real.
        assert_eq!(dm.step(65_000, true, 24.0, false, 2.0), DispatchAction::ArriveAndInvestigate);
    }

    #[test]
    fn a_call_nobody_reaches_is_given_up_without_a_penalty() {
        let mut dm = DispatchMachine::default();
        let scene = Vec3::new(0.0, 0.0, 0.0);
        dm.start_call(0, CallTarget::PlayerLocation, scene, 150.0);
        let limit = GIVE_UP_BASE_MS + 150 * GIVE_UP_MS_PER_M;
        assert_eq!(dm.step(limit - 1, true, 300.0, false, 2.0), DispatchAction::None);
        assert_eq!(
            dm.step(limit, true, 300.0, false, 2.0),
            DispatchAction::ClearScene(ClearReason::NoUnitArrived)
        );
        // A far waypoint gets more time.
        dm.start_call(0, CallTarget::MapWaypoint, scene, 1_000.0);
        assert_eq!(dm.step(limit, true, 600.0, false, 900.0), DispatchAction::None);
    }

    #[test]
    fn pressing_again_soon_reroutes_only_a_fresh_location_call() {
        let mut dm = DispatchMachine::default();
        let scene = Vec3::new(0.0, 0.0, 0.0);
        dm.start_call(10_000, CallTarget::PlayerLocation, scene, 150.0);
        assert!(dm.fresh_location_call(12_000, REROUTE_WINDOW_MS));
        assert!(!dm.fresh_location_call(14_000, REROUTE_WINDOW_MS));
        dm.start_call(20_000, CallTarget::MapWaypoint, scene, 150.0);
        assert!(!dm.fresh_location_call(20_500, REROUTE_WINDOW_MS));
        dm.clear_cooldown();
        assert!(dm.can_dial(20_600, Call911Config::default()).is_ok());
    }

    #[test]
    fn drive_legs_and_road_spots() {
        let from = Vec3::new(0.0, 0.0, 0.0);
        assert_eq!(next_leg_xy(from, Vec3::new(120.0, 0.0, 0.0)), (120.0, 0.0));
        let (x, y) = next_leg_xy(from, Vec3::new(0.0, 1_000.0, 0.0));
        assert!(x.abs() < 0.01 && (y - DRIVE_LEG_M).abs() < 0.5);

        let center = Vec3::new(0.0, 0.0, 0.0);
        let cands = [
            (Vec3::new(30.0, 0.0, 0.0), 0.0),   // too close to the scene
            (Vec3::new(100.0, 0.0, 0.0), 0.0),  // ideal, but next to the player
            (Vec3::new(0.0, 110.0, 0.0), 0.0),  // good
            (Vec3::new(0.0, -149.0, 0.0), 0.0), // in range, less ideal
            (Vec3::new(400.0, 0.0, 0.0), 0.0),  // too far
        ];
        let player = Vec3::new(95.0, 0.0, 0.0);
        let best = pick_road_spot(&cands, center, 60.0, 150.0, 105.0, player, 35.0, &[]);
        assert_eq!(best.map(|b| b.0), Some(Vec3::new(0.0, 110.0, 0.0)));
        // A second unit keeps 15 m away from the first one's spot.
        let second = pick_road_spot(&cands, center, 60.0, 150.0, 105.0, player, 35.0, &[Vec3::new(0.0, 112.0, 0.0)]);
        assert_eq!(second.map(|b| b.0), Some(Vec3::new(0.0, -149.0, 0.0)));
        assert_eq!(pick_road_spot(&[], center, 60.0, 150.0, 105.0, player, 35.0, &[]), None);
    }

    #[test]
    fn distraction_call_or_caller_left_clears_without_wanted_level() {
        let mut dm = DispatchMachine::default();
        let waypoint_scene = Vec3::new(500.0, 500.0, 10.0);

        dm.start_call(2_000, CallTarget::MapWaypoint, waypoint_scene, 120.0);
        assert_eq!(
            dm.step(10_000, true, 24.0, false, 180.0),
            DispatchAction::ArriveAndInvestigate
        );

        // Investigation finishes with caller 180m away (> 35m) -> Cleared (CallerLeft), NO wanted!
        assert_eq!(
            dm.step(19_500, true, 15.0, false, 180.0),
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
