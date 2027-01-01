# Building the WireGuard agent (owner approved the build; live use is still gated)

The owner asked for the reviewed agent from `phase-3d-privileged-executor-design.md` to replace the timer
helper. The build is mock-first and dry-run by default, in slices. **Nothing here authorises a lab run, a host
install or live mode**: those stay behind the independent review and the owner's written activation.

| Slice | What | State |
|---|---|---|
| 1 | Typed host adapter for the owned interface: show (public only, never `dump`), add one /32 in `100.96.0.0/16`, remove one peer. Fixed absolute `wg` path, no shell, cleared environment, deadline with kill, bounded output, strict parsing. Tested with a stand-in program only. | done (this change) |
| 2 | Ownership checks before every observe and change: pinned namespace, interface index, type wireguard and expected public key (`wg show <if> public-key`); any difference or unreadable value stops with `NotOwned`; an interface is never adopted. | done (this change) |
| 3 | Desired-state source: migration 72 adds `isp.wg_reader_desired_snapshot()`, executable only by the dedicated login `isp_wg_reader` (created by the owner, not by a migration; no table access). Every row repeats the revision and peer count, so a truncated, mixed, duplicated or malformed result is refused (`desired_rows.rs`), never read as empty. The database call itself is wired in slice 4. | done (this change) |
| 4 | Executor loop: `Reconciliation::apply_cycle` with a `HostApply` host. Dry run is the default; live needs an `Activation` token that only the exact confirmation text can make. Live mode checks revision, freshness, both locks and the interface before every operation, applies removals and additions in separate cycles (at most 128), observes again and verifies, and stops on any lost lock, host failure or surprise with no retry. Tested with a mock host. | done (this change) |
| 5 | Wiring: database connection for the reader login and the pinned advisory lock, the host calls run off the async threads, `main` reads configuration (dry run unless activated), structured audit without keys, and applied state reported back (`wireguard_record_observation`) with handshake data separate. | next |
| 6 | Packaging: dedicated non-login user, `CAP_NET_ADMIN` only, systemd sandboxing, runbook. The provisioning and first run are the owner's and the reviewer's, under the lab rules. | planned |

Until the agent is accepted, the timer helper remains a supervised-test option only (see
`review-peer-sync-helper.md`); the peers can also be added by hand for a single test router.
