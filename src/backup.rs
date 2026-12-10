//! AI police backup (on duty): officers in real police vehicles arriving from 55–80 m away, who
//! dismount, join the player's squad and engage callout suspects.

use alloc::format;
use alloc::vec::Vec;

use viper::{BlipType, Flow, Formation, Gait, Game, RelationshipGroup, Result, ScriptHandle, TaskId, Vec3};

use crate::police::{self, UnitBlips, UnitSpec};
use crate::util::is_alive;
use crate::Shared;

const BACKUP_APPROACH_TICK_MS: u64 = 500;
const BACKUP_SPAWN_MIN_DIST_M: f32 = 55.0;
const BACKUP_SPAWN_MAX_DIST_M: f32 = 80.0;
const BACKUP_DISMOUNT_DIST_M: f32 = 22.0;
const BACKUP_APPROACH_TIMEOUT_MS: u64 = 18_000;
pub const MAX_BACKUP_OFFICERS: usize = 6;

struct EnRouteBackup {
    vehicle: ScriptHandle,
    driver: ScriptHandle,
    passenger: Option<ScriptHandle>,
    target: Vec3,
    swat: bool,
    dispatched_at_ms: u64,
}

#[derive(Default)]
pub struct BackupUnits {
    pub peds: Vec<ScriptHandle>,
    blips: Vec<viper::Blip>,
    pub vehicles: Vec<ScriptHandle>,
    en_route: Vec<EnRouteBackup>,
    approach_task: Option<TaskId>,
    squad: Option<TaskId>,
}

impl BackupUnits {
    pub fn en_route_count(&self) -> usize {
        self.en_route.len()
    }
}

fn unit_label(swat: bool) -> &'static str {
    if swat {
        "Tactical / SWAT"
    } else {
        "Local Patrol"
    }
}

pub fn call_backup_unit(g: &Game<'_>, state: &Shared, swat: bool) -> Result<()> {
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
        // Drive toward the player (or the active callout if the player is already near it).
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

    // Spawn 55–80 m away (behind / offset from the player) facing the player or scene.
    let span = BACKUP_SPAWN_MAX_DIST_M - BACKUP_SPAWN_MIN_DIST_M;
    let dist = BACKUP_SPAWN_MIN_DIST_M + ((r2 % 100) as f32 / 100.0) * span;
    let angle_offset = ((r1 % 120) as f32 - 60.0) * (core::f32::consts::PI / 180.0);
    let spawn = police::spawn_point(g, my_pos, my_heading + core::f32::consts::PI + angle_offset, dist);

    let blips = UnitBlips {
        vehicle: None,
        officer: if swat { "SWAT Backup" } else { "Patrol Backup" },
        officer_style: BlipType::FRIENDLY,
        officers_always: true,
    };
    let mut spec = UnitSpec::new(g, swat, r1 ^ r2, spawn, target_pos, blips);
    spec.officers = 2usize.min(MAX_BACKUP_OFFICERS - current_live);
    spec.group = Some(RelationshipGroup::PLAYER);

    let label = unit_label(swat);
    let _ = g.notify(&format!("LFR: Dispatching {label} backup — en route from {dist:.0} m..."));

    let st = state.clone();
    police::spawn_unit(
        g,
        spec,
        || true,
        move |g, unit| {
            {
                let mut s = st.borrow_mut();
                s.backup.peds.extend_from_slice(&unit.officers);
                s.backup.blips.extend(unit.blips);
                if let Some(vh) = unit.vehicle {
                    s.backup.vehicles.push(vh);
                }
            }
            if unit.officers.is_empty() {
                let _ = g.notify("LFR: Failed to deploy backup officers.");
                return;
            }
            // Drive in from a distance, then dismount and join the squad on arrival.
            if let (Some(vh), Some(&drv_h)) = (unit.vehicle, unit.officers.first()) {
                st.borrow_mut().backup.en_route.push(EnRouteBackup {
                    vehicle: vh,
                    driver: drv_h,
                    passenger: unit.officers.get(1).copied(),
                    target: target_pos,
                    swat,
                    dispatched_at_ms: g.now_ms(),
                });
                ensure_backup_approach_watcher(g, &st);
                let _ = g.subtitle(&format!("Dispatch: {label} unit responding Code 3!"), 4500);
            } else {
                // On foot: join the squad at once.
                let _ = restart_backup_squad(g, &st);
                let _ = order_backup_engage_callout(g, &st);
            }
        },
    );
    Ok(())
}

fn ensure_backup_approach_watcher(g: &Game<'_>, state: &Shared) {
    if state.borrow().backup.approach_task.is_some() {
        return;
    }
    let st = state.clone();
    let id = g.every(BACKUP_APPROACH_TICK_MS, move |g| tick_en_route_backup(g, &st));
    state.borrow_mut().backup.approach_task = Some(id);
}

fn tick_en_route_backup(g: &Game<'_>, state: &Shared) -> Result<Flow> {
    let now = g.now_ms();
    let my_pos = g.player().and_then(|p| p.position()).ok();

    let mut arrived: Vec<EnRouteBackup> = Vec::new();
    let still_en_route = {
        let mut st = state.borrow_mut();
        let mut remaining = Vec::new();
        for unit in st.backup.en_route.drain(..) {
            let drv = g.ped_from_handle(unit.driver);
            let veh = g.vehicle_from_handle(unit.vehicle);
            if !drv.as_ref().is_some_and(is_alive) {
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
            let mut crew = alloc::vec![unit.driver];
            crew.extend(unit.passenger);
            police::dismount(g, Some(unit.vehicle), &crew);
            let _ = g.notify(&format!("LFR: {} backup arrived on scene!", unit_label(unit.swat)));
        }

        // Wait briefly for the dismount, then join the squad and engage callout suspects.
        let st_join = state.clone();
        g.after(1200, move |g| {
            let _ = restart_backup_squad(g, &st_join);
            let _ = order_backup_engage_callout(g, &st_join);
            Ok(())
        });
    }

    Ok(if still_en_route { Flow::Continue } else { Flow::Stop })
}

fn restart_backup_squad(g: &Game<'_>, state: &Shared) -> Result<()> {
    let old_squad = state.borrow_mut().backup.squad.take();
    if let Some(id) = old_squad {
        g.cancel(id);
    }

    // Only officers who are not still driving in an en-route cruiser.
    let (peds, en_route_peds): (Vec<ScriptHandle>, Vec<ScriptHandle>) = {
        let st = state.borrow();
        let mut er = Vec::new();
        for u in &st.backup.en_route {
            er.push(u.driver);
            er.extend(u.passenger);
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

pub fn order_backup_engage_callout(g: &Game<'_>, state: &Shared) -> Result<()> {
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

pub fn dismiss_all_backup(g: &Game<'_>, state: &Shared, notify: bool) {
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
    police::delete_all(g, &peds, &vehicles, blips);

    if notify {
        let _ = g.notify("LFR: All backup units dismissed.");
    }
}
