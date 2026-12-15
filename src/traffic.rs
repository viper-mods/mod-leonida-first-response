//! Traffic stops, 10-code ID/warrant checks & scored officer stop decisions.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use viper::{Blip, BlipType, DrivingStyle, Game, Ped, Result, ScriptHandle, Vec3, Vehicle};

use crate::career::{
    self, ChargeKind, StopDecision, StopInfraction,
};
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
    pub vehicle: ScriptHandle,
    pub driver: ScriptHandle,
    blip: Option<Blip>,
    pub id_checked: bool,
    pub seed: u64,
    pub infraction: StopInfraction,
}

impl TrafficStop {
    pub fn driver_name(&self) -> &'static str {
        CIVILIAN_NAMES[(self.seed as usize) % CIVILIAN_NAMES.len()]
    }

    pub fn plate_number(&self) -> u64 {
        1000 + ((self.seed >> 8) % 9000)
    }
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

    let (seed, station) = {
        let mut st = state.borrow_mut();
        st.stats.stops_conducted = st.stats.stops_conducted.saturating_add(1);
        let s = st.next_rand(g.now_ms() ^ veh_h.0[0]);
        let infraction = StopInfraction::from_seed(s);
        st.traffic_stop = Some(TrafficStop {
            vehicle: veh_h,
            driver: drv_h,
            blip,
            id_checked: false,
            seed: s,
            infraction,
        });
        (s, st.active_station())
    };

    viper::log!("LFR: Traffic stop initiated (seed={seed:#x})");
    let radio = career::radio_dispatch(
        station,
        "10-11",
        "Traffic stop initiated. Run 10-28/10-29 ID check before choosing disposition.",
    );
    let _ = g.notify(&radio);
    let _ = g.subtitle(
        "Traffic Stop Active — Run ID & Warrant Check (10-28/10-29) in LFR -> Traffic Stop.",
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
        && drv.as_ref().is_some_and(|p| util::is_alive(p));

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
    let (name, plate_num, infraction, seed, station) = {
        let mut st = state.borrow_mut();
        let station = st.active_station();
        let Some(ts) = st.traffic_stop.as_mut() else {
            let _ = g.notify("LFR: No active traffic stop.");
            return Ok(());
        };
        ts.id_checked = true;
        (ts.driver_name(), ts.plate_number(), ts.infraction, ts.seed, station)
    };

    let msg = match infraction {
        StopInfraction::Clean => career::radio_dispatch(
            station,
            "10-28/10-29",
            &format!("{name} | Plate LND-{plate_num} | License VALID | Reg CURRENT | Status CLEAN (Warning advised)"),
        ),
        StopInfraction::ExpiredRegistration => career::radio_dispatch(
            station,
            "10-28",
            &format!("{name} | Plate LND-{plate_num} | License VALID | Reg EXPIRED (Citation advised)"),
        ),
        StopInfraction::ActiveWarrant => {
            let reason = WARRANT_REASONS[((seed >> 24) as usize) % WARRANT_REASONS.len()];
            career::radio_dispatch(
                station,
                "10-29 ALERT",
                &format!("{name} | Plate LND-{plate_num} | ACTIVE WARRANT: {reason} (10-15 Arrest advised!)"),
            )
        }
    };

    let _ = g.subtitle(&msg, 7500);
    let _ = g.help_text(&msg, 7500);
    Ok(())
}

pub fn release_traffic_stop(g: &Game<'_>, state: &Shared, citation: bool) -> Result<()> {
    let infraction = {
        let st = state.borrow();
        let Some(ts) = st.traffic_stop.as_ref() else {
            let _ = g.notify("LFR: No active traffic stop.");
            return Ok(());
        };
        ts.infraction
    };

    let decision = if citation {
        StopDecision::Citation
    } else {
        StopDecision::Warning
    };
    let eval = career::evaluate_stop_decision(infraction, decision);

    let (rank, rep) = {
        let mut st = state.borrow_mut();
        if citation {
            st.stats.citations_issued = st.stats.citations_issued.saturating_add(1);
        }
        st.career.record_stop_evaluation(decision, eval);
        (st.career.rank(), st.career.reputation)
    };

    clear_traffic_stop(g, state, true);
    crate::save_settings(g, state);

    let sign = if eval.rep_delta >= 0 { "+" } else { "" };
    let action_label = if citation {
        "Citation issued ($185)"
    } else {
        "Verbal warning issued"
    };
    let msg = format!(
        "LFR: {action_label}. {} [{sign}{} Rep -> {rep} | {rank}]",
        eval.verdict, eval.rep_delta
    );
    let _ = g.notify(&msg);
    let _ = g.subtitle(&msg, 5500);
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

    let eval = career::evaluate_stop_decision(ts.infraction, StopDecision::Arrest);
    let (rank, rep) = {
        let mut st = state.borrow_mut();
        st.career.record_stop_evaluation(StopDecision::Arrest, eval);
        (st.career.rank(), st.career.reputation)
    };
    crate::save_settings(g, state);

    let Some(driver) = g.ped_from_handle(ts.driver) else {
        let _ = g.notify("LFR: Driver is no longer present.");
        return Ok(());
    };
    if let Some(veh) = g.vehicle_from_handle(ts.vehicle) {
        let _ = driver.leave_vehicle(&veh);
    } else {
        let _ = driver.leave_any_vehicle(0, false);
    }

    let charge = match ts.infraction {
        StopInfraction::ActiveWarrant => ChargeKind::FelonyWarrant,
        StopInfraction::ExpiredRegistration | StopInfraction::Clean => ChargeKind::UnlawfulDetention,
    };
    let name = String::from(ts.driver_name());
    arrest::detain_specific_ped_with_info(g, state, &driver, name, charge)?;

    let sign = if eval.rep_delta >= 0 { "+" } else { "" };
    let _ = g.notify(&format!(
        "LFR: {} [{sign}{} Rep -> {rep} | {rank}]",
        eval.verdict, eval.rep_delta
    ));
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
