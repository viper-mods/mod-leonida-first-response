//! Detain, arrest & booking.

use alloc::format;
use alloc::vec::Vec;

use viper::{Blip, BlipType, Gait, Game, Ped, Result, ScriptHandle, Seat, TaskKind, Vec3, Vehicle};

use crate::util::{is_alive, task_active};
use crate::Shared;

const DETAIN_RADIUS_M: f32 = 10.0;

pub struct DetainedSuspect {
    pub ped: ScriptHandle,
    pub blip: Option<Blip>,
    pub escorting: bool,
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

    detain_specific_ped(g, state, &ped)
}

pub fn detain_specific_ped(g: &Game<'_>, state: &Shared, ped: &Ped<'_>) -> Result<()> {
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
        st.detained.as_ref().map(|d| (d.ped, d.escorting))
    };
    let Some((ped_h, escorting)) = info else {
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

pub fn book_detained_suspect(g: &Game<'_>, state: &Shared) -> Result<()> {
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

pub fn clear_detained(g: &Game<'_>, state: &Shared, release_wander: bool) {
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
