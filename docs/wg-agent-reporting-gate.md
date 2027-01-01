# Why the applied-state reporter is not built yet

The design documents (`phase-3d2b4-applied-state-design.md`, `phase-3d2b5c-bound-epoch.md`) keep reporting
disabled and ungranted until the fencing helper integration has been reviewed. The migrations already say the
same: `wireguard_report_bound_epoch` "is not proof of helper persistence, supervisor lease or a real
post-mutation observation", and the later reviewed helper integration "must enforce these additional gates
before any runtime EXECUTE grant". Building the database caller now would decide those gates for the reviewer.

What is built: the payload (`report.rs`) and the reporter trait. What a reporter must do, for the reviewer to
confirm or change:

1. Report only from the same database session that holds the advisory lock and issued the epoch
   (`isp_wg_agent`); a report from any other session is refused by the function.
2. Report only after the epoch was accepted by the independent verifier (`isp_wg_verifier`, separate login and
   process) and the local durable journal acknowledged it.
3. Report only complete observations read from the owned interface after the batch (never a dry-run preview, a
   command result or a handshake), with a rising sequence and the desired revision that was planned against.
4. Never retry a report in the process; a failure ends the run like any other.
5. Keep handshake times separate from applied state; a handshake is not proof of configuration.
6. Owner steps before any of this works: provision `wireguard_epoch_installation`, enable reporting
   (`reporting_enabled`), and approve the execute grants. None of these is done by a migration or by this code.

Until then Stemic shows desired state and the router-side readiness evidence it already has; it does not show
"applied" for peers, and the UI must not claim it.
