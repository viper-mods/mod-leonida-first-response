//! Traffic stops & civilian interactions.

use alloc::format;
use alloc::vec::Vec;

use viper::{Blip, BlipType, DrivingStyle, Game, Ped, Result, ScriptHandle, Vec3, Vehicle};

use crate::util::{self, forward_2d};
use crate::{arrest, Shared};

const TRAFFIC_STOP_RADIUS_M: f32 = 25.0;

pub const CIVILIAN_NAMES: &[&str] = &[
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

pub struct TrafficStop {
    vehicle: ScriptHandle,
    driver: ScriptHandle,
    blip: Option<Blip>,
    id_checked: bool,
    seed: u64,
}

pub fn initiate_traffic_stop(g: &Game<'_>, state: &Shared) -> Result<()> {
    let me = g.player()?;
    let my_pos = me.position()?;
    let my_heading = me.heading()?;
    let fwd = forward_2d(my_heading);

    let backup_vehs: Vec<ScriptHandle> = state.borrow().police_vehicles();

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
        if !util::is_alive(&driver) {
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

pub fn tick_traffic_stop(g: &Game<'_>, state: &Shared) {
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
            .is_some_and(|p| util::is_alive(p));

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

pub fn run_traffic_stop_id_check(g: &Game<'_>, state: &Shared) -> Result<()> {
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

pub fn release_traffic_stop(g: &Game<'_>, state: &Shared, citation: bool) -> Result<()> {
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

pub fn order_out_and_detain_driver(g: &Game<'_>, state: &Shared) -> Result<()> {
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
    arrest::detain_specific_ped(g, state, &driver)?;
    let _ = g.notify("LFR: Driver ordered out and detained.");
    Ok(())
}

pub fn clear_traffic_stop(g: &Game<'_>, state: &Shared, release_driver: bool) {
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
