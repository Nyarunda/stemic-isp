# Transaction Status credential sealer — design only

Status: proposed, not authorized for implementation. Every Daraja-specific contract assumption below is **UNVERIFIED**. No change to dependencies, runtime, CI, migrations or production gates accompanies this document.

## Boundary and threat model

The existing CredentialSealer interface accepts tenant ID and environment and returns initiator name and sealed credential. The status worker needs a separate initiator identity, not the STK passkey or OAuth consumer secret. A successful STK callback is not independent verification. Sandbox receipts can simulate only; no production activation or financial retry is authorized. Keep PRODUCTION_CONTRACT_VERIFIED=false.

Protect against cross-tenant secret substitution, environment confusion, attacker-chosen certificates, expired or revoked keys, credential disclosure through logs and errors, and repeated financial commands. Never accept a certificate URL supplied by a caller, never disable TLS validation, never invoke an external shell to perform encryption. No private key belonging to Safaricom is needed or stored.

## Contract evidence required from owner

UNVERIFIED: initiator credential type, precise plaintext encoding and length, RSA key size and exponent, padding (PKCS#1 v1.5 versus OAEP, including hash/MGF/label), base64 alphabet/padding, X.509 certificate versus raw public key format, certificate source and trust chain, validity/rotation/revocation rules, environment-specific certificate and initiator roles, and exact Initiator/SecurityCredential fields and endpoint. Obtain official contract and known-good interoperability fixture without exposing a real password. Do not infer padding from community snippets. No live requests without separate approval.

## Candidate libraries and existing policy

Repository main already locks ring 0.17.14, rsa 0.9.10, rustls 0.23.48, der 0.7.10, pkcs8 0.10.2, spki 0.7.3 and zeroize 1.9.2. Neither openssl nor aws-lc-rs was found in the inspected lockfile. Existing .cargo/audit.toml explicitly ignores RUSTSEC-2023-0071 only because rsa is not compiled (optional sqlx MySQL dependency); CI enforces absence from the build graph. Do not activate rsa under that exception.

| Candidate | Capability and cost | Decision gate |
| --- | --- | --- |
| RustCrypto rsa 0.9.10 | Pure Rust, public encryption, bigint dependencies; private-operation timing advisory RUSTSEC-2023-0071 applies to locked version. Public encryption does not itself expose a private decryption key, but enabling crate violates current CI policy. | Reject current version; reassess patched stable release and audit evidence. No new ignore. |
| aws-lc-rs 1.19.0 candidate | Maintained native AWS-LC wrapper; RSA public encryption APIs document OAEP and PKCS#1 v1.5. Adds aws-lc-sys and native C/build tooling; verify exact feature graph and minimum Rust version. | Candidate for offline spike only after contract approval. |
| openssl crate | Public-key encryption through Encrypter and X509 parsing; openssl-sys and system OpenSSL or vendored openssl-src; system patching/ABI versus vendored build maintenance tradeoff. | Candidate if approved supported version and reproducible native build; exact version not selected. |
| ring 0.17.14 | Already present, RSA signature operations but no suitable general RSA public encryption API identified. | Not a sealer implementation; retain existing TLS configuration. |

Sources reviewed 2026-12-11: https://rustsec.org/advisories/RUSTSEC-2023-0071.html ; https://docs.rs/aws-lc-rs/latest/aws_lc_rs/rsa/index.html ; https://docs.rs/crate/aws-lc-rs/latest/source/README.md ; https://docs.rs/openssl/latest/openssl/encrypt/index.html ; https://docs.rs/rsa/latest/rsa/ . Versions and advisory status must be refreshed at implementation time.

No library selected. Exact transitive versions, licences, MSRV, compilation footprint, audit and deny outcomes are UNVERIFIED because no dependency resolution/build was run. Existing deny.toml allows specified permissive licences, warns on duplicate versions, denies unknown sources; native dependency licence and source inventory must pass. Existing cargo-audit ignores must remain valid. A future offline spike must capture cargo tree -e features, cargo audit, cargo deny check, locked build, clippy and CI; inspect native library advisories separately. No new advisory exception without explicit owner approval.

## Credential lifecycle

Proposed separate encrypted secret name mpesa.initiator.<env> scoped by tenant, containing initiator identifier and password, with environment-bound authenticated encryption and existing keyring rotation. Owner-only write/rotate, fresh MFA, audit outcome and environment only; never return plaintext, ciphertext, full token or credential in API/UI. Reject unknown fields. Read status exposes only configured/not configured, certificate fingerprint, validity dates and readiness. No credential in command arguments, tracing, metrics, panic context or error strings. Use bounded in-memory buffers and zeroization where supported, avoid unnecessary copies; cannot promise allocator-level erasure.

Proposed certificate installation: owner uploads bounded certificate bytes obtained via verified official channel, confirms SHA-256 fingerprint independently, records trusted provenance; validate strict parse, approved algorithm/size, validity window, key usage and chain as required by verified contract. Pin tenant/environment association; fail closed on missing, expired, revoked or mismatched cert. No auto-download, trust-on-first-use or fallback to another environment. Stage rotation, validate new key, atomic activation, audit fingerprint and revision, retire previous key without reusing it for new seals. Revocation policy and refresh SLA require owner approval. Never treat public certificate possession as proof of trust.

## Runtime and failure rules

Read scoped credential and active certificate in short transaction; release database connection before cryptographic/network work. Bound certificate and plaintext sizes. Use OS CSPRNG and vetted public-encryption API; no custom RSA or padding. Encode exactly verified contract. Return generic fixed error categories (missing initiator, missing certificate, invalid/expired/revoked certificate, seal failed); no secret in logs. No automatic financial retry, no production bypass. Existing status request worker must remain unwired until configuration and approved sealer are available. UI explains owner action without displaying secrets. Distinguish provider transport acceptance from verified status.

## Offline acceptance tests

Generate ephemeral test RSA pair, encrypt with public key and decrypt only in isolated test fixture; assert exact plaintext encoding and randomized ciphertext. Known-answer vectors only with test-only controlled randomness if appropriate; production always OS RNG. Test invalid, oversized, expired, wrong-environment, revoked and substituted certificates, missing/rotated credentials, tenant isolation, concurrent rotation, no secret leakage, fixed errors and production refusal before transport. Use local HTTP stand-in to assert exact approved wire shape; no live credentials, no real network. Test no wallet/journal/pass on unverified callbacks. Require independent security review and all existing CI checks.

## Open questions / owner gates

1. Supply official environment-specific contract and known-good nonsecret fixture.
2. Confirm algorithm, padding, encoding, certificate format and source/fingerprint.
3. Confirm certificate chain/rotation/revocation rules and initiator roles.
4. Approve dependency spike and deployment model (native versus pure Rust) after audit evidence.
5. Approve credential management permissions, MFA, rotation and operational recovery.
6. Approve separate sandbox interoperability run, then separate production design and explicit go-live gate. Nothing here authorizes either run.
