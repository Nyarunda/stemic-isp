# Phase 3D.2A — bounded WireGuard reconciliation policy

This is a pure policy layer, stacked on the desired-peer PR. It never runs
a host command or opens a socket. The Rust domain module receives complete,
fresh desired and observed snapshots from a future trusted executor.

The installation currently reserves 100.96.0.0/16. Only its unreserved
IPv4 /32 peer addresses are accepted. Each public key and address must
be unique. Invalid desired data yields an error, not a partial plan.
Observed keys and address literals must be unique; impossible prefix lengths
are rejected. An overlapping broad route with a different address is drift,
not a new desired peer. Unknown peers, incorrect allowed-IP sets,
extra routes or broader prefixes are removed before any additions.

A plan is one of Converged, Remove (at most 128 keys), or Add (at most
128 peers). Ordering is deterministic. The executor must obtain a new
complete observation after each batch, never combine an old remove/add
plan, and refuse incomplete or stale desired/observed snapshots. It must
not interpret a read failure as an empty snapshot. A dedicated interface
owned exclusively by Stemic is required: never target a shared interface.
Only public keys and authorized /32s are represented. Private keys,
arbitrary shell text, endpoints and credentials are not plan inputs.

This layer supports idempotent reconciliation, including recovery after a
partial batch, but it does NOT implement the privileged executor,
applied-state tracking, firewall setup, host interface ownership proof,
or secure database-to-agent authorization. Those are separate gates.
Before live application, enforce isolated routing and default-deny firewall
rules, authenticate a narrowly scoped agent, verify fresh desired revisions,
and fail closed if revocation or observation fails. Add network namespace
integration tests, bounded execution deadlines, and a proof that no
arbitrary customer-specified destination can be dialed. Router access and
handshake status remain unverified.
