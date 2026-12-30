# Hardware intelligence, native networking and high-performance engineering (Rust and C)

Status: design proposal for the owner to approve. Nothing here is built. It adds no dependency, schema, listener,
collector or network call, and nothing in it touches a lab, a VM, a router or live traffic.

It builds on what exists: the read-only RouterOS client (`backend/routeros`), router inventory
(`phase-3-router-inventory.md`), the monitoring design (`phase-4-monitoring-design.md`), network incidents
(`t5-network-incidents.md`), RADIUS and the disconnect encoder (`radius-integration.md`, `notes-radius-coa.md`), the
WireGuard agent (`backend/wg-agent`) and the pilot sizing notes (`review-server-sizing.md`).

## Limits that stay in force

- The lab freeze: no lab operation, VM connection, package install, systemd deployment, tracing, capture or interface
  change until the independent security review is answered (`router-lab-security-review.md`).
- No router writes. The write executor stays unbuilt until the review and the owner's written authorisation.
- No new dependency without the owner saying yes (candidates are listed per area, none is added by this document).
- TLS verification stays on. Nothing financial is retried without idempotency. No secrets, phone numbers or message
  text in logs, audit details or toasts.
- Anything that has to run on real hardware is written, tested against fixtures and fakes, and then handed to the owner
  as a test script. I do not run it.

## 1. Hardware intelligence

What it means here: knowing the state of each ISP's equipment well enough to act before customers complain.

| Capability | What it gives the ISP | Data needed | Can be built without hardware |
|---|---|---|---|
| Device profile | Model, RouterOS version, which features and fields this device really supports | Read-only inventory (exists) | Yes, with recorded responses |
| Health score | One Good / Watch / Bad per router from CPU, memory, uptime, interface errors, last-seen age | Phase 4 metrics | Yes, as a pure function with test tables |
| Trend and capacity | "This uplink hits 85 percent in about 3 weeks" | Interface counters over time | Yes, over synthetic series |
| Reboot and flap detection | Spots reboot loops and flapping links without false alarms from counter resets | Uptime and counter deltas | Yes |
| Firmware and EOL advice | Which routers are on old or end-of-life versions | Version plus a small maintained table | Yes |
| Fleet view for the platform team | Which ISPs have unhealthy gear, without opening each one | Aggregates only, no customer data | Yes |

Rules carried over from the monitoring design: a missing field is unknown, never zero; deltas are discarded after a
reboot or identity change; at most two read commands per router per interval; no packet capture or broad config export.

Proposed order: (1) a pure `health` module in `isp-domain` with exhaustive table tests, (2) a counter-delta and
reset-aware series type, (3) forecasting as plain least-squares over a window, with the confidence stated, (4) the
tables and pages once the collector is authorised. Steps 1 to 3 need no schema and no network.

No machine learning is proposed. Thresholds and linear trends are explainable to an ISP owner and testable. If real
data later shows they are not enough, that is a separate decision.

## 2. Native networking

Rust-first. The aim is to read and understand network facts natively instead of shelling out to tools or scraping text.

| Area | Proposal | Needs approval |
|---|---|---|
| Flow records | A NetFlow v9 / IPFIX decoder as a pure library: bytes in, typed records out, with golden-file and fuzz tests. No socket in the library. | None (std only) |
| Flow collector | A UDP listener that feeds the decoder, bounded queue, drop counter, per-source limits. Built and tested against loopback only. Not started in the lab. | Lab freeze lifted; owner go-ahead |
| Probes | ICMP, TCP-connect and DNS reachability probes with strict timeouts and rate limits, for the "is the uplink really up" question. | A raw-socket or ICMP crate, or capabilities; ask first |
| Linux network state | Read interface, route and neighbour state via netlink for the WireGuard agent's verification. | `rtnetlink` or `neli`; ask first |
| Packet steering and counters (eBPF/XDP) | Per-customer byte counters and early drop of abuse at the edge. Largest gain, largest risk. | `aya`; kernel, privileges, lab; separate review |
| RADIUS and CoA | Already native. Only add performance work (section 3) and the disconnect worker once reviewed. | Review |

The decoders are the safe, valuable part: they are the code that parses untrusted network bytes, so they get the most
tests. They can be finished completely before anything touches a network.

## 3. High-performance engineering

First measure, then change. Nothing is optimised on a guess.

1. **Baselines.** A repeatable benchmark for the paths that matter: RADIUS authorize and accounting, the billing clock
   over many customers, payment settlement, and the customer list and billing reads. Candidate tool: `criterion`
   (a dev-dependency, needs approval); until then, timed integration tests with printed percentiles.
2. **Database.** `EXPLAIN (ANALYZE, BUFFERS)` review of the hottest queries on a seeded database of realistic size
   (for example 20,000 customers, 1,000,000 ledger lines): missing indexes, sequential scans, row-by-row loops that
   should be one statement. The billing clock and the stock and report queries are first.
3. **Concurrency.** Connection pool sizing against the sizing notes, lock contention under parallel payments, and the
   idempotency paths under retry storms. The existing "Sustained load, abuse and recovery" CI job is the harness to grow.
4. **Targets (to be agreed, not assumed).** For example: RADIUS authorize p99 under 20 ms at the sizing assumptions;
   billing clock for 10,000 customers under 60 s; no request holds a connection for over 5 s.
5. **Memory and allocation.** Check the Argon2 worker memory budget and the report queries' result sizes (all lists
   already have limits).

## Rust and C

Rust is the default for everything above. C is allowed only where Rust cannot do the job, and each use needs its own
approval and these rules:

- Only reasons that qualify: a kernel-side eBPF program if the owner prefers C over Rust (`aya` can write eBPF in Rust,
  so this is a choice, not a need); a vendor or system library that has no safe Rust binding.
- The C lives in its own directory and crate, behind a small `unsafe` FFI boundary written in Rust, with the safe
  wrapper as the only public API.
- It never parses untrusted network input directly: bytes go through the Rust decoder first.
- Built and tested with `-Wall -Wextra -Werror`, AddressSanitizer and UBSan in CI, and a fuzz target for every entry point.
- A short note records why Rust was not enough, who reviewed it, and how it is updated.

Today the repository has no C and almost no `unsafe`. Keeping it that way is a feature.

## What I would build, in order, once you approve

1. `isp-domain::health`: health score and counter-delta series, with tests (no schema, no network).
2. An IPFIX / NetFlow v9 decoder library with golden files and a fuzz target (no socket).
3. A benchmark harness and a query-plan review on a seeded database, ending in a short findings note with measured numbers.
4. The RouterOS fake used by tests grows to cover the monitoring reads, so the collector can later be written against it.

Everything touching real devices, sockets, kernel features or packet capture waits for the lab review, and gets a
test script for you to run, as with the pilot.

## Questions for the owner

1. Approve the order above, or move something up or down?
2. May I add `criterion` as a dev-dependency for benchmarks?
3. Is eBPF/XDP a goal for this year, or only on the list? It decides whether `aya` and a kernel baseline are planned.
4. Which matters most to the first ISPs: fewer outages (health and trends), fewer abuse and capacity problems (flow
   data), or lower cost per customer (performance)?
5. What load must the platform carry in the next 12 months (ISPs, customers, hotspot sessions)? The targets in section 3
   should come from this.
