//! Linux-only lock-file guard. Not wired into the executable or DryRun.
//! The caller must be a dedicated unprivileged service on an approved lab.
//! No networking, shell, WireGuard, privilege changes or directory creation.

use std::fs::{self, File, Metadata, TryLockError};
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::time::{Duration, Instant};

use rustix::fs::{fstatfs, open, openat, statx, AtFlags, Mode, OFlags, StatxFlags, CWD};
use rustix::process::{getegid, geteuid};

use crate::{CALL_DEADLINE, HOST_LOCK_NAME};

const RUNTIME_DIRECTORY: &str = "isp-wg-agent";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostLockError {
    InvalidLocation,
    InvalidFile,
    PrivilegedUser,
    Busy,
    Io,
    Timeout,
    Stopped,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Directory,
    Regular,
    Other,
}

#[derive(Clone, Copy)]
struct Entry {
    kind: Kind,
    uid: u32,
    gid: u32,
    mode: u32,
    links: u64,
    dev: u64,
    ino: u64,
}

impl From<Metadata> for Entry {
    fn from(m: Metadata) -> Self {
        let kind = if m.is_dir() {
            Kind::Directory
        } else if m.is_file() {
            Kind::Regular
        } else {
            Kind::Other
        };
        Self {
            kind,
            uid: m.uid(),
            gid: m.gid(),
            mode: m.mode() & 0o7777,
            links: m.nlink(),
            dev: m.dev(),
            ino: m.ino(),
        }
    }
}

impl Entry {
    fn same_inode(self, other: Self) -> bool {
        self.dev == other.dev && self.ino == other.ino
    }

    fn trusted_ancestor(self) -> bool {
        self.kind == Kind::Directory && self.uid == 0 && self.mode & 0o022 == 0
    }

    fn runtime(self, uid: u32, gid: u32) -> bool {
        self.kind == Kind::Directory && self.uid == uid && self.gid == gid && self.mode == 0o700
    }

    fn lock_file(self, uid: u32) -> bool {
        self.kind == Kind::Regular && self.uid == uid && self.mode == 0o600 && self.links == 1
    }
}

fn fd_entry(file: &File) -> Result<Entry, HostLockError> {
    file.metadata()
        .map(Entry::from)
        .map_err(|_| HostLockError::Io)
}

fn path_entry(path: &str) -> Result<Entry, HostLockError> {
    fs::symlink_metadata(path)
        .map(Entry::from)
        .map_err(|_| HostLockError::InvalidLocation)
}

fn directory_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

fn local_tmpfs(file: &File) -> Result<(), HostLockError> {
    let stats = fstatfs(file).map_err(|_| HostLockError::InvalidLocation)?;
    if stats.f_type != 0x0102_1994 {
        return Err(HostLockError::InvalidLocation);
    }
    Ok(())
}

fn mount_id(file: &File) -> Result<u64, HostLockError> {
    let info = statx(file, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)
        .map_err(|_| HostLockError::InvalidLocation)?;
    if info.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
        return Err(HostLockError::InvalidLocation);
    }
    Ok(info.stx_mnt_id)
}

fn path_mount_id(path: &str) -> Result<u64, HostLockError> {
    let info = statx(
        CWD,
        path,
        AtFlags::SYMLINK_NOFOLLOW | AtFlags::NO_AUTOMOUNT,
        StatxFlags::MNT_ID,
    )
    .map_err(|_| HostLockError::InvalidLocation)?;
    if info.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
        return Err(HostLockError::InvalidLocation);
    }
    Ok(info.stx_mnt_id)
}

fn same_mount(file: &File, path: &str, expected: u64) -> Result<(), HostLockError> {
    if mount_id(file)? != expected || path_mount_id(path)? != expected {
        return Err(HostLockError::InvalidLocation);
    }
    Ok(())
}

fn check_time(start: Instant, deadline: Duration) -> Result<(), HostLockError> {
    if start.elapsed() >= deadline.min(CALL_DEADLINE) {
        return Err(HostLockError::Timeout);
    }
    Ok(())
}

fn check_ancestor(file: &File, path: &str) -> Result<Entry, HostLockError> {
    let opened = fd_entry(file)?;
    let named = path_entry(path)?;
    if !opened.trusted_ancestor() || !named.trusted_ancestor() || !opened.same_inode(named) {
        return Err(HostLockError::InvalidLocation);
    }
    Ok(opened)
}

fn check_runtime(
    file: &File,
    named: Entry,
    run: Entry,
    uid: u32,
    gid: u32,
) -> Result<(), HostLockError> {
    let opened = fd_entry(file)?;
    if !opened.runtime(uid, gid)
        || !named.runtime(uid, gid)
        || !opened.same_inode(named)
        || opened.dev != run.dev
    {
        return Err(HostLockError::InvalidLocation);
    }
    Ok(())
}

fn check_lock_entries(
    opened: Entry,
    named: Entry,
    parent: Entry,
    uid: u32,
) -> Result<(), HostLockError> {
    if !opened.lock_file(uid)
        || !named.lock_file(uid)
        || !opened.same_inode(named)
        || opened.dev != parent.dev
    {
        return Err(HostLockError::InvalidFile);
    }
    Ok(())
}

/// Owns one original descriptor and its exclusive lock. The descriptor
/// is never exposed or cloned. Drop closes it; it never unlinks the file.
/// There is no reopen/reacquire on verification failure.
pub struct HostFileLease {
    file: File,
    runtime: File,
    run: File,
    root: File,
    uid: u32,
    gid: u32,
    directory_name: &'static str,
    stopped: bool,
}

impl HostFileLease {
    /// Fixed operator-provisioned /run/isp-wg-agent only. No call from
    /// main or the generic run exists yet. Local tmpfs calls are synchronous;
    /// the elapsed-time check does not preempt a blocked kernel operation.
    pub fn try_acquire(deadline: Duration) -> Result<Self, HostLockError> {
        Self::acquire_in(RUNTIME_DIRECTORY, deadline)
    }

    fn acquire_in(directory_name: &'static str, deadline: Duration) -> Result<Self, HostLockError> {
        let start = Instant::now();
        check_time(start, deadline)?;
        let uid = geteuid().as_raw();
        let gid = getegid().as_raw();
        if uid == 0 {
            return Err(HostLockError::PrivilegedUser);
        }
        let root = File::from(
            open("/", directory_flags(), Mode::empty())
                .map_err(|_| HostLockError::InvalidLocation)?,
        );
        check_ancestor(&root, "/")?;
        let run = File::from(
            openat(&root, "run", directory_flags(), Mode::empty())
                .map_err(|_| HostLockError::InvalidLocation)?,
        );
        let run_entry = check_ancestor(&run, "/run")?;
        local_tmpfs(&run)?;
        let expected_mount = mount_id(&run)?;
        same_mount(&run, "/run", expected_mount)?;

        let directory_path = format!("/run/{directory_name}");
        let runtime = File::from(
            openat(&run, directory_name, directory_flags(), Mode::empty())
                .map_err(|_| HostLockError::InvalidLocation)?,
        );
        check_runtime(&runtime, path_entry(&directory_path)?, run_entry, uid, gid)?;
        local_tmpfs(&runtime)?;
        same_mount(&runtime, &directory_path, expected_mount)?;

        let file_path = format!("{directory_path}/{HOST_LOCK_NAME}");
        // Refuse pre-existing special files before opening. NONBLOCK also
        // prevents a FIFO from hanging if the protected path is replaced.
        match fs::symlink_metadata(&file_path) {
            Ok(m) => {
                if !Entry::from(m).lock_file(uid) {
                    return Err(HostLockError::InvalidFile);
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(_) => return Err(HostLockError::Io),
        }
        let file = File::from(
            openat(
                &runtime,
                HOST_LOCK_NAME,
                OFlags::RDWR
                    | OFlags::CREATE
                    | OFlags::NOFOLLOW
                    | OFlags::CLOEXEC
                    | OFlags::NONBLOCK,
                Mode::RUSR | Mode::WUSR,
            )
            .map_err(|_| HostLockError::Io)?,
        );
        let mut lease = Self {
            file,
            runtime,
            run,
            root,
            uid,
            gid,
            directory_name,
            stopped: false,
        };
        lease.check_identity()?;
        check_time(start, deadline)?;
        match lease.file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(HostLockError::Busy),
            Err(TryLockError::Error(_)) => return Err(HostLockError::Io),
        }
        // Detect a path change or time overrun during acquisition as well.
        lease.verify_remaining(start, deadline)?;
        Ok(lease)
    }

    fn check_identity(&self) -> Result<(), HostLockError> {
        if geteuid().as_raw() != self.uid || getegid().as_raw() != self.gid {
            return Err(HostLockError::InvalidLocation);
        }
        check_ancestor(&self.root, "/")?;
        let run = check_ancestor(&self.run, "/run")?;
        local_tmpfs(&self.run)?;
        let expected_mount = mount_id(&self.run)?;
        same_mount(&self.run, "/run", expected_mount)?;
        let directory_path = format!("/run/{}", self.directory_name);
        check_runtime(
            &self.runtime,
            path_entry(&directory_path)?,
            run,
            self.uid,
            self.gid,
        )?;
        local_tmpfs(&self.runtime)?;
        same_mount(&self.runtime, &directory_path, expected_mount)?;
        let file_path = format!("{directory_path}/{HOST_LOCK_NAME}");
        check_lock_entries(
            fd_entry(&self.file)?,
            path_entry(&file_path)?,
            fd_entry(&self.runtime)?,
            self.uid,
        )?;
        local_tmpfs(&self.file)?;
        same_mount(&self.file, &file_path, expected_mount)
    }

    fn verify_remaining(
        &mut self,
        start: Instant,
        deadline: Duration,
    ) -> Result<(), HostLockError> {
        if self.stopped {
            return Err(HostLockError::Stopped);
        }
        let result = check_time(start, deadline)
            .and_then(|()| self.check_identity())
            .and_then(|()| check_time(start, deadline));
        if result.is_err() {
            self.stopped = true;
        }
        result
    }

    /// Verify original ownership and identity without taking the lock again.
    /// Once a check fails, subsequent calls cannot succeed.
    pub fn verify(&mut self, deadline: Duration) -> Result<(), HostLockError> {
        self.verify_remaining(Instant::now(), deadline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runtime() -> Entry {
        Entry {
            kind: Kind::Directory,
            uid: 1001,
            gid: 1001,
            mode: 0o700,
            links: 2,
            dev: 5,
            ino: 7,
        }
    }

    fn lock() -> Entry {
        Entry {
            kind: Kind::Regular,
            uid: 1001,
            gid: 1001,
            mode: 0o600,
            links: 1,
            dev: 5,
            ino: 8,
        }
    }

    #[test]
    fn descriptor_and_path_must_match() {
        let original = lock();
        assert_eq!(
            check_lock_entries(original, original, runtime(), 1001),
            Ok(())
        );
        for named in [
            Entry { ino: 9, ..original },
            Entry { dev: 6, ..original },
            Entry {
                kind: Kind::Other,
                ..original
            },
            Entry {
                uid: 1002,
                ..original
            },
            Entry {
                mode: 0o644,
                ..original
            },
            Entry {
                links: 2,
                ..original
            },
        ] {
            assert_eq!(
                check_lock_entries(original, named, runtime(), 1001),
                Err(HostLockError::InvalidFile)
            );
            assert_eq!(
                check_lock_entries(named, original, runtime(), 1001),
                Err(HostLockError::InvalidFile)
            );
        }
    }

    #[test]
    fn rejects_untrusted_ancestor_and_runtime_permissions() {
        let dir = runtime();
        let root = Entry {
            uid: 0,
            mode: 0o755,
            ..dir
        };
        assert!(root.trusted_ancestor());
        assert!(!Entry {
            mode: 0o775,
            ..root
        }
        .trusted_ancestor());
        assert!(!dir.trusted_ancestor());
        assert!(dir.runtime(1001, 1001));
        assert!(!dir.runtime(1001, 1002));
        assert!(!Entry { mode: 0o750, ..dir }.runtime(1001, 1001));
        assert!(!Entry {
            kind: Kind::Other,
            ..dir
        }
        .runtime(1001, 1001));
    }

    #[test]
    fn zero_deadline_fails_before_filesystem_access() {
        assert!(matches!(
            HostFileLease::try_acquire(Duration::ZERO),
            Err(HostLockError::Timeout)
        ));
    }

    /// Only for an explicitly approved disposable lab, with a precreated
    /// /run/isp-wg-agent-lock-test (0700, dedicated non-root test uid/gid).
    /// Never executes during default CI or touches the service directory.
    #[test]
    #[ignore = "requires separately approved local tmpfs lock lab"]
    fn lab_contention_and_release() {
        let Ok(mut first) = HostFileLease::acquire_in("isp-wg-agent-lock-test", CALL_DEADLINE)
        else {
            panic!("approved disposable lock fixture unavailable");
        };
        assert_eq!(first.verify(CALL_DEADLINE), Ok(()));
        assert!(matches!(
            HostFileLease::acquire_in("isp-wg-agent-lock-test", CALL_DEADLINE),
            Err(HostLockError::Busy)
        ));
        drop(first);
        let Ok(mut second) = HostFileLease::acquire_in("isp-wg-agent-lock-test", CALL_DEADLINE)
        else {
            panic!("lock was not released");
        };
        assert_eq!(second.verify(Duration::ZERO), Err(HostLockError::Timeout));
        assert_eq!(second.verify(CALL_DEADLINE), Err(HostLockError::Stopped));
    }
}
