//! Detain, arrest, prisoner transport unit, precinct booking drop-off & court docket filing.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use viper::{
    Blip, BlipType, DrivingStyle, Gait, Game, Ped, Result, ScriptHandle, Seat, TaskKind, Vec3,
    Vehicle,
};

use crate::career::{self, ChargeKind};
use crate::police::{self, UnitBlips, UnitSpec};
use crate::util::{is_alive, resolve_ground_z, task_active};
use crate::Shared;

const DETAIN_RADIUS_M: f32 = 10.0;
const PRECINCT_DROPOFF_RADIUS_M: f32 = 45.0;
const TRANSPORT_ARRIVE_RADIUS_M: f32 = 30.0;
const TRANSPORT_FALLBACK_MS: u64 = 35_000;

pub struct PrisonerTransport {
    pub vehicle: ScriptHandle,
    pub driver: ScriptHandle,
    pub blip: Option<Blip>,
    pub dispatched_ms: u64,
    pub dest: Vec3,
}

pub struct DetainedSuspect {
    pub ped: ScriptHandle,
    pub blip: Option<Blip>,
    pub escorting: bool,
    pub suspect_name: String,
    pub charge: ChargeKind,
    pub booking_station_idx: usize,
    pub booking_blip: Option<Blip>,
    pub transport: Option<PrisonerTransport>,
}

pub fn detain_nearest_ped(g: &Game<'_>, state: &Shared) -> Result<()> {
    let police: Vec<ScriptHandle> = state.borrow().police_peds();
    let peds = g.nearby_peds(DETAIN_RADIUS_M)?;
    let target = peds.into_iter().find(|p| {
        if !is_alive(p) {
            return false;
        }
        p.handle().is_ok_and(|h| !police.contains(&h))
    });

    let Some(ped) = target else {
        let _ = g.notify("LFR: No suspect within 10 m to detain.");
        return Ok(());
    };

    let seed = state.borrow_mut().next_rand(g.now_ms());
    let name = career::suspect_name(seed);

    // Infer charge from active callout if this ped is a callout suspect.
    let charge = {
        let st = state.borrow();
        let h = ped.handle().ok();
        match (h, st.callout.as_ref()) {
            (Some(ph), Some(c)) if c.suspects.contains(&ph) => c.kind.charge_kind(),
            _ => ChargeKind::DisorderlyConduct,
        }
    };

    detain_specific_ped_with_info(g, state, &ped, name, charge)
}

pub fn detain_specific_ped_with_info(
    g: &Game<'_>,
    state: &Shared,
    ped: &Ped<'_>,
    suspect_name: String,
    charge: ChargeKind,
) -> Result<()> {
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
        let _ = g.set_blip_name(b, "Detained Suspect (10-15)");
    }

    let pos = ped
        .position()
        .or_else(|_| g.player().and_then(|p| p.position()))
        .unwrap_or(Vec3::ZERO);
    let (booking_station_idx, booking_st, dist_m) = career::nearest_station(pos);
    let bz = resolve_ground_z(g, booking_st.booking_pos.x, booking_st.booking_pos.y, booking_st.booking_pos.z);
    let booking_blip = g
        .add_blip(BlipType::OBJECTIVE, Vec3::new(booking_st.booking_pos.x, booking_st.booking_pos.y, bz))
        .ok();
    if let Some(bb) = booking_blip {
        let _ = g.set_blip_style(bb, BlipType::BLUE, true);
        let _ = g.set_blip_name(bb, &format!("Precinct Booking ({})", booking_st.agency_tag));
    }

    let active_station = state.borrow().active_station();
    let radio_msg = career::radio_dispatch(
        active_station,
        "10-15",
        &format!(
            "Prisoner in custody: {} ({}). Drive to {} ({:.0} m) or request Prisoner Transport.",
            suspect_name,
            charge.label(),
            booking_st.name,
            dist_m
        ),
    );

    state.borrow_mut().detained = Some(DetainedSuspect {
        ped: handle,
        blip,
        escorting: false,
        suspect_name,
        charge,
        booking_station_idx,
        booking_blip,
        transport: None,
    });

    let _ = g.notify(&radio_msg);
    let _ = g.subtitle(&radio_msg, 5500);
    Ok(())
}

pub fn set_booking_waypoint(g: &Game<'_>, state: &Shared) -> Result<()> {
    let station_idx = {
        let st = state.borrow();
        let Some(d) = st.detained.as_ref() else {
            let _ = g.notify("LFR: No suspect currently detained.");
            return Ok(());
        };
        d.booking_station_idx
    };
    let booking_st = career::station_by_index(station_idx);
    let _ = g.set_waypoint(booking_st.booking_pos);
    let _ = g.notify(&format!(
        "LFR: GPS set to {} booking drop-off.",
        booking_st.name
    ));
    Ok(())
}

pub fn call_prisoner_transport(g: &Game<'_>, state: &Shared) -> Result<()> {
    let (ped_h, already_dispatched, station, salt) = {
        let mut st = state.borrow_mut();
        let Some(d) = st.detained.as_ref() else {
            let _ = g.notify("LFR: No detained suspect awaiting prisoner transport.");
            return Ok(());
        };
        let already = d.transport.is_some();
        let ph = d.ped;
        let station = st.active_station();
        let salt = st.next_rand(g.now_ms() ^ 0x1015);
        (ph, already, station, salt)
    };

    if already_dispatched {
        let _ = g.notify("LFR: Prisoner Transport Unit is already en route!");
        return Ok(());
    }

    let dest = g
        .ped_from_handle(ped_h)
        .and_then(|p| p.position().ok())
        .or_else(|| g.player().and_then(|p| p.position()).ok())
        .unwrap_or(Vec3::ZERO);

    let heading = g.player().and_then(|p| p.heading()).unwrap_or(0.0);
    let angle = heading + core::f32::consts::PI + ((salt % 90) as f32 - 45.0) * (core::f32::consts::PI / 180.0);
    let spawn = police::spawn_point(g, dest, angle, 55.0);

    let msg = career::radio_dispatch(
        station,
        "10-15",
        "Prisoner Transport Unit dispatched to your location.",
    );
    let _ = g.notify(&msg);
    let _ = g.subtitle(&msg, 4500);

    let blips = UnitBlips {
        vehicle: Some("Prisoner Transport Unit"),
        officer: "Transport Officer",
        officer_style: BlipType::BLUE,
        officers_always: false,
    };
    let mut spec = UnitSpec::new(g, false, salt, spawn, dest, blips);
    spec.officers = 1;
    spec.drive_speed = 22.0;

    let st_done = state.clone();
    let st_wanted = state.clone();
    police::spawn_unit(
        g,
        spec,
        move || st_wanted.borrow().detained.is_some(),
        move |g, unit| {
            let (Some(drv_h), Some(veh_h)) = (unit.officers.first().copied(), unit.vehicle) else {
                for b in unit.blips {
                    let _ = g.remove_blip(b);
                }
                return;
            };
            let blip = unit.blips.first().copied();
            for b in unit.blips.iter().skip(1) {
                let _ = g.remove_blip(*b);
            }
            let now = g.now_ms();
            let mut st = st_done.borrow_mut();
            if let Some(d) = st.detained.as_mut() {
                d.transport = Some(PrisonerTransport {
                    vehicle: veh_h,
                    driver: drv_h,
                    blip,
                    dispatched_ms: now,
                    dest,
                });
                viper::log!("LFR: Prisoner Transport Unit spawned and en route");
            } else {
                if let Some(b) = blip {
                    let _ = g.remove_blip(b);
                }
                if let Some(p) = g.ped_from_handle(drv_h) {
                    let _ = p.entity().delete();
                }
                if let Some(v) = g.vehicle_from_handle(veh_h) {
                    let _ = v.entity().delete();
                }
            }
        },
    );

    Ok(())
}

pub fn toggle_escort(g: &Game<'_>, state: &Shared, escort: bool) -> Result<()> {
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

pub fn tick_detained(g: &Game<'_>, state: &Shared) {
    let info = {
        let st = state.borrow();
        st.detained.as_ref().map(|d| {
            (
                d.ped,
                d.escorting,
                d.booking_station_idx,
                d.transport
                    .as_ref()
                    .map(|t| (t.vehicle, t.driver, t.dispatched_ms, t.dest)),
            )
        })
    };
    let Some((ped_h, escorting, booking_idx, transport_info)) = info else {
        return;
    };

    let Some(ped) = g.ped_from_handle(ped_h) else {
        clear_detained(g, state, false);
        return;
    };
    if !is_alive(&ped) {
        clear_detained(g, state, false);
        return;
    }

    let Ok(me) = g.player() else { return };

    // 1. Check automatic precinct booking drop-off proximity (driving or escorting suspect to precinct).
    if let Ok(ppos) = ped.position() {
        let (_, nearest_st, nearest_dist) = career::nearest_station(ppos);
        let target_st = career::station_by_index(booking_idx);
        let dx = target_st.booking_pos.x - ppos.x;
        let dy = target_st.booking_pos.y - ppos.y;
        let target_dist_sq = dx * dx + dy * dy;
        if nearest_dist <= PRECINCT_DROPOFF_RADIUS_M
            || target_dist_sq <= PRECINCT_DROPOFF_RADIUS_M * PRECINCT_DROPOFF_RADIUS_M
        {
            let _ = complete_booking(g, state, BookingMethod::PrecinctDropOff(nearest_st.name));
            return;
        }
    }

    // 2. Check Prisoner Transport Unit arrival / pickup.
    if let Some((t_veh_h, t_drv_h, dispatched_ms, dest)) = transport_info {
        let now = g.now_ms();
        let arrived = g
            .vehicle_from_handle(t_veh_h)
            .and_then(|v| v.position().ok())
            .zip(ped.position().ok())
            .is_some_and(|(vp, pp)| vp.distance(pp) <= TRANSPORT_ARRIVE_RADIUS_M);
        let timed_out = now >= dispatched_ms.saturating_add(TRANSPORT_FALLBACK_MS);

        if arrived || timed_out {
            let _ = complete_booking(g, state, BookingMethod::TransportUnit);
            return;
        }
        // Keep transport unit driving toward suspect if it stopped early.
        if let (Some(drv), Some(veh)) = (g.ped_from_handle(t_drv_h), g.vehicle_from_handle(t_veh_h)) {
            let speed = veh.entity().speed().unwrap_or(0.0);
            if speed < 1.0 && now >= dispatched_ms.saturating_add(4000) {
                let target = ped.position().unwrap_or(dest);
                let _ = drv.drive_to(&veh, target, 22.0, DrivingStyle::NORMAL, 10.0);
            }
        }
    }

    // 3. Normal escort / hold logic.
    if escorting {
        let my_car = me.vehicle().ok().flatten();
        let ped_car = ped.vehicle().ok().flatten();
        match (my_car, ped_car) {
            (Some(mc), Some(pc)) if mc.address() == pc.address() => {}
            (Some(mc), _) => {
                let entering = task_active(g, &ped, TaskKind::ENTER_VEHICLE);
                if !entering {
                    let seat = pick_free_passenger_seat(&mc).unwrap_or(Seat::Passenger(0));
                    let _ = ped.enter_vehicle(&mc, seat, Gait::Run, Some(20_000));
                }
            }
            (None, Some(pc)) => {
                let leaving = task_active(g, &ped, TaskKind::LEAVE_VEHICLE);
                if !leaving {
                    let _ = ped.leave_vehicle(&pc);
                }
            }
            (None, None) => {
                let following = task_active(g, &ped, TaskKind::FOLLOW);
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
        let standing = task_active(g, &ped, TaskKind::STAND_STILL);
        if !standing {
            let _ = ped.stand_still(None);
        }
    }
}

#[derive(Clone, Copy)]
pub enum BookingMethod {
    PrecinctDropOff(&'static str),
    TransportUnit,
    FieldBooking,
}

pub fn book_detained_suspect(g: &Game<'_>, state: &Shared) -> Result<()> {
    let near_precinct = state
        .borrow()
        .detained
        .as_ref()
        .and_then(|d| g.ped_from_handle(d.ped))
        .and_then(|p| p.position().ok())
        .map(career::nearest_station)
        .filter(|(_, _, dist)| *dist <= PRECINCT_DROPOFF_RADIUS_M * 2.0);

    let method = match near_precinct {
        Some((_, st, _)) => BookingMethod::PrecinctDropOff(st.name),
        None => BookingMethod::FieldBooking,
    };
    complete_booking(g, state, method)
}

pub fn complete_booking(g: &Game<'_>, state: &Shared, method: BookingMethod) -> Result<()> {
    let taken = state.borrow_mut().detained.take();
    let Some(det) = taken else {
        let _ = g.notify("LFR: No detained suspect to book.");
        return Ok(());
    };

    cleanup_detained_entities(g, &det, true);

    let (case, total_arrests, station, rep_bonus) = {
        let now = g.now_ms();
        let mut st = state.borrow_mut();
        st.stats.arrests_booked = st.stats.arrests_booked.saturating_add(1);
        if let Some(c) = st.callout.as_mut() {
            c.suspects.retain(|&h| h != det.ped);
        }
        let station = st.active_station();
        let rep_bonus = match method {
            BookingMethod::PrecinctDropOff(_) => 20,
            BookingMethod::TransportUnit | BookingMethod::FieldBooking => 15,
        };
        st.career.apply_rep(rep_bonus);
        let rand_val = st.next_rand(now ^ 0xB00C);
        let mut career_copy = st.career.clone();
        let case = st.docket.file_booking(
            &mut career_copy,
            det.suspect_name.clone(),
            det.charge,
            station.agency_tag,
            now,
            rand_val,
        );
        st.career = career_copy;
        (case, st.stats.arrests_booked, station, rep_bonus)
    };

    crate::save_settings(g, state);

    let via = match method {
        BookingMethod::PrecinctDropOff(name) => format!("Precinct drop-off at {name}"),
        BookingMethod::TransportUnit => String::from("Prisoner Transport Unit handoff"),
        BookingMethod::FieldBooking => String::from("Precinct intake filed"),
    };
    let msg = career::radio_dispatch(
        station,
        "10-15",
        &format!(
            "Booked {} (Case #{}, {}) via {via} [+{rep_bonus} Rep | Shift: {total_arrests}]",
            case.suspect,
            case.id,
            case.charge.label()
        ),
    );
    viper::log!("LFR: {msg}");
    let _ = g.notify(&msg);
    let _ = g.subtitle(&msg, 5500);
    Ok(())
}

/// Files a synthetic booking directly into the Court Docket (used by headless quicktest).
pub fn quick_book_test_case(g: &Game<'_>, state: &Shared, charge: ChargeKind) -> career::CourtCase {
    let now = g.now_ms();
    let case = {
        let mut st = state.borrow_mut();
        let station = st.active_station();
        let rand_val = st.next_rand(now ^ 0xCAFE);
        let name = career::suspect_name(rand_val);
        st.stats.arrests_booked = st.stats.arrests_booked.saturating_add(1);
        st.career.apply_rep(20);
        let mut career_copy = st.career.clone();
        let c = st.docket.file_booking(
            &mut career_copy,
            name,
            charge,
            station.agency_tag,
            now,
            rand_val,
        );
        st.career = career_copy;
        c
    };
    crate::save_settings(g, state);
    case
}

fn cleanup_detained_entities(g: &Game<'_>, det: &DetainedSuspect, delete_suspect: bool) {
    if let Some(b) = det.blip {
        let _ = g.remove_blip(b);
    }
    if let Some(bb) = det.booking_blip {
        let _ = g.remove_blip(bb);
    }
    if let Some(tr) = det.transport.as_ref() {
        if let Some(tb) = tr.blip {
            let _ = g.remove_blip(tb);
        }
        if let Some(drv) = g.ped_from_handle(tr.driver) {
            let _ = drv.entity().delete();
        }
        if let Some(veh) = g.vehicle_from_handle(tr.vehicle) {
            let _ = veh.entity().delete();
        }
    }
    if delete_suspect {
        if let Some(ped) = g.ped_from_handle(det.ped) {
            if ped.entity().delete().is_err() {
                let _ = ped.clear_tasks();
                let _ = ped.wander();
            }
        }
    }
}

pub fn clear_detained(g: &Game<'_>, state: &Shared, release_wander: bool) {
    let taken = state.borrow_mut().detained.take();
    let Some(det) = taken else { return };
    cleanup_detained_entities(g, &det, false);
    if release_wander {
        if let Some(ped) = g.ped_from_handle(det.ped) {
            let _ = ped.clear_tasks();
            let _ = ped.wander();
        }
    }
}

pub fn pick_free_passenger_seat(car: &Vehicle<'_>) -> Option<Seat> {
    let max = car.passenger_seats().unwrap_or(0).min(6) as u8;
    for i in 0..max {
        let s = Seat::Passenger(i);
        if car.is_seat_free(s).unwrap_or(false) {
            return Some(s);
        }
    }
    None
}
