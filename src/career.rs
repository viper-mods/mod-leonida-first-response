//! Patrol Stations, 10-Code Radio Dispatch, Scored Stop Decisions, Officer Career & Reputation,
//! and the Precinct Booking -> Court Docket pipeline.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use viper::Vec3;

// -------------------------------------------------------------------------------------------------
// Patrol Stations & Agency Presets (verified Leonida coordinates)
// -------------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub struct PatrolStation {
    pub id: &'static str,
    pub name: &'static str,
    pub agency_tag: &'static str,
    pub callsign: &'static str,
    pub district: &'static str,
    pub booking_pos: Vec3,
    pub prefer_sheriff_cruiser: bool,
}

pub const STATIONS: &[PatrolStation] = &[
    PatrolStation {
        id: "vcpd_vice_beach",
        name: "VCPD Vice Beach Precinct",
        agency_tag: "VCPD",
        callsign: "1-ADAM-12",
        district: "Vice Beach",
        booking_pos: Vec3::new(1353.6, 888.8, 40.0),
        prefer_sheriff_cruiser: false,
    },
    PatrolStation {
        id: "lkso_keys",
        name: "Leonida Keys Sheriff's Office",
        agency_tag: "LKSO",
        callsign: "2-KING-4",
        district: "Key Lento",
        booking_pos: Vec3::new(-2351.8, -5522.5, 6.9),
        prefer_sheriff_cruiser: true,
    },
    PatrolStation {
        id: "pgpd_gellhorn",
        name: "Port Gellhorn Police Dept",
        agency_tag: "PGPD",
        callsign: "4-LINCOLN-8",
        district: "Port Gellhorn",
        booking_pos: Vec3::new(-6500.6, 3967.7, 40.0),
        prefer_sheriff_cruiser: false,
    },
    PatrolStation {
        id: "lhp_central",
        name: "Leonida Highway Patrol",
        agency_tag: "LHP",
        callsign: "5-HENRY-1",
        district: "Belville Highway Corridor",
        booking_pos: Vec3::new(-1276.0, 2884.3, 40.0),
        prefer_sheriff_cruiser: false,
    },
];

pub fn station_by_index(idx: usize) -> &'static PatrolStation {
    &STATIONS[idx % STATIONS.len()]
}

/// Finds the nearest precinct booking station to `pos` (2D horizontal distance) and returns
/// `(station_index, station, distance_m)`.
pub fn nearest_station(pos: Vec3) -> (usize, &'static PatrolStation, f32) {
    let mut best_idx = 0usize;
    let mut best_d2 = f32::MAX;
    for (i, st) in STATIONS.iter().enumerate() {
        let dx = st.booking_pos.x - pos.x;
        let dy = st.booking_pos.y - pos.y;
        let d2 = dx * dx + dy * dy;
        if d2 < best_d2 {
            best_d2 = d2;
            best_idx = i;
        }
    }
    (best_idx, &STATIONS[best_idx], approx_sqrt(best_d2))
}

fn approx_sqrt(x: f32) -> f32 {
    if x <= 0.0 || !x.is_finite() {
        return 0.0;
    }
    let mut g = x * 0.5;
    for _ in 0..8 {
        if g <= 0.0 {
            return 0.0;
        }
        g = 0.5 * (g + x / g);
    }
    g
}

// -------------------------------------------------------------------------------------------------
// Authentic 10-Code Radio Dispatch Formatting
// -------------------------------------------------------------------------------------------------

/// Formats an authentic 10-code police radio dispatch line for the officer's selected station.
pub fn radio_dispatch(station: &PatrolStation, ten_code: &str, message: &str) -> String {
    format!("[{} {}] {} — {}", station.agency_tag, station.callsign, ten_code, message)
}

// -------------------------------------------------------------------------------------------------
// Scored Traffic-Stop & Detention Decisions
// -------------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopInfraction {
    /// Valid license, current registration, no warrants.
    Clean,
    /// Expired registration / minor moving infraction (citation advised).
    ExpiredRegistration,
    /// Active felony arrest warrant on file (arrest / 10-15 advised).
    ActiveWarrant,
}

impl StopInfraction {
    pub fn from_seed(seed: u64) -> Self {
        match (seed >> 16) % 10 {
            0..=4 => Self::Clean,
            5..=7 => Self::ExpiredRegistration,
            _ => Self::ActiveWarrant,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Clean => "Clean Record",
            Self::ExpiredRegistration => "Expired Registration",
            Self::ActiveWarrant => "Active Felony Warrant",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopDecision {
    Warning,
    Citation,
    Arrest,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StopEvaluation {
    pub rep_delta: i32,
    pub is_good: bool,
    pub verdict: &'static str,
}

/// Evaluates an officer's stop disposition against the driver's actual record.
pub fn evaluate_stop_decision(
    infraction: StopInfraction,
    decision: StopDecision,
) -> StopEvaluation {
    match (infraction, decision) {
        (StopInfraction::Clean, StopDecision::Warning) => StopEvaluation {
            rep_delta: 10,
            is_good: true,
            verdict: "Good discretion — clean motorist released with warning",
        },
        (StopInfraction::Clean, StopDecision::Citation) => StopEvaluation {
            rep_delta: -15,
            is_good: false,
            verdict: "Unjustified citation — driver had a clean record",
        },
        (StopInfraction::Clean, StopDecision::Arrest) => StopEvaluation {
            rep_delta: -25,
            is_good: false,
            verdict: "Wrongful arrest — no probable cause on clean motorist",
        },
        (StopInfraction::ExpiredRegistration, StopDecision::Warning) => StopEvaluation {
            rep_delta: 5,
            is_good: true,
            verdict: "Reasonable courtesy warning for minor registration violation",
        },
        (StopInfraction::ExpiredRegistration, StopDecision::Citation) => StopEvaluation {
            rep_delta: 15,
            is_good: true,
            verdict: "Proper citation issued for expired registration",
        },
        (StopInfraction::ExpiredRegistration, StopDecision::Arrest) => StopEvaluation {
            rep_delta: -15,
            is_good: false,
            verdict: "Disproportionate arrest — citation infraction only",
        },
        (StopInfraction::ActiveWarrant, StopDecision::Warning) => StopEvaluation {
            rep_delta: -20,
            is_good: false,
            verdict: "Missed felony warrant — wanted subject released",
        },
        (StopInfraction::ActiveWarrant, StopDecision::Citation) => StopEvaluation {
            rep_delta: -10,
            is_good: false,
            verdict: "Missed felony warrant — cited instead of 10-15 arrest",
        },
        (StopInfraction::ActiveWarrant, StopDecision::Arrest) => StopEvaluation {
            rep_delta: 25,
            is_good: true,
            verdict: "Excellent catch — 10-29 warrant subject taken into custody",
        },
    }
}

// -------------------------------------------------------------------------------------------------
// Persisted Officer Career & Reputation
// -------------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CareerProfile {
    pub reputation: i32,
    pub stops_good: u32,
    pub stops_bad: u32,
    pub warnings_issued: u32,
    pub citations_issued: u32,
    pub bookings_completed: u32,
    pub convictions: u32,
    pub dismissals: u32,
    pub callouts_resolved: u32,
    pub next_case_id: u32,
}

impl Default for CareerProfile {
    fn default() -> Self {
        Self {
            reputation: 50,
            stops_good: 0,
            stops_bad: 0,
            warnings_issued: 0,
            citations_issued: 0,
            bookings_completed: 0,
            convictions: 0,
            dismissals: 0,
            callouts_resolved: 0,
            next_case_id: 101,
        }
    }
}

impl CareerProfile {
    pub fn apply_rep(&mut self, delta: i32) {
        self.reputation = self.reputation.saturating_add(delta).clamp(-100, 10_000);
    }

    pub fn record_stop_evaluation(&mut self, decision: StopDecision, eval: StopEvaluation) {
        self.apply_rep(eval.rep_delta);
        if eval.is_good {
            self.stops_good = self.stops_good.saturating_add(1);
        } else {
            self.stops_bad = self.stops_bad.saturating_add(1);
        }
        match decision {
            StopDecision::Warning => {
                self.warnings_issued = self.warnings_issued.saturating_add(1);
            }
            StopDecision::Citation => {
                self.citations_issued = self.citations_issued.saturating_add(1);
            }
            StopDecision::Arrest => {}
        }
    }

    pub fn rank(&self) -> &'static str {
        match self.reputation {
            r if r < 50 => "Cadet",
            50..=149 => "Probationary Officer",
            150..=299 => "Patrol Officer",
            300..=499 => "Senior Officer",
            500..=749 => "Corporal",
            750..=1099 => "Sergeant",
            1100..=1499 => "Lieutenant",
            _ => "Captain",
        }
    }

    pub fn standing(&self) -> &'static str {
        let total = self.stops_good + self.stops_bad;
        if self.reputation < 0 || (total >= 3 && self.stops_bad > self.stops_good) {
            "Internal Affairs Watch"
        } else if self.reputation >= 400 && self.stops_bad * 3 <= self.stops_good {
            "Exemplary"
        } else if self.reputation >= 50 {
            "Good Standing"
        } else {
            "Probationary Review"
        }
    }

    pub fn accuracy_percent(&self) -> u32 {
        let total = self.stops_good + self.stops_bad;
        if total == 0 {
            100
        } else {
            (self.stops_good * 100) / total
        }
    }
}

// -------------------------------------------------------------------------------------------------
// Precinct Booking & Court Docket
// -------------------------------------------------------------------------------------------------

/// Maximum retained cases in the Court Docket (oldest resolved cases pruned automatically).
pub const MAX_DOCKET_CASES: usize = 16;
/// Minimum/maximum in-game delay (ms) before a booked case reaches a court ruling.
pub const COURT_RESOLVE_MIN_MS: u64 = 45_000;
pub const COURT_RESOLVE_SPAN_MS: u64 = 45_000;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChargeKind {
    FelonyWarrant = 0,
    ArmedAssault = 1,
    StolenVehicle = 2,
    HitAndRun = 3,
    DisorderlyConduct = 4,
    UnlawfulDetention = 5,
}

impl ChargeKind {
    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::FelonyWarrant,
            1 => Self::ArmedAssault,
            2 => Self::StolenVehicle,
            3 => Self::HitAndRun,
            4 => Self::DisorderlyConduct,
            _ => Self::UnlawfulDetention,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::FelonyWarrant => "Active Felony Warrant",
            Self::ArmedAssault => "Aggravated Armed Assault",
            Self::StolenVehicle => "Grand Theft Auto / Evading",
            Self::HitAndRun => "Felony Hit-and-Run (10-50)",
            Self::DisorderlyConduct => "Resisting / Disorderly Conduct",
            Self::UnlawfulDetention => "Disputed Detention (No Warrant)",
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CourtOutcome {
    BailPosted = 0,
    GuiltyPleaFineProbation = 1,
    CountyJail18Mo = 2,
    StatePrison4Yr = 3,
    CommunityService = 4,
    DismissedInsufficientEvidence = 5,
}

impl CourtOutcome {
    pub fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            0 => Self::BailPosted,
            1 => Self::GuiltyPleaFineProbation,
            2 => Self::CountyJail18Mo,
            3 => Self::StatePrison4Yr,
            4 => Self::CommunityService,
            5 => Self::DismissedInsufficientEvidence,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::BailPosted => "Bail Posted ($5,000) — Trial Set",
            Self::GuiltyPleaFineProbation => "Guilty Plea — $1,250 Fine & Probation",
            Self::CountyJail18Mo => "Convicted — 18 Mo. County Jail",
            Self::StatePrison4Yr => "Convicted — 4 Yr. Leonida State Prison",
            Self::CommunityService => "Plea Deal — Fine & Community Service",
            Self::DismissedInsufficientEvidence => "Dismissed — Insufficient Evidence",
        }
    }

    pub fn is_conviction(self) -> bool {
        matches!(
            self,
            Self::GuiltyPleaFineProbation
                | Self::CountyJail18Mo
                | Self::StatePrison4Yr
                | Self::CommunityService
        )
    }

    pub fn career_rep_delta(self) -> i32 {
        match self {
            Self::StatePrison4Yr => 15,
            Self::CountyJail18Mo => 12,
            Self::GuiltyPleaFineProbation => 10,
            Self::CommunityService => 5,
            Self::BailPosted => 5,
            Self::DismissedInsufficientEvidence => -10,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CourtCase {
    pub id: u32,
    pub suspect: String,
    pub charge: ChargeKind,
    pub agency: String,
    pub booked_ms: u64,
    pub resolve_ms: u64,
    pub outcome: Option<CourtOutcome>,
}

impl CourtCase {
    pub fn is_pending(&self) -> bool {
        self.outcome.is_none()
    }

    pub fn status_line(&self) -> String {
        match self.outcome {
            None => format!(
                "Case #{}: {} ({}) — Pending Hearing",
                self.id,
                self.suspect,
                self.charge.label()
            ),
            Some(o) => format!(
                "Case #{}: {} ({}) — {}",
                self.id,
                self.suspect,
                self.charge.label(),
                o.label()
            ),
        }
    }
}

#[derive(Default, Clone, Debug)]
pub struct CourtDocket {
    pub cases: Vec<CourtCase>,
}

impl CourtDocket {
    /// Files a newly booked prisoner into the Court Docket.
    pub fn file_booking(
        &mut self,
        career: &mut CareerProfile,
        suspect: String,
        charge: ChargeKind,
        agency: &str,
        now_ms: u64,
        rand_val: u64,
    ) -> CourtCase {
        let id = career.next_case_id;
        career.next_case_id = career.next_case_id.saturating_add(1);
        career.bookings_completed = career.bookings_completed.saturating_add(1);

        let delay = COURT_RESOLVE_MIN_MS + (rand_val % COURT_RESOLVE_SPAN_MS);
        let case = CourtCase {
            id,
            suspect,
            charge,
            agency: agency.to_string(),
            booked_ms: now_ms,
            resolve_ms: now_ms.saturating_add(delay),
            outcome: None,
        };
        self.cases.push(case.clone());
        self.prune();
        case
    }

    /// Advances the Court Docket at `now_ms`, resolving any due pending cases and updating
    /// `career` statistics. Returns the newly resolved cases for officer notifications.
    pub fn tick(
        &mut self,
        career: &mut CareerProfile,
        now_ms: u64,
        rand_seed: u64,
    ) -> Vec<CourtCase> {
        let mut resolved = Vec::new();
        for (idx, c) in self.cases.iter_mut().enumerate() {
            if c.outcome.is_none() && now_ms >= c.resolve_ms {
                let roll = rand_seed
                    .wrapping_add((c.id as u64).wrapping_mul(0x9E37_79B9))
                    .wrapping_add(idx as u64)
                    % 100;
                let outcome = pick_outcome(c.charge, roll);
                c.outcome = Some(outcome);
                if outcome.is_conviction() {
                    career.convictions = career.convictions.saturating_add(1);
                } else if outcome == CourtOutcome::DismissedInsufficientEvidence {
                    career.dismissals = career.dismissals.saturating_add(1);
                }
                career.apply_rep(outcome.career_rep_delta());
                resolved.push(c.clone());
            }
        }
        resolved
    }

    /// Forces all pending cases to resolve immediately (used by tests / shift summary).
    pub fn pending_count(&self) -> usize {
        self.cases.iter().filter(|c| c.is_pending()).count()
    }

    fn prune(&mut self) {
        while self.cases.len() > MAX_DOCKET_CASES {
            if let Some(pos) = self.cases.iter().position(|c| !c.is_pending()) {
                self.cases.remove(pos);
            } else {
                self.cases.remove(0);
            }
        }
    }

    /// Compact single-line serialization for `settings.toml` persistence.
    /// Format: `id|suspect|charge_u8|agency|outcome_u8_or_P;...`
    pub fn serialize(&self) -> String {
        let mut out = String::new();
        for (i, c) in self.cases.iter().enumerate() {
            if i > 0 {
                out.push(';');
            }
            let safe_suspect: String = c
                .suspect
                .chars()
                .map(|ch| if ch == '|' || ch == ';' || ch == '\n' { ' ' } else { ch })
                .collect();
            let safe_agency: String = c
                .agency
                .chars()
                .map(|ch| if ch == '|' || ch == ';' || ch == '\n' { ' ' } else { ch })
                .collect();
            let out_code = match c.outcome {
                Some(o) => format!("{}", o as u8),
                None => String::from("P"),
            };
            out.push_str(&format!(
                "{}|{}|{}|{}|{}",
                c.id, safe_suspect, c.charge as u8, safe_agency, out_code
            ));
        }
        out
    }

    /// Restores persisted court cases (`Pending` cases resume with a fresh resolve timer from `now_ms`).
    pub fn deserialize(raw: &str, now_ms: u64) -> Self {
        let mut cases = Vec::new();
        for entry in raw.split(';').filter(|s| !s.trim().is_empty()) {
            let mut parts = entry.split('|');
            let (Some(id_s), Some(sus), Some(ch_s), Some(ag), Some(out_s)) = (
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
            ) else {
                continue;
            };
            let (Ok(id), Ok(ch_u8)) = (id_s.parse::<u32>(), ch_s.parse::<u8>()) else {
                continue;
            };
            let outcome = if out_s == "P" {
                None
            } else {
                out_s.parse::<u8>().ok().and_then(CourtOutcome::from_u8)
            };
            cases.push(CourtCase {
                id,
                suspect: sus.to_string(),
                charge: ChargeKind::from_u8(ch_u8),
                agency: ag.to_string(),
                booked_ms: now_ms,
                resolve_ms: now_ms.saturating_add(COURT_RESOLVE_MIN_MS),
                outcome,
            });
        }
        let mut docket = Self { cases };
        docket.prune();
        docket
    }
}

fn pick_outcome(charge: ChargeKind, roll_0_99: u64) -> CourtOutcome {
    match charge {
        ChargeKind::ArmedAssault | ChargeKind::FelonyWarrant => match roll_0_99 {
            0..=44 => CourtOutcome::StatePrison4Yr,
            45..=74 => CourtOutcome::CountyJail18Mo,
            75..=89 => CourtOutcome::BailPosted,
            90..=96 => CourtOutcome::GuiltyPleaFineProbation,
            _ => CourtOutcome::DismissedInsufficientEvidence,
        },
        ChargeKind::StolenVehicle | ChargeKind::HitAndRun => match roll_0_99 {
            0..=24 => CourtOutcome::StatePrison4Yr,
            25..=59 => CourtOutcome::CountyJail18Mo,
            60..=82 => CourtOutcome::GuiltyPleaFineProbation,
            83..=94 => CourtOutcome::BailPosted,
            _ => CourtOutcome::DismissedInsufficientEvidence,
        },
        ChargeKind::DisorderlyConduct => match roll_0_99 {
            0..=44 => CourtOutcome::GuiltyPleaFineProbation,
            45..=74 => CourtOutcome::CommunityService,
            75..=89 => CourtOutcome::BailPosted,
            _ => CourtOutcome::DismissedInsufficientEvidence,
        },
        ChargeKind::UnlawfulDetention => match roll_0_99 {
            0..=79 => CourtOutcome::DismissedInsufficientEvidence,
            _ => CourtOutcome::CommunityService,
        },
    }
}

/// Generates a realistic suspect name for arrest/booking & court docket records.
pub fn suspect_name(seed: u64) -> String {
    const FIRST: &[&str] = &[
        "Marco", "Elena", "Darius", "Tessa", "Carlos", "Nadia", "Devon", "Sofia",
        "Victor", "Renee", "Hector", "Jade",
    ];
    const LAST: &[&str] = &[
        "Delgado", "Mercer", "Vance", "Castillo", "Brooks", "Navarro", "Sutton", "Reyes",
        "Caldwell", "Kowalski", "Morales", "Sterling",
    ];
    let f = FIRST[(seed as usize) % FIRST.len()];
    let l = LAST[((seed >> 8) as usize) % LAST.len()];
    format!("{f} {l}")
}

// -------------------------------------------------------------------------------------------------
// Unit Tests
// -------------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_station_matches_regions() {
        let (_, st_vb, d_vb) = nearest_station(Vec3::new(1300.0, 900.0, 20.0));
        assert_eq!(st_vb.agency_tag, "VCPD");
        assert!(d_vb < 100.0);

        let (_, st_keys, _) = nearest_station(Vec3::new(-2400.0, -5600.0, 6.0));
        assert_eq!(st_keys.agency_tag, "LKSO");

        let (_, st_pg, _) = nearest_station(Vec3::new(-6480.0, 3950.0, 30.0));
        assert_eq!(st_pg.agency_tag, "PGPD");

        let (_, st_lhp, _) = nearest_station(Vec3::new(-1250.0, 2900.0, 30.0));
        assert_eq!(st_lhp.agency_tag, "LHP");
    }

    #[test]
    fn scored_stop_reputation_and_rank_progression() {
        let mut career = CareerProfile::default();
        assert_eq!(career.rank(), "Probationary Officer");

        // Good warning on clean motorist (+10).
        let e1 = evaluate_stop_decision(StopInfraction::Clean, StopDecision::Warning);
        assert!(e1.is_good && e1.rep_delta > 0);
        career.record_stop_evaluation(StopDecision::Warning, e1);
        assert_eq!(career.reputation, 60);
        assert_eq!(career.warnings_issued, 1);

        // Good citation on expired reg (+15).
        let e2 = evaluate_stop_decision(StopInfraction::ExpiredRegistration, StopDecision::Citation);
        assert!(e2.is_good && e2.rep_delta == 15);
        career.record_stop_evaluation(StopDecision::Citation, e2);
        assert_eq!(career.reputation, 75);

        // Wrongful arrest on clean motorist (-25).
        let e3 = evaluate_stop_decision(StopInfraction::Clean, StopDecision::Arrest);
        assert!(!e3.is_good && e3.rep_delta == -25);
        career.record_stop_evaluation(StopDecision::Arrest, e3);
        assert_eq!(career.reputation, 50);
        assert_eq!(career.stops_good, 2);
        assert_eq!(career.stops_bad, 1);

        // Catching felony warrants promotes rank smoothly.
        let e4 = evaluate_stop_decision(StopInfraction::ActiveWarrant, StopDecision::Arrest);
        assert!(e4.is_good && e4.rep_delta == 25);
        for _ in 0..5 {
            career.record_stop_evaluation(StopDecision::Arrest, e4);
        }
        assert_eq!(career.reputation, 175);
        assert_eq!(career.rank(), "Patrol Officer");
    }

    #[test]
    fn court_docket_booking_resolution_and_persistence() {
        let mut career = CareerProfile::default();
        let mut docket = CourtDocket::default();

        let c1 = docket.file_booking(
            &mut career,
            String::from("Marco Vance"),
            ChargeKind::FelonyWarrant,
            "VCPD",
            10_000,
            5_000,
        );
        assert_eq!(c1.id, 101);
        assert!(c1.is_pending());
        assert_eq!(career.bookings_completed, 1);
        assert_eq!(docket.pending_count(), 1);

        // Before resolve_ms: stays pending.
        let none_yet = docket.tick(&mut career, c1.resolve_ms - 1, 12);
        assert!(none_yet.is_empty());
        assert_eq!(docket.pending_count(), 1);

        // At resolve_ms: resolves to a realistic outcome and updates career.
        let resolved = docket.tick(&mut career, c1.resolve_ms, 12);
        assert_eq!(resolved.len(), 1);
        assert!(resolved[0].outcome.is_some());
        assert_eq!(docket.pending_count(), 0);

        // Serialization round-trip preserves ID, suspect, charge, agency, and outcome.
        let raw = docket.serialize();
        let restored = CourtDocket::deserialize(&raw, 99_000);
        assert_eq!(restored.cases.len(), 1);
        assert_eq!(restored.cases[0].id, c1.id);
        assert_eq!(restored.cases[0].suspect, "Marco Vance");
        assert_eq!(restored.cases[0].charge, ChargeKind::FelonyWarrant);
        assert_eq!(restored.cases[0].agency, "VCPD");
        assert_eq!(restored.cases[0].outcome, resolved[0].outcome);
    }

    #[test]
    fn radio_dispatch_formatting() {
        let st = station_by_index(0);
        let msg = radio_dispatch(st, "10-80", "Pursuit northbound on Ocean Drive");
        assert!(msg.contains("VCPD"));
        assert!(msg.contains("1-ADAM-12"));
        assert!(msg.contains("10-80"));
    }
}
