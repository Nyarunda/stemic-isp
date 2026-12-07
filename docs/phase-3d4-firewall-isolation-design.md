# Phase 3D.4 — management firewall and tenant isolation (proposal)

Design only. No firewall rules, scripts, executor code or live changes
are included. Design approval is not activation approval. Live activation
requires an approved isolated lab and the user's separate explicit go-ahead.

## Trust boundary

Stemic controls the dedicated Linux WireGuard gateway namespace and
interface. Each router has a unique allocated 100.96.0.0/16 host /32;
the gateway is 100.96.0.1/32. Each gateway peer's allowed-IPs is exactly
that peer's /32. Each router's allowed-address is exactly the gateway /32.
The public endpoint accepts WireGuard UDP only on the operator-approved
port. No public management API, general-purpose VPN service, or access
to a customer's LAN is provided.

The platform is trusted to authorize requests; tenant browsers and routers
are not trusted to choose packet destinations. The API resolves the
authenticated tenant, router UUID, current active peer generation,
authorized overlay /32 and approved API-SSL TCP port server-side.
A caller cannot supply a destination IP, port, route, arbitrary proxy
request or another tenant's credentials. The worker revalidates this
binding before every connection and on peer/tenant changes. A single
shared worker identity does NOT itself enforce tenant authorization;
the binding and tests below are mandatory.

## Gateway default-deny policy

| Direction | Permit | Deny |
| --- | --- | --- |
| Public ingress | Configured WireGuard UDP endpoint; narrowly scoped operator access outside tenant namespace | API-SSL, PostgreSQL, application services and other inbound traffic |
| Tunnel ingress | Only established return traffic for an authorized management flow, with the expected source /32 | All new connections from routers to gateway or platform services |
| Tunnel egress | Authorized management worker to the current router /32 and its approved API-SSL TCP port, gateway source 100.96.0.1 | Other ports, LAN destinations, arbitrary sources, stale peers and default routes |
| Forwarding | None between peers, or between tunnel and other networks | All peer-to-peer, LAN, internet transit and namespace escape |
| IPv6 | None in this IPv4-only overlay | All IPv6 tunnel traffic |

Use stateful default-deny chains on input, output and forward in the
dedicated namespace, and host-level boundary rules outside it. Permit
only explicitly required control traffic on the underlay, scoped to the
gateway service; do not expose host administration through the tunnel.
WireGuard source-address validation supplements rather than replaces
the firewall. Disable IP forwarding in the management namespace where
possible; never masquerade or bridge tenants together. No blanket
established/related rule may bypass destination/peer-generation policy.
Avoid host or service subnet collisions and validate routes before use.
Explicitly deny access to host interfaces and metadata/link-local services,
including 169.254.169.254 and IPv6 metadata endpoints. No exception for
DNS, HTTP, SSH or database traffic from routers. Permit only return
traffic to the dedicated worker for the exact authorized TCP flow.

The management process must have a narrowly scoped network identity
(e.g. dedicated service UID/cgroup inside the namespace), not a generic
tenant-accessible socket proxy. A privileged helper owns the firewall
and interface; the API has no CAP_NET_ADMIN. A local host-root compromise
or trusted control-plane compromise is outside this tenant-isolation
claim. If a threat model requires isolation even from a compromised
shared worker, use per-tenant network namespaces/workers and separate
egress policy, with resource costs measured first.

## Tenant isolation and lifecycle

For tenant A attempting router B, API authorization and tenant RLS reject
the router UUID lookup or binding before any connection is attempted.
A router belonging to A cannot spoof B's /32 because the WireGuard peer
allowed-IPs binds the authenticated key to A's /32. It cannot forward
packets to B because forwarding is denied, nor initiate new connections
to platform services because tunnel input is default-deny.
Only server-side authorized management calls may open TCP to an active
router's approved endpoint. Router-side firewall permits API-SSL only
on the dedicated WireGuard interface from 100.96.0.1/32, not arbitrary
overlay peers, WAN or LAN by default. TLS pin validation is still
mandatory before sending credentials.

Maintain the allowlist as atomic IP/port/generation tuples derived from
fresh trusted desired and verified applied state. Install default-deny
before creating peers or routes. A firewall load or verification failure
must leave the tunnel closed: keep the interface down or independently
quarantined at the host boundary, with no usable route or worker binding.
Never rely on a failed ruleset to enforce its own quarantine. Verify a
successful atomic default-deny ruleset before opening the path.
Activation order: verify ownership and
dual executor locks, verify firewall, authorize one tuple, verify route
and peer state, then enable the worker binding. On retirement, suspension,
rotation, port change or stale generation, block new and existing flows,
cancel sessions and remove the old allowlist tuple before activating a
replacement. Conntrack must not permit revoked flows; explicitly test
state invalidation or packet-level filtering on every flow. A failure,
partial apply, stale observation or lost lock leaves the affected path
blocked. No auto-activation on process restart. Reconcile actual state
and verify isolation before allowing traffic again.

## Lab acceptance tests (before live approval)

Use disposable namespaces and two simulated tenants with overlapping LAN
addresses. Demonstrate permitted API-SSL traffic only to the authorized
overlay /32 and port; cross-tenant UUID attempts never dial; peer-to-peer
packets, spoofed sources, unauthorized ports, platform services, internet
forwarding, IPv6 and arbitrary private destinations are blocked. Test
wrong certificate, revoked peers, stale generation, existing connections
after revocation, invalid or rejected firewall ruleset load, partial
firewall update, process restart and lock loss. Verify that a failed
load leaves the interface down or independently quarantined, and that
host and metadata destinations remain inaccessible. Use disposable
network namespaces with simulated metadata and host-service listeners;
do not probe real infrastructure metadata services.
Capture packet/connection outcomes and redacted audit events, not keys
or credentials. Verify default-deny survives reboot before any activation.
Measure overhead and review all exceptions.

## Open decisions for approval

Approve the following policy as a single package:

- Default-deny input, output and forwarding on the gateway; fail closed
  on a missing, invalid or unverifiable firewall configuration.
- Allow only the authorized management worker's API-SSL connection to
  the current router overlay /32 and its approved TCP port, plus exact
  established return traffic. Public ingress is the approved WireGuard
  UDP endpoint; any operator access remains outside the tenant namespace.
- Block all tenant-to-tenant forwarding and cross-tenant router access,
  customer LAN or internet transit, host and metadata services, other
  management ports and IPv6 tunnel traffic.
- Require a verified isolated lab, successful negative tests and separate
  user authorization before activation. Design approval alone is not
  permission to change a live interface or physical router.

Technical implementation choices remain for manager review: nftables
versus a narrow kernel integration, namespace/service identities,
underlay operator access, atomic rule deployment, independent quarantine
and conntrack invalidation. The subsequent implementation PR must
resolve them and demonstrate the acceptance tests before activation.
