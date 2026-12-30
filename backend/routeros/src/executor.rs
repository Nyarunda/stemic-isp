//! The executor: applies a plan of typed router changes safely, or only describes it.
//!
//! Rules, each covered by a test against the mock router:
//! * **Dry run is the default.** [`Mode::DryRun`] reads and reports; it never sends a change.
//! * **One router.** A plan with a change for any other router is refused whole, before anything is read or sent.
//! * **Gates before every change.** The caller's [`Guard`] must say writes are allowed and its locks are still held,
//!   checked again before each change. Any doubt stops the run.
//! * **Read, change, read again.** A change already in place is skipped. After a change the router is read again and
//!   the result must match; a timeout is settled by reading, never by sending again.
//! * **Stop at the first problem.** The rest of the plan is reported as not attempted. There are no retries and no resume.
//! * **Nothing sensitive in the report.** It holds the kind of change and what happened, never ids, names or values.
//!
//! Nothing here connects to a router; a [`RouterLink`] does that, and only the mock exists today.

use crate::write::{AddressedWrite, Name, ObjectId, Target, WriteCommand, WriteError};
use crate::write_mock::Outcome;

/// The most changes one run may hold.
pub const MAX_PLAN: usize = 128;

/// What the executor can see of the router, for the one thing a change touches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Observed {
    Session(bool),
    UserDisabled(Option<bool>),
    Queue(Option<(u64, u64)>),
    Ssid(Option<String>),
    Hidden(Option<bool>),
    ProfilePool(Option<String>),
    /// Whether a rule Stemic added for anti-hotspotting exists.
    AntiHotspot(bool),
    /// Whether an object a hotspot add made exists.
    Exists(bool),
    /// The attributes of an object a hotspot change touches, in canonical form; None when the object is missing.
    Fields(Option<String>),
}

/// The state a change is meant to leave behind.
pub fn desired(command: &WriteCommand) -> Observed {
    match command {
        WriteCommand::DisconnectSession { .. } => Observed::Session(false),
        WriteCommand::SetHotspotUserDisabled { disabled, .. } => {
            Observed::UserDisabled(Some(*disabled))
        }
        WriteCommand::SetQueueLimit {
            upload, download, ..
        } => Observed::Queue(Some((upload.get(), download.get()))),
        WriteCommand::SetSsid { ssid, .. } => Observed::Ssid(Some(ssid.as_str().to_string())),
        WriteCommand::SetHideSsid { hidden, .. } => Observed::Hidden(Some(*hidden)),
        WriteCommand::SetProfilePool { pool, .. } => {
            Observed::ProfilePool(Some(pool.as_str().to_string()))
        }
        WriteCommand::Hotspot(op) => {
            let spec = op.spec();
            if spec.id.is_none() {
                Observed::Exists(true)
            } else {
                Observed::Fields(Some(crate::hotspot_ops::canonical(&spec.attrs)))
            }
        }
        WriteCommand::AddAntiHotspotRule { .. } => Observed::AntiHotspot(true),
        WriteCommand::RemoveAntiHotspotRule { .. } => Observed::AntiHotspot(false),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkError;

/// A read that finds router objects by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup {
    HotspotUser(Name),
    /// Live hotspot sessions of one user.
    SessionsOf(Name),
    Queue(Name),
    WifiInterface(Name),
    /// Every hotspot user profile.
    HotspotProfiles,
    /// Every anti-hotspotting rule Stemic added.
    AntiHotspotRules,
    ProfileNamed(Name),
    PoolNamed(Name),
    /// The address on this interface.
    AddressOn(Name),
    DhcpNetwork(crate::hotspot_plan::Cidr),
    DhcpServerOn(Name),
    HotspotServerNamed(Name),
    /// The NAT rule Stemic tagged for the hotspot.
    HotspotNat,
}

/// How the executor talks to a router.
pub trait RouterLink {
    /// Find objects by name. Read only.
    fn resolve(&mut self, what: &Lookup) -> Result<Vec<ObjectId>, LinkError>;
    fn target(&self) -> Target;
    /// The address pool a hotspot server uses, if it has one.
    fn hotspot_pool(&mut self, server: &Name) -> Result<Option<Name>, LinkError>;
    /// Read the current state of whatever this change touches.
    fn observe(&mut self, command: &WriteCommand) -> Result<Observed, LinkError>;
    /// Send one change. `Ok(Outcome::TimedOut)` means no answer; the change may or may not have happened.
    fn send(&mut self, write: &AddressedWrite) -> Result<Outcome, WriteError>;
}

/// Checked before every change.
pub trait Guard {
    /// Server-wide and per-router switches are on and the router is live.
    fn writes_allowed(&mut self) -> bool;
    /// The run still holds its locks and its database session.
    fn locks_held(&mut self) -> bool;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    DryRun,
    Apply,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Halt {
    WritesOff,
    LocksLost,
    ReadFailed,
    /// The router refused the change.
    Refused,
    /// No answer, and reading afterwards shows the change did not happen.
    NoAnswerNotApplied,
    /// The router answered but reading afterwards does not show the change.
    NotVerified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Dry run: this would be sent.
    WouldChange,
    /// Already as wanted; nothing sent.
    AlreadyDone,
    /// Sent, read back, matches.
    Done,
    /// No answer, but reading afterwards shows the change is in place.
    DoneAfterNoAnswer,
    Stopped(Halt),
    NotAttempted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub kind: &'static str,
    pub status: Status,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub mode: Mode,
    pub steps: Vec<Step>,
    pub halt: Option<Halt>,
}

impl Report {
    pub fn count(&self, status: Status) -> usize {
        self.steps.iter().filter(|s| s.status == status).count()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlanError {
    #[error("a plan holds 1 to {MAX_PLAN} changes")]
    Size,
    #[error("a change in the plan is for a different router")]
    WrongRouter,
}

fn check_plan(link: &dyn RouterLink, plan: &[AddressedWrite]) -> Result<(), PlanError> {
    if plan.is_empty() || plan.len() > MAX_PLAN {
        return Err(PlanError::Size);
    }
    let me = link.target();
    if plan.iter().any(|w| *w.target() != me) {
        return Err(PlanError::WrongRouter);
    }
    Ok(())
}

pub fn run(
    mode: Mode,
    link: &mut dyn RouterLink,
    guard: &mut dyn Guard,
    plan: &[AddressedWrite],
) -> Result<Report, PlanError> {
    check_plan(link, plan)?;
    let mut steps: Vec<Step> = plan
        .iter()
        .map(|w| Step {
            kind: w.kind(),
            status: Status::NotAttempted,
        })
        .collect();
    let mut halt = None;
    for (i, write) in plan.iter().enumerate() {
        let status = one(mode, link, guard, write);
        steps[i].status = status;
        if let Status::Stopped(h) = status {
            halt = Some(h);
            break;
        }
    }
    Ok(Report { mode, steps, halt })
}

fn one(
    mode: Mode,
    link: &mut dyn RouterLink,
    guard: &mut dyn Guard,
    write: &AddressedWrite,
) -> Status {
    let want = desired(write.command());
    let Ok(before) = link.observe(write.command()) else {
        return Status::Stopped(Halt::ReadFailed);
    };
    if before == want {
        return Status::AlreadyDone;
    }
    if mode == Mode::DryRun {
        return Status::WouldChange;
    }
    if !guard.writes_allowed() {
        return Status::Stopped(Halt::WritesOff);
    }
    if !guard.locks_held() {
        return Status::Stopped(Halt::LocksLost);
    }
    let Ok(outcome) = link.send(write) else {
        return Status::Stopped(Halt::Refused);
    };
    let after = link.observe(write.command());
    match (outcome, after) {
        (_, Err(_)) => Status::Stopped(Halt::ReadFailed),
        (Outcome::Applied, Ok(seen)) if seen == want => Status::Done,
        (Outcome::Applied, Ok(_)) => Status::Stopped(Halt::NotVerified),
        (Outcome::TimedOut, Ok(seen)) if seen == want => Status::DoneAfterNoAnswer,
        (Outcome::TimedOut, Ok(_)) => Status::Stopped(Halt::NoAnswerNotApplied),
        (Outcome::Trap(_), Ok(_)) => Status::Stopped(Halt::Refused),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::write::ObjectId;
    use crate::write_mock::{Fault, MockRouter};

    struct Gates {
        allowed: bool,
        locks: bool,
        /// Flip the locks off after this many checks.
        lose_locks_after: Option<usize>,
        checks: usize,
    }
    impl Gates {
        fn open() -> Self {
            Self {
                allowed: true,
                locks: true,
                lose_locks_after: None,
                checks: 0,
            }
        }
    }
    impl Guard for Gates {
        fn writes_allowed(&mut self) -> bool {
            self.allowed
        }
        fn locks_held(&mut self) -> bool {
            self.checks += 1;
            if self.lose_locks_after.is_some_and(|n| self.checks > n) {
                self.locks = false;
            }
            self.locks
        }
    }

    fn target() -> Target {
        Target {
            tenant: [1; 16],
            router: [2; 16],
        }
    }
    fn drop_session(id: &str) -> AddressedWrite {
        AddressedWrite::new(
            target(),
            WriteCommand::DisconnectSession {
                id: ObjectId::parse(id).unwrap(),
            },
        )
    }
    fn router(sessions: &[&str]) -> MockRouter {
        let mut r = MockRouter::new(target());
        for s in sessions {
            r.add_session(s);
        }
        r
    }

    #[test]
    fn dry_run_reads_and_reports_but_sends_nothing() {
        let mut r = router(&["*1", "*2"]);
        let plan = [drop_session("*1"), drop_session("*2"), drop_session("*3")];
        let report = run(Mode::DryRun, &mut r, &mut Gates::open(), &plan).unwrap();
        assert_eq!(report.count(Status::WouldChange), 2);
        assert_eq!(report.count(Status::AlreadyDone), 1);
        assert!(r.session_exists("*1") && r.session_exists("*2"));
        assert!(r.log().is_empty());
        // Dry run needs no permission at all.
        let mut shut = Gates {
            allowed: false,
            locks: false,
            lose_locks_after: None,
            checks: 0,
        };
        assert!(run(Mode::DryRun, &mut r, &mut shut, &plan)
            .unwrap()
            .halt
            .is_none());
    }

    #[test]
    fn apply_changes_reads_back_and_skips_what_is_already_done() {
        let mut r = router(&["*1", "*2"]);
        let plan = [drop_session("*1"), drop_session("*9"), drop_session("*2")];
        let report = run(Mode::Apply, &mut r, &mut Gates::open(), &plan).unwrap();
        assert_eq!(report.halt, None);
        assert_eq!(report.count(Status::Done), 2);
        assert_eq!(report.count(Status::AlreadyDone), 1);
        assert_eq!(r.log().len(), 2);
        // Running it again changes nothing: it is idempotent.
        let again = run(Mode::Apply, &mut r, &mut Gates::open(), &plan).unwrap();
        assert_eq!(again.count(Status::AlreadyDone), 3);
        assert_eq!(r.log().len(), 2);
    }

    #[test]
    fn switches_off_or_locks_lost_stop_before_any_change() {
        let plan = [drop_session("*1"), drop_session("*2")];
        let mut r = router(&["*1", "*2"]);
        let mut off = Gates {
            allowed: false,
            ..Gates::open()
        };
        let report = run(Mode::Apply, &mut r, &mut off, &plan).unwrap();
        assert_eq!(report.halt, Some(Halt::WritesOff));
        assert_eq!(report.count(Status::NotAttempted), 1);
        assert!(r.log().is_empty());

        let mut no_lock = Gates {
            locks: false,
            ..Gates::open()
        };
        assert_eq!(
            run(Mode::Apply, &mut r, &mut no_lock, &plan).unwrap().halt,
            Some(Halt::LocksLost)
        );
        assert!(r.log().is_empty());

        // Locks lost part way: the first change is made, the second never is.
        let mut flaky = Gates {
            lose_locks_after: Some(1),
            ..Gates::open()
        };
        let report = run(Mode::Apply, &mut r, &mut flaky, &plan).unwrap();
        assert_eq!(report.halt, Some(Halt::LocksLost));
        assert!(!r.session_exists("*1") && r.session_exists("*2"));
    }

    #[test]
    fn a_refusal_stops_the_run_and_nothing_is_retried() {
        let mut r = router(&["*1", "*2", "*3"]);
        r.fail_after(1, Fault::Trap("failure: busy"));
        let plan = [drop_session("*1"), drop_session("*2"), drop_session("*3")];
        let report = run(Mode::Apply, &mut r, &mut Gates::open(), &plan).unwrap();
        assert_eq!(report.halt, Some(Halt::Refused));
        assert_eq!(report.steps[2].status, Status::NotAttempted);
        assert_eq!(r.log().len(), 2, "one send per change, no retry");
        assert!(r.session_exists("*2") && r.session_exists("*3"));
    }

    #[test]
    fn silence_is_settled_by_reading_never_by_sending_again() {
        // The change happened but the router never answered.
        let mut r = router(&["*1"]);
        r.fail_next(Fault::TimeoutAfterApplying);
        let report = run(
            Mode::Apply,
            &mut r,
            &mut Gates::open(),
            &[drop_session("*1")],
        )
        .unwrap();
        assert_eq!(report.steps[0].status, Status::DoneAfterNoAnswer);
        assert_eq!(report.halt, None);
        assert_eq!(r.log().len(), 1);

        // The router never answered and nothing happened.
        let mut r = router(&["*1"]);
        r.fail_next(Fault::TimeoutNothingApplied);
        let report = run(
            Mode::Apply,
            &mut r,
            &mut Gates::open(),
            &[drop_session("*1")],
        )
        .unwrap();
        assert_eq!(report.halt, Some(Halt::NoAnswerNotApplied));
        assert_eq!(r.log().len(), 1, "no second send");
        assert!(r.session_exists("*1"));
    }

    #[test]
    fn a_router_that_cannot_be_read_stops_the_run() {
        let mut r = router(&["*1"]);
        r.fail_reads(true);
        let report = run(
            Mode::Apply,
            &mut r,
            &mut Gates::open(),
            &[drop_session("*1")],
        )
        .unwrap();
        assert_eq!(report.halt, Some(Halt::ReadFailed));
        assert!(r.log().is_empty());
    }

    #[test]
    fn bad_plans_are_refused_whole_before_anything_happens() {
        let mut r = router(&["*1"]);
        assert_eq!(
            run(Mode::Apply, &mut r, &mut Gates::open(), &[]).err(),
            Some(PlanError::Size)
        );
        let big: Vec<_> = (0..=MAX_PLAN).map(|_| drop_session("*1")).collect();
        assert_eq!(
            run(Mode::Apply, &mut r, &mut Gates::open(), &big).err(),
            Some(PlanError::Size)
        );
        let foreign = AddressedWrite::new(
            Target {
                tenant: [1; 16],
                router: [8; 16],
            },
            WriteCommand::DisconnectSession {
                id: ObjectId::parse("*1").unwrap(),
            },
        );
        let mixed = [drop_session("*1"), foreign];
        assert_eq!(
            run(Mode::Apply, &mut r, &mut Gates::open(), &mixed).err(),
            Some(PlanError::WrongRouter)
        );
        assert!(r.session_exists("*1") && r.log().is_empty());
    }

    #[test]
    fn the_report_never_holds_values() {
        let mut r = router(&["*1"]);
        let report = run(
            Mode::Apply,
            &mut r,
            &mut Gates::open(),
            &[drop_session("*1")],
        )
        .unwrap();
        let shown = format!("{report:?}");
        assert!(shown.contains("disconnect_session") && !shown.contains("*1"));
    }
}
