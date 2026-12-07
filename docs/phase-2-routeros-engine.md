# Phase 2 — native RouterOS engine (`backend/routeros`)

A dependency-light, `unsafe`-free Rust client for the MikroTik RouterOS API.
It uses only crates already in the workspace (Tokio, thiserror, tracing, md-5, httparse, serde_json, base64, and the same rustls/ring build that sqlx uses).

## Status

| Subphase | Component | Status |
|---|---|---|
| 2A | Binary codec | Done: incremental decoder, limits checked before buffering, all length forms, reserved bytes rejected |
| 2B | TCP and TLS transport | Done: API-SSL over rustls (TLS 1.2/1.3), certificate always validated; TLS is the default and plain API must be requested as `insecure_plaintext` |
| 2C | Authentication | RouterOS 6.43+ and v7 login; pre-6.43 challenge login refused unless enabled per router |
| 2D | Commands and replies | Command builder (attributes, `.proplist`, queries, query operators), `!re`/`!done`/`!trap`/`!fatal`/`!empty`, non-UTF-8 values kept as bytes |
| 2E | Connection reuse | One tagged, multiplexed session per router shared by all callers |
| 2F | Timeouts, backpressure, reconnection | Per-command timeout with `/cancel`; bounded reply queues with stall cancellation; reconnect with exponential backoff (1 s to 60 s, 5 min after rejected credentials) |
| 2G | REST adapter | Done: HTTPS REST client for RouterOS 7.1+ (GET, POST, PUT, PATCH, DELETE), bounded and certificate-validated, plus a `Gateway` that prefers the binary API and falls back to REST (see below) |
| 2H | Capability discovery | Done: model, RouterOS version and channel, architecture, CPU, memory, storage, enabled packages, Wi-Fi stack, interface counts; four read-only commands run concurrently, cached per router for an hour |
| 2I | Mock router, randomised tests, benchmark | Done (see below) |
| 2J | Laboratory MikroTik | Test kit ready: opt-in read-only tests and a `probe` tool; awaiting a lab router |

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

## Laboratory router (2J)

Nothing runs against a real router unless you supply its details. Only
`print` commands are sent.

**1. On the router** (RouterOS 7; adapt names): create a read-only API user
and an API-SSL certificate, and turn off the plain API.

```
/user group add name=stemic-read policy=read,api,rest-api
/user add name=stemic-ro group=stemic-read password="a long random password"
/certificate add name=api-ssl common-name=lab-router key-usage=digital-signature,key-encipherment,tls-server days-valid=3650
/certificate sign api-ssl
/ip service set api-ssl certificate=api-ssl disabled=no
/ip service set api disabled=yes
/certificate print detail where name=api-ssl
```

Copy the certificate's SHA-256 fingerprint from the last command.

**2. Probe it** from a machine that can reach the router:

```sh
export ROUTEROS_LAB_ADDRESS=192.168.88.1:8729
export ROUTEROS_LAB_USER=stemic-ro
export ROUTEROS_LAB_PASSWORD='a long random password'
export ROUTEROS_LAB_FINGERPRINT='ab:cd:...'   # from step 1
cargo run -p isp-routeros --example probe --release
```

The probe prints the board, RouterOS version, CPU, memory, storage, Wi-Fi
stack, packages and interface counts, then 20 round-trip timings.

**3. Run the lab tests** with the same variables:

```sh
cargo test -p isp-routeros --test lab_router -- --nocapture --test-threads=1
```

| Test | Checks |
|---|---|
| `lab_discovers_capabilities` | Discovery works on real hardware; RouterOS is 6.43 or newer |
| `lab_concurrent_reads_share_one_session` | 20 sequential and 40 concurrent reads, with latencies printed |
| `lab_interface_listing_with_proplist` | The router returns only the requested properties |
| `lab_streaming_print_can_be_cancelled` | Repeating `print interval=1`, then `/cancel`; the session survives |
| `lab_unknown_command_is_a_trap_not_a_disconnect` | Errors do not drop the session |

Other trust modes: `ROUTEROS_LAB_CA_PEM=/path/ca.pem` (with
`ROUTEROS_LAB_SERVER_NAME` if needed), or `ROUTEROS_LAB_PLAINTEXT=1` on an
isolated lab network only. Without `ROUTEROS_LAB_ADDRESS`, the tests skip,
so CI is unaffected.

## REST adapter (2G)

RouterOS 7.1 and later serve the whole configuration tree as JSON under
`/rest` (service `www-ssl`, port 443 by default). `isp_routeros::rest` is the
second way to reach such a router. The binary API stays primary.

```rust
let rest = RestClient::new(RestConfig::new(
    "10.10.0.1:443", "stemic-api", Password::new(secret), TlsTrust::pinned_sha256(fp)?,
))?;
let rows = rest.print("/interface", &["name", "type"], &[("type", "ether")]).await?;
let created = rest.put("/ip/address", &json!({"address": "10.0.0.1/24", "interface": "ether1"})).await?;
rest.patch(&format!("/ip/address/{id}"), &json!({"comment": "customer 1"})).await?;
rest.delete(&format!("/ip/address/{id}")).await?;
rest.post("/ip/address/add", &json!({...})).await?;   // commands
```

| Operation | Method | Notes |
|---|---|---|
| Read | `get`, `print` | `print` asks only for the listed properties (`.proplist`) and filters on the router; a singleton menu such as `/system/resource` comes back as one row, a list as one row per item |
| Run a command | `post` | `/ip/address/add`, `/system/script/run`, `/system/reboot` |
| Create | `put` | returns the new item with its `.id` |
| Change | `patch` | `/menu/*ID` |
| Remove | `delete` | returns `Value::Null` |

**Security and bounds**

- Same trust modes as API-SSL (`TlsTrust`: public CA, own CA, pinned
  fingerprint). The certificate is validated before the request, and so before
  the `Authorization` header, leaves the machine. Plain HTTP exists only as
  `RestConfig::insecure_plaintext` for the mock and isolated labs.
- Credentials are only in the `Authorization: Basic` header: never in a URL,
  never in `Debug`, errors or logs.
- Paths are checked (`[A-Za-z0-9-_.*/]`, no `..`, no empty segment); query
  names are checked and values percent-encoded; so a value cannot add a
  parameter or a header.
- One connection per request (`Connection: close`) and at most
  `max_concurrent` (4) requests in flight per router.
- Limits: response head 16 KiB, response body 4 MiB (checked against
  `Content-Length`, and chunk by chunk when chunked, before the data is
  buffered), request body 256 KiB, 30 s per request including waiting for a
  slot. Compressed responses, unknown transfer encodings, conflicting length
  headers and redirects are refused. Nothing is retried.

**Errors** map onto the engine's `Error`:

| Situation | Error |
|---|---|
| HTTP 401 | `AuthenticationFailed`; the client then refuses requests for 5 minutes (`Backoff`) so the router's login protection is not tripped |
| HTTP 400 / 404 / other 4xx and 5xx | `Trap` with the router's own `detail` text; category 1 (argument failure), 0 (missing item), 4 (general) as in the binary API |
| unreachable, TLS failure, timeout, broken framing | `Io`, `Tls`, `Timeout`, `Protocol`; backoff 1 s doubling to 60 s, like the binary client |
| body or response over its limit | `CommandError::BodyTooLarge`, `ResponseTooLarge` |
| invalid JSON | `Protocol` |

**Protocol selection.** `Gateway::select()` returns the protocol to use and
the router's capabilities. The binary API is used whenever its session can be
established. REST is chosen only when the binary API cannot be reached
(`Io`, `Tls`, `Timeout`, `Closed`, `Fatal`, `Backoff`), a REST client is
configured, and the router reports RouterOS 7.1 or later
(`Capabilities::has_rest_api`). Wrong credentials are never worked around by
switching door. REST capabilities are reused for 60 seconds.

**Router set-up** (RouterOS 7): enable `www-ssl` with a certificate, and give
the API user the `rest-api` policy besides `read`/`api` (see the lab user
above). Use `/ip/service set www-ssl address=<platform address>` to restrict
who can connect.

**Tests** (`tests/mock_rest.rs`, mock in `tests/mock/rest.rs`): create,
change and remove with RouterOS-style errors; `.proplist` and filters;
chunked, trailer, unframed, oversized (announced and chunked), compressed,
redirecting, truncated, invalid-JSON and oversized-header responses; timeouts
and backoff; bad credentials sent once; bounded concurrency; every TLS trust
mode, wrong name, wrong CA and wrong pin without any request reaching the
router; capability discovery; protocol selection; secrets absent from `Debug`.
Unit tests cover target building and encoding, head parsing, the chunk
decoder (every prefix of a valid body, hostile sizes, endless lines and
trailers), error mapping and JSON-to-row conversion.

## Reachability probe (3E)

`isp_routeros::probe(&RouterConfig, Depth)` answers "can the platform reach
this router, and where does it stop?" without changing anything on it.

| Depth | Steps | Sends credentials? |
|---|---|---|
| `Tcp` | open the API port | no |
| `Tls` | TCP, then the TLS handshake with the certificate validated (public CA, own CA or pinned fingerprint) | no |
| `Login` | TCP, TLS, then `/login` and close | yes, the login only |

The result is a `Report`: the outcome, the time of each completed step, and
the total time. A failure names the stage and a class:

| Failure | Typical cause |
|---|---|
| `Refused` | nothing listening, reset by a firewall |
| `TimedOut` | firewall drop, router down, tunnel down |
| `Unreachable` | no route to the host or network |
| `CertificateRejected` | wrong pin, unknown CA, expired, name mismatch |
| `TlsFailed` | the port speaks plain API, handshake reset |
| `AuthenticationRejected` | wrong username or password |
| `LegacyLoginRefused` | router offers only the pre-6.43 login |
| `ProtocolError`, `Io` | the peer is not a RouterOS API, other I/O errors |

Rules for callers (the connection lifecycle manager, 3F):

- Use `Depth::Tls` for routine health checks. A `Login` probe is a real login
  and repeated wrong passwords trip the router's own login protection; after
  `AuthenticationRejected`, do not probe with credentials again until the
  credential has been replaced.
- Probes are bounded (per-step timeouts, hard ceiling of 30 s), use their own
  short-lived connection, and never touch a `Router`'s shared session or
  backoff state.
- A report holds no password, certificate or router-supplied text, so it can
  be stored and shown as it is.
- Probes must target only the router's authorized management address (the
  overlay address from the router inventory), never an address taken from
  user input at probe time.

Tests (`tests/reachability.rs`): each depth, pinned and own-CA trust, wrong
pin, wrong CA and wrong name (no password sent), wrong password, closed port,
silent router (TLS and login timeouts within bounds), a TLS client against the
plain port, the plain test transport, and secrets absent from reports.

## Connection lifecycle manager (3F)

`isp_routeros::lifecycle` keeps a health record for each router and decides
when to look again. A pure `Tracker` state machine (no clock, socket or
randomness; time is passed in) is wrapped by `Lifecycle`, which runs the 3E
probes. `check_due(&routers, concurrency)` checks many routers with a global
concurrency limit and returns the state changes.

| State | Meaning | Next check |
|---|---|---|
| `Unknown` | never checked | at once |
| `Reachable` | last check passed; the platform may send work | every 60 s (+ up to 10% jitter) |
| `Degraded` | 1 or 2 failures in a row | retry after 15 s, 30 s |
| `Down` | 3 or more failures in a row | 60 s, 120 s, 240 s, then every 5 min |
| `ActionRequired(..)` | an operator must act | **never, until `resume()`** |

- **First contact** does a full login check; **routine checks** stop after
  the certificate is validated and send no credentials. A login check
  happens again only after `resume()`.
- **`ActionRequired`** is not an outage. It is entered on a rejected password
  (`FixCredentials`), a rejected certificate (`VerifyCertificate`: the router
  may have regenerated it, or something is intercepting the connection; the
  pin is never updated automatically) and the obsolete pre-6.43 login
  (`UpgradeRouter`). Nothing is sent to the router afterwards, so repeated
  wrong credentials cannot trip its login protection. After the credential,
  pin or firmware is fixed, `resume()` schedules an immediate full check.
- Jitter is deterministic per router and check, so a fleet is spread out
  without a random-number dependency and tests stay exact.
- One probe per router at a time; a `Snapshot` (state, failures in a row,
  time in state, last success, last failure stage and class, latency, time to
  next check) can be read at any moment without waiting for a probe.
- `Transition` values (`from`, `to`) are what the platform should audit and
  notify on. Snapshots hold no secrets.
- `Snapshot::state.is_usable()` is true only for `Reachable`; workers that
  send commands should check it first.

Tests: the state machine is unit-tested with injected times (backoff
sequence and cap, degraded to down to recovered, never-reached routers,
every action-required cause, resume, jitter bounds and spread);
`tests/lifecycle.rs` runs it against the mock router (login once then only
TLS, outage and backoff, wrong password probed once, changed certificate
refused, bounded concurrent checks with no traffic when nothing is due).

Not yet connected to the database or the API: persisting snapshots, the
background schedule, and the router status screen come with the Router
Manager phase.

## Next

1. Run the laboratory kit on real routers (hAP, CCR, CHR; RouterOS 6.49 and
   7.x) and record the results here, including a REST read against `www-ssl`.
2. Wire the lifecycle manager to the router inventory (Phase 5, Router Manager): load routers, decrypt credentials in memory, run `check_due` on a schedule, store snapshots.
