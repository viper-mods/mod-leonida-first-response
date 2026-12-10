//! The one police spawn system: a cruiser with two armed officers that streams in, spawns some
//! distance away and drives Code 3 to a target. On-duty backup and civilian 911 calls both use it;
//! they differ only in the [`UnitSpec`] they pass and in what they do once the unit is out.

use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;

use viper::{
    Blip, BlipType, DrivingStyle, Error, Gait, Game, Model, RelationshipGroup, ScriptHandle, Seat,
    Vec3, Weapon,
};

use crate::util;

/// Verified patrol officer models (human police officers).
pub const PATROL_OFFICER_MODELS: &[u64] = &[
    0x38F7_2C47_5916_5F35, // s_m_m_dirtycops_00
    0xA818_DEF9_0575_E389, // s_m_m_dirtycops_01
    0x1790_F600_F07B_321B, // s_f_m_dirtycops_00
    0xA562_4D7F_943B_F2D0, // s_m_x_aa_parkranger_00
];

/// Verified SWAT / Tactical officer models.
pub const SWAT_OFFICER_MODELS: &[u64] = &[
    0xE309_3586_4A8F_DB5A, // s_m_x_aa_armoredswat_00
    0x7836_2824_84C6_4B0B, // s_m_x_aa_coastguardtacticallight_00
    0xEE73_56B2_4682_FB94, // s_m_x_aa_elitecoastguard_00
];

pub const OFFICER_AMMO: u32 = 250;

/// How a unit's blips look.
#[derive(Clone, Copy)]
pub struct UnitBlips {
    /// A flashing blip on the cruiser with this name, if any.
    pub vehicle: Option<&'static str>,
    /// Officer blips: name and colour.
    pub officer: &'static str,
    pub officer_style: BlipType,
    /// Blip officers even while they ride in a blipped cruiser.
    pub officers_always: bool,
}

/// What to spawn and where to send it.
#[derive(Clone, Copy)]
pub struct UnitSpec {
    pub officers: usize,
    pub officer_models: [Model; 2],
    pub vehicle: Option<Model>,
    pub spawn: Vec3,
    pub heading: f32,
    pub target: Vec3,
    pub drive_speed: f32,
    pub group: Option<RelationshipGroup>,
    pub health: i32,
    pub accuracy: u32,
    pub weapon: Option<Weapon>,
    pub on_foot_gait: Gait,
    pub blips: UnitBlips,
}

impl UnitSpec {
    /// A two-officer unit with the officer models, vehicle and weapon picked for `swat`.
    pub fn new(g: &Game<'_>, swat: bool, salt: u64, spawn: Vec3, target: Vec3, blips: UnitBlips) -> Self {
        let pool = if swat { SWAT_OFFICER_MODELS } else { PATROL_OFFICER_MODELS };
        let m1 = Model::from_hash(pool[(salt as usize) % pool.len()]);
        let m2 = Model::from_hash(pool[((salt as usize) + 1) % pool.len()]);
        let vehicle = util::pick_police_vehicle(g, swat, salt.rotate_left(17)).map(|e| e.vm.model);
        let weapons = g.weapons();
        let weapon = if swat {
            util::pick_weapon_by_group(&weapons, &["rifle", "smg", "shotgun"], &["carbine", "rifle", "smg"])
                .or_else(|| util::pick_weapon_by_group(&weapons, &["pistol"], &["pistol"]))
        } else {
            util::pick_weapon_by_group(&weapons, &["pistol", "shotgun"], &["pistol", "shotgun"])
        };
        Self {
            officers: 2,
            officer_models: [m1, m2],
            vehicle,
            spawn,
            heading: util::heading_toward(spawn, target),
            target,
            drive_speed: 26.0,
            group: None,
            health: if swat { 400 } else { 250 },
            accuracy: if swat { 90 } else { 78 },
            weapon,
            on_foot_gait: Gait::Sprint,
            blips,
        }
    }
}

/// What came out of a spawn: the cruiser (if one spawned), officers (driver first) and blips.
pub struct SpawnedUnit {
    pub vehicle: Option<ScriptHandle>,
    pub officers: Vec<ScriptHandle>,
    pub blips: Vec<Blip>,
}

/// A spawn point `dist` metres from `center`, on the ground, at `angle` (a GTA heading).
pub fn spawn_point(g: &Game<'_>, center: Vec3, angle: f32, dist: f32) -> Vec3 {
    let (x, y) = util::point_at(center, angle, dist);
    Vec3::new(x, y, util::resolve_ground_z(g, x, y, center.z))
}

/// Streams the models, spawns the unit and sends it to `spec.target`, then hands it to `done`.
/// `wanted` is asked before the officers spawn: when it says no (the call was cancelled), the
/// cruiser is deleted and `done` is not called.
pub fn spawn_unit(
    g: &Game<'_>,
    spec: UnitSpec,
    wanted: impl Fn() -> bool + 'static,
    done: impl FnOnce(&Game<'_>, SpawnedUnit) + 'static,
) {
    let count = spec.officers.clamp(1, 2);
    let veh_slot: Rc<RefCell<Option<ScriptHandle>>> = Rc::new(RefCell::new(None));
    let veh_slot_2 = veh_slot.clone();
    let mut done = Some(done);
    let release = move |g: &Game<'_>| {
        let _ = g.release_model(spec.officer_models[0]);
        if count > 1 {
            let _ = g.release_model(spec.officer_models[1]);
        }
        if let Some(vm) = spec.vehicle {
            let _ = g.release_model(vm);
        }
    };

    g.sequence("lfr_spawn_police_unit")
        .then(move |g| {
            let mut ready = g.request_model(spec.officer_models[0])?;
            if count > 1 {
                ready &= g.request_model(spec.officer_models[1])?;
            }
            if let Some(vm) = spec.vehicle {
                ready &= g.request_model(vm)?;
            }
            if !ready {
                return Err(Error::ModelStreaming);
            }
            if let Some(vm) = spec.vehicle {
                if let Ok(car) = g.spawn_vehicle(vm, spec.spawn, spec.heading) {
                    *veh_slot.borrow_mut() = car.handle().ok();
                }
            }
            Ok(())
        })
        .wait(if spec.vehicle.is_some() { 350 } else { 50 })
        .then(move |g| {
            let veh_h = *veh_slot_2.borrow();
            if !wanted() {
                if let Some(v) = veh_h.and_then(|h| g.vehicle_from_handle(h)) {
                    let _ = v.entity().delete();
                }
                release(g);
                return Ok(());
            }

            let veh = veh_h.and_then(|h| g.vehicle_from_handle(h));
            let mut blips = Vec::new();
            if let Some(ref v) = veh {
                let _ = v.repair();
                let _ = v.set_engine_on(true, true, false);
                if let Some(name) = spec.blips.vehicle {
                    if let Ok(b) = g.add_blip_on_vehicle(BlipType::CAR, v) {
                        let _ = g.set_blip_style(b, BlipType::BLUE, true);
                        let _ = g.set_blip_style(b, BlipType::FLASH, true);
                        let _ = g.set_blip_name(b, name);
                        blips.push(b);
                    }
                }
            }

            let mut officers = Vec::new();
            for i in 0..count {
                let side = if i % 2 == 0 { 2.5 } else { -2.5 };
                let at = Vec3::new(spec.spawn.x + side, spec.spawn.y, spec.spawn.z);
                let Ok(officer) = g.spawn_ped(spec.officer_models[i], at, spec.heading) else {
                    continue;
                };
                if let Some(grp) = spec.group {
                    let _ = officer.set_relationship_group(grp);
                }
                let _ = officer.set_max_health(spec.health);
                let _ = officer.set_health(spec.health);
                let _ = officer.set_accuracy(spec.accuracy);
                if let Some(w) = spec.weapon {
                    let _ = g.give_weapon(&officer, w, OFFICER_AMMO);
                }
                if let Some(ref v) = veh {
                    let seat = if i == 0 { Seat::Driver } else { Seat::Passenger(0) };
                    let _ = officer.put_in_vehicle(v, seat);
                } else {
                    let _ = officer.go_to(spec.target, spec.on_foot_gait);
                }
                let Ok(h) = officer.handle() else { continue };
                if veh.is_none() || spec.blips.officers_always {
                    if let Ok(b) = g.add_blip_on_ped(BlipType::LOCATION, &officer) {
                        let _ = g.set_blip_style(b, spec.blips.officer_style, true);
                        let _ = g.set_blip_name(b, spec.blips.officer);
                        blips.push(b);
                    }
                }
                officers.push(h);
            }
            release(g);

            // The driver takes the cruiser to the target, Code 3.
            if let (Some(ref v), Some(&drv_h)) = (&veh, officers.first()) {
                if let Some(driver) = g.ped_from_handle(drv_h) {
                    let _ = driver.drive_to(v, spec.target, spec.drive_speed, DrivingStyle::NORMAL, 16.0);
                }
            }

            let unit = SpawnedUnit {
                vehicle: veh.as_ref().and(veh_h),
                officers,
                blips,
            };
            if let Some(done) = done.take() {
                done(g, unit);
            }
            Ok(())
        })
        .start();
}

/// Stops a cruiser and gets its officers out.
pub fn dismount(g: &Game<'_>, vehicle: Option<ScriptHandle>, officers: &[ScriptHandle]) {
    let Some(v) = vehicle.and_then(|h| g.vehicle_from_handle(h)) else { return };
    let _ = v.entity().set_velocity(Vec3::new(0.0, 0.0, 0.0));
    for &oh in officers {
        if let Some(p) = g.ped_from_handle(oh) {
            if p.vehicle().ok().flatten().is_some() {
                let _ = p.leave_vehicle(&v);
            }
        }
    }
}

/// Deletes spawned officers and vehicles and removes blips.
pub fn delete_all(g: &Game<'_>, peds: &[ScriptHandle], vehicles: &[ScriptHandle], blips: Vec<Blip>) {
    for b in blips {
        let _ = g.remove_blip(b);
    }
    for &h in peds {
        if let Some(p) = g.ped_from_handle(h) {
            let _ = p.entity().delete();
        }
    }
    for &h in vehicles {
        if let Some(v) = g.vehicle_from_handle(h) {
            let _ = v.entity().delete();
        }
    }
}
