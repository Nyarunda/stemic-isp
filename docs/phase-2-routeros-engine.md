# Phase 2 — native RouterOS engine (`backend/routeros`)

A dependency-light, `unsafe`-free Rust client for the MikroTik RouterOS API.
It uses only crates already in the workspace (Tokio, thiserror, tracing, md-5, and the same rustls/ring build that sqlx uses).

## Status

| Subphase | Component | Status |
|---|---|---|
| 2A | Binary codec | Done: incremental decoder, limits checked before buffering, all length forms, reserved bytes rejected |
| 2B | TCP and TLS transport | Done: API-SSL over rustls (TLS 1.2/1.3), certificate always validated; TLS is the default and plain API must be requested as `insecure_plaintext` |
| 2C | Authentication | RouterOS 6.43+ and v7 login; pre-6.43 challenge login refused unless enabled per router |
| 2D | Commands and replies | Command builder (attributes, `.proplist`, queries, query operators), `!re`/`!done`/`!trap`/`!fatal`/`!empty`, non-UTF-8 values kept as bytes |
| 2E | Connection reuse | One tagged, multiplexed session per router shared by all callers |
| 2F | Timeouts, backpressure, reconnection | Per-command timeout with `/cancel`; bounded reply queues with stall cancellation; reconnect with exponential backoff (1 s to 60 s, 5 min after rejected credentials) |
| 2G | REST adapter | Not started |
| 2H | Capability discovery | Not started |
| 2I | Mock router, randomised tests, benchmark | Done (see below) |
| 2J | Laboratory MikroTik | Ready to start (see below) |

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

## API-SSL (2B)

Each router is trusted in one of three ways (`TlsTrust`):

| Mode | Use when | Checks |
|---|---|---|
| `PinnedCertificate` | The router has its own self-signed certificate (the usual MikroTik set-up) | SHA-256 of the router's certificate must match; handshake signed by its key |
| `CustomCa` | You issue router certificates from your own CA (for example one per ISP) | Chain to that CA, and the router's hostname or IP in the certificate |
| `PublicRoots` | The router has a public CA certificate for a DNS name | Mozilla roots, hostname |

A certificate that fails these checks ends the connection before the login
is sent. RouterOS's anonymous (certificate-less) API-SSL mode is not
supported because it cannot prove which router answered.

Setting up a router for pinning (RouterOS 7):

```
/certificate add name=api-ssl common-name=router1 key-usage=digital-signature,key-encipherment,tls-server days-valid=3650
/certificate sign api-ssl
/ip service set api-ssl certificate=api-ssl disabled=no
/ip service set api disabled=yes
/certificate print detail where name=api-ssl   (copy the fingerprint)
```

The TLS adapter is a small, `unsafe`-free bridge between rustls and Tokio
(`tls::TlsStream`), used by both the client and the test router. Tests cover:
pinned and wrong pins, own CA with right and wrong names, an unrelated CA,
public roots against a private certificate, 2,000-row replies, streaming
and cancel over TLS, and a TLS client meeting a plain API port. In every
refusal case the mock router records no login.

## Next

1. Laboratory router tests (2J) behind an explicit opt-in: a test that
   connects to a router given by environment variables, read-only commands
   only.
2. Capability discovery: board, architecture, version and packages, cached
   per router.
3. REST adapter for RouterOS 7 where the binary API is unavailable.
