# Development decisions

Status: Proposed implementation baseline for Phase 1A, not a production approval.

- Rust modular monolith; Axum, Tokio, SQLx; Vue 3 + TypeScript. PostgreSQL 17 chosen as a maintained baseline; no claim that it is the latest. FreeRADIUS and WireGuard are introduced in their planned phases. Custom C is deferred until a measured need.
- Use native RouterOS API plus RouterOS 7 REST, with version-specific adapters. No router connectivity or credentials in Phase 1A. Test on spare equipment before OxyWiFi production.
- Tenant context must come from validated authentication and membership, not request headers alone. Set context transaction-locally, use non-owner DB roles, use tenant-aware foreign keys and policies. The current SQL smoke test is not a complete tenant security test.
- Money uses integer minor units or exact decimal, never binary floats. The preliminary journal validator is not a posting engine. Persist payment, balanced immutable journal and outbox atomically; deduplicate consumers and reconcile external operations. Never claim exactly-once delivery from an outbox alone.
- Separate paid, provisioned and connected states. Each ISP owns its Paybill/Till. FUP included in V1. Simple financial journal; no eTIMS integration (external compliance remains the ISP's responsibility).
- Billing clarification required: latest billing decision table says purchased hotspot time starts at payment, while its purchase-flow paragraph still says first login if router offline. Implement neither until the compensation semantics are explicitly agreed. Voucher first-use expiry is separate. Also reconcile the insufficient-payment problem-case row with the optional proportional-access rule.
- RADIUS fallback is a design target, not implemented; must preserve expiry, speed and revocations and be demonstrated in the lab. No always-on duplicate local access records.
- Initial performance targets from the feature specification: monitoring overhead <2 percentage points in controlled lab; payment-confirmation to authorization P95 <5s; RADIUS processing P99 <50ms; management link loss detected within 60s in normal conditions. 4 cores/8GB with 100 routers, 10,000 registered, 3,000 simultaneous subscribers is an unproven benchmark hypothesis.
- Before development proceeds to real money or real routers: complete RBAC, MFA, audit persistence, secret storage, command policy, transaction tests, and recovery paths. Pin dependencies via committed lockfiles and run vulnerability checks before merging code.
