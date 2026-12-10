//! Leonida First Response (LFR) v0.2.0 — LSPDFR-inspired law enforcement gameplay loop for GTA VI.
//!
//! Features:
//! - On / Off Duty toggle (wanted level suppression, officer loadout & armor, optional automatic
//!   law enforcement officer model swap on duty & auto-restore off duty, full cleanup)
//! - Emergency Vehicles submenu (strictly filtered GTA VI police cruisers, interceptors, unmarked,
//!   sheriff/ranger, SWAT/tactical/federal, fire apparatus & ambulances — never civilian cars!)
//! - Dedicated Law Enforcement Models picker (20 verified GTA VI human police, SWAT, ranger,
//!   corrections, coast guard, security & EMT models) + persistent Auto-Equip On Duty setting
//! - Traffic Stops & Civilian Interactions (halt nearest occupied civilian vehicle, Run ID Check,
//!   Issue Warning, Issue Citation, Order Out & Detain)
//! - Detain, Arrest & Booking System (disarm + hold suspect, Escort / Follow Me on foot & in car,
//!   Book / Complete Arrest with shift stats)
//! - Randomized Dispatch Callouts (auto-dispatch every ~90s while on duty + manual request;
//!   4 distinct callout types using verified human criminal/gang models & active scripted AI)
//! - AI Police Backup Submenu (Local Patrol & Tactical/SWAT units with verified human officers
//!   arriving in real emergency vehicles from 55–80 m away, dismounting & engaging hostiles)
//! - Shift Stats & clean `on_unload` hot-reload cleanup
//!
//! Key bindings:
//! - Uses `m.mod_menu(...)` (standardized `"menu"` action, auto-assigned F5–F12 by VIper Launcher).
//! - Quick actions (`traffic_stop`, `detain_ped`, `toggle_duty`, `request_callout`) are registered
//!   unbound so players can bind them optionally in VIper Launcher -> Key Bindings.

#![no_std]

extern crate alloc;

use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;

use viper::catalog::{self, VehicleModel};
use viper::menu::{Event, Menu, MenuHandler, Page, Row};
use viper::query::Hits;
use viper::vehicle::CHEAT_TABLE;
use viper::{
    Blip, BlipType, DrivingStyle, Error, Flow, Formation, Gait, Game, Mod, Model, Ped,
    Relationship, RelationshipGroup, Result, ScriptHandle, Seat, TaskId, TaskKind, Vec3, Vehicle,
    Weapon,
};
use viper::__private::rt::engine;

// -------------------------------------------------------------------------------------------------
// Constants & Menu Page IDs
// -------------------------------------------------------------------------------------------------

const PAGE_MAIN: u32 = 0;
const PAGE_PATROL_EQUIP: u32 = 1;
const PAGE_EMERGENCY_VEHICLES: u32 = 2;
const PAGE_OFFICER_MODELS: u32 = 3;
const PAGE_TRAFFIC_STOP: u32 = 4;
const PAGE_ARREST: u32 = 5;
const PAGE_CALLOUTS: u32 = 6;
const PAGE_BACKUP: u32 = 7;

const SETTING_AUTO_EQUIP_MODEL: &str = "auto_equip_officer_model";
const SETTING_OFFICER_MODEL: &str = "officer_model";

const DUTY_TICK_MS: u64 = 1000;
const BACKUP_APPROACH_TICK_MS: u64 = 500;
const AUTO_DISPATCH_INTERVAL_MS: u64 = 90_000;
const TRAFFIC_STOP_RADIUS_M: f32 = 25.0;
const DETAIN_RADIUS_M: f32 = 10.0;
const CALLOUT_MIN_DIST_M: f32 = 85.0;
const CALLOUT_MAX_DIST_M: f32 = 155.0;
const CALLOUT_ENGAGE_DIST_M: f32 = 60.0;
const BACKUP_SPAWN_MIN_DIST_M: f32 = 55.0;
const BACKUP_SPAWN_MAX_DIST_M: f32 = 80.0;
const BACKUP_DISMOUNT_DIST_M: f32 = 22.0;
const BACKUP_APPROACH_TIMEOUT_MS: u64 = 18_000;
const MAX_BACKUP_OFFICERS: usize = 6;
const OFFICER_AMMO: u32 = 250;
const RIFLE_AMMO: u32 = 180;

// -------------------------------------------------------------------------------------------------
// Verified GTA VI Human Ped Models (build 1.0.2.1 — all group 0 human, NEVER animals!)
// -------------------------------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct OfficerModelEntry {
    hash: u64,
    label: &'static str,
    role: &'static str,
}

const DEFAULT_OFFICER_MODEL_HASH: u64 = 0x38F7_2C47_5916_5F35; // s_m_m_dirtycops_00

/// Curated verified GTA VI law enforcement, tactical, corrections, security & EMS human ped models.
const OFFICER_MODELS: &[OfficerModelEntry] = &[
    OfficerModelEntry {
        hash: 0x38F7_2C47_5916_5F35, // s_m_m_dirtycops_00
        label: "Police Officer (Male 1)",
        role: "Police",
    },
    OfficerModelEntry {
        hash: 0xA818_DEF9_0575_E389, // s_m_m_dirtycops_01
        label: "Police Officer (Male 2)",
        role: "Police",
    },
    OfficerModelEntry {
        hash: 0x1790_F600_F07B_321B, // s_f_m_dirtycops_00
        label: "Police Officer (Female)",
        role: "Police",
    },
    OfficerModelEntry {
        hash: 0xDFD6_736E_AE43_BE37, // cs_dirtycop_01
        label: "Detective / Plainclothes (Male 1)",
        role: "Police",
    },
    OfficerModelEntry {
        hash: 0x1BEA_588A_CACF_75AD, // cs_dirtycop_02
        label: "Detective / Plainclothes (Male 2)",
        role: "Police",
    },
    OfficerModelEntry {
        hash: 0xCE2C_08B1_3D84_309F, // cs_parole_officer
        label: "Parole Officer",
        role: "Police",
    },
    OfficerModelEntry {
        hash: 0xE309_3586_4A8F_DB5A, // s_m_x_aa_armoredswat_00
        label: "Armored SWAT Officer",
        role: "SWAT",
    },
    OfficerModelEntry {
        hash: 0x7836_2824_84C6_4B0B, // s_m_x_aa_coastguardtacticallight_00
        label: "Tactical Response Unit",
        role: "SWAT",
    },
    OfficerModelEntry {
        hash: 0xEE73_56B2_4682_FB94, // s_m_x_aa_elitecoastguard_00
        label: "Elite Tactical Officer",
        role: "SWAT",
    },
    OfficerModelEntry {
        hash: 0x3FDC_A8BF_D9F8_00AE, // s_m_x_aa_navycombat_00
        label: "Tactical Combat Officer",
        role: "SWAT",
    },
    OfficerModelEntry {
        hash: 0xA562_4D7F_943B_F2D0, // s_m_x_aa_parkranger_00
        label: "Park Ranger (Male)",
        role: "Ranger",
    },
    OfficerModelEntry {
        hash: 0x9B6F_2398_3ACB_EF8A, // s_f_x_aa_parkranger_00
        label: "Park Ranger (Female)",
        role: "Ranger",
    },
    OfficerModelEntry {
        hash: 0x578E_3969_C3F1_BC3A, // s_m_x_aa_securityguardprison_00
        label: "Corrections Officer (Male)",
        role: "Corrections",
    },
    OfficerModelEntry {
        hash: 0x397A_DC12_AC14_EEE3, // s_f_m_prison_guard_00
        label: "Corrections Officer (Female)",
        role: "Corrections",
    },
    OfficerModelEntry {
        hash: 0x7C16_0984_8CA4_9D85, // s_m_x_aa_coastguard_00
        label: "Coast Guard Officer (Male)",
        role: "Coast Guard",
    },
    OfficerModelEntry {
        hash: 0x12CD_96FF_8452_592A, // s_f_x_aa_coastguard_00
        label: "Coast Guard Officer (Female)",
        role: "Coast Guard",
    },
    OfficerModelEntry {
        hash: 0x0F02_0235_CF8C_75C3, // s_m_x_aa_securityguard_00
        label: "Security Officer (Male)",
        role: "Security",
    },
    OfficerModelEntry {
        hash: 0x15F5_FCD0_2A72_293B, // s_f_x_aa_securityguard_00
        label: "Security Officer (Female)",
        role: "Security",
    },
    OfficerModelEntry {
        hash: 0x9039_78ED_51A7_B94A, // s_m_x_aa_emt_00
        label: "EMT / Paramedic (Male)",
        role: "EMS",
    },
    OfficerModelEntry {
        hash: 0x6134_9993_0030_2880, // s_f_x_aa_emt_00
        label: "EMT / Paramedic (Female)",
        role: "EMS",
    },
];

/// Verified patrol backup officer pairs (human police officers).
const PATROL_BACKUP_MODELS: &[u64] = &[
    0x38F7_2C47_5916_5F35, // s_m_m_dirtycops_00
    0xA818_DEF9_0575_E389, // s_m_m_dirtycops_01
    0x1790_F600_F07B_321B, // s_f_m_dirtycops_00
    0xA562_4D7F_943B_F2D0, // s_m_x_aa_parkranger_00
];

/// Verified SWAT / Tactical backup officer models.
const SWAT_BACKUP_MODELS: &[u64] = &[
    0xE309_3586_4A8F_DB5A, // s_m_x_aa_armoredswat_00
    0x7836_2824_84C6_4B0B, // s_m_x_aa_coastguardtacticallight_00
    0xEE73_56B2_4682_FB94, // s_m_x_aa_elitecoastguard_00
];

/// Curated verified human criminal & gang ped models for dispatch callout suspects (NEVER animals!).
const SUSPECT_MODELS: &[u64] = &[
    0xF469_F100_A0C9_9134, // a_m_x_aa_criminalcity_casual_mixed_mid_00
    0x3BB7_CAE8_B803_23BC, // a_f_x_aa_criminalcity_mixed_mixed_mid_00
    0xCFEB_96B3_0B15_0631, // a_m_x_aa_criminalrural_casual_mixed_mid_00
    0xC92F_3BF3_E336_6B87, // a_f_x_aa_criminalrural_mixed_mixed_mid_00
    0xB71C_A950_F8EA_DFE5, // g_m_m_polillanegra_00
    0x99AA_B817_C549_B47E, // g_m_m_polillanegra_01
    0x724A_BB11_BF7F_968F, // g_m_m_cashcity_00
    0xC678_1EFA_67D2_DAE7, // g_m_m_kingfishers_00
    0xF409_F72C_EE49_EDE6, // g_m_m_finalchapter_00
    0xBC9F_F63E_CE77_DB3C, // g_m_m_koltandassoc_00
    0x32F1_634A_E46F_B05C, // a_m_x_aa_partyredneck_mixed_mixed_mid_00
    0xD224_E0DA_8467_6162, // a_m_x_aa_urbanredneck_mixed_mixed_mid_00
];

/// Verified human civilian models (used for Assault in Progress victims).
const CIVILIAN_MODELS: &[u64] = &[
    0x09F5_2475_B751_8AE5, // a_m_x_aa_genpop_casual_mixed_low_00
    0x09BA_59DF_13C7_2376, // a_f_y_aa_hiphop_casual_mixed_mid_00
];

const CIVILIAN_NAMES: &[&str] = &[
    "Marcus Delgado",
    "Tanya Morales",
    "Devon Vance",
    "Elena Rojas",
    "Carlos Alvarez",
    "Ashley Monroe",
    "Rico Navarro",
    "Brittany Cole",
    "Darnell Brooks",
    "Sofia Castaneda",
    "Trevor Jennings",
    "Nadia Okafor",
];

const WARRANT_REASONS: &[&str] = &[
    "Felony Evading",
    "Grand Theft Auto",
    "Aggravated Assault",
    "Failure to Appear (Felony)",
    "Unlawful Possession of Firearm",
    "Hit & Run with Injury",
];

// -------------------------------------------------------------------------------------------------
// Emergency Vehicle Classification (strict — zero civilian cars or false positives!)
// -------------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum EmergencyCategory {
    Police = 0,
    Sheriff = 1,
    SwatFederal = 2,
    FireEms = 3,
}

impl EmergencyCategory {
    fn tag(self) -> &'static str {
        match self {
            Self::Police => "Police",
            Self::Sheriff => "Sheriff / Ranger",
            Self::SwatFederal => "SWAT / Fed",
            Self::FireEms => "Fire / EMS",
        }
    }
}

#[derive(Clone)]
struct EmergencyVehicleEntry {
    vm: VehicleModel,
    category: EmergencyCategory,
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
fn classify_emergency_vehicle(label: &str) -> Option<EmergencyCategory> {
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
/// (so AI road backup and Stolen Vehicle Pursuit always pick a 4-wheeled road vehicle).
fn is_non_road_car(label: &str) -> bool {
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

fn discover_emergency_vehicles(g: &Game<'_>) -> Vec<EmergencyVehicleEntry> {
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

/// Picks a real 4-wheeled police/SWAT vehicle from the live catalog for AI backup.
fn pick_backup_vehicle(g: &Game<'_>, swat: bool, salt: u64) -> Option<EmergencyVehicleEntry> {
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
fn pick_stolen_vehicle_model(g: &Game<'_>, salt: u64) -> Model {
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
    CHEAT_TABLE[(salt as usize) % CHEAT_TABLE.len()]
}

fn officer_entry_by_hash(hash: u64) -> OfficerModelEntry {
    OFFICER_MODELS
        .iter()
        .copied()
        .find(|e| e.hash == hash)
        .unwrap_or(OFFICER_MODELS[0])
}

// -------------------------------------------------------------------------------------------------
// State Types
// -------------------------------------------------------------------------------------------------

#[derive(Default, Clone, Copy)]
struct ShiftStats {
    stops_conducted: u32,
    citations_issued: u32,
    arrests_booked: u32,
    callouts_resolved: u32,
}

struct TrafficStop {
    vehicle: ScriptHandle,
    driver: ScriptHandle,
    blip: Option<Blip>,
    id_checked: bool,
    seed: u64,
}

struct DetainedSuspect {
    ped: ScriptHandle,
    blip: Option<Blip>,
    escorting: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CalloutKind {
    ArmedDisturbance,
    StolenVehicle,
    AssaultInProgress,
    WarrantSubject,
}

impl CalloutKind {
    fn title(self) -> &'static str {
        match self {
            Self::ArmedDisturbance => "Armed Disturbance / Shots Fired",
            Self::StolenVehicle => "Stolen Vehicle / Reckless Driver",
            Self::AssaultInProgress => "Assault in Progress",
            Self::WarrantSubject => "Suspicious Person / Warrant Subject",
        }
    }

    fn dispatch_code(self) -> &'static str {
        match self {
            Self::ArmedDisturbance => "10-71 SHOTS FIRED",
            Self::StolenVehicle => "10-99 STOLEN VEHICLE",
            Self::AssaultInProgress => "10-10 ASSAULT IN PROGRESS",
            Self::WarrantSubject => "10-29 WANTED SUBJECT",
        }
    }

    fn briefing(self) -> &'static str {
        match self {
            Self::ArmedDisturbance => {
                "Armed suspects firing weapons! Approach with caution and neutralize or detain."
            }
            Self::StolenVehicle => {
                "Stolen vehicle fleeing at high speed! Intercept and stop the driver."
            }
            Self::AssaultInProgress => {
                "Violent suspect actively attacking a civilian! Respond Code 3 immediately."
            }
            Self::WarrantSubject => {
                "Wanted suspect on foot. Suspect may flee on approach — pursue, disarm & arrest."
            }
        }
    }

    fn from_index(idx: u64) -> Self {
        match idx % 4 {
            0 => Self::ArmedDisturbance,
            1 => Self::StolenVehicle,
            2 => Self::AssaultInProgress,
            _ => Self::WarrantSubject,
        }
    }
}

struct ActiveCallout {
    kind: CalloutKind,
    origin: Vec3,
    suspects: Vec<ScriptHandle>,
    victims: Vec<ScriptHandle>,
    suspect_blips: Vec<Blip>,
    vehicle: Option<ScriptHandle>,
    area_blip: Option<Blip>,
    engaged: bool,
}

struct EnRouteBackup {
    vehicle: ScriptHandle,
    driver: ScriptHandle,
    passenger: Option<ScriptHandle>,
    target: Vec3,
    swat: bool,
    dispatched_at_ms: u64,
}

struct BackupUnit {
    peds: Vec<ScriptHandle>,
    blips: Vec<Blip>,
    vehicles: Vec<ScriptHandle>,
    en_route: Vec<EnRouteBackup>,
    approach_task: Option<TaskId>,
    squad: Option<TaskId>,
}

impl Default for BackupUnit {
    fn default() -> Self {
        Self {
            peds: Vec::new(),
            blips: Vec::new(),
            vehicles: Vec::new(),
            en_route: Vec::new(),
            approach_task: None,
            squad: None,
        }
    }
}

struct LfrState {
    on_duty: bool,
    auto_dispatch: bool,
    auto_equip_officer_model: bool,
    officer_model_hash: u64,
    settings_loaded: bool,
    next_dispatch_ms: u64,
    rng_state: u64,
    duty_task: Option<TaskId>,
    traffic_stop: Option<TrafficStop>,
    detained: Option<DetainedSuspect>,
    callout: Option<ActiveCallout>,
    backup: BackupUnit,
    stats: ShiftStats,
    /// Cached catalog views for menu subpages.
    emergency_vehicles: Vec<EmergencyVehicleEntry>,
    filtered_emergency_vehicles: Vec<EmergencyVehicleEntry>,
}

impl Default for LfrState {
    fn default() -> Self {
        Self {
            on_duty: false,
            auto_dispatch: true,
            auto_equip_officer_model: true,
            officer_model_hash: DEFAULT_OFFICER_MODEL_HASH,
            settings_loaded: false,
            next_dispatch_ms: 0,
            rng_state: 0x4C46_5230_3230_9E37,
            duty_task: None,
            traffic_stop: None,
            detained: None,
            callout: None,
            backup: BackupUnit::default(),
            stats: ShiftStats::default(),
            emergency_vehicles: Vec::new(),
            filtered_emergency_vehicles: Vec::new(),
        }
    }
}

impl LfrState {
    fn next_rand(&mut self, salt: u64) -> u64 {
        let mut x = self.rng_state ^ salt.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng_state = x.wrapping_add(0x6A09_E667_F3BC_C909);
        self.rng_state
    }
}

// -------------------------------------------------------------------------------------------------
// Settings Persistence
// -------------------------------------------------------------------------------------------------

fn ensure_settings_loaded(g: &Game<'_>, state: &Rc<RefCell<LfrState>>) {
    if state.borrow().settings_loaded {
        return;
    }
    let settings = g.settings();
    let auto_equip = settings.get_bool(SETTING_AUTO_EQUIP_MODEL).unwrap_or(true);
    let saved_hash = settings
        .get_u64(SETTING_OFFICER_MODEL)
        .filter(|&h| OFFICER_MODELS.iter().any(|e| e.hash == h))
        .unwrap_or(DEFAULT_OFFICER_MODEL_HASH);

    let mut st = state.borrow_mut();
    st.auto_equip_officer_model = auto_equip;
    st.officer_model_hash = saved_hash;
    st.settings_loaded = true;
}

fn save_officer_settings(g: &Game<'_>, state: &Rc<RefCell<LfrState>>) {
    let (auto_equip, model_hash) = {
        let st = state.borrow();
        (st.auto_equip_officer_model, st.officer_model_hash)
    };
    let settings = g.settings();
    let _ = settings.set(SETTING_AUTO_EQUIP_MODEL, auto_equip);
    let _ = settings.set(SETTING_OFFICER_MODEL, format!("{model_hash:#018x}"));
    let _ = settings.save();
}

// -------------------------------------------------------------------------------------------------
// Registration
// -------------------------------------------------------------------------------------------------

viper::register!(register);

fn register(m: &mut Mod) {
    m.author("Leonida First Response")
        .description("LSPDFR-inspired law enforcement gameplay loop for GTA VI");

    let state = Rc::new(RefCell::new(LfrState::default()));

    // Load persisted LFR settings on world start.
    let st = state.clone();
    m.on_start(move |g| {
        ensure_settings_loaded(g, &st);
        Ok(())
    });

    // Standardized Mod Menu (no hardcoded F# key; auto-assigned F5-F12 by VIper Launcher).
    m.mod_menu(LfrMenu { state: state.clone() });

    // Unbound quick actions (rebindable in VIper Launcher -> Key Bindings).
    let st = state.clone();
    m.unbound_action("traffic_stop", move |g| initiate_traffic_stop(g, &st));

    let st = state.clone();
    m.unbound_action("detain_ped", move |g| detain_nearest_ped(g, &st));

    let st = state.clone();
    m.unbound_action("toggle_duty", move |g| {
        ensure_settings_loaded(g, &st);
        let currently_on = st.borrow().on_duty;
        set_duty(g, &st, !currently_on)
    });

    let st = state.clone();
    m.unbound_action("request_callout", move |g| start_random_callout(g, &st));

    // Clean hot-reload unload: remove all blips, delete spawned entities, restore model & wanted.
    let st = state;
    m.on_unload(move |g| cleanup_all(g, &st));
}

// -------------------------------------------------------------------------------------------------
// Duty System & Main Tick
// -------------------------------------------------------------------------------------------------

fn set_duty(g: &Game<'_>, state: &Rc<RefCell<LfrState>>, on: bool) -> Result<()> {
    ensure_settings_loaded(g, state);

    if on {
        let me = g.player()?;
        let _ = me.never_wanted(true);
        let _ = me.clear_wanted_level();
        grant_officer_loadout(g)?;

        let (existing_task, auto_equip, model_hash) = {
            let mut st = state.borrow_mut();
            st.on_duty = true;
            st.next_dispatch_ms = g.now_ms().saturating_add(AUTO_DISPATCH_INTERVAL_MS);
            (
                st.duty_task.take(),
                st.auto_equip_officer_model,
                st.officer_model_hash,
            )
        };
        if let Some(id) = existing_task {
            g.cancel(id);
        }

        let tick_state = state.clone();
        let task_id = g.every(DUTY_TICK_MS, move |g| duty_tick(g, &tick_state));
        state.borrow_mut().duty_task = Some(task_id);

        if auto_equip {
            let entry = officer_entry_by_hash(model_hash);
            if me.vehicle()?.is_some() {
                let _ = g.notify(
                    "LFR: On Duty! Exit your vehicle to equip your officer uniform (Equipment -> Law Enforcement Models).",
                );
            } else {
                swap_player_model_async(
                    g,
                    state.clone(),
                    Model::from_hash(entry.hash),
                    entry.label.to_string(),
                    true,
                )?;
            }
        }

        viper::log!("LFR: Officer went ON DUTY");
        let _ = g.notify("LFR: You are now ON DUTY. Stay safe out there.");
        let _ = g.subtitle(
            "LFR: On Duty — Wanted suppressed & patrol loadout equipped.",
            4500,
        );
        Ok(())
    } else {
        let task = {
            let mut st = state.borrow_mut();
            st.on_duty = false;
            st.duty_task.take()
        };
        if let Some(id) = task {
            g.cancel(id);
        }

        clear_traffic_stop(g, state, true);
        clear_detained(g, state, false);
        clear_callout(g, state, false);
        dismiss_all_backup(g, state, false);

        if g.player_model_changed() {
            if let Ok(me) = g.player() {
                if me.vehicle().ok().flatten().is_none() {
                    let _ = g.restore_player_model();
                } else {
                    let _ = g.notify(
                        "LFR: Exit your vehicle and click Restore Original Model to revert uniform.",
                    );
                }
            }
        }

        if let Ok(me) = g.player() {
            let _ = me.never_wanted(false);
        }

        viper::log!("LFR: Officer went OFF DUTY");
        let _ = g.notify("LFR: You are now OFF DUTY.");
        Ok(())
    }
}

fn cleanup_all(g: &Game<'_>, state: &Rc<RefCell<LfrState>>) -> Result<()> {
    let (was_on_duty, task) = {
        let mut st = state.borrow_mut();
        let was = st.on_duty;
        st.on_duty = false;
        (was, st.duty_task.take())
    };
    if let Some(id) = task {
        g.cancel(id);
    }

    clear_traffic_stop(g, state, true);
    clear_detained(g, state, false);
    clear_callout(g, state, false);
    dismiss_all_backup(g, state, false);

    if g.player_model_changed() {
        let _ = g.restore_player_model();
    }

    if was_on_duty {
        if let Ok(me) = g.player() {
            let _ = me.never_wanted(false);
        }
    }

    *state.borrow_mut() = LfrState::default();
    viper::log!("LFR: Cleanly unloaded");
    Ok(())
}

fn duty_tick(g: &Game<'_>, state: &Rc<RefCell<LfrState>>) -> Result<Flow> {
    let on_duty = state.borrow().on_duty;
    if !on_duty {
        return Ok(Flow::Stop);
    }

    // 1. Keep player wanted level suppressed while on duty.
    if let Ok(me) = g.player() {
        if me.wanted_level().unwrap_or(0) > 0 {
            let _ = me.clear_wanted_level();
        }
        if !me.ignored_by_police().unwrap_or(false) {
            let _ = me.set_ignored_by_police(true);
        }
    }

    // 2. Maintain active traffic stop (keep vehicle halted until released).
    tick_traffic_stop(g, state);

    // 3. Maintain detained suspect (hold still or escort behind player / enter vehicle).
    tick_detained(g, state);

    // 4. Maintain active callout (trigger engagement when near, keep AI active, auto-complete Code 4).
    tick_callout(g, state);

    // 5. Auto-dispatch timer when enabled and no callout is active.
    let should_dispatch = {
        let st = state.borrow();
        st.auto_dispatch && st.callout.is_none() && g.now_ms() >= st.next_dispatch_ms
    };
    if should_dispatch {
        let _ = start_random_callout(g, state);
        state.borrow_mut().next_dispatch_ms = g.now_ms().saturating_add(AUTO_DISPATCH_INTERVAL_MS);
    }

    Ok(Flow::Continue)
}

// -------------------------------------------------------------------------------------------------
// Patrol Vehicles & Officer Loadout / Uniform
// -------------------------------------------------------------------------------------------------

fn grant_officer_loadout(g: &Game<'_>) -> Result<()> {
    let me = g.player()?;
    let _ = me.heal();
    let _ = me.give_armour(3);

    let weapons = g.weapons();
    let mut given = 0u32;

    // 1. Service Pistol
    if let Some(pistol) = pick_weapon_by_group(&weapons, &["pistol"], &["pistol", "9mm", "glock"]) {
        if me.give_weapon(pistol, OFFICER_AMMO).is_ok() {
            given += 1;
        }
    }

    // 2. Baton / Melee
    if let Some(melee) =
        pick_weapon_by_group(&weapons, &["melee"], &["baton", "nightstick", "flashlight", "club"])
    {
        if me.give_weapon(melee, 1).is_ok() {
            given += 1;
        }
    }

    // 3. Patrol Rifle or Shotgun
    if let Some(long_gun) = pick_weapon_by_group(
        &weapons,
        &["shotgun", "rifle"],
        &["pump", "carbine", "rifle", "shotgun"],
    ) {
        if me.give_weapon(long_gun, RIFLE_AMMO).is_ok() {
            given += 1;
        }
    }

    viper::log!("LFR: Equipped officer loadout ({given} weapons + armor + heal)");
    Ok(())
}

fn pick_weapon_by_group(
    weapons: &[viper::WeaponModel],
    groups: &[&str],
    name_hints: &[&str],
) -> Option<Weapon> {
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

fn spawn_emergency_vehicle_async(g: &Game<'_>, model: Model, label: String) -> Result<()> {
    let _ = g.notify(&format!("LFR: Streaming {label}..."));
    let spawned_handle: Rc<RefCell<Option<ScriptHandle>>> = Rc::new(RefCell::new(None));
    let h_spawn = spawned_handle.clone();
    let label_done = label.clone();

    g.sequence("lfr_spawn_emergency")
        .then(move |g| {
            let me = g.player()?;
            let pos = me.ahead(6.0)?;
            let heading = me.heading()?;
            let car = g.spawn_vehicle(model, pos, heading)?;
            *h_spawn.borrow_mut() = car.handle().ok();
            Ok(())
        })
        .wait(300)
        .then(move |g| {
            if let Some(vh) = *spawned_handle.borrow() {
                if let Some(car) = g.vehicle_from_handle(vh) {
                    let _ = car.repair();
                    let _ = car.set_engine_on(true, true, false);
                    if let Ok(me) = g.player() {
                        let _ = me.enter(&car);
                    }
                }
            }
            let _ = g.notify(&format!("LFR: Emergency unit {label_done} deployed."));
            Ok(())
        })
        .start();
    Ok(())
}

fn swap_player_model_async(
    g: &Game<'_>,
    state: Rc<RefCell<LfrState>>,
    model: Model,
    desc: String,
    reapply_duty: bool,
) -> Result<()> {
    let me = g.player()?;
    if me.vehicle()?.is_some() {
        let _ = g.notify("LFR: Exit your vehicle before changing uniform/model.");
        return Ok(());
    }
    let _ = g.notify(&format!("LFR: Streaming {desc}..."));
    g.sequence("lfr_swap_ped")
        .then(move |g| {
            g.set_player_model(model)?;
            if reapply_duty || state.borrow().on_duty {
                if let Ok(me) = g.player() {
                    let _ = me.never_wanted(true);
                    let _ = me.clear_wanted_level();
                }
                let _ = grant_officer_loadout(g);
            }
            let _ = g.notify(&format!("LFR: Equipped {desc}."));
            Ok(())
        })
        .start();
    Ok(())
}

// -------------------------------------------------------------------------------------------------
// Traffic Stops & Civilian Interactions
// -------------------------------------------------------------------------------------------------

fn initiate_traffic_stop(g: &Game<'_>, state: &Rc<RefCell<LfrState>>) -> Result<()> {
    let me = g.player()?;
    let my_pos = me.position()?;
    let my_heading = me.heading()?;
    let fwd = forward_2d(my_heading);

    let backup_vehs: Vec<ScriptHandle> = state.borrow().backup.vehicles.clone();

    let nearby = g.nearby_vehicles(TRAFFIC_STOP_RADIUS_M)?;
    let mut best_front: Option<(f32, Vehicle<'_>, Ped<'_>)> = None;
    let mut best_any: Option<(f32, Vehicle<'_>, Ped<'_>)> = None;

    for v in nearby {
        if let Ok(vh) = v.handle() {
            if backup_vehs.contains(&vh) {
                continue;
            }
        }
        let Ok(Some(driver)) = v.driver() else {
            continue;
        };
        if !driver.is_alive() || driver.death_state().is_ok_and(|d| d.is_dead()) {
            continue;
        }
        let Ok(vpos) = v.position() else { continue };
        let dist = my_pos.distance(vpos);
        let dx = vpos.x - my_pos.x;
        let dy = vpos.y - my_pos.y;
        let dot = dx * fwd.x + dy * fwd.y;

        if dot > 0.0 && best_front.as_ref().is_none_or(|(d, _, _)| dist < *d) {
            best_front = Some((dist, v, driver));
        }
        if best_any.as_ref().is_none_or(|(d, _, _)| dist < *d) {
            best_any = Some((dist, v, driver));
        }
    }

    let Some((_, veh, driver)) = best_front.or(best_any) else {
        let _ = g.notify("LFR: No occupied civilian vehicle within 25 m.");
        return Ok(());
    };

    clear_traffic_stop(g, state, true);

    let veh_h = veh.handle()?;
    let drv_h = driver.handle()?;

    let _ = veh.entity().set_velocity(Vec3::new(0.0, 0.0, 0.0));
    let _ = veh.set_engine_on(false, true, true);
    let _ = driver.clear_tasks();
    let _ = driver.stand_still(None);

    let blip = g.add_blip_on_vehicle(BlipType::CAR, &veh).ok();
    if let Some(b) = blip {
        let _ = g.set_blip_style(b, BlipType::YELLOW, true);
        let _ = g.set_blip_name(b, "Traffic Stop");
    }

    let seed = {
        let mut st = state.borrow_mut();
        st.stats.stops_conducted = st.stats.stops_conducted.saturating_add(1);
        let s = st.next_rand(g.now_ms() ^ (veh_h.0[0] as u64));
        st.traffic_stop = Some(TrafficStop {
            vehicle: veh_h,
            driver: drv_h,
            blip,
            id_checked: false,
            seed: s,
        });
        s
    };

    viper::log!("LFR: Traffic stop initiated (seed={seed:#x})");
    let _ = g.notify("LFR: Traffic stop initiated! Open LFR -> Traffic Stop to interact.");
    let _ = g.subtitle(
        "Traffic Stop Active: Vehicle halted. Approach driver for ID check.",
        5000,
    );
    Ok(())
}

fn tick_traffic_stop(g: &Game<'_>, state: &Rc<RefCell<LfrState>>) {
    let handles = {
        let st = state.borrow();
        st.traffic_stop.as_ref().map(|ts| (ts.vehicle, ts.driver))
    };
    let Some((veh_h, drv_h)) = handles else {
        return;
    };

    let veh = g.vehicle_from_handle(veh_h);
    let drv = g.ped_from_handle(drv_h);
    let alive = veh.as_ref().is_some_and(|v| v.is_alive())
        && drv
            .as_ref()
            .is_some_and(|p| p.is_alive() && !p.death_state().is_ok_and(|d| d.is_dead()));

    if !alive {
        clear_traffic_stop(g, state, false);
        return;
    }

    if let Some(v) = veh {
        if v.entity().speed().unwrap_or(0.0) > 0.3 {
            let _ = v.entity().set_velocity(Vec3::new(0.0, 0.0, 0.0));
        }
        let _ = v.set_engine_on(false, true, true);
    }
}

fn run_traffic_stop_id_check(g: &Game<'_>, state: &Rc<RefCell<LfrState>>) -> Result<()> {
    let seed = {
        let mut st = state.borrow_mut();
        let Some(ts) = st.traffic_stop.as_mut() else {
            let _ = g.notify("LFR: No active traffic stop.");
            return Ok(());
        };
        ts.id_checked = true;
        ts.seed
    };

    let name = CIVILIAN_NAMES[(seed as usize) % CIVILIAN_NAMES.len()];
    let plate_num = 1000 + ((seed >> 8) % 9000);
    let outcome = (seed >> 16) % 10;

    let msg = if outcome < 5 {
        format!("Dispatch: {name} | Plate LND-{plate_num} | License: VALID | Reg: CURRENT | Status: CLEAN")
    } else if outcome < 8 {
        format!("Dispatch: {name} | Plate LND-{plate_num} | License: VALID | Reg: EXPIRED — Citation advised")
    } else {
        let reason = WARRANT_REASONS[((seed >> 24) as usize) % WARRANT_REASONS.len()];
        format!("DISPATCH ALERT: {name} | Plate LND-{plate_num} | ACTIVE WARRANT: {reason} — Detain subject!")
    };

    let _ = g.subtitle(&msg, 7500);
    let _ = g.help_text(&msg, 7500);
    Ok(())
}

fn release_traffic_stop(g: &Game<'_>, state: &Rc<RefCell<LfrState>>, citation: bool) -> Result<()> {
    if state.borrow().traffic_stop.is_none() {
        let _ = g.notify("LFR: No active traffic stop.");
        return Ok(());
    }
    if citation {
        state.borrow_mut().stats.citations_issued =
            state.borrow().stats.citations_issued.saturating_add(1);
    }
    clear_traffic_stop(g, state, true);
    if citation {
        let _ = g.notify("LFR: Citation issued ($185). Driver released.");
    } else {
        let _ = g.notify("LFR: Verbal warning issued. Driver released.");
    }
    Ok(())
}

fn order_out_and_detain_driver(g: &Game<'_>, state: &Rc<RefCell<LfrState>>) -> Result<()> {
    let taken = state.borrow_mut().traffic_stop.take();
    let Some(ts) = taken else {
        let _ = g.notify("LFR: No active traffic stop.");
        return Ok(());
    };
    if let Some(b) = ts.blip {
        let _ = g.remove_blip(b);
    }
    let Some(driver) = g.ped_from_handle(ts.driver) else {
        let _ = g.notify("LFR: Driver is no longer present.");
        return Ok(());
    };
    if let Some(veh) = g.vehicle_from_handle(ts.vehicle) {
        let _ = driver.leave_vehicle(&veh);
    } else {
        let _ = driver.leave_any_vehicle(0, false);
    }
    detain_specific_ped(g, state, &driver)?;
    let _ = g.notify("LFR: Driver ordered out and detained.");
    Ok(())
}

fn clear_traffic_stop(g: &Game<'_>, state: &Rc<RefCell<LfrState>>, release_driver: bool) {
    let taken = state.borrow_mut().traffic_stop.take();
    let Some(ts) = taken else { return };
    if let Some(b) = ts.blip {
        let _ = g.remove_blip(b);
    }
    if release_driver {
        if let Some(veh) = g.vehicle_from_handle(ts.vehicle) {
            let _ = veh.set_engine_on(true, true, false);
            if let Some(drv) = g.ped_from_handle(ts.driver) {
                let _ = drv.clear_tasks();
                let _ = drv.cruise(&veh, 15.0, DrivingStyle::NORMAL);
            }
        }
    }
}

// -------------------------------------------------------------------------------------------------
// Detain, Arrest & Booking System
// -------------------------------------------------------------------------------------------------

fn detain_nearest_ped(g: &Game<'_>, state: &Rc<RefCell<LfrState>>) -> Result<()> {
    let backup_peds: Vec<ScriptHandle> = state.borrow().backup.peds.clone();
    let peds = g.nearby_peds(DETAIN_RADIUS_M)?;
    let target = peds.into_iter().find(|p| {
        if !p.is_alive() || p.death_state().is_ok_and(|d| d.is_dead()) {
            return false;
        }
        p.handle().is_ok_and(|h| !backup_peds.contains(&h))
    });

    let Some(ped) = target else {
        let _ = g.notify("LFR: No suspect within 10 m to detain.");
        return Ok(());
    };

    detain_specific_ped(g, state, &ped)
}

fn detain_specific_ped(g: &Game<'_>, state: &Rc<RefCell<LfrState>>, ped: &Ped<'_>) -> Result<()> {
    clear_detained(g, state, false);

    let handle = ped.handle()?;
    let _ = ped.remove_all_weapons();
    let _ = ped.drop_weapon();
    let _ = ped.holster_weapon();
    let _ = ped.clear_tasks();
    if let Ok(Some(v)) = ped.vehicle() {
        let _ = ped.leave_vehicle(&v);
    } else {
        let _ = ped.stand_still(None);
    }

    let blip = g.add_blip_on_ped(BlipType::OBJECTIVE, ped).ok();
    if let Some(b) = blip {
        let _ = g.set_blip_style(b, BlipType::BLUE, true);
        let _ = g.set_blip_name(b, "Detained Suspect");
    }

    state.borrow_mut().detained = Some(DetainedSuspect {
        ped: handle,
        blip,
        escorting: false,
    });

    let _ = g.notify("LFR: Suspect detained & disarmed. Use Escort or Book Arrest.");
    let _ = g.subtitle(
        "Suspect Detained — Hands clear. Open LFR -> Arrest to Escort or Book.",
        4500,
    );
    Ok(())
}

fn toggle_escort(g: &Game<'_>, state: &Rc<RefCell<LfrState>>, escort: bool) -> Result<()> {
    let ped_h = {
        let mut st = state.borrow_mut();
        let Some(d) = st.detained.as_mut() else {
            let _ = g.notify("LFR: No suspect currently detained.");
            return Ok(());
        };
        d.escorting = escort;
        d.ped
    };

    if let Some(ped) = g.ped_from_handle(ped_h) {
        if escort {
            let me = g.player()?;
            if let Ok(Some(car)) = me.vehicle() {
                let seat = pick_free_passenger_seat(&car).unwrap_or(Seat::Passenger(0));
                let _ = ped.enter_vehicle(&car, seat, Gait::Walk, Some(15_000));
            } else {
                let _ = ped.follow(&me.entity(), Vec3::new(0.0, -1.8, 0.0), Gait::Walk, None);
            }
            let _ = g.notify("LFR: Escorting suspect (Follow Me ON).");
        } else {
            if let Ok(Some(car)) = ped.vehicle() {
                let _ = ped.leave_vehicle(&car);
            }
            let _ = ped.clear_tasks();
            let _ = ped.stand_still(None);
            let _ = g.notify("LFR: Suspect ordered to halt (Follow Me OFF).");
        }
    }
    Ok(())
}

fn tick_detained(g: &Game<'_>, state: &Rc<RefCell<LfrState>>) {
    let info = {
        let st = state.borrow();
        st.detained.as_ref().map(|d| (d.ped, d.escorting))
    };
    let Some((ped_h, escorting)) = info else {
        return;
    };

    let Some(ped) = g.ped_from_handle(ped_h) else {
        clear_detained(g, state, false);
        return;
    };
    if !ped.is_alive() || ped.death_state().is_ok_and(|d| d.is_dead()) {
        clear_detained(g, state, false);
        return;
    }

    let Ok(me) = g.player() else { return };

    if escorting {
        let my_car = me.vehicle().ok().flatten();
        let ped_car = ped.vehicle().ok().flatten();
        match (my_car, ped_car) {
            (Some(mc), Some(pc)) if mc.address() == pc.address() => {}
            (Some(mc), _) => {
                let entering = ped
                    .task_of(TaskKind::ENTER_VEHICLE)
                    .is_ok_and(|t| t.status(g).is_active());
                if !entering {
                    let seat = pick_free_passenger_seat(&mc).unwrap_or(Seat::Passenger(0));
                    let _ = ped.enter_vehicle(&mc, seat, Gait::Run, Some(20_000));
                }
            }
            (None, Some(pc)) => {
                let leaving = ped
                    .task_of(TaskKind::LEAVE_VEHICLE)
                    .is_ok_and(|t| t.status(g).is_active());
                if !leaving {
                    let _ = ped.leave_vehicle(&pc);
                }
            }
            (None, None) => {
                let following = ped
                    .task_of(TaskKind::FOLLOW)
                    .is_ok_and(|t| t.status(g).is_active());
                let far = ped
                    .position()
                    .and_then(|pp| Ok(pp.distance(me.position()?)))
                    .unwrap_or(0.0)
                    > 5.0;
                if !following || far {
                    let _ = ped.follow(&me.entity(), Vec3::new(0.0, -1.8, 0.0), Gait::Walk, None);
                }
            }
        }
    } else if ped.vehicle().ok().flatten().is_none() {
        let standing = ped
            .task_of(TaskKind::STAND_STILL)
            .is_ok_and(|t| t.status(g).is_active());
        if !standing {
            let _ = ped.stand_still(None);
        }
    }
}

fn book_detained_suspect(g: &Game<'_>, state: &Rc<RefCell<LfrState>>) -> Result<()> {
    let taken = state.borrow_mut().detained.take();
    let Some(det) = taken else {
        let _ = g.notify("LFR: No detained suspect to book.");
        return Ok(());
    };

    if let Some(b) = det.blip {
        let _ = g.remove_blip(b);
    }
    if let Some(ped) = g.ped_from_handle(det.ped) {
        if ped.entity().delete().is_err() {
            let _ = ped.clear_tasks();
            let _ = ped.wander();
        }
    }

    let total_arrests = {
        let mut st = state.borrow_mut();
        st.stats.arrests_booked = st.stats.arrests_booked.saturating_add(1);
        if let Some(c) = st.callout.as_mut() {
            c.suspects.retain(|&h| h != det.ped);
        }
        st.stats.arrests_booked
    };

    let msg = format!("LFR: Suspect booked into custody! (Shift Arrests: {total_arrests})");
    let _ = g.notify(&msg);
    let _ = g.subtitle(&msg, 5000);
    Ok(())
}

fn clear_detained(g: &Game<'_>, state: &Rc<RefCell<LfrState>>, release_wander: bool) {
    let taken = state.borrow_mut().detained.take();
    let Some(det) = taken else { return };
    if let Some(b) = det.blip {
        let _ = g.remove_blip(b);
    }
    if release_wander {
        if let Some(ped) = g.ped_from_handle(det.ped) {
            let _ = ped.clear_tasks();
            let _ = ped.wander();
        }
    }
}

fn pick_free_passenger_seat(car: &Vehicle<'_>) -> Option<Seat> {
    let max = car.passenger_seats().unwrap_or(0).min(6) as u8;
    for i in 0..max {
        let s = Seat::Passenger(i);
        if car.is_seat_free(s).unwrap_or(false) {
            return Some(s);
        }
    }
    None
}

// -------------------------------------------------------------------------------------------------
// Hostile Relationship Group Helper
// -------------------------------------------------------------------------------------------------

fn pick_hostile_group(g: &Game<'_>) -> Option<RelationshipGroup> {
    const CANDIDATES: &[&str] = &[
        "HATES_PLAYER",
        "CRIMINAL",
        "GANG_1",
        "GANG_2",
        "AMBIENT_GANG_MEXICAN",
        "AMBIENT_GANG_BALLAS",
        "AMBIENT_GANG_FAMILY",
        "MISSION_2",
        "AGGRESSIVE_INVESTIGATE",
    ];
    for name in CANDIDATES {
        let grp = RelationshipGroup::from_name(name);
        if g.has_relationship_group(grp) {
            let _ = g.set_relationship_both(grp, RelationshipGroup::PLAYER, Relationship::Hate);
            return Some(grp);
        }
    }
    None
}

// -------------------------------------------------------------------------------------------------
// Randomized Dispatch Callouts (Verified Human Suspects + Async Streaming + Active AI)
// -------------------------------------------------------------------------------------------------

fn start_random_callout(g: &Game<'_>, state: &Rc<RefCell<LfrState>>) -> Result<()> {
    clear_callout(g, state, false);

    let me = g.player()?;
    let my_pos = me.position()?;

    let (kind, angle, dist, r_sus1, r_sus2, r_veh) = {
        let mut st = state.borrow_mut();
        let r1 = st.next_rand(g.now_ms());
        let r2 = st.next_rand(r1);
        let r3 = st.next_rand(r2);
        let r4 = st.next_rand(r3);
        let r5 = st.next_rand(r4);
        let r6 = st.next_rand(r5);
        let kind = CalloutKind::from_index(r1);
        let angle = ((r2 % 360) as f32) * (core::f32::consts::TAU / 360.0);
        let span = CALLOUT_MAX_DIST_M - CALLOUT_MIN_DIST_M;
        let dist = CALLOUT_MIN_DIST_M + ((r3 % 100) as f32 / 100.0) * span;
        (kind, angle, dist, r4, r5, r6)
    };

    let raw_x = my_pos.x + approx_cos(angle) * dist;
    let raw_y = my_pos.y + approx_sin(angle) * dist;
    let ground_z = resolve_ground_z(g, raw_x, raw_y, my_pos.z);
    let origin = Vec3::new(raw_x, raw_y, ground_z);

    let sus_model_1 = Model::from_hash(SUSPECT_MODELS[(r_sus1 as usize) % SUSPECT_MODELS.len()]);
    let sus_model_2 = Model::from_hash(SUSPECT_MODELS[(r_sus2 as usize) % SUSPECT_MODELS.len()]);
    let victim_model = Model::from_hash(CIVILIAN_MODELS[(r_sus2 as usize) % CIVILIAN_MODELS.len()]);
    let stolen_veh_model = if kind == CalloutKind::StolenVehicle {
        Some(pick_stolen_vehicle_model(g, r_veh))
    } else {
        None
    };

    let _ = g.notify(&format!("Dispatch: Incoming {} — preparing scene...", kind.dispatch_code()));

    let st_spawn = state.clone();
    let veh_slot: Rc<RefCell<Option<ScriptHandle>>> = Rc::new(RefCell::new(None));
    let veh_slot_2 = veh_slot.clone();

    // Step 1: Stream all required human & vehicle models asynchronously.
    // Step 2: Spawn vehicle (if StolenVehicle), wait 350 ms for seats/engine setup.
    // Step 3: Spawn dressed human suspects & start active scripted callout behaviors!
    g.sequence("lfr_spawn_callout")
        .then(move |g| {
            let mut ready = g.request_model(sus_model_1)?;
            if kind == CalloutKind::ArmedDisturbance {
                ready &= g.request_model(sus_model_2)?;
            } else if kind == CalloutKind::AssaultInProgress {
                ready &= g.request_model(victim_model)?;
            }
            if let Some(vm) = stolen_veh_model {
                ready &= g.request_model(vm)?;
            }
            if !ready {
                return Err(Error::ModelStreaming);
            }
            if let Some(vm) = stolen_veh_model {
                if let Ok(veh) = g.spawn_vehicle(vm, origin, angle) {
                    *veh_slot.borrow_mut() = veh.handle().ok();
                }
            }
            Ok(())
        })
        .wait(if stolen_veh_model.is_some() { 350 } else { 50 })
        .then(move |g| {
            let weapons = g.weapons();
            let pistol = pick_weapon_by_group(&weapons, &["pistol"], &["pistol", "9mm"]);
            let smg = pick_weapon_by_group(&weapons, &["smg", "pistol"], &["smg", "micro", "pistol"]);
            let melee = pick_weapon_by_group(&weapons, &["melee"], &["knife", "bat", "crowbar"]);
            let hostile_group = pick_hostile_group(g);

            let mut suspects = Vec::new();
            let mut victims = Vec::new();
            let mut suspect_blips = Vec::new();
            let callout_vehicle = *veh_slot_2.borrow();

            match kind {
                CalloutKind::ArmedDisturbance => {
                    let models = [sus_model_1, sus_model_2];
                    for (i, &m) in models.iter().enumerate() {
                        let offset = Vec3::new(
                            origin.x + (i as f32) * 3.0 - 1.5,
                            origin.y + (i as f32) * 1.5,
                            origin.z,
                        );
                        if let Ok(p) = g.spawn_ped(m, offset, angle) {
                            if let Some(grp) = hostile_group {
                                let _ = p.set_relationship_group(grp);
                            }
                            if let Some(w) = if i == 0 { smg.or(pistol) } else { pistol } {
                                let _ = g.give_weapon(&p, w, 160);
                            }
                            let _ = p.set_accuracy(50);
                            // Actively fire warning shots / combat nearby immediately on scene!
                            let aim_pt = Vec3::new(origin.x + 12.0, origin.y + 8.0, origin.z + 1.5);
                            let _ = p.shoot_at_coord(aim_pt, Some(4500), 0, true);
                            let _ = p.fight_nearby(origin, 55.0);
                            if let Ok(h) = p.handle() {
                                suspects.push(h);
                            }
                            if let Ok(b) = g.add_blip_on_ped(BlipType::OBJECTIVE, &p) {
                                let _ = g.set_blip_style(b, BlipType::ENEMY, true);
                                let _ = g.set_blip_name(b, "Armed Suspect");
                                suspect_blips.push(b);
                            }
                        }
                    }
                }
                CalloutKind::StolenVehicle => {
                    if let Some(veh_h) = callout_vehicle {
                        if let Some(veh) = g.vehicle_from_handle(veh_h) {
                            let _ = veh.set_engine_on(true, true, false);
                            let drv_pos = Vec3::new(origin.x + 2.5, origin.y, origin.z);
                            if let Ok(drv) = g.spawn_ped(sus_model_1, drv_pos, angle) {
                                if let Some(grp) = hostile_group {
                                    let _ = drv.set_relationship_group(grp);
                                }
                                let _ = drv.put_in_vehicle(&veh, Seat::Driver);
                                // Actively flee at high speed right away!
                                let _ = drv.cruise(&veh, 32.0, DrivingStyle::NORMAL);
                                if let Ok(h) = drv.handle() {
                                    suspects.push(h);
                                }
                                if let Ok(b) = g.add_blip_on_ped(BlipType::CAR, &drv) {
                                    let _ = g.set_blip_style(b, BlipType::RED, true);
                                    let _ = g.set_blip_style(b, BlipType::FLASH, true);
                                    let _ = g.set_blip_name(b, "Stolen Vehicle");
                                    suspect_blips.push(b);
                                }
                            }
                        }
                    }
                    // Fallback on foot if vehicle failed to spawn.
                    if suspects.is_empty() {
                        if let Ok(p) = g.spawn_ped(sus_model_1, origin, angle) {
                            let _ = p.wander();
                            if let Ok(h) = p.handle() {
                                suspects.push(h);
                            }
                            if let Ok(b) = g.add_blip_on_ped(BlipType::OBJECTIVE, &p) {
                                let _ = g.set_blip_style(b, BlipType::RED, true);
                                suspect_blips.push(b);
                            }
                        }
                    }
                }
                CalloutKind::AssaultInProgress => {
                    let vic_pos = Vec3::new(origin.x + 3.5, origin.y + 1.5, origin.z);
                    let victim_ped = g.spawn_ped(victim_model, vic_pos, angle).ok();
                    if let Ok(p) = g.spawn_ped(sus_model_1, origin, angle) {
                        if let Some(grp) = hostile_group {
                            let _ = p.set_relationship_group(grp);
                        }
                        if let Some(w) = melee.or(pistol) {
                            let _ = g.give_weapon(&p, w, 60);
                        }
                        let _ = p.set_accuracy(55);
                        if let Some(ref vic) = victim_ped {
                            let _ = vic.flee_from(&p.entity());
                            let _ = p.fight(vic);
                            if let Ok(vh) = vic.handle() {
                                victims.push(vh);
                            }
                        } else {
                            let _ = p.fight_nearby(origin, 40.0);
                        }
                        if let Ok(h) = p.handle() {
                            suspects.push(h);
                        }
                        if let Ok(b) = g.add_blip_on_ped(BlipType::OBJECTIVE, &p) {
                            let _ = g.set_blip_style(b, BlipType::ENEMY, true);
                            let _ = g.set_blip_name(b, "Assault Suspect");
                            suspect_blips.push(b);
                        }
                    }
                }
                CalloutKind::WarrantSubject => {
                    if let Ok(p) = g.spawn_ped(sus_model_1, origin, angle) {
                        let _ = p.wander();
                        if let Ok(h) = p.handle() {
                            suspects.push(h);
                        }
                        if let Ok(b) = g.add_blip_on_ped(BlipType::OBJECTIVE, &p) {
                            let _ = g.set_blip_style(b, BlipType::YELLOW, true);
                            let _ = g.set_blip_style(b, BlipType::FLASH, true);
                            let _ = g.set_blip_name(b, "Warrant Subject");
                            suspect_blips.push(b);
                        }
                    }
                }
            }

            // Release explicit model holds now that entities are spawned.
            let _ = g.release_model(sus_model_1);
            if kind == CalloutKind::ArmedDisturbance {
                let _ = g.release_model(sus_model_2);
            } else if kind == CalloutKind::AssaultInProgress {
                let _ = g.release_model(victim_model);
            }
            if let Some(vm) = stolen_veh_model {
                let _ = g.release_model(vm);
            }

            if suspects.is_empty() {
                let _ = g.notify("LFR: Could not spawn callout suspects. Try requesting again.");
                return Ok(());
            }

            let area_blip = g.add_radius_blip(BlipType::RADIUS, origin, 28.0).ok();
            if let Some(ab) = area_blip {
                let _ = g.set_blip_style(ab, BlipType::RED, true);
                let _ = g.set_blip_name(ab, kind.title());
            }
            let _ = g.set_waypoint(origin);

            {
                let mut st = st_spawn.borrow_mut();
                st.callout = Some(ActiveCallout {
                    kind,
                    origin,
                    suspects,
                    victims,
                    suspect_blips,
                    vehicle: callout_vehicle,
                    area_blip,
                    engaged: false,
                });
                st.next_dispatch_ms = g.now_ms().saturating_add(AUTO_DISPATCH_INTERVAL_MS);
            }

            let _ = g.big_message(kind.dispatch_code(), kind.title(), 4.5);
            let _ = g.help_text(&format!("DISPATCH: {} — {}", kind.title(), kind.briefing()), 7000);
            viper::log!(
                "LFR: Dispatched callout '{}' at ({:.1}, {:.1}, {:.1})",
                kind.title(),
                origin.x,
                origin.y,
                origin.z
            );
            Ok(())
        })
        .start();

    Ok(())
}

fn tick_callout(g: &Game<'_>, state: &Rc<RefCell<LfrState>>) {
    let Ok(me) = g.player() else { return };
    let Ok(my_pos) = me.position() else { return };

    let mut resolved = false;
    let mut trigger_engage: Option<(CalloutKind, Vec<ScriptHandle>, Option<ScriptHandle>)> = None;
    let mut keep_active: Option<(CalloutKind, Vec<ScriptHandle>, Option<ScriptHandle>)> = None;

    {
        let mut st = state.borrow_mut();
        let Some(c) = st.callout.as_mut() else { return };

        c.suspects.retain(|&h| {
            g.ped_from_handle(h)
                .is_some_and(|p| p.is_alive() && !p.death_state().is_ok_and(|d| d.is_dead()))
        });

        if c.suspects.is_empty() {
            resolved = true;
        } else if !c.engaged {
            let near = c.suspects.iter().any(|&h| {
                g.ped_from_handle(h)
                    .and_then(|p| p.position().ok())
                    .is_some_and(|pos| pos.distance(my_pos) <= CALLOUT_ENGAGE_DIST_M)
            });
            if near {
                c.engaged = true;
                trigger_engage = Some((c.kind, c.suspects.clone(), c.vehicle));
            }
        } else {
            keep_active = Some((c.kind, c.suspects.clone(), c.vehicle));
        }
    }

    if let Some((kind, suspects, veh_h)) = trigger_engage {
        for h in suspects {
            let Some(p) = g.ped_from_handle(h) else {
                continue;
            };
            match kind {
                CalloutKind::ArmedDisturbance | CalloutKind::AssaultInProgress => {
                    let _ = p.fight(&me);
                }
                CalloutKind::WarrantSubject => {
                    let _ = p.flee_from(&me.entity());
                }
                CalloutKind::StolenVehicle => {
                    if let Some(vh) = veh_h {
                        if let Some(v) = g.vehicle_from_handle(vh) {
                            if p.vehicle().ok().flatten().is_some() {
                                let _ = p.cruise(&v, 36.0, DrivingStyle::NORMAL);
                            } else {
                                let _ = p.flee_from(&me.entity());
                            }
                        }
                    } else {
                        let _ = p.flee_from(&me.entity());
                    }
                }
            }
        }
        if matches!(kind, CalloutKind::ArmedDisturbance | CalloutKind::AssaultInProgress) {
            let _ = order_backup_engage_callout(g, state);
        }
    } else if let Some((kind, suspects, _veh_h)) = keep_active {
        // Re-assert flee / combat if a suspect dropped their task (skip detained suspect).
        let detained_h = state.borrow().detained.as_ref().map(|d| d.ped);
        for h in suspects {
            if Some(h) == detained_h {
                continue;
            }
            let Some(p) = g.ped_from_handle(h) else {
                continue;
            };
            match kind {
                CalloutKind::ArmedDisturbance | CalloutKind::AssaultInProgress => {
                    let fighting = p
                        .task_of(TaskKind::FIGHT)
                        .is_ok_and(|t| t.status(g).is_active());
                    if !fighting {
                        let _ = p.fight(&me);
                    }
                }
                CalloutKind::WarrantSubject => {
                    let fleeing = p
                        .task_of(TaskKind::FLEE)
                        .is_ok_and(|t| t.status(g).is_active());
                    if !fleeing {
                        let _ = p.flee_from(&me.entity());
                    }
                }
                CalloutKind::StolenVehicle => {
                    if p.vehicle().ok().flatten().is_none() {
                        let fleeing = p
                            .task_of(TaskKind::FLEE)
                            .is_ok_and(|t| t.status(g).is_active());
                        if !fleeing {
                            let _ = p.flee_from(&me.entity());
                        }
                    }
                }
            }
        }
    }

    if resolved {
        clear_callout(g, state, true);
    }
}

fn clear_callout(g: &Game<'_>, state: &Rc<RefCell<LfrState>>, count_resolved: bool) {
    let taken = state.borrow_mut().callout.take();
    let Some(c) = taken else { return };

    for b in c.suspect_blips {
        let _ = g.remove_blip(b);
    }
    if let Some(ab) = c.area_blip {
        let _ = g.remove_blip(ab);
    }
    for h in c.suspects {
        if let Some(p) = g.ped_from_handle(h) {
            let _ = p.entity().delete();
        }
    }
    for h in c.victims {
        if let Some(p) = g.ped_from_handle(h) {
            let _ = p.entity().delete();
        }
    }
    if let Some(vh) = c.vehicle {
        if let Some(v) = g.vehicle_from_handle(vh) {
            let _ = v.entity().delete();
        }
    }

    if count_resolved {
        let total = {
            let mut st = state.borrow_mut();
            st.stats.callouts_resolved = st.stats.callouts_resolved.saturating_add(1);
            st.next_dispatch_ms = g.now_ms().saturating_add(AUTO_DISPATCH_INTERVAL_MS);
            st.stats.callouts_resolved
        };
        let msg = format!("Code 4 — Callout resolved! (Total Resolved: {total})");
        let _ = g.notify(&msg);
        let _ = g.subtitle(&msg, 5000);
    }
}

fn respond_callout_waypoint(g: &Game<'_>, state: &Rc<RefCell<LfrState>>) -> Result<()> {
    let pos = {
        let st = state.borrow();
        let Some(c) = st.callout.as_ref() else {
            let _ = g.notify("LFR: No active callout.");
            return Ok(());
        };
        c.suspects
            .first()
            .and_then(|&h| g.ped_from_handle(h))
            .and_then(|p| p.position().ok())
            .unwrap_or(c.origin)
    };
    let _ = g.set_waypoint(pos);
    let _ = g.notify("LFR: GPS waypoint set to active callout.");
    Ok(())
}

fn respond_callout_teleport(g: &Game<'_>, state: &Rc<RefCell<LfrState>>) -> Result<()> {
    let me = g.player()?;
    if me.vehicle()?.is_some() {
        let _ = g.notify("LFR: Exit your vehicle before Code 3 teleporting to scene.");
        return Ok(());
    }
    let pos = {
        let st = state.borrow();
        let Some(c) = st.callout.as_ref() else {
            let _ = g.notify("LFR: No active callout.");
            return Ok(());
        };
        c.suspects
            .first()
            .and_then(|&h| g.ped_from_handle(h))
            .and_then(|p| p.position().ok())
            .unwrap_or(c.origin)
    };
    let dest_x = pos.x - 16.0;
    let dest_y = pos.y - 16.0;
    let dest_z = resolve_ground_z(g, dest_x, dest_y, pos.z) + 0.5;
    me.teleport(Vec3::new(dest_x, dest_y, dest_z))?;
    let _ = g.notify("LFR: Arrived on scene (Code 3).");
    Ok(())
}

// -------------------------------------------------------------------------------------------------
// AI Police Backup (Real Officers in Real Police Vehicles Arriving From 55–80 m Away!)
// -------------------------------------------------------------------------------------------------

fn call_backup_unit(g: &Game<'_>, state: &Rc<RefCell<LfrState>>, swat: bool) -> Result<()> {
    let me = g.player()?;
    let my_pos = me.position()?;
    let my_heading = me.heading()?;

    let (current_live, r1, r2, target_pos) = {
        let mut st = state.borrow_mut();
        st.backup
            .peds
            .retain(|&h| g.ped_from_handle(h).is_some_and(|p| p.is_alive()));
        let live = st.backup.peds.len();
        let r1 = st.next_rand(g.now_ms());
        let r2 = st.next_rand(r1);
        let callout_pos = st.callout.as_ref().and_then(|c| {
            c.suspects
                .first()
                .and_then(|&h| g.ped_from_handle(h))
                .and_then(|p| p.position().ok())
                .or(Some(c.origin))
        });
        // Drive toward the player (or active callout if player is already near it).
        let tgt = match callout_pos {
            Some(cp) if cp.distance(my_pos) <= 90.0 => cp,
            _ => my_pos,
        };
        (live, r1, r2, tgt)
    };

    if current_live >= MAX_BACKUP_OFFICERS {
        let _ = g.notify("LFR: Maximum backup officers already deployed (6).");
        return Ok(());
    }

    let spawn_count = 2usize.min(MAX_BACKUP_OFFICERS - current_live);
    let officer_pool = if swat { SWAT_BACKUP_MODELS } else { PATROL_BACKUP_MODELS };
    let officer_model_1 = Model::from_hash(officer_pool[(r1 as usize) % officer_pool.len()]);
    let officer_model_2 =
        Model::from_hash(officer_pool[((r1 as usize) + 1) % officer_pool.len()]);

    let backup_veh = pick_backup_vehicle(g, swat, r2);
    let veh_model = backup_veh.as_ref().map(|e| e.vm.model);
    let veh_label = backup_veh
        .as_ref()
        .map_or_else(|| "Patrol Unit".to_string(), |e| e.vm.label());

    // Spawn 55–80 m away (slightly behind/offset from player) facing toward the player/scene.
    let span = BACKUP_SPAWN_MAX_DIST_M - BACKUP_SPAWN_MIN_DIST_M;
    let dist = BACKUP_SPAWN_MIN_DIST_M + ((r2 % 100) as f32 / 100.0) * span;
    let angle_offset = ((r1 % 120) as f32 - 60.0) * (core::f32::consts::PI / 180.0);
    let behind_angle = my_heading + core::f32::consts::PI + angle_offset;
    let spawn_x = my_pos.x - approx_sin(behind_angle) * dist;
    let spawn_y = my_pos.y + approx_cos(behind_angle) * dist;
    let spawn_z = resolve_ground_z(g, spawn_x, spawn_y, my_pos.z);
    let spawn_pos = Vec3::new(spawn_x, spawn_y, spawn_z);
    let heading_to_target = heading_toward(spawn_pos, target_pos);

    let unit_label = if swat { "Tactical / SWAT" } else { "Local Patrol" };
    let _ = g.notify(&format!(
        "LFR: Dispatching {unit_label} ({veh_label}) — en route from {:.0} m...",
        dist
    ));

    let st_seq = state.clone();
    let veh_slot: Rc<RefCell<Option<ScriptHandle>>> = Rc::new(RefCell::new(None));
    let veh_slot_2 = veh_slot.clone();

    g.sequence("lfr_spawn_backup")
        .then(move |g| {
            let mut ready = g.request_model(officer_model_1)?;
            if spawn_count > 1 {
                ready &= g.request_model(officer_model_2)?;
            }
            if let Some(vm) = veh_model {
                ready &= g.request_model(vm)?;
            }
            if !ready {
                return Err(Error::ModelStreaming);
            }
            if let Some(vm) = veh_model {
                if let Ok(car) = g.spawn_vehicle(vm, spawn_pos, heading_to_target) {
                    *veh_slot.borrow_mut() = car.handle().ok();
                }
            }
            Ok(())
        })
        .wait(if veh_model.is_some() { 350 } else { 50 })
        .then(move |g| {
            let weapons = g.weapons();
            let weapon = if swat {
                pick_weapon_by_group(&weapons, &["rifle", "smg", "shotgun"], &["carbine", "rifle", "smg"])
                    .or_else(|| pick_weapon_by_group(&weapons, &["pistol"], &["pistol"]))
            } else {
                pick_weapon_by_group(&weapons, &["pistol", "shotgun"], &["pistol", "shotgun"])
            };

            let veh_h = *veh_slot_2.borrow();
            let veh = veh_h.and_then(|h| g.vehicle_from_handle(h));
            if let Some(ref v) = veh {
                let _ = v.repair();
                let _ = v.set_engine_on(true, true, false);
                if let Some(vh) = veh_h {
                    st_seq.borrow_mut().backup.vehicles.push(vh);
                }
            }

            let mut spawned_handles = Vec::new();
            let models = [officer_model_1, officer_model_2];

            for i in 0..spawn_count {
                let side = if i % 2 == 0 { 2.5 } else { -2.5 };
                let at = Vec3::new(spawn_pos.x + side, spawn_pos.y, spawn_pos.z);
                if let Ok(officer) = g.spawn_ped(models[i], at, heading_to_target) {
                    let _ = officer.set_relationship_group(RelationshipGroup::PLAYER);
                    if swat {
                        let _ = officer.set_max_health(400);
                        let _ = officer.set_health(400);
                        let _ = officer.set_accuracy(90);
                    } else {
                        let _ = officer.set_max_health(250);
                        let _ = officer.set_health(250);
                        let _ = officer.set_accuracy(78);
                    }
                    if let Some(w) = weapon {
                        let _ = g.give_weapon(&officer, w, OFFICER_AMMO);
                    }
                    if let Some(ref v) = veh {
                        let seat = if i == 0 { Seat::Driver } else { Seat::Passenger(0) };
                        let _ = officer.put_in_vehicle(v, seat);
                    } else {
                        let _ = officer.go_to(target_pos, Gait::Sprint);
                    }
                    if let Ok(h) = officer.handle() {
                        let blip = g.add_blip_on_ped(BlipType::LOCATION, &officer).ok();
                        if let Some(b) = blip {
                            let _ = g.set_blip_style(b, BlipType::FRIENDLY, true);
                            let _ = g.set_blip_name(
                                b,
                                if swat { "SWAT Backup" } else { "Patrol Backup" },
                            );
                        }
                        let mut st = st_seq.borrow_mut();
                        st.backup.peds.push(h);
                        if let Some(b) = blip {
                            st.backup.blips.push(b);
                        }
                        spawned_handles.push(h);
                    }
                }
            }

            // Release explicit model holds now that backup entities are spawned.
            let _ = g.release_model(officer_model_1);
            if spawn_count > 1 {
                let _ = g.release_model(officer_model_2);
            }
            if let Some(vm) = veh_model {
                let _ = g.release_model(vm);
            }

            if spawned_handles.is_empty() {
                let _ = g.notify("LFR: Failed to deploy backup officers.");
                return Ok(());
            }

            // Drive backup cruiser in from distance, then dismount & join squad upon arrival!
            if let (Some(vh), Some(v), Some(&drv_h)) = (veh_h, veh, spawned_handles.first()) {
                if let Some(driver) = g.ped_from_handle(drv_h) {
                    let _ = driver.drive_to(
                        &v,
                        target_pos,
                        26.0,
                        DrivingStyle::NORMAL,
                        16.0,
                    );
                }
                let pass_h = spawned_handles.get(1).copied();
                st_seq.borrow_mut().backup.en_route.push(EnRouteBackup {
                    vehicle: vh,
                    driver: drv_h,
                    passenger: pass_h,
                    target: target_pos,
                    swat,
                    dispatched_at_ms: g.now_ms(),
                });
                ensure_backup_approach_watcher(g, &st_seq);
                let _ = g.subtitle(
                    &format!("Dispatch: {unit_label} unit ({veh_label}) responding Code 3!"),
                    4500,
                );
            } else {
                // On-foot fallback: join squad immediately.
                let _ = restart_backup_squad(g, &st_seq);
                let _ = order_backup_engage_callout(g, &st_seq);
            }

            Ok(())
        })
        .start();

    Ok(())
}

fn ensure_backup_approach_watcher(g: &Game<'_>, state: &Rc<RefCell<LfrState>>) {
    if state.borrow().backup.approach_task.is_some() {
        return;
    }
    let st = state.clone();
    let id = g.every(BACKUP_APPROACH_TICK_MS, move |g| tick_en_route_backup(g, &st));
    state.borrow_mut().backup.approach_task = Some(id);
}

fn tick_en_route_backup(g: &Game<'_>, state: &Rc<RefCell<LfrState>>) -> Result<Flow> {
    let now = g.now_ms();
    let my_pos = g.player().and_then(|p| p.position()).ok();

    let mut arrived: Vec<EnRouteBackup> = Vec::new();
    let still_en_route = {
        let mut st = state.borrow_mut();
        let mut remaining = Vec::new();
        for unit in st.backup.en_route.drain(..) {
            let drv = g.ped_from_handle(unit.driver);
            let veh = g.vehicle_from_handle(unit.vehicle);
            let alive = drv
                .as_ref()
                .is_some_and(|p| p.is_alive() && !p.death_state().is_ok_and(|d| d.is_dead()));
            if !alive {
                continue;
            }
            let pos = veh
                .as_ref()
                .and_then(|v| v.position().ok())
                .or_else(|| drv.as_ref().and_then(|p| p.position().ok()));
            let goal = my_pos.unwrap_or(unit.target);
            let dist = pos.map_or(0.0, |p| p.distance(goal).min(p.distance(unit.target)));
            let timed_out = now.saturating_sub(unit.dispatched_at_ms) >= BACKUP_APPROACH_TIMEOUT_MS;
            let on_foot = drv
                .as_ref()
                .and_then(|p| p.vehicle().ok().flatten())
                .is_none();

            if dist <= BACKUP_DISMOUNT_DIST_M || timed_out || on_foot {
                arrived.push(unit);
            } else {
                remaining.push(unit);
            }
        }
        st.backup.en_route = remaining;
        if st.backup.en_route.is_empty() {
            st.backup.approach_task = None;
            false
        } else {
            true
        }
    };

    if !arrived.is_empty() {
        for unit in &arrived {
            if let Some(v) = g.vehicle_from_handle(unit.vehicle) {
                let _ = v.entity().set_velocity(Vec3::new(0.0, 0.0, 0.0));
                if let Some(drv) = g.ped_from_handle(unit.driver) {
                    if drv.vehicle().ok().flatten().is_some() {
                        let _ = drv.leave_vehicle(&v);
                    }
                }
                if let Some(ph) = unit.passenger {
                    if let Some(pass) = g.ped_from_handle(ph) {
                        if pass.vehicle().ok().flatten().is_some() {
                            let _ = pass.leave_vehicle(&v);
                        }
                    }
                }
            }
            let label = if unit.swat { "Tactical / SWAT" } else { "Local Patrol" };
            let _ = g.notify(&format!("LFR: {label} backup arrived on scene!"));
        }

        // Wait briefly for dismount animation, then join squad & engage active callout suspects!
        let st_join = state.clone();
        g.after(1200, move |g| {
            let _ = restart_backup_squad(g, &st_join);
            let _ = order_backup_engage_callout(g, &st_join);
            Ok(())
        });
    }

    Ok(if still_en_route {
        Flow::Continue
    } else {
        Flow::Stop
    })
}

fn restart_backup_squad(g: &Game<'_>, state: &Rc<RefCell<LfrState>>) -> Result<()> {
    let old_squad = state.borrow_mut().backup.squad.take();
    if let Some(id) = old_squad {
        g.cancel(id);
    }

    // Only include officers who are not still driving in an en-route cruiser.
    let (peds, en_route_peds): (Vec<ScriptHandle>, Vec<ScriptHandle>) = {
        let st = state.borrow();
        let mut er = Vec::new();
        for u in &st.backup.en_route {
            er.push(u.driver);
            if let Some(p) = u.passenger {
                er.push(p);
            }
        }
        (st.backup.peds.clone(), er)
    };

    let active_peds: Vec<ScriptHandle> = peds
        .into_iter()
        .filter(|h| !en_route_peds.contains(h))
        .collect();
    if active_peds.is_empty() {
        return Ok(());
    }

    let me = g.player()?;
    let mut squad = g
        .squad(&me)?
        .formation(Formation::Wedge, 2.2)
        .gait(Gait::Run)
        .defend(55.0);

    for h in active_peds {
        if let Some(p) = g.ped_from_handle(h) {
            if p.is_alive() {
                squad = squad.member(&p)?;
            }
        }
    }
    state.borrow_mut().backup.squad = Some(squad.start());
    Ok(())
}

fn order_backup_engage_callout(g: &Game<'_>, state: &Rc<RefCell<LfrState>>) -> Result<()> {
    let (backup_peds, suspects) = {
        let st = state.borrow();
        let sus = st
            .callout
            .as_ref()
            .map(|c| c.suspects.clone())
            .unwrap_or_default();
        (st.backup.peds.clone(), sus)
    };

    let Some(&first_suspect_h) = suspects.first() else {
        return Ok(());
    };
    let Some(target) = g.ped_from_handle(first_suspect_h) else {
        return Ok(());
    };

    for (idx, h) in backup_peds.iter().enumerate() {
        if let Some(officer) = g.ped_from_handle(*h) {
            let sus_h = suspects[idx % suspects.len()];
            let sus = g.ped_from_handle(sus_h).unwrap_or(target);
            let _ = officer.fight(&sus);
        }
    }
    Ok(())
}

fn dismiss_all_backup(g: &Game<'_>, state: &Rc<RefCell<LfrState>>, notify: bool) {
    let (squad, approach, peds, blips, vehicles) = {
        let mut st = state.borrow_mut();
        let b = &mut st.backup;
        b.en_route.clear();
        (
            b.squad.take(),
            b.approach_task.take(),
            core::mem::take(&mut b.peds),
            core::mem::take(&mut b.blips),
            core::mem::take(&mut b.vehicles),
        )
    };

    if let Some(id) = squad {
        g.cancel(id);
    }
    if let Some(id) = approach {
        g.cancel(id);
    }
    for b in blips {
        let _ = g.remove_blip(b);
    }
    for h in peds {
        if let Some(p) = g.ped_from_handle(h) {
            let _ = p.entity().delete();
        }
    }
    for h in vehicles {
        if let Some(v) = g.vehicle_from_handle(h) {
            let _ = v.entity().delete();
        }
    }

    if notify {
        let _ = g.notify("LFR: All backup units dismissed.");
    }
}

// -------------------------------------------------------------------------------------------------
// Helpers (Ground Z, no_std Trig & Heading)
// -------------------------------------------------------------------------------------------------

fn resolve_ground_z(g: &Game<'_>, x: f32, y: f32, fallback_z: f32) -> f32 {
    if let Some(z) = engine::ground_z(Vec3::new(x, y, fallback_z + 50.0)) {
        return z + 0.5;
    }
    if let Ok(Some(hit)) = g.raycast(
        Vec3::new(x, y, fallback_z + 80.0),
        Vec3::new(x, y, fallback_z - 80.0),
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

fn forward_2d(heading: f32) -> Vec3 {
    Vec3::new(-approx_sin(heading), approx_cos(heading), 0.0)
}

/// GTA heading (radians, 0 = +Y north, CCW positive) pointing from `from` toward `to`.
fn heading_toward(from: Vec3, to: Vec3) -> f32 {
    let dx = to.x - from.x;
    let dy = to.y - from.y;
    approx_atan2(-dx, dy)
}

fn approx_sin(mut x: f32) -> f32 {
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

fn approx_cos(x: f32) -> f32 {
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

// -------------------------------------------------------------------------------------------------
// In-Game Mod Menu (`MenuHandler`)
// -------------------------------------------------------------------------------------------------

struct LfrMenu {
    state: Rc<RefCell<LfrState>>,
}

impl LfrMenu {
    fn main_rows(&self) -> Vec<Row> {
        let st = self.state.borrow();
        let duty_str = if st.on_duty { "ON DUTY" } else { "OFF DUTY" };
        let stats_detail = format!(
            "Stops:{} Arrests:{} Calls:{}",
            st.stats.stops_conducted, st.stats.arrests_booked, st.stats.callouts_resolved
        );
        let stop_detail = if st.traffic_stop.is_some() { "ACTIVE" } else { "None" };
        let detain_detail = if st.detained.is_some() { "SUSPECT" } else { "None" };
        let call_detail = st
            .callout
            .as_ref()
            .map_or("Idle", |c| c.kind.dispatch_code());
        let backup_detail = if !st.backup.en_route.is_empty() {
            format!("{} (en route)", st.backup.peds.len())
        } else {
            format!("{} active", st.backup.peds.len())
        };

        vec![
            Row::action(format!("Shift Status: {duty_str}"))
                .detail(stats_detail)
                .description("Current Leonida First Response shift summary."),
            Row::toggle("On Duty", st.on_duty).description(
                "Go On Duty: suppresses wanted level, equips officer uniform & loadout, starts dispatch.",
            ),
            Row::submenu("Emergency Vehicles & Equipment").description(
                "Spawn Police, Sheriff, SWAT, Fire & EMS vehicles, pick Law Enforcement models, restock loadout.",
            ),
            Row::submenu("Traffic Stops")
                .detail(stop_detail)
                .description(
                    "Initiate traffic stops, run ID checks, issue warnings/citations, or detain driver.",
                ),
            Row::submenu("Detain & Arrest")
                .detail(detain_detail)
                .description("Detain nearest ped, escort suspect (Follow Me), and book arrests."),
            Row::submenu("Dispatch Callouts")
                .detail(call_detail)
                .description(
                    "Auto-dispatch toggle, request callout, GPS/Code 3 respond, and Code 4 clear.",
                ),
            Row::submenu("AI Police Backup")
                .detail(backup_detail)
                .description(
                    "Call Local Patrol or SWAT backup arriving in real police vehicles from 55–80 m away.",
                ),
        ]
    }

    fn patrol_equip_rows(&self, g: &Game<'_>) -> Vec<Row> {
        let (auto_equip, model_hash) = {
            let st = self.state.borrow();
            (st.auto_equip_officer_model, st.officer_model_hash)
        };
        let current_officer = officer_entry_by_hash(model_hash);
        let swapped = g.player_model_changed();
        vec![
            Row::submenu("Spawn Emergency Vehicles").description(
                "Police cruisers, interceptors, unmarked, Sheriff/Ranger, SWAT, Fire & Ambulance (no civilian cars).",
            ),
            Row::action("Restock Officer Loadout + Armor").description(
                "Refills service pistol, baton/melee, rifle/shotgun, full health & body armor.",
            ),
            Row::toggle("Auto-Equip Officer Model On Duty", auto_equip).description(
                "Automatically switches into your chosen Law Enforcement model on duty and restores off duty.",
            ),
            Row::submenu("Law Enforcement Models")
                .detail(current_officer.role)
                .description(format!(
                    "Pick a verified GTA VI Police, SWAT, Ranger, Corrections or EMS model (current: {}).",
                    current_officer.label
                )),
            Row::action("Restore Original Model")
                .detail(if swapped { "Swapped" } else { "Original" })
                .description("Switches back to your original player character (on foot only)."),
        ]
    }

    fn traffic_stop_rows(&self) -> Vec<Row> {
        let st = self.state.borrow();
        let active = st.traffic_stop.is_some();
        let status = if active { "ACTIVE" } else { "No stop" };
        vec![
            Row::action("Initiate Traffic Stop (Nearest Vehicle)")
                .detail(status)
                .description("Halts the nearest occupied civilian vehicle within 25 m and blips it."),
            Row::action("Run ID Check")
                .detail(if active { "Ready" } else { "-" })
                .description("Runs driver license, plate & Leonida warrant check via Dispatch."),
            Row::action("Issue Warning & Release")
                .detail(if active { "Ready" } else { "-" })
                .description("Gives a verbal warning and releases the driver cleanly."),
            Row::action("Issue Citation & Release")
                .detail(format!("{} issued", st.stats.citations_issued))
                .description("Issues a $185 traffic citation and releases the driver."),
            Row::action("Order Out & Detain Driver")
                .detail(if active { "Ready" } else { "-" })
                .description("Orders driver out of the vehicle and puts them in detained state."),
        ]
    }

    fn arrest_rows(&self) -> Vec<Row> {
        let st = self.state.borrow();
        let has_detained = st.detained.is_some();
        let escorting = st.detained.as_ref().is_some_and(|d| d.escorting);
        vec![
            Row::action("Detain Nearest Ped (10 m)")
                .detail(if has_detained { "1 detained" } else { "None" })
                .description("Disarms and detains the closest non-player ped within 10 m."),
            Row::toggle("Escort / Follow Me", escorting).description(
                "Detained suspect walks behind you on foot and rides in your patrol vehicle.",
            ),
            Row::action("Book / Complete Arrest")
                .detail(format!("{} booked", st.stats.arrests_booked))
                .description("Completes the arrest, removes suspect cleanly, and logs shift credit."),
            Row::action("Release Detained Suspect")
                .detail(if has_detained { "Active" } else { "-" })
                .description("Releases the currently detained suspect to wander away."),
        ]
    }

    fn callout_rows(&self) -> Vec<Row> {
        let st = self.state.borrow();
        let active_name = st
            .callout
            .as_ref()
            .map_or("None".to_string(), |c| c.kind.title().to_string());
        vec![
            Row::toggle("Auto-Dispatch (every ~90s)", st.auto_dispatch)
                .description("Automatically dispatches random Leonida callouts while On Duty."),
            Row::action("Request Callout Now")
                .detail(active_name)
                .description(
                    "Immediately dispatches an active callout with verified human suspects 85–155 m away.",
                ),
            Row::action("Accept / Respond (Set GPS Waypoint)")
                .description("Sets your map GPS waypoint to the active callout location."),
            Row::action("Respond Code 3 (Teleport to Scene)")
                .description("Teleports you on foot ~20 m from the active callout scene."),
            Row::action("Code 4 (Complete / Clear Callout)")
                .detail(format!("{} resolved", st.stats.callouts_resolved))
                .description("Marks the current callout Code 4 and clears callout suspects/blips."),
        ]
    }

    fn backup_rows(&self) -> Vec<Row> {
        let count = self.state.borrow().backup.peds.len();
        vec![
            Row::action("Call Local Patrol Unit (2 Officers)")
                .detail(format!("{count}/{MAX_BACKUP_OFFICERS}"))
                .description(
                    "Dispatches 2 armed Police Officers in a real police cruiser arriving from 55–80 m away.",
                ),
            Row::action("Call Tactical / SWAT Unit (2 Officers)")
                .detail(format!("{count}/{MAX_BACKUP_OFFICERS}"))
                .description(
                    "Dispatches 2 Armored SWAT Officers in a tactical/police unit arriving from 55–80 m away.",
                ),
            Row::action("Order Backup to Engage Callout")
                .description("Orders all active backup officers to engage live callout suspects."),
            Row::action("Dismiss All Backup")
                .description("Cleanly deletes all spawned backup officers, patrol cars, and blips."),
        ]
    }

    fn emergency_vehicle_rows(&self) -> Vec<Row> {
        let st = self.state.borrow();
        if st.filtered_emergency_vehicles.is_empty() {
            return vec![Row::action("No matching emergency vehicles found")];
        }
        st.filtered_emergency_vehicles
            .iter()
            .map(|e| {
                Row::action(e.vm.label())
                    .detail(e.category.tag())
                    .description("Select to stream and deploy this emergency vehicle ahead of you.")
            })
            .collect()
    }

    fn officer_model_rows(&self) -> Vec<Row> {
        let selected_hash = self.state.borrow().officer_model_hash;
        OFFICER_MODELS
            .iter()
            .map(|e| {
                let detail = if e.hash == selected_hash {
                    format!("{} *", e.role)
                } else {
                    e.role.to_string()
                };
                Row::action(e.label)
                    .detail(detail)
                    .description("Select to equip this Law Enforcement model & save as your On-Duty uniform.")
            })
            .collect()
    }

    fn refresh_current_page(&self, g: &Game<'_>, menu: &mut Menu) {
        let Some(id) = menu.page().map(|p| p.id) else {
            return;
        };
        let rows = match id {
            PAGE_MAIN => self.main_rows(),
            PAGE_PATROL_EQUIP => self.patrol_equip_rows(g),
            PAGE_OFFICER_MODELS => self.officer_model_rows(),
            PAGE_TRAFFIC_STOP => self.traffic_stop_rows(),
            PAGE_ARREST => self.arrest_rows(),
            PAGE_CALLOUTS => self.callout_rows(),
            PAGE_BACKUP => self.backup_rows(),
            _ => return,
        };
        if let Some(p) = menu.page_mut() {
            p.set_rows(rows);
        }
    }
}

impl MenuHandler for LfrMenu {
    fn open(&mut self, g: &Game<'_>) -> Result<Page> {
        ensure_settings_loaded(g, &self.state);
        Ok(Page::new(
            PAGE_MAIN,
            "Leonida First Response v0.2",
            self.main_rows(),
        ))
    }

    fn event(&mut self, g: &Game<'_>, menu: &mut Menu, event: Event) -> Result<()> {
        match event {
            Event::Toggled { page, row, on } => {
                match (page, row) {
                    (PAGE_MAIN, 1) => {
                        set_duty(g, &self.state, on)?;
                    }
                    (PAGE_PATROL_EQUIP, 2) => {
                        self.state.borrow_mut().auto_equip_officer_model = on;
                        save_officer_settings(g, &self.state);
                        let _ = g.notify(if on {
                            "LFR: Auto-Equip Officer Model On Duty ENABLED."
                        } else {
                            "LFR: Auto-Equip Officer Model On Duty DISABLED."
                        });
                    }
                    (PAGE_ARREST, 1) => {
                        toggle_escort(g, &self.state, on)?;
                    }
                    (PAGE_CALLOUTS, 0) => {
                        let mut st = self.state.borrow_mut();
                        st.auto_dispatch = on;
                        if on {
                            st.next_dispatch_ms =
                                g.now_ms().saturating_add(AUTO_DISPATCH_INTERVAL_MS);
                        }
                        drop(st);
                        let _ = g.notify(if on {
                            "LFR: Auto-Dispatch ENABLED (~90s interval)."
                        } else {
                            "LFR: Auto-Dispatch PAUSED."
                        });
                    }
                    _ => {}
                }
                self.refresh_current_page(g, menu);
            }
            Event::Selected { page, row } => match (page, row) {
                // Main page
                (PAGE_MAIN, 0) => {
                    let st = self.state.borrow();
                    let _ = g.notify(&format!(
                        "LFR Shift: {} stops, {} citations, {} arrests, {} callouts.",
                        st.stats.stops_conducted,
                        st.stats.citations_issued,
                        st.stats.arrests_booked,
                        st.stats.callouts_resolved
                    ));
                }
                (PAGE_MAIN, 2) => {
                    menu.push(Page::new(
                        PAGE_PATROL_EQUIP,
                        "Emergency Vehicles & Equipment",
                        self.patrol_equip_rows(g),
                    ));
                }
                (PAGE_MAIN, 3) => {
                    menu.push(Page::new(
                        PAGE_TRAFFIC_STOP,
                        "Traffic Stops",
                        self.traffic_stop_rows(),
                    ));
                }
                (PAGE_MAIN, 4) => {
                    menu.push(Page::new(
                        PAGE_ARREST,
                        "Detain & Arrest",
                        self.arrest_rows(),
                    ));
                }
                (PAGE_MAIN, 5) => {
                    menu.push(Page::new(
                        PAGE_CALLOUTS,
                        "Dispatch Callouts",
                        self.callout_rows(),
                    ));
                }
                (PAGE_MAIN, 6) => {
                    menu.push(Page::new(
                        PAGE_BACKUP,
                        "AI Police Backup",
                        self.backup_rows(),
                    ));
                }

                // Emergency Vehicles & Equipment
                (PAGE_PATROL_EQUIP, 0) => {
                    let list = discover_emergency_vehicles(g);
                    viper::log!("LFR: Discovered {} emergency vehicles in catalog", list.len());
                    {
                        let mut st = self.state.borrow_mut();
                        st.filtered_emergency_vehicles = list.clone();
                        st.emergency_vehicles = list;
                    }
                    menu.push(
                        Page::new(
                            PAGE_EMERGENCY_VEHICLES,
                            "Emergency Vehicles",
                            self.emergency_vehicle_rows(),
                        )
                        .with_search(),
                    );
                }
                (PAGE_PATROL_EQUIP, 1) => {
                    grant_officer_loadout(g)?;
                    let _ = g.notify("LFR: Officer loadout & body armor restocked.");
                }
                (PAGE_PATROL_EQUIP, 3) => {
                    menu.push(Page::new(
                        PAGE_OFFICER_MODELS,
                        "Law Enforcement Models",
                        self.officer_model_rows(),
                    ));
                }
                (PAGE_PATROL_EQUIP, 4) => {
                    match g.restore_player_model() {
                        Ok(()) => {
                            let _ = g.notify("LFR: Restored original character model.");
                        }
                        Err(_) => {
                            let _ = g.notify(
                                "LFR: Already using original model (or exit vehicle first).",
                            );
                        }
                    }
                    self.refresh_current_page(g, menu);
                }

                // Emergency Vehicle Picker
                (PAGE_EMERGENCY_VEHICLES, r) => {
                    let chosen = self
                        .state
                        .borrow()
                        .filtered_emergency_vehicles
                        .get(r)
                        .cloned();
                    if let Some(entry) = chosen {
                        spawn_emergency_vehicle_async(g, entry.vm.model, entry.vm.label())?;
                    }
                }

                // Law Enforcement Models Picker
                (PAGE_OFFICER_MODELS, r) => {
                    if let Some(&entry) = OFFICER_MODELS.get(r) {
                        self.state.borrow_mut().officer_model_hash = entry.hash;
                        save_officer_settings(g, &self.state);
                        swap_player_model_async(
                            g,
                            self.state.clone(),
                            Model::from_hash(entry.hash),
                            entry.label.to_string(),
                            false,
                        )?;
                        self.refresh_current_page(g, menu);
                    }
                }

                // Traffic Stops
                (PAGE_TRAFFIC_STOP, 0) => {
                    initiate_traffic_stop(g, &self.state)?;
                    self.refresh_current_page(g, menu);
                }
                (PAGE_TRAFFIC_STOP, 1) => {
                    run_traffic_stop_id_check(g, &self.state)?;
                    self.refresh_current_page(g, menu);
                }
                (PAGE_TRAFFIC_STOP, 2) => {
                    release_traffic_stop(g, &self.state, false)?;
                    self.refresh_current_page(g, menu);
                }
                (PAGE_TRAFFIC_STOP, 3) => {
                    release_traffic_stop(g, &self.state, true)?;
                    self.refresh_current_page(g, menu);
                }
                (PAGE_TRAFFIC_STOP, 4) => {
                    order_out_and_detain_driver(g, &self.state)?;
                    self.refresh_current_page(g, menu);
                }

                // Detain & Arrest
                (PAGE_ARREST, 0) => {
                    detain_nearest_ped(g, &self.state)?;
                    self.refresh_current_page(g, menu);
                }
                (PAGE_ARREST, 2) => {
                    book_detained_suspect(g, &self.state)?;
                    self.refresh_current_page(g, menu);
                }
                (PAGE_ARREST, 3) => {
                    clear_detained(g, &self.state, true);
                    let _ = g.notify("LFR: Detained suspect released.");
                    self.refresh_current_page(g, menu);
                }

                // Dispatch Callouts
                (PAGE_CALLOUTS, 1) => {
                    start_random_callout(g, &self.state)?;
                    self.refresh_current_page(g, menu);
                }
                (PAGE_CALLOUTS, 2) => {
                    respond_callout_waypoint(g, &self.state)?;
                }
                (PAGE_CALLOUTS, 3) => {
                    respond_callout_teleport(g, &self.state)?;
                }
                (PAGE_CALLOUTS, 4) => {
                    if self.state.borrow().callout.is_some() {
                        clear_callout(g, &self.state, true);
                    } else {
                        let _ = g.notify("LFR: No active callout to clear.");
                    }
                    self.refresh_current_page(g, menu);
                }

                // AI Police Backup
                (PAGE_BACKUP, 0) => {
                    call_backup_unit(g, &self.state, false)?;
                    self.refresh_current_page(g, menu);
                }
                (PAGE_BACKUP, 1) => {
                    call_backup_unit(g, &self.state, true)?;
                    self.refresh_current_page(g, menu);
                }
                (PAGE_BACKUP, 2) => {
                    order_backup_engage_callout(g, &self.state)?;
                    let _ = g.notify("LFR: Backup ordered to engage callout suspects.");
                }
                (PAGE_BACKUP, 3) => {
                    dismiss_all_backup(g, &self.state, true);
                    self.refresh_current_page(g, menu);
                }

                _ => {}
            },
            Event::Search {
                page: PAGE_EMERGENCY_VEHICLES,
                text,
            } => {
                {
                    let mut st = self.state.borrow_mut();
                    let vms: Vec<VehicleModel> =
                        st.emergency_vehicles.iter().map(|e| e.vm.clone()).collect();
                    let found_models: Vec<Model> = catalog::search(&vms, &text)
                        .into_iter()
                        .map(|v| v.model)
                        .collect();
                    let matches: Vec<EmergencyVehicleEntry> = found_models
                        .into_iter()
                        .filter_map(|m| {
                            st.emergency_vehicles
                                .iter()
                                .find(|e| e.vm.model == m)
                                .cloned()
                        })
                        .collect();
                    st.filtered_emergency_vehicles = matches;
                }
                let rows = self.emergency_vehicle_rows();
                if let Some(p) = menu.page_mut() {
                    p.set_rows(rows);
                }
            }
            _ => {}
        }
        Ok(())
    }
}
