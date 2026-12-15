//! Randomized dispatch callouts (verified human suspects, async streaming, active AI).

use alloc::format;
use alloc::rc::Rc;

use alloc::vec::Vec;
use core::cell::RefCell;

use viper::{
    Blip, BlipType, DrivingStyle, Error, Game, Model, Relationship, RelationshipGroup, Result,
    ScriptHandle, Seat, TaskKind, Vec3,
};

use crate::career::{self, ChargeKind};
use crate::duty::AUTO_DISPATCH_INTERVAL_MS;
use crate::util::{approx_cos, approx_sin, is_alive, pick_civilian_car, pick_weapon_by_group, resolve_ground_z, task_active};
use crate::{backup, Shared};

const CALLOUT_MIN_DIST_M: f32 = 85.0;
const CALLOUT_MAX_DIST_M: f32 = 155.0;
const CALLOUT_ENGAGE_DIST_M: f32 = 60.0;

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

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CalloutKind {
    ArmedDisturbance,
    StolenVehicle,
    AssaultInProgress,
    HitAndRun,
    WarrantSubject,
}

impl CalloutKind {
    pub fn title(self) -> &'static str {
        match self {
            Self::ArmedDisturbance => "Officer Needs Assistance / Shots Fired",
            Self::StolenVehicle => "High-Speed Vehicle Pursuit",
            Self::AssaultInProgress => "Crime in Progress / Violent Assault",
            Self::HitAndRun => "Collision / Felony Hit-and-Run",
            Self::WarrantSubject => "Wanted Felony Subject Spotted",
        }
    }

    pub fn dispatch_code(self) -> &'static str {
        match self {
            Self::ArmedDisturbance => "10-99",
            Self::StolenVehicle => "10-80",
            Self::AssaultInProgress => "10-31",
            Self::HitAndRun => "10-50",
            Self::WarrantSubject => "10-29",
        }
    }

    pub fn dispatch_banner(self) -> &'static str {
        match self {
            Self::ArmedDisturbance => "10-99 OFFICER NEEDS ASSISTANCE",
            Self::StolenVehicle => "10-80 PURSUIT IN PROGRESS",
            Self::AssaultInProgress => "10-31 CRIME IN PROGRESS",
            Self::HitAndRun => "10-50 HIT-AND-RUN COLLISION",
            Self::WarrantSubject => "10-29 WANTED SUBJECT",
        }
    }

    pub fn charge_kind(self) -> ChargeKind {
        match self {
            Self::ArmedDisturbance | Self::AssaultInProgress => ChargeKind::ArmedAssault,
            Self::StolenVehicle => ChargeKind::StolenVehicle,
            Self::HitAndRun => ChargeKind::HitAndRun,
            Self::WarrantSubject => ChargeKind::FelonyWarrant,
        }
    }

    fn briefing(self) -> &'static str {
        match self {
            Self::ArmedDisturbance => {
                "10-99 armed suspects firing weapons! Respond Code 3 and neutralize or take 10-15."
            }
            Self::StolenVehicle => {
                "10-80 stolen vehicle fleeing at high speed! Intercept and terminate pursuit."
            }
            Self::AssaultInProgress => {
                "10-31 violent suspect attacking a civilian! Respond Code 3 immediately."
            }
            Self::HitAndRun => {
                "10-50 collision with fleeing suspect vehicle! Pursue driver and take 10-15."
            }
            Self::WarrantSubject => {
                "10-29 wanted felony subject on foot. Pursue, disarm, and book at precinct."
            }
        }
    }

    fn from_index(idx: u64) -> Self {
        match idx % 5 {
            0 => Self::ArmedDisturbance,
            1 => Self::StolenVehicle,
            2 => Self::AssaultInProgress,
            3 => Self::HitAndRun,
            _ => Self::WarrantSubject,
        }
    }
}

pub struct ActiveCallout {
    pub kind: CalloutKind,
    pub origin: Vec3,
    pub suspects: Vec<ScriptHandle>,
    victims: Vec<ScriptHandle>,
    suspect_blips: Vec<Blip>,
    vehicle: Option<ScriptHandle>,
    area_blip: Option<Blip>,
    engaged: bool,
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

pub fn start_random_callout(g: &Game<'_>, state: &Shared) -> Result<()> {
    let r = state.borrow_mut().next_rand(g.now_ms());
    start_callout_kind(g, state, CalloutKind::from_index(r))
}

pub fn start_callout_kind(g: &Game<'_>, state: &Shared, kind: CalloutKind) -> Result<()> {
    clear_callout(g, state, false);

    let me = g.player()?;
    let my_pos = me.position()?;

    let (angle, dist, r_sus1, r_sus2, r_veh, station) = {
        let mut st = state.borrow_mut();
        let r1 = st.next_rand(g.now_ms());
        let r2 = st.next_rand(r1);
        let r3 = st.next_rand(r2);
        let r4 = st.next_rand(r3);
        let r5 = st.next_rand(r4);
        let angle = ((r1 % 360) as f32) * (core::f32::consts::TAU / 360.0);
        let span = CALLOUT_MAX_DIST_M - CALLOUT_MIN_DIST_M;
        let dist = CALLOUT_MIN_DIST_M + ((r2 % 100) as f32 / 100.0) * span;
        (angle, dist, r3, r4, r5, st.active_station())
    };

    let raw_x = my_pos.x + approx_cos(angle) * dist;
    let raw_y = my_pos.y + approx_sin(angle) * dist;
    let ground_z = resolve_ground_z(g, raw_x, raw_y, my_pos.z);
    let origin = Vec3::new(raw_x, raw_y, ground_z);

    let sus_model_1 = Model::from_hash(SUSPECT_MODELS[(r_sus1 as usize) % SUSPECT_MODELS.len()]);
    let sus_model_2 = Model::from_hash(SUSPECT_MODELS[(r_sus2 as usize) % SUSPECT_MODELS.len()]);
    let victim_model = Model::from_hash(CIVILIAN_MODELS[(r_sus2 as usize) % CIVILIAN_MODELS.len()]);
    let needs_vehicle = matches!(kind, CalloutKind::StolenVehicle | CalloutKind::HitAndRun);
    let stolen_veh_model = if needs_vehicle {
        Some(pick_civilian_car(g, r_veh))
    } else {
        None
    };

    let incoming = career::radio_dispatch(
        station,
        kind.dispatch_code(),
        &format!("{} — units responding...", kind.title()),
    );
    let _ = g.notify(&incoming);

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
                CalloutKind::StolenVehicle | CalloutKind::HitAndRun => {
                    if let Some(veh_h) = callout_vehicle {
                        if let Some(veh) = g.vehicle_from_handle(veh_h) {
                            let _ = veh.set_engine_on(true, true, false);
                            let drv_pos = Vec3::new(origin.x + 2.5, origin.y, origin.z);
                            if let Ok(drv) = g.spawn_ped(sus_model_1, drv_pos, angle) {
                                if let Some(grp) = hostile_group {
                                    let _ = drv.set_relationship_group(grp);
                                }
                                let _ = drv.put_in_vehicle(&veh, Seat::Driver);
                                let speed = if kind == CalloutKind::StolenVehicle { 34.0 } else { 26.0 };
                                let _ = drv.cruise(&veh, speed, DrivingStyle::NORMAL);
                                if let Ok(h) = drv.handle() {
                                    suspects.push(h);
                                }
                                if let Ok(b) = g.add_blip_on_ped(BlipType::CAR, &drv) {
                                    let _ = g.set_blip_style(b, BlipType::RED, true);
                                    let _ = g.set_blip_style(b, BlipType::FLASH, true);
                                    let label = if kind == CalloutKind::StolenVehicle {
                                        "10-80 Fleeing Vehicle"
                                    } else {
                                        "10-50 Hit-and-Run Driver"
                                    };
                                    let _ = g.set_blip_name(b, label);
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

            let _ = g.big_message(kind.dispatch_banner(), kind.title(), 4.5);
            let radio_brief = career::radio_dispatch(station, kind.dispatch_code(), kind.briefing());
            let _ = g.help_text(&radio_brief, 7000);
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

pub fn tick_callout(g: &Game<'_>, state: &Shared) {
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
                .is_some_and(|p| is_alive(&p))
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
                CalloutKind::StolenVehicle | CalloutKind::HitAndRun => {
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
            let _ = backup::order_backup_engage_callout(g, state);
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
                    let fighting = task_active(g, &p, TaskKind::FIGHT);
                    if !fighting {
                        let _ = p.fight(&me);
                    }
                }
                CalloutKind::WarrantSubject => {
                    let fleeing = task_active(g, &p, TaskKind::FLEE);
                    if !fleeing {
                        let _ = p.flee_from(&me.entity());
                    }
                }
                CalloutKind::StolenVehicle | CalloutKind::HitAndRun => {
                    if p.vehicle().ok().flatten().is_none() {
                        let fleeing = task_active(g, &p, TaskKind::FLEE);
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

pub fn clear_callout(g: &Game<'_>, state: &Shared, count_resolved: bool) {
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
        let (total, station) = {
            let mut st = state.borrow_mut();
            st.stats.callouts_resolved = st.stats.callouts_resolved.saturating_add(1);
            st.career.callouts_resolved = st.career.callouts_resolved.saturating_add(1);
            st.career.apply_rep(20);
            st.next_dispatch_ms = g.now_ms().saturating_add(AUTO_DISPATCH_INTERVAL_MS);
            (st.stats.callouts_resolved, st.active_station())
        };
        crate::save_settings(g, state);
        let msg = career::radio_dispatch(
            station,
            "10-4 / CODE 4",
            &format!("Callout resolved! [+20 Rep | Shift Resolved: {total}]"),
        );
        let _ = g.notify(&msg);
        let _ = g.subtitle(&msg, 5000);
    }
}

pub fn respond_callout_waypoint(g: &Game<'_>, state: &Shared) -> Result<()> {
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

pub fn respond_callout_teleport(g: &Game<'_>, state: &Shared) -> Result<()> {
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
