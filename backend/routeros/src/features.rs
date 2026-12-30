//! Router features built from typed changes: end a customer's session, suspend or resume a customer, change a
//! plan's speed, rename a Wi-Fi network. Each looks the router object up by name, builds a plan and hands it to the
//! [`executor`](crate::executor). They add no new power: every step is a typed change, behind the same gates,
//! read-back and stop-on-doubt rules, and dry run is the default way to see what would happen.
//!
//! Not built yet because each needs a new typed change and its own design: anti-hotspotting rules, trial sessions
//! and remembered devices.

use crate::capabilities::WifiStack;
use crate::executor::{run, Guard, LinkError, Lookup, Mode, PlanError, Report, RouterLink};
use crate::write::{AddressedWrite, Name, Rate, Ssid, Target, WriteCommand};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FeatureError {
    #[error(transparent)]
    Plan(#[from] PlanError),
    #[error("the router could not be read")]
    Unreadable,
    #[error("no such {0} on the router")]
    NotFound(&'static str),
    #[error("more than one {0} has that name on the router; nothing was changed")]
    Ambiguous(&'static str),
}

impl From<LinkError> for FeatureError {
    fn from(_: LinkError) -> Self {
        Self::Unreadable
    }
}

/// Exactly one object, or a clear refusal.
fn one(
    link: &mut dyn RouterLink,
    what: Lookup,
    label: &'static str,
) -> Result<crate::write::ObjectId, FeatureError> {
    let mut found = link.resolve(&what)?;
    match found.len() {
        0 => Err(FeatureError::NotFound(label)),
        1 => Ok(found.remove(0)),
        _ => Err(FeatureError::Ambiguous(label)),
    }
}

fn go(
    mode: Mode,
    link: &mut dyn RouterLink,
    guard: &mut dyn Guard,
    target: Target,
    commands: Vec<WriteCommand>,
) -> Result<Report, FeatureError> {
    if commands.is_empty() {
        return Ok(Report {
            mode,
            steps: Vec::new(),
            halt: None,
        });
    }
    let plan: Vec<AddressedWrite> = commands
        .into_iter()
        .map(|c| AddressedWrite::new(target, c))
        .collect();
    Ok(run(mode, link, guard, &plan)?)
}

/// End every live session of one customer. Nothing online is a normal, empty result.
pub fn disconnect_customer(
    mode: Mode,
    link: &mut dyn RouterLink,
    guard: &mut dyn Guard,
    target: Target,
    user: &Name,
) -> Result<Report, FeatureError> {
    let sessions = link.resolve(&Lookup::SessionsOf(user.clone()))?;
    let commands = sessions
        .into_iter()
        .map(|id| WriteCommand::DisconnectSession { id })
        .collect();
    go(mode, link, guard, target, commands)
}

/// Stop a customer (disable their hotspot user, then end their sessions), or allow them again.
pub fn set_customer_suspended(
    mode: Mode,
    link: &mut dyn RouterLink,
    guard: &mut dyn Guard,
    target: Target,
    user: &Name,
    suspended: bool,
) -> Result<Report, FeatureError> {
    let id = one(link, Lookup::HotspotUser(user.clone()), "hotspot user")?;
    let mut commands = vec![WriteCommand::SetHotspotUserDisabled {
        id,
        disabled: suspended,
    }];
    if suspended {
        let sessions = link.resolve(&Lookup::SessionsOf(user.clone()))?;
        commands.extend(
            sessions
                .into_iter()
                .map(|id| WriteCommand::DisconnectSession { id }),
        );
    }
    go(mode, link, guard, target, commands)
}

/// Set the speed of one queue.
pub fn set_plan_speed(
    mode: Mode,
    link: &mut dyn RouterLink,
    guard: &mut dyn Guard,
    target: Target,
    queue: &Name,
    upload: Rate,
    download: Rate,
) -> Result<Report, FeatureError> {
    let id = one(link, Lookup::Queue(queue.clone()), "queue")?;
    go(
        mode,
        link,
        guard,
        target,
        vec![WriteCommand::SetQueueLimit {
            id,
            upload,
            download,
        }],
    )
}

/// Rename one Wi-Fi network. The Wi-Fi stack comes from what the router reported about itself.
pub fn rename_wifi(
    mode: Mode,
    link: &mut dyn RouterLink,
    guard: &mut dyn Guard,
    target: Target,
    interface: &Name,
    stack: WifiStack,
    ssid: Ssid,
) -> Result<Report, FeatureError> {
    let id = one(
        link,
        Lookup::WifiInterface(interface.clone()),
        "Wi-Fi interface",
    )?;
    go(
        mode,
        link,
        guard,
        target,
        vec![WriteCommand::SetSsid { id, stack, ssid }],
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::executor::{Halt, Status};
    use crate::write_mock::MockRouter;

    struct Open(bool);
    impl Guard for Open {
        fn writes_allowed(&mut self) -> bool {
            self.0
        }
        fn locks_held(&mut self) -> bool {
            true
        }
    }
    fn target() -> Target {
        Target {
            tenant: [1; 16],
            router: [2; 16],
        }
    }
    fn name(v: &str) -> Name {
        Name::parse(v).unwrap()
    }
    fn router() -> MockRouter {
        let mut r = MockRouter::new(target());
        r.add_user("*A", false);
        r.name("*A", "amina");
        r.add_user("*B", false);
        r.name("*B", "brian");
        r.add_session("*11");
        r.name("*11", "amina");
        r.add_session("*12");
        r.name("*12", "amina");
        r.add_session("*13");
        r.name("*13", "brian");
        r.add_queue("*E1", 1_000_000, 2_000_000);
        r.name("*E1", "plan-basic");
        r.add_wifi("*F1", "Old");
        r.name("*F1", "wlan1");
        r
    }

    #[test]
    fn disconnect_ends_only_that_customers_sessions() {
        let mut r = router();
        let dry = disconnect_customer(
            Mode::DryRun,
            &mut r,
            &mut Open(true),
            target(),
            &name("amina"),
        )
        .unwrap();
        assert_eq!(dry.count(Status::WouldChange), 2);
        assert!(r.session_exists("*11"));
        let done = disconnect_customer(
            Mode::Apply,
            &mut r,
            &mut Open(true),
            target(),
            &name("amina"),
        )
        .unwrap();
        assert_eq!(done.count(Status::Done), 2);
        assert!(!r.session_exists("*11") && !r.session_exists("*12") && r.session_exists("*13"));
        // Nobody online: a normal empty result, not an error.
        let none = disconnect_customer(
            Mode::Apply,
            &mut r,
            &mut Open(true),
            target(),
            &name("amina"),
        )
        .unwrap();
        assert!(none.steps.is_empty() && none.halt.is_none());
    }

    #[test]
    fn suspend_disables_the_user_and_ends_sessions_and_resume_undoes_the_block() {
        let mut r = router();
        let report = set_customer_suspended(
            Mode::Apply,
            &mut r,
            &mut Open(true),
            target(),
            &name("amina"),
            true,
        )
        .unwrap();
        assert_eq!(report.halt, None);
        assert_eq!(r.user_disabled("*A"), Some(true));
        assert!(!r.session_exists("*11") && !r.session_exists("*12"));
        assert_eq!(r.user_disabled("*B"), Some(false));
        assert!(r.session_exists("*13"));
        // Again: nothing left to do.
        let again = set_customer_suspended(
            Mode::Apply,
            &mut r,
            &mut Open(true),
            target(),
            &name("amina"),
            true,
        )
        .unwrap();
        assert_eq!(again.count(Status::AlreadyDone), 1);
        let log = r.log().len();
        let resumed = set_customer_suspended(
            Mode::Apply,
            &mut r,
            &mut Open(true),
            target(),
            &name("amina"),
            false,
        )
        .unwrap();
        assert_eq!(resumed.halt, None);
        assert_eq!(r.user_disabled("*A"), Some(false));
        assert_eq!(
            r.log().len(),
            log + 1,
            "resume sends one change and does not touch sessions"
        );
    }

    #[test]
    fn speed_and_wifi_name_change_one_object() {
        let mut r = router();
        let up = Rate::bits_per_second(3_000_000).unwrap();
        let down = Rate::bits_per_second(9_000_000).unwrap();
        set_plan_speed(
            Mode::Apply,
            &mut r,
            &mut Open(true),
            target(),
            &name("plan-basic"),
            up,
            down,
        )
        .unwrap();
        assert_eq!(r.queue_limit("*E1"), Some((3_000_000, 9_000_000)));
        rename_wifi(
            Mode::Apply,
            &mut r,
            &mut Open(true),
            target(),
            &name("wlan1"),
            WifiStack::Wifi,
            Ssid::parse("Oxy Guest").unwrap(),
        )
        .unwrap();
        assert_eq!(r.ssid("*F1"), Some("Oxy Guest"));
        let none = rename_wifi(
            Mode::Apply,
            &mut r,
            &mut Open(true),
            target(),
            &name("wlan1"),
            WifiStack::None,
            Ssid::parse("x").unwrap(),
        )
        .unwrap();
        assert_eq!(
            none.halt,
            Some(Halt::Refused),
            "a router with no Wi-Fi stack is refused by the typed layer"
        );
    }

    #[test]
    fn unknown_and_ambiguous_names_change_nothing() {
        let mut r = router();
        let err = set_customer_suspended(
            Mode::Apply,
            &mut r,
            &mut Open(true),
            target(),
            &name("ghost"),
            true,
        )
        .err();
        assert_eq!(err, Some(FeatureError::NotFound("hotspot user")));
        r.add_user("*C", false);
        r.name("*C", "amina");
        let err = set_customer_suspended(
            Mode::Apply,
            &mut r,
            &mut Open(true),
            target(),
            &name("amina"),
            true,
        )
        .err();
        assert_eq!(err, Some(FeatureError::Ambiguous("hotspot user")));
        assert!(r.log().is_empty());
        r.fail_reads(true);
        let err = disconnect_customer(
            Mode::Apply,
            &mut r,
            &mut Open(true),
            target(),
            &name("brian"),
        )
        .err();
        assert_eq!(err, Some(FeatureError::Unreadable));
    }

    #[test]
    fn writes_off_blocks_every_feature_but_dry_run_still_shows_the_plan() {
        let mut r = router();
        let report = set_customer_suspended(
            Mode::Apply,
            &mut r,
            &mut Open(false),
            target(),
            &name("amina"),
            true,
        )
        .unwrap();
        assert_eq!(report.halt, Some(Halt::WritesOff));
        assert_eq!(r.user_disabled("*A"), Some(false));
        let dry = set_customer_suspended(
            Mode::DryRun,
            &mut r,
            &mut Open(false),
            target(),
            &name("amina"),
            true,
        )
        .unwrap();
        assert_eq!(dry.count(Status::WouldChange), 3);
        assert!(r.log().is_empty());
    }

    #[test]
    fn names_cannot_carry_anything_but_a_name() {
        for bad in [
            "",
            "a b",
            "a=b",
            "a,b",
            "a\n",
            "/ip/x",
            "*1",
            &"x".repeat(65),
        ] {
            assert!(Name::parse(bad).is_err(), "{bad:?}");
        }
        assert!(Name::parse("amina@oxy.ke").is_ok());
    }
}
