//! How the API learns what a router's hotspot looks like. It is a seam: the only implementation in the server is
//! [`NotConnected`], which always says the router cannot be read. A real reader (read-only commands over the
//! management link) comes only after the independent lab security review; tests plug in a stand-in.

use std::future::Future;
use std::pin::Pin;

use isp_routeros::hotspot_plan::{Cidr, Management, Snapshot};
use uuid::Uuid;

/// Everything the planner needs from a read of the router.
#[derive(Debug, Clone)]
pub struct HotspotRead {
    pub snapshot: Snapshot,
    /// Every address range already on the router except the hotspot's own current one.
    pub other_networks: Vec<Cidr>,
    /// How Stemic reaches the router.
    pub management: Management,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadFailed;

pub type ReadFuture<'a> =
    Pin<Box<dyn Future<Output = Result<HotspotRead, ReadFailed>> + Send + 'a>>;

pub trait HotspotReader: Send + Sync {
    fn read<'a>(&'a self, tenant_id: Uuid, router_id: Uuid) -> ReadFuture<'a>;
}

/// The server's reader until a real one is allowed: every read fails.
pub struct NotConnected;

impl HotspotReader for NotConnected {
    fn read<'a>(&'a self, _tenant_id: Uuid, _router_id: Uuid) -> ReadFuture<'a> {
        Box::pin(async { Err(ReadFailed) })
    }
}
