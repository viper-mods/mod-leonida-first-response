//! Duty system, officer loadout, law enforcement models and emergency vehicles.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use core::cell::RefCell;

use viper::{Flow, Game, Model, Result, ScriptHandle, Vec3};

use crate::career;
use crate::police::OFFICER_AMMO;
use crate::util::{pick_police_vehicle, pick_weapon_by_group, resolve_ground_z};
use crate::{arrest, backup, call911, callouts, siren, traffic, LfrState, Shared};

const DUTY_TICK_MS: u64 = 1000;
const SIREN_TICK_MS: u64 = 100;
pub const AUTO_DISPATCH_INTERVAL_MS: u64 = 90_000;
const RIFLE_AMMO: u32 = 180;
/// Officer loadout weapon names, best first.
const MELEE_HINTS: &[&str] = &["baton", "nightstick", "flashlight", "club"];
const LONG_GUN_HINTS: &[&str] = &["pump", "carbine", "rifle", "shotgun"];

// -------------------------------------------------------------------------------------------------
// Verified GTA VI Human Ped Models (build 1.0.2.1 — all group 0 human, NEVER animals!)
// -------------------------------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub struct OfficerModelEntry {
    pub hash: u64,
    pub label: &'static str,
    pub role: &'static str,
}

pub const DEFAULT_OFFICER_MODEL_HASH: u64 = 0x38F7_2C47_5916_5F35; // s_m_m_dirtycops_00

/// Curated verified GTA VI law enforcement, tactical, corrections, security & EMS human ped models.
pub const OFFICER_MODELS: &[OfficerModelEntry] = &[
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

pub fn officer_entry_by_hash(hash: u64) -> OfficerModelEntry {
    OFFICER_MODELS
        .iter()
        .copied()
        .find(|e| e.hash == hash)
        .unwrap_or(OFFICER_MODELS[0])
}

// -------------------------------------------------------------------------------------------------
// Duty System & Main Tick
// -------------------------------------------------------------------------------------------------

pub fn set_duty(g: &Game<'_>, state: &Shared, on: bool) -> Result<()> {
    crate::ensure_settings_loaded(g, state);

    if on {
        let me = g.player()?;
        let _ = me.never_wanted(true);
        let _ = me.clear_wanted_level();
        grant_officer_loadout(g)?;

        let (existing_task, existing_siren_task, auto_equip, model_hash, station, rank) = {
            let mut st = state.borrow_mut();
            st.on_duty = true;
            st.next_dispatch_ms = g.now_ms().saturating_add(AUTO_DISPATCH_INTERVAL_MS);
            let station = st.active_station();
            let rank = st.career.rank();
            (
                st.duty_task.take(),
                st.siren_task.take(),
                st.auto_equip_officer_model,
                st.officer_model_hash,
                station,
                rank,
            )
        };
        if let Some(id) = existing_task {
            g.cancel(id);
        }
        if let Some(id) = existing_siren_task {
            g.cancel(id);
        }

        let tick_state = state.clone();
        let task_id = g.every(DUTY_TICK_MS, move |g| duty_tick(g, &tick_state));
        let siren_state = state.clone();
        let siren_id = g.every(SIREN_TICK_MS, move |g| {
            if !siren_state.borrow().on_duty {
                return Ok(Flow::Stop);
            }
            siren::tick_siren(g, &siren_state);
            Ok(Flow::Continue)
        });
        {
            let mut st = state.borrow_mut();
            st.duty_task = Some(task_id);
            st.siren_task = Some(siren_id);
        }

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

        let radio = career::radio_dispatch(
            station,
            "10-8",
            &format!("In service at {} ({rank}). Stay safe out there.", station.name),
        );
        viper::log!("LFR: Officer went ON DUTY ({} / {})", station.agency_tag, station.callsign);
        let _ = g.notify(&radio);
        let _ = g.subtitle(&radio, 4500);
        Ok(())
    } else {
        let (task, siren_task, station) = {
            let mut st = state.borrow_mut();
            st.on_duty = false;
            (st.duty_task.take(), st.siren_task.take(), st.active_station())
        };
        if let Some(id) = task {
            g.cancel(id);
        }
        if let Some(id) = siren_task {
            g.cancel(id);
        }

        siren::shut_down(g, state);
        traffic::clear_traffic_stop(g, state, true);
        arrest::clear_detained(g, state, false);
        callouts::clear_callout(g, state, false);
        backup::dismiss_all_backup(g, state, false);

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
            let _ = me.set_ignored_by_police(false);
        }

        let radio = career::radio_dispatch(station, "10-7", "Out of service (Off Duty).");
        viper::log!("LFR: Officer went OFF DUTY");
        let _ = g.notify(&radio);
        Ok(())
    }
}

pub fn cleanup_all(g: &Game<'_>, state: &Shared) -> Result<()> {
    let (was_on_duty, task, siren_task) = {
        let mut st = state.borrow_mut();
        let was = st.on_duty;
        st.on_duty = false;
        (was, st.duty_task.take(), st.siren_task.take())
    };
    if let Some(id) = task {
        g.cancel(id);
    }
    if let Some(id) = siren_task {
        g.cancel(id);
    }

    siren::shut_down(g, state);
    traffic::clear_traffic_stop(g, state, true);
    arrest::clear_detained(g, state, false);
    callouts::clear_callout(g, state, false);
    backup::dismiss_all_backup(g, state, false);
    call911::cleanup_dispatch(g, state, false);

    if g.player_model_changed() {
        let _ = g.restore_player_model();
    }

    if was_on_duty {
        if let Ok(me) = g.player() {
            let _ = me.never_wanted(false);
            let _ = me.set_ignored_by_police(false);
        }
    }

    *state.borrow_mut() = LfrState::default();
    viper::log!("LFR: Cleanly unloaded");
    Ok(())
}

fn duty_tick(g: &Game<'_>, state: &Shared) -> Result<Flow> {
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
    traffic::tick_traffic_stop(g, state);

    // 3. Maintain detained suspect (hold still or escort behind player / enter vehicle).
    arrest::tick_detained(g, state);

    // 4. Maintain active callout (trigger engagement when near, keep AI active, auto-complete Code 4).
    callouts::tick_callout(g, state);

    // 5. Advance Court Docket rulings and notify officer on resolved cases.
    let resolved_cases = {
        let now = g.now_ms();
        let mut st = state.borrow_mut();
        let seed = st.next_rand(now ^ 0xC047);
        let mut career_copy = st.career.clone();
        let res = st.docket.tick(&mut career_copy, now, seed);
        st.career = career_copy;
        res
    };
    if !resolved_cases.is_empty() {
        crate::save_settings(g, state);
        for c in resolved_cases {
            if let Some(o) = c.outcome {
                let msg = format!(
                    "Court Docket — Case #{} ({} — {}): {}",
                    c.id,
                    c.suspect,
                    c.charge.label(),
                    o.label()
                );
                viper::log!("LFR: {msg}");
                let _ = g.notify(&msg);
            }
        }
    }

    // 6. Auto-dispatch timer when enabled and no callout is active.
    let should_dispatch = {
        let st = state.borrow();
        st.auto_dispatch && st.callout.is_none() && g.now_ms() >= st.next_dispatch_ms
    };
    if should_dispatch {
        let _ = callouts::start_random_callout(g, state);
        state.borrow_mut().next_dispatch_ms = g.now_ms().saturating_add(AUTO_DISPATCH_INTERVAL_MS);
    }

    Ok(Flow::Continue)
}

// -------------------------------------------------------------------------------------------------
// Patrol Vehicles & Officer Loadout / Uniform
// -------------------------------------------------------------------------------------------------

pub fn grant_officer_loadout(g: &Game<'_>) -> Result<()> {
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
        pick_weapon_by_group(&weapons, &["melee"], MELEE_HINTS)
    {
        if me.give_weapon(melee, 1).is_ok() {
            given += 1;
        }
    }

    // 3. Patrol Rifle or Shotgun
    if let Some(long_gun) = pick_weapon_by_group(
        &weapons,
        &["shotgun", "rifle"],
        LONG_GUN_HINTS,
    ) {
        if me.give_weapon(long_gun, RIFLE_AMMO).is_ok() {
            given += 1;
        }
    }

    viper::log!("LFR: Equipped officer loadout ({given} weapons + armor + heal)");
    Ok(())
}

pub fn select_station(g: &Game<'_>, state: &Shared, idx: usize) -> Result<()> {
    let idx = idx % career::STATIONS.len();
    state.borrow_mut().station_idx = idx;
    crate::save_settings(g, state);
    let st = career::station_by_index(idx);
    let msg = career::radio_dispatch(
        st,
        "10-4",
        &format!("Assigned to {} ({}).", st.name, st.district),
    );
    let _ = g.notify(&msg);
    Ok(())
}

pub fn report_to_active_station(g: &Game<'_>, state: &Shared) -> Result<()> {
    let me = g.player()?;
    if me.vehicle()?.is_some() {
        let st = state.borrow().active_station();
        let _ = g.set_waypoint(st.booking_pos);
        let _ = g.notify(&format!("LFR: GPS waypoint set to {}.", st.name));
        return Ok(());
    }
    let st = state.borrow().active_station();
    let gz = resolve_ground_z(g, st.booking_pos.x, st.booking_pos.y, st.booking_pos.z);
    me.teleport(Vec3::new(st.booking_pos.x, st.booking_pos.y, gz + 0.5))?;
    let _ = g.notify(&format!("LFR: Reported for duty at {}.", st.name));
    Ok(())
}

/// Spawns a patrol cruiser matching the active station's agency and puts the officer inside.
pub fn spawn_station_cruiser(g: &Game<'_>, state: &Shared) -> Result<()> {
    let salt = state.borrow_mut().next_rand(g.now_ms());
    let Some(entry) = pick_police_vehicle(g, false, salt) else {
        let _ = g.notify("LFR: No emergency patrol cruiser found in vehicle catalog.");
        return Ok(());
    };
    spawn_emergency_vehicle_async(g, entry.vm.model, entry.vm.label())
}

pub fn spawn_emergency_vehicle_async(g: &Game<'_>, model: Model, label: String) -> Result<()> {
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

pub fn swap_player_model_async(
    g: &Game<'_>,
    state: Shared,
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
