# Phase 2 — native RouterOS engine (`backend/routeros`)

A dependency-light, `unsafe`-free Rust client for the MikroTik RouterOS API.
It uses only crates already in the workspace (Tokio, thiserror, tracing, md-5).

## Status

| Subphase | Component | Status |
|---|---|---|
| 2A | Binary codec | Done: incremental decoder, limits checked before buffering, all length forms, reserved bytes rejected |
| 2B | TCP and TLS transport | TCP done; API-SSL with certificate validation next |
| 2C | Authentication | RouterOS 6.43+ and v7 login; pre-6.43 challenge login refused unless enabled per router |
| 2D | Commands and replies | Command builder (attributes, `.proplist`, queries, query operators), `!re`/`!done`/`!trap`/`!fatal`/`!empty`, non-UTF-8 values kept as bytes |
| 2E | Connection reuse | One tagged, multiplexed session per router shared by all callers |
| 2F | Timeouts, backpressure, reconnection | Per-command timeout with `/cancel`; bounded reply queues with stall cancellation; reconnect with exponential backoff (1 s to 60 s, 5 min after rejected credentials) |
| 2G | REST adapter | Not started |
| 2H | Capability discovery | Not started |
| 2I | Mock router, randomised tests, benchmark | Done (see below) |
| 2J | Laboratory MikroTik | Blocked until TLS is in place |

## Design

```
Router (managed: one session, backoff)
  └─ Connection (tags, in-flight limit, timeouts, cancel)
       ├─ reader task: Decoder → Reply → route by tag
       └─ writer task: encoded commands in order
```

- **Router protection.** At most 4 commands run at once per router
  (`max_in_flight`); more callers queue for a slot within the command
  timeout. `.proplist` and queries keep filtering on the router.
- **No head-of-line blocking.** Each command has its own bounded reply queue.
  A caller that stops reading for 5 seconds has its command cancelled; other
  commands on the session continue.
- **Bounded memory.** Words up to 1 MiB, sentences up to 4 MiB and 4,096
  words, `execute` up to 100,000 rows; all configurable. The decoder releases
  oversized buffers after use.
- **No automatic retries.** A dropped session fails the commands in flight;
  the next call reconnects. Writes are never sent twice by the client.
- **No secrets in logs.** `Password` and the `Debug` output of commands
  redact password, secret, key and response attributes.

## Tests

- Unit tests: every length-prefix boundary, split input at every byte,
  limits, reserved bytes, reply parsing, command validation and redaction,
  connection routing with interleaved replies, traps, `!fatal` and EOF,
  timeout with `/cancel`, in-flight limit, stalled consumer, backoff.
- `tests/codec_random.rs`: 5,000 random inputs in random chunk sizes must
  never panic or exceed limits; 400 random multi-sentence streams must round
  trip exactly. `ROUTEROS_FUZZ_ITERATIONS` raises the count.
- `tests/mock_router.rs`: a protocol-level mock router over real TCP covers
  login (modern, legacy allowed and refused, wrong password), backoff,
  `.proplist` and queries over 1,000 interfaces, 40 concurrent callers on one
  session with at most 4 commands at the router, streaming with explicit and
  drop-triggered cancel, traps, session replacement after `!fatal`,
  unreachable routers and the row limit.
- `benches/codec.rs`: encode, decode and parse throughput for hotspot-style
  rows; runs in CI.

## Next

1. API-SSL transport: rustls with certificate validation (system or pinned
   CA per router), refusing plain API in production configuration.
2. Capability discovery: board, architecture, version and packages, cached
   per router.
3. REST adapter for RouterOS 7 where the binary API is unavailable.
4. Laboratory router tests behind an explicit opt-in.
