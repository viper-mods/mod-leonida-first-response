//! The one LFR menu: law enforcement sections, Call 911, and the feature switches.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use viper::catalog::{self, VehicleModel};
use viper::menu::{Event, Menu, MenuHandler, Page, Row};
use viper::{Game, Model, Result};

use crate::backup::MAX_BACKUP_OFFICERS;
use crate::call911::CallTarget;
use crate::duty::{officer_entry_by_hash, AUTO_DISPATCH_INTERVAL_MS, OFFICER_MODELS};
use crate::util::{discover_emergency_vehicles, EmergencyVehicleEntry};
use crate::{arrest, backup, call911, callouts, duty, traffic, Shared};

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

const MENU_REFRESH_MS: u64 = 400;

/// What a main-page row opens. The main page shows only the sections that are switched on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MainItem {
    Shift,
    OnDuty,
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
        items
            .into_iter()
            .map(|item| match item {
                MainItem::Shift => Row::action(format!(
                    "Shift Status: {}",
                    if st.on_duty { "ON DUTY" } else { "OFF DUTY" }
                ))
                .detail(format!(
                    "Stops:{} Arrests:{} Calls:{}",
                    st.stats.stops_conducted, st.stats.arrests_booked, st.stats.callouts_resolved
                ))
                .description("Current Leonida First Response shift summary."),
                MainItem::OnDuty => Row::toggle("On Duty", st.on_duty).description(
                    "Go On Duty: suppresses wanted level, equips officer uniform & loadout, starts dispatch.",
                ),
                MainItem::Equipment => Row::submenu("Emergency Vehicles & Equipment").description(
                    "Spawn Police, Sheriff, SWAT, Fire & EMS vehicles, pick Law Enforcement models, restock loadout.",
                ),
                MainItem::Traffic => Row::submenu("Traffic Stops")
                    .detail(if st.traffic_stop.is_some() { "ACTIVE" } else { "None" })
                    .description(
                        "Initiate traffic stops, run ID checks, issue warnings/citations, or detain driver.",
                    ),
                MainItem::Arrest => Row::submenu("Detain & Arrest")
                    .detail(if st.detained.is_some() { "SUSPECT" } else { "None" })
                    .description("Detain nearest ped, escort suspect (Follow Me), and book arrests."),
                MainItem::Callouts => Row::submenu("Dispatch Callouts")
                    .detail(st.callout.as_ref().map_or("Idle", |c| c.kind.dispatch_code()))
                    .description(
                        "Auto-dispatch toggle, request callout, GPS/Code 3 respond, and Code 4 clear.",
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
                    .description(
                        format!("Dial 911 as a civilian: police come to you or your map waypoint. On duty, {} calls backup.", st.call_key),
                    ),
                MainItem::Features => Row::submenu("Features").description(
                    "Switch the Law Enforcement and Call 911 parts of LFR on or off.",
                ),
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
            Row::action("Run ID Check")
                .detail(ready)
                .description("Runs driver license, plate & Leonida warrant check via Dispatch."),
            Row::action("Issue Warning & Release")
                .detail(ready)
                .description("Gives a verbal warning and releases the driver cleanly."),
            Row::action("Issue Citation & Release")
                .detail(format!("{} issued", st.stats.citations_issued))
                .description("Issues a $185 traffic citation and releases the driver."),
            Row::action("Order Out & Detain Driver")
                .detail(ready)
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
            Row::action("Request Callout Now").detail(active_name).description(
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
                    format!("Dispatches 2 armed Police Officers in a real police cruiser arriving from 55–80 m away (also {} on duty).", self.state.borrow().call_key),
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
                    "Police come to your location (no wanted stars for calling). On duty this radios for a Local Patrol backup unit.",
                ),
            Row::action("Dial 911 (Map Waypoint - Distraction)")
                .detail("GPS")
                .description("Lure police to your map waypoint while you slip away or rob a store."),
            Row::action("Dismiss Active Dispatch")
                .detail(if units > 0 { "Active" } else { "None" })
                .description("Cancel the 911 call and remove its units."),
            Row::toggle("False Report Penalty (1-Star)", cfg.false_report_penalty).description(
                "If On, staying at the scene with no criminals after inspection gives 1 wanted star (never on duty).",
            ),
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
                "On Duty, emergency vehicles, uniforms, traffic stops, arrests, callouts and backup.",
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
                let _ = g.notify(&format!(
                    "LFR Shift: {} stops, {} citations, {} arrests, {} callouts.",
                    st.stats.stops_conducted,
                    st.stats.citations_issued,
                    st.stats.arrests_booked,
                    st.stats.callouts_resolved
                ));
            }
            MainItem::OnDuty => {}
            MainItem::Equipment => menu.push(Page::new(
                PAGE_PATROL_EQUIP,
                "Vehicles & Equipment",
                self.patrol_equip_rows(g),
            )),
            MainItem::Traffic => menu.push(Page::new(PAGE_TRAFFIC_STOP, "Traffic Stops", self.traffic_stop_rows())),
            MainItem::Arrest => menu.push(Page::new(PAGE_ARREST, "Detain & Arrest", self.arrest_rows())),
            MainItem::Callouts => menu.push(Page::new(PAGE_CALLOUTS, "Dispatch Callouts", self.callout_rows())),
            MainItem::Backup => menu.push(Page::new(PAGE_BACKUP, "AI Police Backup", self.backup_rows())),
            MainItem::Call911 => menu.push(Page::new(PAGE_CALL_911, "Call 911", self.call_911_rows())),
            MainItem::Features => menu.push(Page::new(PAGE_FEATURES, "Features", self.feature_rows())),
        }
    }

    fn on_toggled(&mut self, g: &Game<'_>, page: u32, row: usize, on: bool) -> Result<()> {
        let st = &self.state;
        match (page, row) {
            (PAGE_MAIN, r) if self.main_items().get(r) == Some(&MainItem::OnDuty) => {
                duty::set_duty(g, st, on)?;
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
            (PAGE_CALL_911, 4) => {
                st.borrow_mut().call911.config.false_report_penalty = on;
                crate::save_settings(g, st);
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
                    Page::new(PAGE_EMERGENCY_VEHICLES, "Emergency Vehicles", self.emergency_vehicle_rows())
                        .with_search(),
                );
            }
            (PAGE_PATROL_EQUIP, 1) => {
                duty::grant_officer_loadout(g)?;
                let _ = g.notify("LFR: Officer loadout & body armor restocked.");
            }
            (PAGE_PATROL_EQUIP, 3) => {
                menu.push(Page::new(PAGE_OFFICER_MODELS, "Law Enforcement Models", self.officer_model_rows()));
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

            // Detain & Arrest
            (PAGE_ARREST, 0) => arrest::detain_nearest_ped(g, st)?,
            (PAGE_ARREST, 2) => arrest::book_detained_suspect(g, st)?,
            (PAGE_ARREST, 3) => {
                arrest::clear_detained(g, st, true);
                let _ = g.notify("LFR: Detained suspect released.");
            }

            // Dispatch Callouts
            (PAGE_CALLOUTS, 1) => callouts::start_random_callout(g, st)?,
            (PAGE_CALLOUTS, 2) => callouts::respond_callout_waypoint(g, st)?,
            (PAGE_CALLOUTS, 3) => callouts::respond_callout_teleport(g, st)?,
            (PAGE_CALLOUTS, 4) => {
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
            (PAGE_CALL_911, 5) => {
                st.borrow_mut().call911.config.toggle_units();
                crate::save_settings(g, st);
            }
            (PAGE_CALL_911, 6) => {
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

    /// Keeps live status (duty, dispatch, backup counts) current while the menu is open.
    fn tick(&mut self, g: &Game<'_>, menu: &mut Menu) {
        let now = g.now_ms();
        if now.saturating_sub(self.last_refresh_ms) >= MENU_REFRESH_MS {
            self.last_refresh_ms = now;
            self.refresh_current_page(g, menu);
        }
    }
}
