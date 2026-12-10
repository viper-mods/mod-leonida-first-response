//! Shared helpers: catalog classification, weapon picks, ground height, no_std trig, natives.

use alloc::vec::Vec;

use viper::catalog::VehicleModel;
use viper::query::Hits;
use viper::{Game, Model, Ped, RelationshipGroup, TaskKind, Vec3, Weapon};
use viper_rt::command::Args;
use viper_rt::engine;

// -------------------------------------------------------------------------------------------------
// Emergency Vehicle Classification (strict — zero civilian cars or false positives!)
// -------------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum EmergencyCategory {
    Police = 0,
    Sheriff = 1,
    SwatFederal = 2,
    FireEms = 3,
}

impl EmergencyCategory {
    pub fn tag(self) -> &'static str {
        match self {
            Self::Police => "Police",
            Self::Sheriff => "Sheriff / Ranger",
            Self::SwatFederal => "SWAT / Fed",
            Self::FireEms => "Fire / EMS",
        }
    }
}

#[derive(Clone)]
pub struct EmergencyVehicleEntry {
    pub vm: VehicleModel,
    pub category: EmergencyCategory,
}

fn has_word(haystack: &str, word: &str) -> bool {
    let hb = haystack.as_bytes();
    let wb = word.as_bytes();
    if wb.is_empty() || wb.len() > hb.len() {
        return false;
    }
    let is_alnum = |b: u8| b.is_ascii_alphanumeric();
    let mut i = 0;
    while i + wb.len() <= hb.len() {
        if &hb[i..i + wb.len()] == wb {
            let left_ok = i == 0 || !is_alnum(hb[i - 1]);
            let right_ok = i + wb.len() == hb.len() || !is_alnum(hb[i + wb.len()]);
            if left_ok && right_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn any_substr(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

fn any_word(haystack: &str, words: &[&str]) -> bool {
    words.iter().any(|w| has_word(haystack, w))
}

/// Classifies a catalog vehicle into an official emergency category, or `None` for civilian cars.
pub fn classify_emergency_vehicle(label: &str) -> Option<EmergencyCategory> {
    let n = label.to_ascii_lowercase();
    if n.trim().is_empty() {
        return None;
    }

    // Reject non-vehicles, props, and known civilian false-positive names (e.g. Hellfire, Spitfire, Cruiser bicycle).
    const EXCLUDE_SUBSTRS: &[&str] = &[
        "hellfire", "spitfire", "firebolt", "firebird", "wildfire", "crossfire",
        "flamingo", "balloon", "umbrella", "traffic light", "statue", "bicycle",
        "tri-cycles", "whippet", "endurex", "fixter", "scorcher", "inductor",
    ];
    if any_substr(&n, EXCLUDE_SUBSTRS)
        || any_word(&n, &["prop", "dummy", "cone", "crate", "barrel", "bench", "shell", "bmx"])
    {
        return None;
    }

    // 1. SWAT / Tactical / Federal / Prison
    if any_substr(
        &n,
        &[
            "swat",
            "noose",
            "prison bus",
            "pbus",
            "enforcer",
            "riot",
            "bearcat",
            "insurgent",
            "armored police",
            "tactical",
        ],
    ) || any_word(&n, &["fbi", "fib", "rcv", "apc", "swat", "riot", "noose"])
    {
        return Some(EmergencyCategory::SwatFederal);
    }

    // 2. Sheriff / County / Park Ranger
    if any_substr(
        &n,
        &[
            "sheriff",
            "park ranger",
            "pranger",
            "deputy",
            "bcso",
            "lssd",
            "vcso",
            "lcso",
        ],
    ) {
        return Some(EmergencyCategory::Sheriff);
    }

    // 3. Police / Unmarked / Interceptor / Highway Patrol
    if any_substr(
        &n,
        &[
            "police",
            "vcpd",
            "lspd",
            "lcpd",
            "unmarked",
            "interceptor",
            "highway patrol",
            "state trooper",
            "trooper",
            "patrol car",
            "patrol suv",
            "patrol cruiser",
            "police cruiser",
        ],
    ) || any_word(&n, &["police", "vcpd", "lspd", "lcpd", "cop", "patrol"])
    {
        return Some(EmergencyCategory::Police);
    }

    // 4. Fire Apparatus & EMS / Rescue
    if any_substr(
        &n,
        &[
            "fire truck",
            "firetruck",
            "firetruk",
            "fire engine",
            "fire dept",
            "ambulance",
            "paramedic",
            "lifeguard",
            "coast guard",
            "coastguard",
            "rescue",
        ],
    ) || any_word(&n, &["fire", "ems", "emt", "ambulance"])
    {
        return Some(EmergencyCategory::FireEms);
    }

    None
}

/// True if a vehicle name clearly indicates a boat, aircraft, motorcycle, bicycle, train, or trailer
/// (so AI police units and Stolen Vehicle Pursuit always pick a 4-wheeled road vehicle).
pub fn is_non_road_car(label: &str) -> bool {
    let n = label.to_ascii_lowercase();
    any_substr(
        &n,
        &[
            "boat", "predator", "dinghy", "speeder", "seashark", "jetmax", "marquis", "tropic",
            "yacht", "submersible", "airboat", "fanboat", "ferry", "barge", "kayak", "canoe",
            "jetski", "tug", "vessel", "ship", "maverick", "buzzard", "frogger", "valkyrie",
            "savage", "annihilator", "cargobob", "hunter", "sparrow", "conada", "hydra", "lazer",
            "helicopter", "aircraft", "airplane", "seaplane", "blimp", "bike", "motorcycle",
            "motorbike", "quad", "atv", "bicycle", "train", "tram", "trailer", "prison bus",
            "pbus", "bus",
        ],
    ) || any_word(&n, &["heli", "jet", "plane", "sub", "bmx"])
}

pub fn discover_emergency_vehicles(g: &Game<'_>) -> Vec<EmergencyVehicleEntry> {
    let mut matches: Vec<EmergencyVehicleEntry> = g
        .vehicle_models()
        .into_iter()
        .filter_map(|vm| {
            let label = vm.label();
            let category = classify_emergency_vehicle(&label)?;
            Some(EmergencyVehicleEntry { vm, category })
        })
        .collect();

    matches.sort_by(|a, b| {
        (a.category, a.vm.label().to_ascii_lowercase())
            .cmp(&(b.category, b.vm.label().to_ascii_lowercase()))
    });
    matches
}

/// Picks a real 4-wheeled police (or SWAT) road vehicle from the live catalog for an AI unit.
pub fn pick_police_vehicle(g: &Game<'_>, swat: bool, salt: u64) -> Option<EmergencyVehicleEntry> {
    let all = discover_emergency_vehicles(g);
    if all.is_empty() {
        return None;
    }

    let road_only = |e: &&EmergencyVehicleEntry| !is_non_road_car(&e.vm.label());

    let primary: Vec<&EmergencyVehicleEntry> = if swat {
        all.iter()
            .filter(|e| e.category == EmergencyCategory::SwatFederal && road_only(e))
            .collect()
    } else {
        all.iter()
            .filter(|e| {
                matches!(e.category, EmergencyCategory::Police | EmergencyCategory::Sheriff)
                    && road_only(e)
            })
            .collect()
    };

    if !primary.is_empty() {
        return Some(primary[(salt as usize) % primary.len()].clone());
    }

    // Fallback: any 4-wheeled law enforcement vehicle (Police/Sheriff/SWAT).
    let any_leo: Vec<&EmergencyVehicleEntry> = all
        .iter()
        .filter(|e| e.category != EmergencyCategory::FireEms && road_only(e))
        .collect();
    if !any_leo.is_empty() {
        return Some(any_leo[(salt as usize) % any_leo.len()].clone());
    }

    all.first().cloned()
}

/// Picks a real 4-wheeled civilian car for Stolen Vehicle Pursuit callouts.
pub fn pick_civilian_car(g: &Game<'_>, salt: u64) -> Model {
    let candidates: Vec<VehicleModel> = g
        .vehicle_models()
        .into_iter()
        .filter(|v| {
            if v.name.is_empty() {
                return false;
            }
            let label = v.label();
            classify_emergency_vehicle(&label).is_none() && !is_non_road_car(&label)
        })
        .collect();

    if !candidates.is_empty() {
        return candidates[(salt as usize) % candidates.len()].model;
    }
    viper::vehicle::CHEAT_TABLE[(salt as usize) % viper::vehicle::CHEAT_TABLE.len()]
}

// -------------------------------------------------------------------------------------------------
// Weapons
// -------------------------------------------------------------------------------------------------

/// A weapon of one of `groups`, preferring names with one of `name_hints` (in order). Flare and
/// stun guns are never picked: they are no service weapon.
pub fn pick_weapon_by_group(
    weapons: &[viper::WeaponModel],
    groups: &[&str],
    name_hints: &[&str],
) -> Option<Weapon> {
    let weapons: Vec<&viper::WeaponModel> = weapons
        .iter()
        .filter(|w| {
            let n = w.name.to_ascii_lowercase();
            !n.contains("flare") && !n.contains("stun")
        })
        .collect();
    for hint in name_hints {
        if let Some(w) = weapons.iter().find(|w| {
            let g_low = w.group.to_ascii_lowercase();
            let n_low = w.name.to_ascii_lowercase();
            groups.iter().any(|gr| g_low.contains(gr)) && n_low.contains(hint)
        }) {
            return Some(w.weapon);
        }
    }
    for gr in groups {
        if let Some(w) = weapons
            .iter()
            .find(|w| w.group.to_ascii_lowercase().contains(gr))
        {
            return Some(w.weapon);
        }
    }
    None
}

// -------------------------------------------------------------------------------------------------
// Verified GTA VI 1.0.2.1 script natives & task ids
// -------------------------------------------------------------------------------------------------

/// `(Handle ped1, Handle ped2) -> u32`: how `ped1`'s relationship group treats `ped2`'s
/// relationship group (`5 = Hate`).
const NATIVE_GET_RELATIONSHIP_BETWEEN_PEDS: u64 = 0xF150_8EDE_145A_52C5;
/// `(Handle ped) -> bool`: true when the ped archetype's species is human.
const NATIVE_IS_PED_HUMAN: u64 = 0x566D_8862_467F_F9E2;
/// `(Handle ped, i32 taskType) -> bool`: true when `taskType` is active in the ped's
/// `CQueriableInterface`.
const NATIVE_GET_IS_TASK_ACTIVE: u64 = 0x3855_BEAA_4F89_FCCE;

/// AI combat task type ids (`CTaskThreatResponse` & `CTaskCombatArea`).
const TASK_TYPE_THREAT_RESPONSE: i32 = 402;
const TASK_TYPE_COMBAT_AREA: i32 = 341;

pub const REL_COMPANION: u32 = 0;
pub const REL_RESPECT: u32 = 1;
pub const REL_LIKE: u32 = 2;
pub const REL_HATE: u32 = 5;

const COP_GROUP: RelationshipGroup = RelationshipGroup::from_name("COP");
const SECURITY_GROUP: RelationshipGroup = RelationshipGroup::from_name("SECURITY_GUARD");

pub fn ped_relationship_to(g: &Game<'_>, ped: &Ped<'_>, other: &Ped<'_>) -> Option<u32> {
    let h1 = ped.handle().ok()?;
    let h2 = other.handle().ok()?;
    let mut a = Args::new();
    a.handle(h1).handle(h2);
    // SAFETY: GTA VI 1.0.2.1 native `GET_RELATIONSHIP_BETWEEN_PEDS` `(Handle, Handle) -> u32`.
    unsafe { g.call_by_hash(NATIVE_GET_RELATIONSHIP_BETWEEN_PEDS, &a, 1) }.map(|r| r.u32())
}

pub fn is_ped_human(g: &Game<'_>, ped: &Ped<'_>) -> bool {
    let Ok(h) = ped.handle() else { return false };
    let mut a = Args::new();
    a.handle(h);
    // SAFETY: GTA VI 1.0.2.1 native `IS_PED_HUMAN` `(Handle) -> bool`.
    unsafe { g.call_by_hash(NATIVE_IS_PED_HUMAN, &a, 1) }
        .map(|r| r.bool())
        .unwrap_or(true)
}

pub fn is_ped_in_combat(g: &Game<'_>, ped: &Ped<'_>) -> bool {
    if let Ok(h) = ped.handle() {
        for task_id in [TASK_TYPE_THREAT_RESPONSE, TASK_TYPE_COMBAT_AREA] {
            let mut a = Args::new();
            a.handle(h).i32(task_id);
            // SAFETY: GTA VI 1.0.2.1 native `GET_IS_TASK_ACTIVE` `(Handle, i32) -> bool`.
            if unsafe { g.call_by_hash(NATIVE_GET_IS_TASK_ACTIVE, &a, 1) }.is_some_and(|r| r.bool())
            {
                return true;
            }
        }
    }
    task_active(g, ped, TaskKind::FIGHT) || task_active(g, ped, TaskKind::SHOOT)
}

pub fn task_active(g: &Game<'_>, ped: &Ped<'_>, kind: TaskKind) -> bool {
    ped.task_of(kind).is_ok_and(|t| t.status(g).is_active())
}

pub fn is_alive(ped: &Ped<'_>) -> bool {
    ped.is_alive() && !ped.death_state().is_ok_and(|d| d.is_dead())
}

/// The game's police relationship group (or security guards when a build lacks `COP`).
pub fn cop_group(g: &Game<'_>) -> Option<RelationshipGroup> {
    if g.has_relationship_group(COP_GROUP) {
        Some(COP_GROUP)
    } else if g.has_relationship_group(SECURITY_GROUP) {
        Some(SECURITY_GROUP)
    } else {
        None
    }
}

// -------------------------------------------------------------------------------------------------
// Ground Z, no_std Trig & Heading
// -------------------------------------------------------------------------------------------------

pub fn resolve_ground_z(g: &Game<'_>, x: f32, y: f32, fallback_z: f32) -> f32 {
    if let Some(z) = engine::ground_z(Vec3::new(x, y, fallback_z + 60.0)) {
        return z + 0.5;
    }
    if let Ok(Some(hit)) = g.raycast(
        Vec3::new(x, y, fallback_z + 100.0),
        Vec3::new(x, y, fallback_z - 100.0),
        Hits::MAP,
        None,
    ) {
        return hit.position.z + 0.5;
    }
    if let Some(z) = engine::terrain_height(x, y) {
        return z + 0.5;
    }
    fallback_z
}

pub fn forward_2d(heading: f32) -> Vec3 {
    Vec3::new(-approx_sin(heading), approx_cos(heading), 0.0)
}

/// GTA heading (radians, 0 = +Y north, CCW positive) pointing from `from` toward `to`.
pub fn heading_toward(from: Vec3, to: Vec3) -> f32 {
    let dx = to.x - from.x;
    let dy = to.y - from.y;
    approx_atan2(-dx, dy)
}

/// A point `dist` metres from `center` along `angle` measured like a GTA heading.
pub fn point_at(center: Vec3, angle: f32, dist: f32) -> (f32, f32) {
    (center.x - approx_sin(angle) * dist, center.y + approx_cos(angle) * dist)
}

pub fn approx_sin(mut x: f32) -> f32 {
    for _ in 0..64 {
        if x > core::f32::consts::PI {
            x -= core::f32::consts::TAU;
        } else if x < -core::f32::consts::PI {
            x += core::f32::consts::TAU;
        } else {
            break;
        }
    }
    let s = if x < 0.0 { -1.0 } else { 1.0 };
    let a = if x < 0.0 { -x } else { x };
    let p = a * (core::f32::consts::PI - a);
    s * 16.0 * p / (5.0 * core::f32::consts::PI * core::f32::consts::PI - 4.0 * p)
}

pub fn approx_cos(x: f32) -> f32 {
    approx_sin(x + core::f32::consts::FRAC_PI_2)
}

fn approx_atan2(y: f32, x: f32) -> f32 {
    let ax = if x < 0.0 { -x } else { x };
    let ay = if y < 0.0 { -y } else { y };
    if ax < 1e-6 && ay < 1e-6 {
        return 0.0;
    }
    let (a, base) = if ax >= ay {
        (ay / ax, 0.0)
    } else {
        (ax / ay, core::f32::consts::FRAC_PI_2)
    };
    let s = a * a;
    let mut r = ((-0.046_496_474 * s + 0.159_314_22) * s - 0.327_622_76) * s * a + a;
    if ay > ax {
        r = base - r;
    }
    if x < 0.0 {
        r = core::f32::consts::PI - r;
    }
    if y < 0.0 {
        -r
    } else {
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn police_vehicle_classification() {
        assert_eq!(classify_emergency_vehicle("VCPD Police Cruiser"), Some(EmergencyCategory::Police));
        assert_eq!(classify_emergency_vehicle("Police Interceptor"), Some(EmergencyCategory::Police));
        assert_eq!(classify_emergency_vehicle("Unmarked Cruiser"), Some(EmergencyCategory::Police));
        assert_eq!(classify_emergency_vehicle("Sheriff SUV"), Some(EmergencyCategory::Sheriff));
        assert_eq!(classify_emergency_vehicle("Gauntlet Hellfire"), None);
        assert_eq!(classify_emergency_vehicle("Banshee"), None);
        assert!(is_non_road_car("Police Predator Boat"));
        assert!(is_non_road_car("Police Maverick Helicopter"));
        assert!(!is_non_road_car("VCPD Police Cruiser"));
    }
}
