//! Runs the blocking host calls without stalling the async worker threads.
//! `block_in_place` needs tokio's multi-thread runtime, which the workspace already enables; it moves
//! other tasks off this worker while the call runs, and needs no extra feature or dependency.

use isp_domain::wireguard::{DesiredPeer, ObservedPeer, PublicKey};

use crate::reconciliation::{HostApply, HostFault};

pub struct BlockingHost<H>(pub H);

impl<H: HostApply> HostApply for BlockingHost<H> {
    fn add(&mut self, peer: &DesiredPeer) -> Result<(), HostFault> {
        tokio::task::block_in_place(|| self.0.add(peer))
    }
    fn remove(&mut self, key: &PublicKey) -> Result<(), HostFault> {
        tokio::task::block_in_place(|| self.0.remove(key))
    }
    fn observe(&mut self) -> Result<Vec<ObservedPeer>, HostFault> {
        tokio::task::block_in_place(|| self.0.observe())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Slow(u32);
    impl HostApply for Slow {
        fn add(&mut self, _: &DesiredPeer) -> Result<(), HostFault> {
            self.0 += 1;
            Ok(())
        }
        fn remove(&mut self, _: &PublicKey) -> Result<(), HostFault> {
            Err(HostFault)
        }
        fn observe(&mut self) -> Result<Vec<ObservedPeer>, HostFault> {
            std::thread::sleep(std::time::Duration::from_millis(50));
            Ok(Vec::new())
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn results_pass_through_and_other_tasks_keep_running() {
        let mut host = BlockingHost(Slow(0));
        let ticker = tokio::spawn(async { 1 + 1 });
        assert!(host.observe().is_ok_and(|p| p.is_empty()));
        assert_eq!(ticker.await.ok(), Some(2));
        assert!(host.remove(&[1; 32]).is_err());
        assert_eq!(host.0 .0, 0);
    }
}
