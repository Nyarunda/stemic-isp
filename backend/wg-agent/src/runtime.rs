//! The cycle loop. Startup builds the reader connection, the real snapshot source and the lock backend,
//! takes both locks, then runs one cycle at a time until a termination signal (checked between cycles, so
//! a batch is never cut short) or the first error. Any error ends the run; a supervisor restarts the
//! process, which starts again from fresh locks and fresh snapshots. Nothing is retried in-process.

use std::os::unix::fs::MetadataExt;
use std::time::Duration;

use tokio::signal::unix::{signal, SignalKind};
use tokio::time::sleep;

use crate::audit;
use crate::blocking::BlockingHost;
use crate::config::AgentConfig;
use crate::live_backend::LiveLockBackend;
use crate::postgres_lock::PgDesiredReader;
use crate::reconciliation::{ReconcileError, Reconciliation};
use crate::source::AgentSource;
use crate::{AgentError, DryRun, NamespaceIdentity, OwnershipRecord};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunEnd {
    /// A termination signal arrived between cycles and the locks were released.
    Shutdown,
    /// A cycle failed; the locks were released where possible.
    Stopped(ReconcileError),
    /// Startup failed before any cycle.
    Startup(AgentError),
}

/// `net:[4026532000]` is the form the kernel shows for a namespace link.
pub fn namespace_inode(text: &str) -> Option<u64> {
    let inner = text.strip_prefix("net:[")?.strip_suffix(']')?;
    if inner.is_empty() || inner.len() > 20 || !inner.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    inner.parse().ok().filter(|inode| *inode != 0)
}

fn ownership_record(config: &AgentConfig) -> Result<OwnershipRecord, AgentError> {
    let o = &config.ownership;
    let inode = namespace_inode(&o.expected_netns).ok_or(AgentError::InvalidOwnership)?;
    // The device number of the namespace filesystem is read from the system; only the inode is configured.
    let device = std::fs::metadata(&o.netns_link)
        .map_err(|_| AgentError::ObservationFailed)?
        .dev();
    OwnershipRecord::new(
        config.iface.clone(),
        NamespaceIdentity { device, inode },
        o.expected_index,
        o.expected_key,
    )
}

pub async fn run(config: &AgentConfig) -> RunEnd {
    let Ok(mut term) = signal(SignalKind::terminate()) else {
        return RunEnd::Startup(AgentError::Stopped);
    };
    let started = async {
        let record = ownership_record(config)?;
        let host = |_: ()| config.host().map_err(|_| AgentError::HostInvalid);
        let reader = PgDesiredReader::connect().await?;
        let source = AgentSource::new(reader, host(())?, Duration::from_secs(5));
        let backend = LiveLockBackend::new(host(())?)?;
        let run = DryRun::start(backend, record).await?;
        Ok::<_, AgentError>((Reconciliation::new(run, source), host(())?))
    }
    .await;
    let (mut controller, host) = match started {
        Ok(parts) => parts,
        Err(error) => return RunEnd::Startup(error),
    };
    let mut host = BlockingHost(host);
    let end = loop {
        match controller.apply_cycle(&mut host, &config.mode).await {
            Ok(outcome) => println!("{}", audit::cycle(&outcome)),
            Err(error) => {
                println!("{}", audit::stopped(error));
                break RunEnd::Stopped(error);
            }
        }
        tokio::select! {
            _ = term.recv() => break RunEnd::Shutdown,
            _ = sleep(config.interval) => {}
        }
    };
    if controller.shutdown().await.is_err() {
        println!("event=shutdown result=cleanup_uncertain");
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespace_text_is_parsed_strictly() {
        assert_eq!(namespace_inode("net:[4026532000]"), Some(4026532000));
        for bad in [
            "",
            "net:[]",
            "net:[0]",
            "net:[12a]",
            "mnt:[5]",
            "net:[5",
            "net:[-5]",
            "net:[999999999999999999999]",
        ] {
            assert_eq!(namespace_inode(bad), None, "{bad}");
        }
    }
}
