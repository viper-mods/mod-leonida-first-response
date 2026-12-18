//! The one LFR menu: law enforcement sections, 3-stage siren controller, station & career,
//! prisoner transport / court docket, Call 911, and feature switches.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use viper::catalog::{self, VehicleModel};
use viper::menu::{Event, Menu, MenuHandler, Page, Row};
use viper::{Game, Model, Result};

use crate::backup::MAX_BACKUP_OFFICERS;
use crate::call911::CallTarget;
use crate::callouts::CalloutKind;
use crate::career;
use crate::duty::{officer_entry_by_hash, AUTO_DISPATCH_INTERVAL_MS, OFFICER_MODELS};
use crate::siren::SirenStage;
use crate::util::{discover_emergency_vehicles, EmergencyVehicleEntry};
use crate::{arrest, backup, call911, callouts, duty, siren, traffic, Shared};

const PAGE_MAIN: u32 = 0;
const PAGE_PATROL_EQUIP: u32 = 1;
const PAGE_EMERGENCY_VEHICLES: u32 = 2;
const PAGE_OFFICER_MODELS: u32 = 3;
const PAGE_TRAFFIC_STOP: u32 = 4;
const PAGE_ARREST: u32 = 5;
const PAGE_CALLOUTS: u32 = 6;
const PAGE_BACKUP: u32 = 7;
const PAGE_CALL_911: u32 = 8;
const PAGE_FEATURES: u32 = 9;
const PAGE_SIREN: u32 = 10;
const PAGE_CAREER: u32 = 11;
const PAGE_DOCKET: u32 = 12;
const PAGE_STATIONS: u32 = 13;
const PAGE_BODYCAM: u32 = 14;

const MENU_REFRESH_MS: u64 = 400;

/// What a main-page row opens. The main page shows only the sections that are switched on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MainItem {
    Shift,
    OnDuty,
    Siren,
    Bodycam,
    Career,
    Equipment,
    Traffic,
    Arrest,
    Callouts,
    Backup,
    Call911,
    Features,
}

pub struct LfrMenu {
    state: Shared,
    last_refresh_ms: u64,
}

impl LfrMenu {
    pub fn new(state: Shared) -> Self {
        Self { state, last_refresh_ms: 0 }
    }

    fn main_items(&self) -> Vec<MainItem> {
        let st = self.state.borrow();
        let mut items = Vec::new();
        if st.duty_enabled {
            items.extend([
                MainItem::Shift,
                MainItem::OnDuty,
                MainItem::Siren,
                MainItem::Bodycam,
                MainItem::Career,
                MainItem::Equipment,
                MainItem::Traffic,
                MainItem::Arrest,
                MainItem::Callouts,
                MainItem::Backup,
            ]);
        }
        if st.call911_enabled {
            items.push(MainItem::Call911);
        }
        items.push(MainItem::Features);
        items
    }

    fn main_rows(&self) -> Vec<Row> {
        let items = self.main_items();
        let st = self.state.borrow();
        let station = st.active_station();
        items
            .into_iter()
            .map(|item| match item {
                MainItem::Shift => Row::action(format!(
                    "{} ({}) — {}",
                    station.agency_tag,
                    station.callsign,
                    if st.on_duty { "10-8 ON DUTY" } else { "10-7 OFF DUTY" }
                ))
                .detail(format!("{} | Rep {}", st.career.rank(), st.career.reputation))
                .description(format!(
                    "Active station: {}. Shift — Stops:{} Arrests:{} Calls:{}.",
                    station.name,
                    st.stats.stops_conducted,
                    st.stats.arrests_booked,
                    st.stats.callouts_resolved
                )),
                MainItem::OnDuty => Row::toggle("On Duty (10-8 / 10-7)", st.on_duty).description(
                    "Go On Duty: suppresses wanted level, equips officer uniform & loadout, starts siren & dispatch.",
                ),
                MainItem::Siren => Row::submenu("Lighting & Siren Control")
                    .detail(match st.siren.stage {
                        SirenStage::Off => String::from("Stage 0 (Off)"),
                        SirenStage::Stage1LightsOnly => String::from("Stage 1 (Silent)"),
                        SirenStage::Stage2Wail => format!("Stage 2 ({})", st.siren.tone.label()),
                        SirenStage::Stage3Code3 => format!("Stage 3 ({})", st.siren.tone.label()),
                    })
                    .description(
                        "3-stage emergency lightbar & siren slide-switch, Wail/Yelp/Priority tones, airhorn & horn-over-siren.",
                    ),
                MainItem::Bodycam => Row::submenu("Bodycam")
                    .detail(if !st.bodycam.enabled {
                        "Off"
                    } else if st.bodycam.duty_only && !st.on_duty {
                        "Standby"
                    } else {
                        "REC"
                    })
                    .description(
                        "Police body camera mode: camera-feed look, REC / BODY CAM / date-time / unit ID overlay, optional chest mount.",
                    ),
                MainItem::Career => Row::submenu("Patrol Station, Career & Docket")
                    .detail(format!("{} | {} case(s)", station.agency_tag, st.docket.cases.len()))
                    .description(
                        "Choose your Leonida patrol station/agency, inspect Officer Career & Reputation, and view the Court Docket.",
                    ),
                MainItem::Equipment => Row::submenu("Emergency Vehicles & Equipment").description(
                    "Spawn Police, Sheriff, SWAT, Fire & EMS vehicles, pick Law Enforcement models, restock loadout.",
                ),
                MainItem::Traffic => Row::submenu("Traffic Stops")
                    .detail(if st.traffic_stop.is_some() { "ACTIVE" } else { "None" })
                    .description(
                        "Initiate traffic stops, run 10-28/10-29 ID checks, and make scored Warning / Citation / Arrest decisions.",
                    ),
                MainItem::Arrest => Row::submenu("Detain, Transport & Booking")
                    .detail(if st.detained.is_some() {
                        if st.detained.as_ref().is_some_and(|d| d.transport.is_some()) {
                            "TRANSPORT EN ROUTE"
                        } else {
                            "10-15 IN CUSTODY"
                        }
                    } else {
                        "None"
                    })
                    .description(
                        "Detain suspects, drive to nearest precinct booking drop-off, or call a Prisoner Transport Unit.",
                    ),
                MainItem::Callouts => Row::submenu("10-Code Radio Dispatch")
                    .detail(st.callout.as_ref().map_or("Idle", |c| c.kind.dispatch_code()))
                    .description(
                        "Auto-dispatch toggle, 10-31 / 10-50 / 10-80 / 10-29 / 10-99 callouts, GPS/Code 3 respond, and Code 4 clear.",
                    ),
                MainItem::Backup => Row::submenu("AI Police Backup")
                    .detail(if st.backup.en_route_count() > 0 {
                        format!("{} (en route)", st.backup.peds.len())
                    } else {
                        format!("{} active", st.backup.peds.len())
                    })
                    .description(
                        "Call Local Patrol or SWAT backup arriving in real police vehicles from 55–80 m away.",
                    ),
                MainItem::Call911 => Row::submenu("Call 911")
                    .detail(if st.call911.units.is_empty() {
                        st.call_key.clone()
                    } else {
                        format!("{} unit(s)", st.call911.units.len())
                    })
                    .description(format!(
                        "Dial 911 as a civilian: police come to you or your map waypoint. On duty, {} calls backup.",
                        st.call_key
                    )),
                MainItem::Features => Row::submenu("Features").description(
                    "Switch the Law Enforcement and Call 911 parts of LFR on or off.",
                ),
            })
            .collect()
    }

    fn siren_rows(&self, g: &Game<'_>) -> Vec<Row> {
        let st = self.state.borrow();
        let now = g.now_ms();
        let stage = st.siren.stage;
        vec![
            Row::action("Slide-Switch Status")
                .detail(st.siren.slide_switch_text(now))
                .description("Select to step the 3-position slide switch upward (0 -> 1 -> 2 -> 3 -> 0)."),
            Row::action("Stage 0 — Lights & Siren Off")
                .detail(if stage == SirenStage::Off { "ACTIVE" } else { "" })
                .description("Turns emergency lightbar and siren audio completely off."),
            Row::action("Stage 1 — Lights Only (Silent Approach)")
                .detail(if stage == SirenStage::Stage1LightsOnly { "ACTIVE" } else { "" })
                .description("Activates emergency lightbar with muted siren audio for silent approach & traffic stops."),
            Row::action("Stage 2 — Lights + Primary Siren (Wail)")
                .detail(if stage == SirenStage::Stage2Wail { "ACTIVE" } else { "" })
                .description("Primary emergency lighting pattern with audible Wail siren and traffic awareness."),
            Row::action("Stage 3 — Full Code-3 Pattern + Yield Clearing")
                .detail(if stage == SirenStage::Stage3Code3 { "ACTIVE" } else { "" })
                .description("Fast-flash Code-3 pattern, Yelp/Priority tone, enhanced reflections, and faster NPC traffic pull-over."),
            Row::action("Cycle Siren Tone (Wail / Yelp / Priority)")
                .detail(st.siren.tone.label())
                .description("Manually switch active siren tone between Wail, Yelp, and Priority."),
            Row::action("Airhorn Tap (Horn-Over-Siren)")
                .detail("300 ms")
                .description("Fires a crisp airhorn burst that cleanly cuts over an active siren (also works holding vehicle horn)."),
            Row::action("Manual Siren Wind-Up Chirp")
                .detail("460 ms")
                .description("Short manual siren wind-up burst to clear an intersection or warn traffic."),
            Row::toggle("Slide-Switch Status HUD Indicator", st.siren.hud_enabled).description(
                "Shows the compact [0/1/2/3] slide-switch status indicator on stage/tone changes.",
            ),
            Row::toggle("Stage 3 Traffic Pull-Over Clearing Boost", st.siren.yield_boost_enabled)
                .description(
                    "Actively nudges civilian traffic ahead to brake and pull aside while running Stage 3 Code-3.",
                ),
        ]
    }

    fn bodycam_rows(&self) -> Vec<Row> {
        let st = self.state.borrow();
        let bc = &st.bodycam;
        let station = st.active_station();
        vec![
            Row::toggle("Bodycam Mode", bc.enabled).description(
                "Records like a police body camera: blinking REC dot, BODY CAM label, game date & time, and your unit ID.",
            ),
            Row::action("Camera")
                .detail(bc.mount.label())
                .description(
                    "Your camera keeps the game camera. Chest mount rides on your chest and looks where you face (switch back to aim).",
                ),
            Row::toggle("Camera-Feed Look", bc.filter)
                .description("Slight fisheye, lens fringes, vignette and grain over the picture."),
            Row::toggle("Only While On Duty", bc.duty_only)
                .description("Record only while you are On Duty (10-8); otherwise whenever Bodycam Mode is on."),
            Row::action("Officer / Unit ID")
                .detail(if bc.badge == 0 {
                    format!("{} {}", station.agency_tag, station.callsign)
                } else {
                    format!("{} {} ID {:04}", station.agency_tag, station.callsign, bc.badge)
                })
                .description("Your station's callsign and your badge number. Select for a new badge number."),
        ]
    }

    fn career_rows(&self) -> Vec<Row> {
        let st = self.state.borrow();
        let station = st.active_station();
        let c = &st.career;
        vec![
            Row::submenu("Select Patrol Station / Agency")
                .detail(format!("{} ({})", station.agency_tag, station.callsign))
                .description(format!(
                    "Current assignment: {} — {}. Pick from 4 Leonida agencies.",
                    station.name, station.district
                )),
            Row::action("Report to Active Precinct (Travel / GPS)")
                .detail(station.district)
                .description("On foot: travel to your precinct. In a vehicle: sets GPS route to your precinct."),
            Row::action(format!("Officer Rank: {}", c.rank()))
                .detail(format!("Rep {} ({})", c.reputation, c.standing()))
                .description("Persisted career rank & department standing earned from stops, bookings, court rulings & callouts."),
            Row::action("Stop Decisions & Bookings")
                .detail(format!(
                    "{}% acc | {} booked",
                    c.accuracy_percent(),
                    c.bookings_completed
                ))
                .description(format!(
                    "Good calls: {} | Bad calls: {} | Warnings: {} | Citations: {} | Callouts: {}.",
                    c.stops_good, c.stops_bad, c.warnings_issued, c.citations_issued, c.callouts_resolved
                )),
            Row::action("Court Record")
                .detail(format!("{} conv / {} dism", c.convictions, c.dismissals))
                .description("Resolved convictions vs dismissed cases from your precinct bookings."),
            Row::submenu("View Court Docket")
                .detail(format!(
                    "{} pending / {} total",
                    st.docket.pending_count(),
                    st.docket.cases.len()
                ))
                .description("Inspect pending and resolved court rulings for suspects you booked into custody."),
        ]
    }

    fn station_rows(&self) -> Vec<Row> {
        let cur = self.state.borrow().station_idx;
        career::STATIONS
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let detail = if i == cur {
                    format!("{} * ACTIVE", s.callsign)
                } else {
                    s.callsign.to_string()
                };
                Row::action(s.name)
                    .detail(detail)
                    .description(format!(
                        "{} — District: {} (saved across sessions).",
                        s.agency_tag, s.district
                    ))
            })
            .collect()
    }

    fn docket_rows(&self) -> Vec<Row> {
        let st = self.state.borrow();
        if st.docket.cases.is_empty() {
            return vec![Row::action("Court Docket Empty")
                .detail("0 cases")
                .description("Book a detained suspect at a precinct or via Prisoner Transport to log cases here.")];
        }
        st.docket
            .cases
            .iter()
            .rev()
            .map(|c| {
                let detail = match c.outcome {
                    None => String::from("PENDING"),
                    Some(o) => o.label().to_string(),
                };
                Row::action(format!("Case #{} — {}", c.id, c.suspect))
                    .detail(detail)
                    .description(format!(
                        "Agency: {} | Charge: {}",
                        c.agency,
                        c.charge.label()
                    ))
            })
            .collect()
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
        let ready = if active { "Ready" } else { "-" };
        vec![
            Row::action("Initiate Traffic Stop (Nearest Vehicle)")
                .detail(if active { "ACTIVE" } else { "No stop" })
                .description("Halts the nearest occupied civilian vehicle within 25 m and blips it."),
            Row::action("Run 10-28 / 10-29 ID & Warrant Check")
                .detail(ready)
                .description("Runs driver license, plate & Leonida warrant check via Dispatch."),
            Row::action("Issue Warning & Release (Scored)")
                .detail(ready)
                .description("Gives a verbal warning and scores your stop decision against the driver's record."),
            Row::action("Issue Citation & Release (Scored)")
                .detail(format!("{} issued", st.stats.citations_issued))
                .description("Issues a $185 citation and scores your stop decision against the driver's record."),
            Row::action("Order Out & Detain Driver (10-15, Scored)")
                .detail(ready)
                .description("Orders driver out, scores the arrest decision, and places them into custody for booking."),
        ]
    }

    fn arrest_rows(&self) -> Vec<Row> {
        let st = self.state.borrow();
        let has_detained = st.detained.is_some();
        let escorting = st.detained.as_ref().is_some_and(|d| d.escorting);
        let transport_active = st
            .detained
            .as_ref()
            .is_some_and(|d| d.transport.is_some());
        let station_tag = st
            .detained
            .as_ref()
            .map(|d| career::station_by_index(d.booking_station_idx).agency_tag)
            .unwrap_or("-");
        vec![
            Row::action("Detain Nearest Ped (10 m)")
                .detail(if has_detained { "10-15 active" } else { "None" })
                .description("Disarms and detains the closest non-player ped within 10 m and blips nearest precinct."),
            Row::toggle("Escort / Load Into Cruiser", escorting).description(
                "Detained suspect follows you on foot and boards your patrol vehicle so you can drive them to booking.",
            ),
            Row::action("Set GPS to Nearest Precinct Booking")
                .detail(station_tag)
                .description("Sets GPS route to the nearest precinct drop-off (auto-books within 45 m!)."),
            Row::action("Call Prisoner Transport Unit")
                .detail(if transport_active {
                    "EN ROUTE"
                } else if has_detained {
                    "Ready"
                } else {
                    "-"
                })
                .description("Dispatches an AI Prisoner Transport cruiser to pick up and book your suspect."),
            Row::action("Complete Precinct Booking (10-15)")
                .detail(format!("{} booked", st.stats.arrests_booked))
                .description("Completes booking immediately, logs the case to the Court Docket, and awards career reputation."),
            Row::submenu("View Court Docket")
                .detail(format!("{} pending", st.docket.pending_count()))
                .description("Check pending & resolved court outcomes for your booked suspects."),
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
            .map_or("None".to_string(), |c| c.kind.dispatch_code().to_string());
        vec![
            Row::toggle("Auto-Dispatch (every ~90s)", st.auto_dispatch)
                .description("Automatically dispatches random 10-code Leonida callouts while On Duty."),
            Row::action("Request Random 10-Code Callout")
                .detail(active_name)
                .description("Immediately dispatches a random 10-31, 10-50, 10-80, 10-29, or 10-99 callout."),
            Row::action("Dispatch 10-31: Crime in Progress / Assault")
                .detail("10-31")
                .description("Violent suspect attacking a civilian nearby."),
            Row::action("Dispatch 10-50: Collision / Felony Hit-and-Run")
                .detail("10-50")
                .description("Reckless driver fleeing the scene of a collision."),
            Row::action("Dispatch 10-80: High-Speed Vehicle Pursuit")
                .detail("10-80")
                .description("Stolen vehicle fleeing at high speed — intercept and terminate pursuit."),
            Row::action("Dispatch 10-99: Officer Needs Assistance")
                .detail("10-99")
                .description("Armed suspects firing weapons — Code 3 response requested."),
            Row::action("Accept / Respond (Set GPS Waypoint)")
                .description("Sets your map GPS waypoint to the active callout location."),
            Row::action("Respond Code 3 (Teleport to Scene)")
                .description("Teleports you on foot ~20 m from the active callout scene."),
            Row::action("Code 4 (Complete / Clear Callout)")
                .detail(format!("{} resolved", st.stats.callouts_resolved))
                .description("Marks the current callout Code 4, awards career reputation, and clears suspects/blips."),
        ]
    }

    fn backup_rows(&self) -> Vec<Row> {
        let count = self.state.borrow().backup.peds.len();
        vec![
            Row::action("Call Local Patrol Unit (2 Officers)")
                .detail(format!("{count}/{MAX_BACKUP_OFFICERS}"))
                .description(format!(
                    "Dispatches 2 armed Police Officers in a real police cruiser arriving from 55–80 m away (also {} on duty).",
                    self.state.borrow().call_key
                )),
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

    fn call_911_rows(&self) -> Vec<Row> {
        let st = self.state.borrow();
        let cfg = st.call911.config;
        let units = st.call911.units.len();
        let on_duty = st.on_duty && st.duty_enabled;
        vec![
            Row::action(st.call911.machine.status_label())
                .detail(if units > 0 { format!("{units} unit(s)") } else { String::from("Ready") })
                .description("Live 911 dispatch status."),
            Row::action("Dial 911 (My Location)")
                .detail(if on_duty { format!("{}: Backup", st.call_key) } else { st.call_key.clone() })
                .description(
                    "A patrol car drives to you (you never get wanted stars for calling). On duty this radios for a Local Patrol backup unit.",
                ),
            Row::action("Dial 911 (Map Waypoint)")
                .detail(format!("GPS / {0} {0}", st.call_key))
                .description(format!(
                    "Send a patrol car to your map waypoint (or press {} twice). Lure police away while you slip off.",
                    st.call_key
                )),
            Row::action("Dismiss Active Dispatch")
                .detail(if units > 0 { "Active" } else { "None" })
                .description("Cancel the 911 call and remove its units."),
            Row::action("Units Per Call")
                .detail(cfg.units_label())
                .description("Number of police cruisers and officers sent per 911 call."),
            Row::action("Call Cooldown")
                .detail(cfg.cooldown_label())
                .description("Minimum time between 911 calls."),
        ]
    }

    fn feature_rows(&self) -> Vec<Row> {
        let st = self.state.borrow();
        vec![
            Row::toggle("Law Enforcement", st.duty_enabled).description(
                "On Duty, 3-stage lights/siren, patrol stations, traffic stops, arrests, callouts and backup.",
            ),
            Row::toggle("Call 911", st.call911_enabled)
                .description(format!("Civilian 911 calls ({} off duty): police to you or your waypoint.", st.call_key)),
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
            PAGE_SIREN => self.siren_rows(g),
            PAGE_BODYCAM => self.bodycam_rows(),
            PAGE_CAREER => self.career_rows(),
            PAGE_STATIONS => self.station_rows(),
            PAGE_DOCKET => self.docket_rows(),
            PAGE_PATROL_EQUIP => self.patrol_equip_rows(g),
            PAGE_OFFICER_MODELS => self.officer_model_rows(),
            PAGE_TRAFFIC_STOP => self.traffic_stop_rows(),
            PAGE_ARREST => self.arrest_rows(),
            PAGE_CALLOUTS => self.callout_rows(),
            PAGE_BACKUP => self.backup_rows(),
            PAGE_CALL_911 => self.call_911_rows(),
            PAGE_FEATURES => self.feature_rows(),
            _ => return,
        };
        if let Some(p) = menu.page_mut() {
            p.set_rows(rows);
        }
    }

    fn open_main_item(&self, g: &Game<'_>, menu: &mut Menu, item: MainItem) {
        match item {
            MainItem::Shift => {
                let st = self.state.borrow();
                let station = st.active_station();
                let _ = g.notify(&format!(
                    "{} {} ({} | Rep {}): {} stops, {} citations, {} arrests, {} callouts.",
                    station.agency_tag,
                    station.callsign,
                    st.career.rank(),
                    st.career.reputation,
                    st.stats.stops_conducted,
                    st.stats.citations_issued,
                    st.stats.arrests_booked,
                    st.stats.callouts_resolved
                ));
            }
            MainItem::OnDuty => {}
            MainItem::Siren => menu.push(Page::new(
                PAGE_SIREN,
                "Lighting & Siren Control",
                self.siren_rows(g),
            )),
            MainItem::Bodycam => menu.push(Page::new(PAGE_BODYCAM, "Bodycam", self.bodycam_rows())),
            MainItem::Career => menu.push(Page::new(
                PAGE_CAREER,
                "Station, Career & Docket",
                self.career_rows(),
            )),
            MainItem::Equipment => menu.push(Page::new(
                PAGE_PATROL_EQUIP,
                "Vehicles & Equipment",
                self.patrol_equip_rows(g),
            )),
            MainItem::Traffic => menu.push(Page::new(
                PAGE_TRAFFIC_STOP,
                "Traffic Stops",
                self.traffic_stop_rows(),
            )),
            MainItem::Arrest => menu.push(Page::new(
                PAGE_ARREST,
                "Detain, Transport & Booking",
                self.arrest_rows(),
            )),
            MainItem::Callouts => menu.push(Page::new(
                PAGE_CALLOUTS,
                "10-Code Radio Dispatch",
                self.callout_rows(),
            )),
            MainItem::Backup => menu.push(Page::new(
                PAGE_BACKUP,
                "AI Police Backup",
                self.backup_rows(),
            )),
            MainItem::Call911 => menu.push(Page::new(
                PAGE_CALL_911,
                "Call 911",
                self.call_911_rows(),
            )),
            MainItem::Features => menu.push(Page::new(
                PAGE_FEATURES,
                "Features",
                self.feature_rows(),
            )),
        }
    }

    fn on_toggled(&mut self, g: &Game<'_>, page: u32, row: usize, on: bool) -> Result<()> {
        let st = &self.state;
        match (page, row) {
            (PAGE_MAIN, r) if self.main_items().get(r) == Some(&MainItem::OnDuty) => {
                duty::set_duty(g, st, on)?;
            }
            (PAGE_SIREN, 8) => {
                st.borrow_mut().siren.hud_enabled = on;
                crate::save_settings(g, st);
                let _ = g.notify(if on {
                    "LFR: Siren Slide-Switch HUD Indicator ENABLED."
                } else {
                    "LFR: Siren Slide-Switch HUD Indicator HIDDEN."
                });
            }
            (PAGE_SIREN, 9) => {
                st.borrow_mut().siren.yield_boost_enabled = on;
                crate::save_settings(g, st);
                let _ = g.notify(if on {
                    "LFR: Stage 3 Code-3 Traffic Pull-Over Boost ENABLED."
                } else {
                    "LFR: Stage 3 Code-3 Traffic Pull-Over Boost DISABLED."
                });
            }
            (PAGE_BODYCAM, 0) => crate::bodycam::set_enabled(g, st, on),
            (PAGE_BODYCAM, 2) => {
                st.borrow_mut().bodycam.filter = on;
                crate::save_settings(g, st);
            }
            (PAGE_BODYCAM, 3) => {
                st.borrow_mut().bodycam.duty_only = on;
                crate::save_settings(g, st);
            }
            (PAGE_PATROL_EQUIP, 2) => {
                st.borrow_mut().auto_equip_officer_model = on;
                crate::save_settings(g, st);
                let _ = g.notify(if on {
                    "LFR: Auto-Equip Officer Model On Duty ENABLED."
                } else {
                    "LFR: Auto-Equip Officer Model On Duty DISABLED."
                });
            }
            (PAGE_ARREST, 1) => arrest::toggle_escort(g, st, on)?,
            (PAGE_CALLOUTS, 0) => {
                {
                    let mut s = st.borrow_mut();
                    s.auto_dispatch = on;
                    if on {
                        s.next_dispatch_ms = g.now_ms().saturating_add(AUTO_DISPATCH_INTERVAL_MS);
                    }
                }
                let _ = g.notify(if on {
                    "LFR: Auto-Dispatch ENABLED (~90s interval)."
                } else {
                    "LFR: Auto-Dispatch PAUSED."
                });
            }
            (PAGE_FEATURES, 0) => crate::set_feature(g, st, true, on)?,
            (PAGE_FEATURES, 1) => crate::set_feature(g, st, false, on)?,
            _ => {}
        }
        Ok(())
    }

    fn on_selected(&mut self, g: &Game<'_>, menu: &mut Menu, page: u32, row: usize) -> Result<()> {
        let st = &self.state;
        match (page, row) {
            (PAGE_MAIN, r) => {
                if let Some(&item) = self.main_items().get(r) {
                    self.open_main_item(g, menu, item);
                }
            }

            // Lighting & Siren Control
            (PAGE_SIREN, 0) => siren::step_stage_up(g, st)?,
            (PAGE_SIREN, 1) => siren::set_stage(g, st, SirenStage::Off)?,
            (PAGE_SIREN, 2) => siren::set_stage(g, st, SirenStage::Stage1LightsOnly)?,
            (PAGE_SIREN, 3) => siren::set_stage(g, st, SirenStage::Stage2Wail)?,
            (PAGE_SIREN, 4) => siren::set_stage(g, st, SirenStage::Stage3Code3)?,
            (PAGE_SIREN, 5) => siren::cycle_tone(g, st)?,
            (PAGE_SIREN, 6) => siren::trigger_airhorn(g, st)?,
            (PAGE_SIREN, 7) => siren::trigger_windup(g, st)?,

            // Bodycam
            (PAGE_BODYCAM, 1) => {
                {
                    let mut s = st.borrow_mut();
                    s.bodycam.mount = s.bodycam.mount.next();
                }
                crate::save_settings(g, st);
            }
            (PAGE_BODYCAM, 4) => {
                {
                    let mut s = st.borrow_mut();
                    let seed = s.next_rand(g.now_ms() ^ 0xBADE);
                    s.bodycam.badge = crate::bodycam::Bodycam::badge_from(seed);
                }
                crate::save_settings(g, st);
            }

            // Patrol Station, Career & Court Docket
            (PAGE_CAREER, 0) => {
                menu.push(Page::new(
                    PAGE_STATIONS,
                    "Select Patrol Station",
                    self.station_rows(),
                ));
            }
            (PAGE_CAREER, 1) => duty::report_to_active_station(g, st)?,
            (PAGE_CAREER, 5) => {
                menu.push(Page::new(PAGE_DOCKET, "Court Docket", self.docket_rows()));
            }
            (PAGE_STATIONS, r) if r < career::STATIONS.len() => {
                duty::select_station(g, st, r)?;
            }

            // Emergency Vehicles & Equipment
            (PAGE_PATROL_EQUIP, 0) => {
                let list = discover_emergency_vehicles(g);
                viper::log!("LFR: Discovered {} emergency vehicles in catalog", list.len());
                {
                    let mut s = st.borrow_mut();
                    s.filtered_emergency_vehicles = list.clone();
                    s.emergency_vehicles = list;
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
                duty::grant_officer_loadout(g)?;
                let _ = g.notify("LFR: Officer loadout & body armor restocked.");
            }
            (PAGE_PATROL_EQUIP, 3) => {
                menu.push(Page::new(
                    PAGE_OFFICER_MODELS,
                    "Law Enforcement Models",
                    self.officer_model_rows(),
                ));
            }
            (PAGE_PATROL_EQUIP, 4) => match g.restore_player_model() {
                Ok(()) => {
                    let _ = g.notify("LFR: Restored original character model.");
                }
                Err(_) => {
                    let _ = g.notify("LFR: Already using original model (or exit vehicle first).");
                }
            },

            (PAGE_EMERGENCY_VEHICLES, r) => {
                let chosen = st.borrow().filtered_emergency_vehicles.get(r).cloned();
                if let Some(entry) = chosen {
                    duty::spawn_emergency_vehicle_async(g, entry.vm.model, entry.vm.label())?;
                }
            }

            (PAGE_OFFICER_MODELS, r) => {
                if let Some(&entry) = OFFICER_MODELS.get(r) {
                    st.borrow_mut().officer_model_hash = entry.hash;
                    crate::save_settings(g, st);
                    duty::swap_player_model_async(
                        g,
                        st.clone(),
                        Model::from_hash(entry.hash),
                        entry.label.to_string(),
                        false,
                    )?;
                }
            }

            // Traffic Stops
            (PAGE_TRAFFIC_STOP, 0) => traffic::initiate_traffic_stop(g, st)?,
            (PAGE_TRAFFIC_STOP, 1) => traffic::run_traffic_stop_id_check(g, st)?,
            (PAGE_TRAFFIC_STOP, 2) => traffic::release_traffic_stop(g, st, false)?,
            (PAGE_TRAFFIC_STOP, 3) => traffic::release_traffic_stop(g, st, true)?,
            (PAGE_TRAFFIC_STOP, 4) => traffic::order_out_and_detain_driver(g, st)?,

            // Detain, Transport & Booking
            (PAGE_ARREST, 0) => arrest::detain_nearest_ped(g, st)?,
            (PAGE_ARREST, 2) => arrest::set_booking_waypoint(g, st)?,
            (PAGE_ARREST, 3) => arrest::call_prisoner_transport(g, st)?,
            (PAGE_ARREST, 4) => arrest::book_detained_suspect(g, st)?,
            (PAGE_ARREST, 5) => {
                menu.push(Page::new(PAGE_DOCKET, "Court Docket", self.docket_rows()));
            }
            (PAGE_ARREST, 6) => {
                arrest::clear_detained(g, st, true);
                let _ = g.notify("LFR: Detained suspect released.");
            }

            // 10-Code Radio Dispatch Callouts
            (PAGE_CALLOUTS, 1) => callouts::start_random_callout(g, st)?,
            (PAGE_CALLOUTS, 2) => callouts::start_callout_kind(g, st, CalloutKind::AssaultInProgress)?,
            (PAGE_CALLOUTS, 3) => callouts::start_callout_kind(g, st, CalloutKind::HitAndRun)?,
            (PAGE_CALLOUTS, 4) => callouts::start_callout_kind(g, st, CalloutKind::StolenVehicle)?,
            (PAGE_CALLOUTS, 5) => callouts::start_callout_kind(g, st, CalloutKind::ArmedDisturbance)?,
            (PAGE_CALLOUTS, 6) => callouts::respond_callout_waypoint(g, st)?,
            (PAGE_CALLOUTS, 7) => callouts::respond_callout_teleport(g, st)?,
            (PAGE_CALLOUTS, 8) => {
                if st.borrow().callout.is_some() {
                    callouts::clear_callout(g, st, true);
                } else {
                    let _ = g.notify("LFR: No active callout to clear.");
                }
            }

            // AI Police Backup
            (PAGE_BACKUP, 0) => backup::call_backup_unit(g, st, false)?,
            (PAGE_BACKUP, 1) => backup::call_backup_unit(g, st, true)?,
            (PAGE_BACKUP, 2) => {
                backup::order_backup_engage_callout(g, st)?;
                let _ = g.notify("LFR: Backup ordered to engage callout suspects.");
            }
            (PAGE_BACKUP, 3) => backup::dismiss_all_backup(g, st, true),

            // Call 911
            (PAGE_CALL_911, 1) => call911::dial(g, st, CallTarget::PlayerLocation)?,
            (PAGE_CALL_911, 2) => call911::dial(g, st, CallTarget::MapWaypoint)?,
            (PAGE_CALL_911, 3) => call911::cleanup_dispatch(g, st, true),
            (PAGE_CALL_911, 4) => {
                st.borrow_mut().call911.config.toggle_units();
                crate::save_settings(g, st);
            }
            (PAGE_CALL_911, 5) => {
                st.borrow_mut().call911.config.cycle_cooldown();
                crate::save_settings(g, st);
            }

            _ => {}
        }
        Ok(())
    }

    fn on_search(&mut self, menu: &mut Menu, text: &str) {
        {
            let mut st = self.state.borrow_mut();
            let vms: Vec<VehicleModel> = st.emergency_vehicles.iter().map(|e| e.vm.clone()).collect();
            let found: Vec<Model> = catalog::search(&vms, text).into_iter().map(|v| v.model).collect();
            let matches: Vec<EmergencyVehicleEntry> = found
                .into_iter()
                .filter_map(|m| st.emergency_vehicles.iter().find(|e| e.vm.model == m).cloned())
                .collect();
            st.filtered_emergency_vehicles = matches;
        }
        let rows = self.emergency_vehicle_rows();
        if let Some(p) = menu.page_mut() {
            p.set_rows(rows);
        }
    }
}

impl MenuHandler for LfrMenu {
    fn open(&mut self, g: &Game<'_>) -> Result<Page> {
        crate::ensure_settings_loaded(g, &self.state);
        self.last_refresh_ms = g.now_ms();
        Ok(Page::new(PAGE_MAIN, "Leonida First Response", self.main_rows()))
    }

    fn event(&mut self, g: &Game<'_>, menu: &mut Menu, event: Event) -> Result<()> {
        let r = match event {
            Event::Toggled { page, row, on } => self.on_toggled(g, page, row, on),
            Event::Selected { page, row } => self.on_selected(g, menu, page, row),
            Event::Search { page: PAGE_EMERGENCY_VEHICLES, text } => {
                self.on_search(menu, &text);
                return Ok(());
            }
            _ => return Ok(()),
        };
        self.refresh_current_page(g, menu);
        r
    }

    /// Keeps live status (duty, siren, career, dispatch, backup counts) current while open.
    fn tick(&mut self, g: &Game<'_>, menu: &mut Menu) {
        let now = g.now_ms();
        if now.saturating_sub(self.last_refresh_ms) >= MENU_REFRESH_MS {
            self.last_refresh_ms = now;
            self.refresh_current_page(g, menu);
        }
    }
}
