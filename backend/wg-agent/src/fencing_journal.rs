//! Lab-only Linux persistent fencing journal, not wired to the agent.
//! No provisioning, network, database, privilege or kernel mutation.
//! A successful write is storage evidence only, not execution authority.

use std::fs::{self, File, Metadata, TryLockError};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use rustix::fs::{fstatfs, open, openat, renameat, statx, AtFlags, Mode, OFlags, StatxFlags, CWD};
use rustix::process::{getegid, geteuid};

const LAB_DIRECTORY: &str = "/var/lib/isp-wg-helper-lab";
const LOCK: &str = "journal.lock";
const STATE: &str = "journal.state";
const PENDING: &str = "journal.pending";
const MAGIC: &[u8; 8] = b"STEMWGJ1";
const SIZE: usize = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JournalError {
    InvalidLocation,
    InvalidFile,
    InvalidRecord,
    IdentityMismatch,
    Busy,
    PrivilegedUser,
    RecoveryRequired,
    StaleEpoch,
    Io,
    Stopped,
}

/// Operator-provisioned installation and resource IDs. Not credentials.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct JournalIdentity {
    pub installation: u128,
    pub resource: u128,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct JournalRecord {
    identity: JournalIdentity,
    epoch: i64,
    recovery_required: bool,
}

impl JournalRecord {
    /// Offline record encoding only; never creates a file. Provisioning
    /// requires a separate operator procedure on a quarantined resource.
    pub fn initial(identity: JournalIdentity) -> Result<Self, JournalError> {
        if identity.installation == 0 || identity.resource == 0 {
            return Err(JournalError::InvalidRecord);
        }
        Ok(Self {
            identity,
            epoch: 0,
            recovery_required: false,
        })
    }

    pub fn epoch(self) -> i64 {
        self.epoch
    }

    pub fn recovery_required(self) -> bool {
        self.recovery_required
    }

    pub fn encode(self) -> [u8; SIZE] {
        let mut bytes = [0; SIZE];
        bytes[..8].copy_from_slice(MAGIC);
        bytes[8..10].copy_from_slice(&1_u16.to_be_bytes());
        bytes[10] = u8::from(self.recovery_required);
        bytes[16..32].copy_from_slice(&self.identity.installation.to_be_bytes());
        bytes[32..48].copy_from_slice(&self.identity.resource.to_be_bytes());
        bytes[48..56].copy_from_slice(&self.epoch.to_be_bytes());
        let crc = checksum(&bytes[..56]);
        bytes[56..].copy_from_slice(&crc.to_be_bytes());
        bytes
    }

    pub fn decode(bytes: &[u8], expected: JournalIdentity) -> Result<Self, JournalError> {
        let bytes: &[u8; SIZE] = bytes.try_into().map_err(|_| JournalError::InvalidRecord)?;
        if &bytes[..8] != MAGIC
            || bytes[8..10] != 1_u16.to_be_bytes()
            || bytes[10] > 1
            || bytes[11..16] != [0; 5]
            || bytes[56..] != checksum(&bytes[..56]).to_be_bytes()
        {
            return Err(JournalError::InvalidRecord);
        }
        let identity = JournalIdentity {
            installation: u128::from_be_bytes(
                bytes[16..32]
                    .try_into()
                    .map_err(|_| JournalError::InvalidRecord)?,
            ),
            resource: u128::from_be_bytes(
                bytes[32..48]
                    .try_into()
                    .map_err(|_| JournalError::InvalidRecord)?,
            ),
        };
        let epoch = i64::from_be_bytes(
            bytes[48..56]
                .try_into()
                .map_err(|_| JournalError::InvalidRecord)?,
        );
        let recovery_required = bytes[10] == 1;
        if identity.installation == 0
            || identity.resource == 0
            || epoch < 0
            || (epoch == 0 && recovery_required)
        {
            return Err(JournalError::InvalidRecord);
        }
        if identity != expected {
            return Err(JournalError::IdentityMismatch);
        }
        Ok(Self {
            identity,
            epoch,
            recovery_required,
        })
    }
}

// CRC32 detects accidental corruption, not malicious modification/rollback.
fn checksum(bytes: &[u8]) -> u32 {
    let mut crc = !0_u32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let mask = 0_u32.wrapping_sub(crc & 1);
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

fn directory_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

fn file_flags() -> OFlags {
    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK
}

fn meta(file: &File) -> Result<Metadata, JournalError> {
    file.metadata().map_err(|_| JournalError::Io)
}

fn named(path: &Path) -> Result<Metadata, JournalError> {
    fs::symlink_metadata(path).map_err(|_| JournalError::InvalidLocation)
}

fn same_inode(a: &Metadata, b: &Metadata) -> bool {
    a.dev() == b.dev() && a.ino() == b.ino()
}

fn mount(file: &File) -> Result<u64, JournalError> {
    let info = statx(file, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)
        .map_err(|_| JournalError::InvalidLocation)?;
    if info.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
        return Err(JournalError::InvalidLocation);
    }
    Ok(info.stx_mnt_id)
}

fn named_mount(path: &Path) -> Result<u64, JournalError> {
    let info = statx(
        CWD,
        path,
        AtFlags::SYMLINK_NOFOLLOW | AtFlags::NO_AUTOMOUNT,
        StatxFlags::MNT_ID,
    )
    .map_err(|_| JournalError::InvalidLocation)?;
    if info.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
        return Err(JournalError::InvalidLocation);
    }
    Ok(info.stx_mnt_id)
}

fn trusted_parent(file: &File, path: &Path) -> Result<(), JournalError> {
    let opened = meta(file)?;
    let name = named(path)?;
    if !opened.is_dir()
        || !name.is_dir()
        || opened.uid() != 0
        || opened.mode() & 0o022 != 0
        || !same_inode(&opened, &name)
        || mount(file)? != named_mount(path)?
    {
        return Err(JournalError::InvalidLocation);
    }
    Ok(())
}

fn approved_filesystem(file: &File) -> Result<(), JournalError> {
    let stats = fstatfs(file).map_err(|_| JournalError::InvalidLocation)?;
    // Deliberately narrow lab support: ext-family or XFS. This is a
    // filesystem-type filter, not proof of storage power-loss guarantees.
    if !matches!(stats.f_type, 0xef53 | 0x5846_5342) {
        return Err(JournalError::InvalidLocation);
    }
    Ok(())
}

fn private_regular(m: &Metadata, uid: u32, gid: u32) -> bool {
    m.is_file() && m.uid() == uid && m.gid() == gid && m.mode() & 0o7777 == 0o600 && m.nlink() == 1
}

/// Failpoints model process interruption; they are not a power-loss test.
#[derive(Clone, Copy, PartialEq, Eq)]
enum WriteStage {
    BeforeWrite,
    AfterWrite,
    AfterFileSync,
    AfterRename,
    AfterDirectorySync,
    BeforeAck,
}

/// Owns original directory and exclusive lock. The lock inode is fixed
/// and pre-provisioned, never created, renamed or unlinked by this adapter.
/// No public path selection. The state is never auto-created or reset.
pub struct LabJournal {
    directory: File,
    path: PathBuf,
    ancestors: Vec<(File, PathBuf)>,
    lock: File,
    mount_id: u64,
    uid: u32,
    gid: u32,
    record: JournalRecord,
    state_inode: (u64, u64),
    stopped: bool,
    strict_fs: bool,
}

impl LabJournal {
    /// Fixed lab directory only; never called by main. The operator must
    /// pre-provision the private directory, lock and record. Refuse root.
    pub fn open_lab(expected: JournalIdentity) -> Result<Self, JournalError> {
        if geteuid().as_raw() == 0 {
            return Err(JournalError::PrivilegedUser);
        }
        let root = File::from(
            open("/", directory_flags(), Mode::empty())
                .map_err(|_| JournalError::InvalidLocation)?,
        );
        let var = File::from(
            openat(&root, "var", directory_flags(), Mode::empty())
                .map_err(|_| JournalError::InvalidLocation)?,
        );
        let lib = File::from(
            openat(&var, "lib", directory_flags(), Mode::empty())
                .map_err(|_| JournalError::InvalidLocation)?,
        );
        let directory = File::from(
            openat(&lib, "isp-wg-helper-lab", directory_flags(), Mode::empty())
                .map_err(|_| JournalError::InvalidLocation)?,
        );
        let ancestors = vec![
            (root, PathBuf::from("/")),
            (var, PathBuf::from("/var")),
            (lib, PathBuf::from("/var/lib")),
        ];
        Self::open_checked(
            directory,
            PathBuf::from(LAB_DIRECTORY),
            ancestors,
            expected,
            true,
        )
    }

    fn open_checked(
        directory: File,
        path: PathBuf,
        ancestors: Vec<(File, PathBuf)>,
        expected: JournalIdentity,
        strict_fs: bool,
    ) -> Result<Self, JournalError> {
        let uid = geteuid().as_raw();
        let gid = getegid().as_raw();
        let mount_id = mount(&directory)?;
        for (parent, name) in &ancestors {
            trusted_parent(parent, name)?;
        }
        if strict_fs {
            approved_filesystem(&directory)?;
            // Reject a separately mounted or bind-mounted private directory.
            let (parent, _) = ancestors.last().ok_or(JournalError::InvalidLocation)?;
            if mount(parent)? != mount_id {
                return Err(JournalError::InvalidLocation);
            }
        }
        let dm = meta(&directory)?;
        let dn = named(&path)?;
        if !dm.is_dir()
            || dm.uid() != uid
            || dm.gid() != gid
            || dm.mode() & 0o7777 != 0o700
            || !same_inode(&dm, &dn)
            || named_mount(&path)? != mount_id
        {
            return Err(JournalError::InvalidLocation);
        }
        // Precheck special files, then open nofollow/nonblocking and verify
        // descriptor identity. RDWR is needed for an exclusive file lock.
        if !private_regular(&named(&path.join(LOCK))?, uid, gid) {
            return Err(JournalError::InvalidFile);
        }
        let lock = File::from(
            openat(
                &directory,
                LOCK,
                OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
                Mode::empty(),
            )
            .map_err(|_| JournalError::InvalidFile)?,
        );
        let mut journal = Self {
            directory,
            path,
            ancestors,
            lock,
            mount_id,
            uid,
            gid,
            record: JournalRecord::initial(expected)?,
            state_inode: (0, 0),
            stopped: false,
            strict_fs,
        };
        journal.check_directory_and_lock()?;
        match journal.lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(JournalError::Busy),
            Err(TryLockError::Error(_)) => return Err(JournalError::Io),
        }
        journal.check_directory_and_lock()?;
        journal.no_pending()?;
        let (record, inode) = journal.read_state()?;
        journal.record = record;
        journal.state_inode = inode;
        Ok(journal)
    }

    fn check_file(&self, file: &File, name: &str) -> Result<Metadata, JournalError> {
        let opened = meta(file)?;
        let path = self.path.join(name);
        let entry = named(&path)?;
        if !private_regular(&opened, self.uid, self.gid)
            || !private_regular(&entry, self.uid, self.gid)
            || !same_inode(&opened, &entry)
            || mount(file)? != self.mount_id
            || named_mount(&path)? != self.mount_id
        {
            return Err(JournalError::InvalidFile);
        }
        Ok(opened)
    }

    fn check_directory_and_lock(&self) -> Result<(), JournalError> {
        if geteuid().as_raw() != self.uid || getegid().as_raw() != self.gid {
            return Err(JournalError::InvalidLocation);
        }
        for (parent, name) in &self.ancestors {
            trusted_parent(parent, name)?;
        }
        if self.strict_fs {
            approved_filesystem(&self.directory)?;
        }
        let dm = meta(&self.directory)?;
        let dn = named(&self.path)?;
        if !dm.is_dir()
            || dm.uid() != self.uid
            || dm.gid() != self.gid
            || dm.mode() & 0o7777 != 0o700
            || !same_inode(&dm, &dn)
            || mount(&self.directory)? != self.mount_id
            || named_mount(&self.path)? != self.mount_id
        {
            return Err(JournalError::InvalidLocation);
        }
        self.check_file(&self.lock, LOCK)?;
        Ok(())
    }

    fn no_pending(&self) -> Result<(), JournalError> {
        match fs::symlink_metadata(self.path.join(PENDING)) {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Ok(_) => Err(JournalError::RecoveryRequired),
            Err(_) => Err(JournalError::Io),
        }
    }

    fn read_state(&self) -> Result<(JournalRecord, (u64, u64)), JournalError> {
        if !private_regular(&named(&self.path.join(STATE))?, self.uid, self.gid) {
            return Err(JournalError::InvalidFile);
        }
        let mut file = File::from(
            openat(&self.directory, STATE, file_flags(), Mode::empty())
                .map_err(|_| JournalError::InvalidFile)?,
        );
        let before = self.check_file(&file, STATE)?;
        if before.len() != SIZE as u64 {
            return Err(JournalError::InvalidRecord);
        }
        let mut bytes = [0; SIZE];
        file.read_exact(&mut bytes).map_err(|_| JournalError::Io)?;
        let mut trailing = [0; 1];
        if file.read(&mut trailing).map_err(|_| JournalError::Io)? != 0 {
            return Err(JournalError::InvalidRecord);
        }
        let after = self.check_file(&file, STATE)?;
        if !same_inode(&before, &after) || after.len() != SIZE as u64 {
            return Err(JournalError::InvalidRecord);
        }
        Ok((
            JournalRecord::decode(&bytes, self.record.identity)?,
            (after.dev(), after.ino()),
        ))
    }

    fn verify_current(&self) -> Result<(), JournalError> {
        self.check_directory_and_lock()?;
        self.no_pending()?;
        let (record, inode) = self.read_state()?;
        if record != self.record || inode != self.state_inode {
            return Err(JournalError::RecoveryRequired);
        }
        Ok(())
    }

    /// Revalidate disk evidence, not just the cached record.
    pub fn verify(&mut self) -> Result<JournalRecord, JournalError> {
        if self.stopped {
            return Err(JournalError::Stopped);
        }
        if let Err(error) = self.verify_current() {
            self.stopped = true;
            return Err(error);
        }
        Ok(self.record)
    }

    /// Persist strictly higher epoch with recovery marker set. Synchronous
    /// filesystem operations are not preemptible by an async timeout.
    /// Any failure stops this handle; a caller must quarantine and recover.
    /// No retry, marker clearing, auto-repair or networking is implemented.
    pub fn persist_epoch(&mut self, epoch: i64) -> Result<JournalRecord, JournalError> {
        self.persist_with(epoch, |_| Ok(()))
    }

    fn persist_with(
        &mut self,
        epoch: i64,
        mut checkpoint: impl FnMut(WriteStage) -> Result<(), JournalError>,
    ) -> Result<JournalRecord, JournalError> {
        if self.stopped {
            return Err(JournalError::Stopped);
        }
        let result = self.write_epoch(epoch, &mut checkpoint);
        if result.is_err() {
            self.stopped = true;
        }
        result
    }

    fn write_epoch(
        &mut self,
        epoch: i64,
        checkpoint: &mut impl FnMut(WriteStage) -> Result<(), JournalError>,
    ) -> Result<JournalRecord, JournalError> {
        self.verify_current()?;
        if epoch <= self.record.epoch {
            return Err(JournalError::StaleEpoch);
        }
        let next = JournalRecord {
            epoch,
            recovery_required: true,
            ..self.record
        };
        checkpoint(WriteStage::BeforeWrite)?;
        let mut pending = File::from(
            openat(
                &self.directory,
                PENDING,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )
            .map_err(|_| JournalError::Io)?,
        );
        self.check_file(&pending, PENDING)?;
        pending
            .write_all(&next.encode())
            .map_err(|_| JournalError::Io)?;
        checkpoint(WriteStage::AfterWrite)?;
        pending.sync_all().map_err(|_| JournalError::Io)?;
        checkpoint(WriteStage::AfterFileSync)?;
        self.check_directory_and_lock()?;
        let (old, old_inode) = self.read_state()?;
        if old != self.record || old_inode != self.state_inode {
            return Err(JournalError::RecoveryRequired);
        }
        let pending_meta = self.check_file(&pending, PENDING)?;
        if pending_meta.len() != SIZE as u64 {
            return Err(JournalError::InvalidRecord);
        }
        renameat(&self.directory, PENDING, &self.directory, STATE).map_err(|_| JournalError::Io)?;
        checkpoint(WriteStage::AfterRename)?;
        self.directory.sync_all().map_err(|_| JournalError::Io)?;
        checkpoint(WriteStage::AfterDirectorySync)?;
        self.check_directory_and_lock()?;
        self.no_pending()?;
        let (actual, inode) = self.read_state()?;
        let renamed = self.check_file(&pending, STATE)?;
        if actual != next || inode != (renamed.dev(), renamed.ino()) {
            return Err(JournalError::RecoveryRequired);
        }
        checkpoint(WriteStage::BeforeAck)?;
        self.record = actual;
        self.state_inode = inode;
        Ok(actual)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
    use std::sync::atomic::{AtomicU64, Ordering};

    const ID: JournalIdentity = JournalIdentity {
        installation: 1,
        resource: 2,
    };
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("isp-journal-{}-{n}", std::process::id()));
            fs::DirBuilder::new()
                .mode(0o700)
                .create(&path)
                .expect("exclusive fixture directory");
            for name in [LOCK, STATE] {
                let mut file = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(path.join(name))
                    .expect("fixture file");
                if name == STATE {
                    file.write_all(&JournalRecord::initial(ID).expect("initial").encode())
                        .expect("fixture record");
                }
            }
            Self(path)
        }

        fn open(&self) -> Result<LabJournal, JournalError> {
            // Test-only private directory opener. Allows CI overlayfs and
            // arbitrary temporary ancestors, not available in public API.
            let directory = File::from(
                open(&self.0, directory_flags(), Mode::empty())
                    .map_err(|_| JournalError::InvalidLocation)?,
            );
            LabJournal::open_checked(directory, self.0.clone(), Vec::new(), ID, false)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn fixed_record_roundtrip_and_corruption() {
        let initial = JournalRecord::initial(ID).expect("initial");
        let mut bytes = initial.encode();
        assert!(JournalRecord::decode(&bytes, ID).ok() == Some(initial));
        for index in 0..SIZE {
            bytes[index] ^= 1;
            assert!(JournalRecord::decode(&bytes, ID).is_err());
            bytes[index] ^= 1;
        }
        assert!(JournalRecord::decode(&bytes[..SIZE - 1], ID).is_err());
        assert!(matches!(
            JournalRecord::decode(&bytes, JournalIdentity { resource: 3, ..ID }),
            Err(JournalError::IdentityMismatch)
        ));
        assert_eq!(checksum(b"123456789"), 0xcbf4_3926);
    }

    #[test]
    fn persist_restart_and_contention() {
        let f = Fixture::new();
        let mut journal = f.open().expect("open");
        assert!(matches!(f.open(), Err(JournalError::Busy)));
        let record = journal.persist_epoch(7).expect("persist");
        assert_eq!(record.epoch(), 7);
        assert!(record.recovery_required());
        assert!(journal.verify().ok() == Some(record));
        drop(journal);
        let mut restarted = f.open().expect("restart");
        assert_eq!(restarted.verify().expect("verify").epoch(), 7);
        assert!(matches!(
            restarted.persist_epoch(7),
            Err(JournalError::StaleEpoch)
        ));
        assert!(matches!(
            restarted.persist_epoch(8),
            Err(JournalError::Stopped)
        ));
    }

    #[test]
    fn interruption_never_acknowledges_and_restart_never_resets() {
        for stage in [
            WriteStage::BeforeWrite,
            WriteStage::AfterWrite,
            WriteStage::AfterFileSync,
            WriteStage::AfterRename,
            WriteStage::AfterDirectorySync,
            WriteStage::BeforeAck,
        ] {
            let f = Fixture::new();
            let mut journal = f.open().expect("open");
            journal.persist_epoch(1).expect("initial epoch");
            assert!(matches!(
                journal.persist_with(2, |at| {
                    if at == stage {
                        Err(JournalError::Io)
                    } else {
                        Ok(())
                    }
                }),
                Err(JournalError::Io)
            ));
            assert!(matches!(journal.verify(), Err(JournalError::Stopped)));
            drop(journal);
            if matches!(stage, WriteStage::AfterWrite | WriteStage::AfterFileSync) {
                assert!(matches!(f.open(), Err(JournalError::RecoveryRequired)));
            } else {
                let mut restarted = f.open().expect("valid restart");
                let epoch = if stage == WriteStage::BeforeWrite {
                    1
                } else {
                    2
                };
                assert_eq!(restarted.verify().expect("verify").epoch(), epoch);
                assert!(matches!(
                    restarted.persist_epoch(epoch),
                    Err(JournalError::StaleEpoch)
                ));
            }
        }
    }

    #[test]
    fn missing_bad_mode_hardlink_and_symlink_refused() {
        for case in 0..4 {
            let f = Fixture::new();
            let state = f.0.join(STATE);
            match case {
                0 => fs::remove_file(&state).expect("remove"),
                1 => fs::set_permissions(&state, fs::Permissions::from_mode(0o644)).expect("mode"),
                2 => fs::hard_link(&state, f.0.join("other")).expect("hard link"),
                _ => {
                    fs::rename(&state, f.0.join("other")).expect("rename");
                    std::os::unix::fs::symlink("other", &state).expect("symlink");
                }
            }
            assert!(f.open().is_err());
        }
    }

    #[test]
    fn replaced_state_inode_stops_even_with_identical_bytes() {
        let f = Fixture::new();
        let mut journal = f.open().expect("open");
        journal.persist_epoch(2).expect("persist");
        let state = f.0.join(STATE);
        let replacement = f.0.join("replacement");
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&replacement)
            .expect("replacement");
        file.write_all(&fs::read(&state).expect("read"))
            .expect("write");
        fs::rename(&replacement, &state).expect("replace");
        assert!(matches!(
            journal.verify(),
            Err(JournalError::RecoveryRequired)
        ));
        assert!(matches!(
            journal.persist_epoch(3),
            Err(JournalError::Stopped)
        ));
    }
}
