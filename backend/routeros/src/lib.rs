//! Native asynchronous client for the MikroTik RouterOS API.
//!
//! Layers, bottom up:
//!
//! * [`codec`]: the binary word and sentence format, incremental and bounded.
//! * [`command`] / [`response`]: building commands, parsing replies.
//! * [`connection`]: one tagged, multiplexed session with per-router
//!   concurrency limits, timeouts, cancellation and backpressure.
//! * [`tls`]: API-SSL with validated certificates (public CA, own CA or a
//!   pinned router certificate).
//! * [`authentication`]: login for RouterOS 6.43+ and v7.
//! * [`client`]: a managed router that reconnects with backoff.
//! * [`lifecycle`]: per-router health state (reachable, degraded, down,
//!   action required) with backoff, jitter and no repeated bad logins.
//! * [`reachability`]: a bounded, read-only probe that says how far a
//!   connection to a router gets (TCP, TLS certificate, login) and why it
//!   stops.
//! * [`rest`]: the RouterOS v7 REST adapter and the [`Gateway`] that prefers
//!   the binary API and falls back to REST.
//! * [`capabilities`]: what a router is and can do (model, version, Wi-Fi
//!   stack, packages), discovered with read-only commands and cached.
//!
//! * [`write`]: the only router changes Stemic may ask for, as typed values. Nothing in this crate sends them yet.
//!
//! * [`executor`]: applies a plan of typed changes safely (dry run by default, gates, read-back, stop on doubt).
//! * [`features`]: disconnect, suspend or resume a customer, change a plan's speed, rename Wi-Fi, built on the executor.
//! * [`hotspot_plan`]: pure plans for repairing the hotspot or moving it to a new range, with range checks and a preview token. Sends nothing.
//! * [`write_mock`]: an in-memory router for testing writes, with injected failures. Test use only.
//!
//! No unsafe code, no C dependencies. Live routers are reached only through
//! [`client`]; tests use an in-process mock router.

pub mod authentication;
pub mod capabilities;
pub mod client;
pub mod codec;
pub mod command;
pub mod connection;
pub mod error;
pub mod executor;
pub mod features;
pub mod hotspot_ops;
pub mod hotspot_plan;
pub mod hotspot_run;
pub mod lifecycle;
pub mod login_page;
pub mod reachability;
pub mod readonly;
pub mod response;
pub mod rest;
pub mod setup_script;
pub mod tls;
pub mod transport;
pub mod write;
pub mod write_mock;

pub use authentication::Password;
pub use capabilities::{Capabilities, Version, WifiStack};
pub use client::{connect, Router, RouterConfig, Transport};
pub use command::Command;
pub use connection::{Connection, ConnectionConfig, ReplyStream, Response};
pub use error::{CodecError, CommandError, Error, Result, Trap};
pub use lifecycle::{check_due, Lifecycle, Policy, Snapshot, State};
pub use reachability::{probe, Depth, Failure, Outcome, Report, Stage};
pub use response::{Reply, ReplyKind, Row};
pub use rest::{Gateway, Method, Protocol, RestClient, RestConfig, Selection};
pub use tls::TlsTrust;
pub use write::{AddressedWrite, Name, ObjectId, Rate, Ssid, Target, WriteCommand, WriteError};
