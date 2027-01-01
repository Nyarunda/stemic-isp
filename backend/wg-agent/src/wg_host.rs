//! Typed adapter for the one owned WireGuard interface, using the installed `wg` program.
//!
//! Only three operations exist: show peers (public keys and allowed addresses only), add one peer with
//! exactly one /32 inside the overlay, and remove one peer. The program path is fixed and absolute, no shell
//! is involved, arguments are built from validated typed values, every call has a deadline, and output is
//! bounded. `wg show <iface> dump` is never used because it prints the private key. Nothing here decides
//! what to change; it only carries out operations the planner produced. It is not wired into the executable.

use std::io::Read;
use std::net::{IpAddr, Ipv4Addr};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use isp_domain::wireguard::{DesiredPeer, ObservedPeer, PublicKey, MAX_ALLOWED_IPS, MAX_PEERS};

use crate::{InterfaceIdentity, InterfaceKind, NamespaceIdentity};

const MAX_OUTPUT: u64 = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostError {
    InvalidConfig,
    InvalidArgument,
    Spawn,
    Timeout,
    Failed,
    BadOutput,
    /// The interface is not the one this agent was set up to own. Nothing is changed.
    NotOwned,
}

/// What the agent was set up to own. Checked before every change; the agent never adopts an interface.
pub struct Ownership {
    pub expected_key: PublicKey,
    pub expected_index: u32,
    /// Namespace link text such as `net:[4026532000]`, as read from the agent's own namespace link.
    pub expected_netns: String,
    pub sys_root: PathBuf,
    pub netns_link: PathBuf,
}

impl Ownership {
    pub fn system(expected_key: PublicKey, expected_index: u32, expected_netns: &str) -> Self {
        Self {
            expected_key,
            expected_index,
            expected_netns: expected_netns.to_string(),
            sys_root: PathBuf::from("/sys"),
            netns_link: PathBuf::from("/proc/self/ns/net"),
        }
    }
}

pub struct WgHost {
    program: PathBuf,
    iface: String,
    deadline: Duration,
    ownership: Ownership,
}

fn valid_iface(name: &str) -> bool {
    (1..=15).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn encode_key(key: &PublicKey) -> String {
    let mut out = String::with_capacity(44);
    for chunk in key.chunks(3) {
        let n = match chunk.len() {
            3 => (u32::from(chunk[0]) << 16) | (u32::from(chunk[1]) << 8) | u32::from(chunk[2]),
            2 => (u32::from(chunk[0]) << 16) | (u32::from(chunk[1]) << 8),
            _ => u32::from(chunk[0]) << 16,
        };
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(B64[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

pub fn decode_key(text: &str) -> Option<PublicKey> {
    let bytes = text.as_bytes();
    if bytes.len() != 44 || bytes[43] != b'=' || bytes[42] == b'=' {
        return None;
    }
    let mut key = [0u8; 32];
    let mut out = 0usize;
    for chunk in bytes.chunks(4) {
        let mut n = 0u32;
        let mut real = 0;
        for &c in chunk {
            n <<= 6;
            if c == b'=' {
                continue;
            }
            let v = B64.iter().position(|&x| x == c)? as u32;
            n |= v;
            real += 1;
        }
        let produced = real - 1;
        for i in 0..produced {
            if out >= 32 {
                return None;
            }
            key[out] = (n >> (16 - 8 * i)) as u8;
            out += 1;
        }
    }
    (out == 32).then_some(key)
}

impl WgHost {
    /// `program` must be an absolute path to `wg`; `iface` is the one configured interface name.
    pub fn new(
        program: &Path,
        iface: &str,
        deadline: Duration,
        ownership: Ownership,
    ) -> Result<Self, HostError> {
        if !program.is_absolute()
            || !valid_iface(iface)
            || deadline.is_zero()
            || ownership.expected_key == [0; 32]
            || ownership.expected_index == 0
            || !ownership.sys_root.is_absolute()
        {
            return Err(HostError::InvalidConfig);
        }
        Ok(Self {
            program: program.to_path_buf(),
            iface: iface.to_string(),
            deadline,
            ownership,
        })
    }

    pub fn iface(&self) -> &str {
        &self.iface
    }

    /// What is really there right now, read from the system, not from settings: the agent's namespace
    /// (device and inode), the interface index and type, and its public key. Comparing it with the
    /// ownership record is the caller's job. Anything unreadable is an error.
    pub fn identity(&self) -> Result<InterfaceIdentity, HostError> {
        let o = &self.ownership;
        let ns = std::fs::metadata(&o.netns_link).map_err(|_| HostError::NotOwned)?;
        let dir = o.sys_root.join("class/net").join(&self.iface);
        let index: u32 = std::fs::read_to_string(dir.join("ifindex"))
            .map_err(|_| HostError::NotOwned)?
            .trim()
            .parse()
            .map_err(|_| HostError::NotOwned)?;
        let uevent =
            std::fs::read_to_string(dir.join("uevent")).map_err(|_| HostError::NotOwned)?;
        let kind = if uevent.lines().any(|l| l == "DEVTYPE=wireguard") {
            InterfaceKind::WireGuard
        } else {
            InterfaceKind::Other
        };
        let text = self
            .run(&["show", &self.iface, "public-key"])
            .map_err(|_| HostError::NotOwned)?;
        let public_key = decode_key(text.trim()).ok_or(HostError::NotOwned)?;
        Ok(InterfaceIdentity {
            name: self.iface.clone(),
            namespace: NamespaceIdentity {
                device: ns.dev(),
                inode: ns.ino(),
            },
            index,
            kind,
            public_key,
        })
    }

    /// Confirms the interface is the owned one: this namespace, the pinned index, type wireguard and the
    /// expected public key. Any difference, or anything unreadable, is `NotOwned`.
    pub fn verify(&self) -> Result<(), HostError> {
        let o = &self.ownership;
        let ns = std::fs::read_link(&o.netns_link).map_err(|_| HostError::NotOwned)?;
        if ns.to_string_lossy() != o.expected_netns {
            return Err(HostError::NotOwned);
        }
        let dir = o.sys_root.join("class/net").join(&self.iface);
        let index =
            std::fs::read_to_string(dir.join("ifindex")).map_err(|_| HostError::NotOwned)?;
        if index.trim().parse::<u32>().ok() != Some(o.expected_index) {
            return Err(HostError::NotOwned);
        }
        let uevent =
            std::fs::read_to_string(dir.join("uevent")).map_err(|_| HostError::NotOwned)?;
        if !uevent.lines().any(|l| l == "DEVTYPE=wireguard") {
            return Err(HostError::NotOwned);
        }
        let text = self
            .run(&["show", &self.iface, "public-key"])
            .map_err(|_| HostError::NotOwned)?;
        if decode_key(text.trim()) != Some(o.expected_key) {
            return Err(HostError::NotOwned);
        }
        Ok(())
    }

    fn run(&self, args: &[&str]) -> Result<String, HostError> {
        let mut child = Command::new(&self.program)
            .args(args)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| HostError::Spawn)?;
        let stdout = child.stdout.take().ok_or(HostError::Spawn)?;
        let reader = std::thread::spawn(move || {
            let mut text = String::new();
            let _ = stdout.take(MAX_OUTPUT + 1).read_to_string(&mut text);
            text
        });
        let started = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if started.elapsed() < self.deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Ok(None) => {
                    // Stop the program and return at once. A helper process it may have left holding the
                    // pipe must not keep this call waiting; the reader ends when the pipe closes.
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(HostError::Timeout);
                }
                Err(_) => return Err(HostError::Failed),
            }
        };
        let text = reader.join().map_err(|_| HostError::BadOutput)?;
        if !status.success() {
            return Err(HostError::Failed);
        }
        if text.len() as u64 > MAX_OUTPUT {
            return Err(HostError::BadOutput);
        }
        Ok(text)
    }

    /// Public keys and allowed addresses of every peer on the interface. Anything unexpected is an error,
    /// never an empty list.
    pub fn observe(&self) -> Result<Vec<ObservedPeer>, HostError> {
        self.verify()?;
        let text = self.run(&["show", &self.iface, "allowed-ips"])?;
        let mut peers = Vec::new();
        for line in text.lines() {
            if line.is_empty() {
                continue;
            }
            let (key, rest) = line.split_once('\t').ok_or(HostError::BadOutput)?;
            let public_key = decode_key(key).ok_or(HostError::BadOutput)?;
            let mut allowed_ips = Vec::new();
            if rest.trim() != "(none)" {
                for item in rest.split_whitespace() {
                    let (ip, prefix) = item.split_once('/').ok_or(HostError::BadOutput)?;
                    let ip: IpAddr = ip.parse().map_err(|_| HostError::BadOutput)?;
                    let prefix: u8 = prefix.parse().map_err(|_| HostError::BadOutput)?;
                    allowed_ips.push((ip, prefix));
                }
            }
            if allowed_ips.len() > MAX_ALLOWED_IPS || peers.len() >= MAX_PEERS {
                return Err(HostError::BadOutput);
            }
            peers.push(ObservedPeer {
                public_key,
                allowed_ips,
            });
        }
        Ok(peers)
    }

    /// Add one peer with exactly its authorized /32 in the overlay.
    pub fn add(&self, peer: &DesiredPeer) -> Result<(), HostError> {
        let [a, b, _, _] = peer.tunnel_ip.octets();
        if peer.public_key == [0; 32]
            || a != 100
            || b != 96
            || peer.tunnel_ip == Ipv4Addr::new(100, 96, 0, 0)
            || peer.tunnel_ip == Ipv4Addr::new(100, 96, 0, 1)
            || peer.tunnel_ip == Ipv4Addr::new(100, 96, 255, 255)
        {
            return Err(HostError::InvalidArgument);
        }
        self.verify()?;
        let key = encode_key(&peer.public_key);
        let allowed = format!("{}/32", peer.tunnel_ip);
        self.run(&["set", &self.iface, "peer", &key, "allowed-ips", &allowed])
            .map(|_| ())
    }

    pub fn remove(&self, key: &PublicKey) -> Result<(), HostError> {
        if *key == [0; 32] {
            return Err(HostError::InvalidArgument);
        }
        self.verify()?;
        let key = encode_key(key);
        self.run(&["set", &self.iface, "peer", &key, "remove"])
            .map(|_| ())
    }
}

impl crate::reconciliation::HostApply for WgHost {
    fn add(&mut self, peer: &DesiredPeer) -> Result<(), crate::reconciliation::HostFault> {
        WgHost::add(self, peer).map_err(|_| crate::reconciliation::HostFault)
    }
    fn remove(&mut self, key: &PublicKey) -> Result<(), crate::reconciliation::HostFault> {
        WgHost::remove(self, key).map_err(|_| crate::reconciliation::HostFault)
    }
    fn observe(&mut self) -> Result<Vec<ObservedPeer>, crate::reconciliation::HostFault> {
        WgHost::observe(self).map_err(|_| crate::reconciliation::HostFault)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn key(n: u8) -> PublicKey {
        let mut k = [n; 32];
        k[0] = n.wrapping_add(7);
        k
    }

    /// A stand-in program that records its arguments and prints whatever the test wants.
    fn stub(name: &str, body: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("wg-host-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let program = dir.join("wg");
        let log = dir.join("args.txt");
        fs::write(
            &program,
            format!(
                "#!/bin/sh\nif [ \"$3\" = public-key ]; then echo '{}'; exit 0; fi\necho \"$@\" >> '{}'\n{body}\n",
                encode_key(&key(9)),
                log.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        (program, log)
    }

    fn ownership_for(program: &Path) -> Ownership {
        let dir = program.parent().unwrap();
        let net = dir.join("sys/class/net/wg0");
        fs::create_dir_all(&net).unwrap();
        fs::write(net.join("ifindex"), "7\n").unwrap();
        fs::write(net.join("uevent"), "DEVTYPE=wireguard\nINTERFACE=wg0\n").unwrap();
        let _ = fs::remove_file(dir.join("ns"));
        std::os::unix::fs::symlink("net:[42]", dir.join("ns")).unwrap();
        Ownership {
            expected_key: key(9),
            expected_index: 7,
            expected_netns: "net:[42]".to_string(),
            sys_root: dir.join("sys"),
            netns_link: dir.join("ns"),
        }
    }

    fn owned_host(program: &Path, deadline: Duration) -> WgHost {
        WgHost::new(program, "wg0", deadline, ownership_for(program)).unwrap()
    }

    #[test]
    fn a_different_interface_is_never_touched() {
        let (program, log) = stub("owner", "exit 0");
        let d = Duration::from_secs(5);
        let peer = DesiredPeer {
            public_key: key(3),
            tunnel_ip: Ipv4Addr::new(100, 96, 1, 9),
        };
        assert!(owned_host(&program, d).add(&peer).is_ok());
        for change in ["index", "type", "namespace", "key"] {
            let mut o = ownership_for(&program);
            match change {
                "index" => o.expected_index = 8,
                "type" => {
                    fs::write(o.sys_root.join("class/net/wg0/uevent"), "DEVTYPE=bridge\n").unwrap()
                }
                "namespace" => o.expected_netns = "net:[43]".into(),
                _ => o.expected_key = key(10),
            }
            let h = WgHost::new(&program, "wg0", d, o).unwrap();
            assert_eq!(h.add(&peer), Err(HostError::NotOwned), "{change}");
            assert_eq!(h.remove(&key(3)), Err(HostError::NotOwned), "{change}");
            assert_eq!(h.observe(), Err(HostError::NotOwned), "{change}");
        }
        let mut o = ownership_for(&program);
        o.sys_root = program.parent().unwrap().join("missing");
        let h = WgHost::new(&program, "wg0", d, o).unwrap();
        assert_eq!(h.remove(&key(3)), Err(HostError::NotOwned));
        // only the one good add reached the program
        assert_eq!(fs::read_to_string(&log).unwrap().lines().count(), 1);
    }

    #[test]
    fn keys_round_trip_and_bad_keys_are_refused() {
        for n in [1u8, 77, 200] {
            let k = key(n);
            assert_eq!(decode_key(&encode_key(&k)), Some(k));
        }
        assert_eq!(decode_key("short"), None);
        assert_eq!(decode_key(&"A".repeat(44)), None);
        assert_eq!(decode_key(&format!("{}=", "!".repeat(43))), None);
    }

    #[test]
    fn config_must_be_absolute_and_interface_simple() {
        let d = Duration::from_secs(1);
        let o = || Ownership::system(key(9), 7, "net:[42]");
        assert!(WgHost::new(Path::new("wg"), "wg0", d, o()).is_err());
        assert!(WgHost::new(Path::new("/usr/bin/wg"), "wg0; rm", d, o()).is_err());
        assert!(WgHost::new(Path::new("/usr/bin/wg"), "", d, o()).is_err());
        assert!(WgHost::new(
            Path::new("/usr/bin/wg"),
            "wg0",
            d,
            Ownership::system([0; 32], 7, "n")
        )
        .is_err());
        assert!(WgHost::new(
            Path::new("/usr/bin/wg"),
            "wg0",
            d,
            Ownership::system(key(9), 0, "n")
        )
        .is_err());
        assert!(WgHost::new(Path::new("/usr/bin/wg"), "wg0", d, o()).is_ok());
    }

    #[test]
    fn add_and_remove_use_fixed_typed_arguments() {
        let (program, log) = stub("args", "exit 0");
        let host = owned_host(&program, Duration::from_secs(5));
        let k = key(3);
        host.add(&DesiredPeer {
            public_key: k,
            tunnel_ip: Ipv4Addr::new(100, 96, 1, 9),
        })
        .unwrap();
        host.remove(&k).unwrap();
        let lines = fs::read_to_string(&log).unwrap();
        let mut it = lines.lines();
        assert_eq!(
            it.next().unwrap(),
            format!("set wg0 peer {} allowed-ips 100.96.1.9/32", encode_key(&k))
        );
        assert_eq!(
            it.next().unwrap(),
            format!("set wg0 peer {} remove", encode_key(&k))
        );
    }

    #[test]
    fn addresses_outside_the_overlay_never_reach_the_program() {
        let (program, log) = stub("bad", "exit 0");
        let host = owned_host(&program, Duration::from_secs(5));
        for ip in [
            Ipv4Addr::new(10, 0, 0, 5),
            Ipv4Addr::new(100, 96, 0, 1),
            Ipv4Addr::new(100, 96, 0, 0),
            Ipv4Addr::new(100, 96, 255, 255),
            Ipv4Addr::new(100, 97, 0, 5),
        ] {
            assert_eq!(
                host.add(&DesiredPeer {
                    public_key: key(4),
                    tunnel_ip: ip
                }),
                Err(HostError::InvalidArgument)
            );
        }
        assert_eq!(host.remove(&[0; 32]), Err(HostError::InvalidArgument));
        assert!(!log.exists());
    }

    #[test]
    fn observe_reads_only_allowed_ips_and_rejects_oddities() {
        let k1 = key(5);
        let k2 = key(6);
        let body = format!(
            "printf '%s\\t%s\\n%s\\t%s\\n' '{}' '100.96.0.9/32' '{}' '(none)'",
            encode_key(&k1),
            encode_key(&k2)
        );
        let (program, log) = stub("obs", &body);
        let host = owned_host(&program, Duration::from_secs(5));
        let peers = host.observe().unwrap();
        assert_eq!(peers.len(), 2);
        assert_eq!(peers[0].public_key, k1);
        assert_eq!(
            peers[0].allowed_ips,
            vec![(IpAddr::V4(Ipv4Addr::new(100, 96, 0, 9)), 32)]
        );
        assert!(peers[1].allowed_ips.is_empty());
        assert_eq!(
            fs::read_to_string(&log).unwrap().trim(),
            "show wg0 allowed-ips"
        );

        let (program, _) = stub("garbage", "echo 'not a peer line'");
        let host = owned_host(&program, Duration::from_secs(5));
        assert_eq!(host.observe(), Err(HostError::BadOutput));
        let (program, _) = stub("fail", "exit 1");
        let host = owned_host(&program, Duration::from_secs(5));
        assert_eq!(host.observe(), Err(HostError::Failed));
    }

    #[test]
    fn a_program_that_hangs_is_stopped_at_the_deadline() {
        let (program, _) = stub("hang", "sleep 30");
        let host = owned_host(&program, Duration::from_millis(200));
        let started = Instant::now();
        assert_eq!(host.observe(), Err(HostError::Timeout));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn identity_reports_what_is_really_there() {
        let (program, _) = stub("ident", "exit 0");
        let mut o = ownership_for(&program);
        // the real link points into the kernel's namespace filesystem; any existing path has a device and inode
        o.netns_link = program.parent().unwrap().to_path_buf();
        let host = WgHost::new(&program, "wg0", Duration::from_secs(5), o).unwrap();
        let id = host.identity().unwrap();
        assert_eq!(id.name, "wg0");
        assert_eq!(id.index, 7);
        assert_eq!(id.public_key, key(9));
        assert!(id.kind == InterfaceKind::WireGuard);
        assert!(id.namespace.inode != 0);
        let dir = program.parent().unwrap();
        fs::write(dir.join("sys/class/net/wg0/uevent"), "DEVTYPE=bridge\n").unwrap();
        assert!(host.identity().unwrap().kind == InterfaceKind::Other);
        fs::remove_file(dir.join("sys/class/net/wg0/ifindex")).unwrap();
        assert_eq!(host.identity().err(), Some(HostError::NotOwned));
    }
}
