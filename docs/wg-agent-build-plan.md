# Building the WireGuard agent (owner approved the build; live use is still gated)

The owner asked for the reviewed agent from `phase-3d-privileged-executor-design.md` to replace the timer
helper. The build is mock-first and dry-run by default, in slices. **Nothing here authorises a lab run, a host
install or live mode**: those stay behind the independent review and the owner's written activation.

| Slice | What | State |
|---|---|---|
| 1 | Typed host adapter for the owned interface: show (public only, never `dump`), add one /32 in `100.96.0.0/16`, remove one peer. Fixed absolute `wg` path, no shell, cleared environment, deadline with kill, bounded output, strict parsing. Tested with a stand-in program only. | done (this change) |
| 2 | Ownership checks before every observe and change: pinned namespace, interface index, type wireguard and expected public key (`wg show <if> public-key`); any difference or unreadable value stops with `NotOwned`; an interface is never adopted. | done (this change) |
| 3 | Desired-state source: a read-only database login limited to a view returning active public keys, /32 addresses and the desired revision (new migration, schema 72); complete, bounded, revision-checked snapshots; missing or truncated means error, never empty. | planned |
| 4 | Executor loop: host lock plus pinned advisory lock (existing adapters), observe, plan with the existing pure planner, apply at most 128 operations, observe again; removals before additions; stop on any lost lock, timeout or uncertainty; dry-run default, live only with an explicit activation; structured audit without keys. | planned |
| 5 | Report observed state back (`wireguard_record_observation`) so drift shows in Stemic; handshake data shown separately from applied state. | planned |
| 6 | Packaging: dedicated non-login user, `CAP_NET_ADMIN` only, systemd sandboxing, runbook. The provisioning and first run are the owner's and the reviewer's, under the lab rules. | planned |

Until the agent is accepted, the timer helper remains a supervised-test option only (see
`review-peer-sync-helper.md`); the peers can also be added by hand for a single test router.
