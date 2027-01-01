//! Typed adapter for the one owned WireGuard interface, using the installed `wg` program.
//!
//! Only three operations exist: show peers (public keys and allowed addresses only), add one peer with
//! exactly one /32 inside the overlay, and remove one peer. The program path is fixed and absolute, no shell
//! is involved, arguments are built from validated typed values, every call has a deadline, and output is
//! bounded. `wg show <iface> dump` is never used because it prints the private key. Nothing here decides
//! what to change; it only carries out operations the planner produced. It is not wired into the executable.

use std::io::Read;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use isp_domain::wireguard::{DesiredPeer, ObservedPeer, PublicKey, MAX_ALLOWED_IPS, MAX_PEERS};

const MAX_OUTPUT: u64 = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostError {
    InvalidConfig,
    InvalidArgument,
    Spawn,
    Timeout,
    Failed,
    BadOutput,
}

pub struct WgHost {
    program: PathBuf,
    iface: String,
    deadline: Duration,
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
    pub fn new(program: &Path, iface: &str, deadline: Duration) -> Result<Self, HostError> {
        if !program.is_absolute() || !valid_iface(iface) || deadline.is_zero() {
            return Err(HostError::InvalidConfig);
        }
        Ok(Self {
            program: program.to_path_buf(),
            iface: iface.to_string(),
            deadline,
        })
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
        let key = encode_key(&peer.public_key);
        let allowed = format!("{}/32", peer.tunnel_ip);
        self.run(&["set", &self.iface, "peer", &key, "allowed-ips", &allowed])
            .map(|_| ())
    }

    pub fn remove(&self, key: &PublicKey) -> Result<(), HostError> {
        if *key == [0; 32] {
            return Err(HostError::InvalidArgument);
        }
        let key = encode_key(key);
        self.run(&["set", &self.iface, "peer", &key, "remove"])
            .map(|_| ())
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
            format!("#!/bin/sh\necho \"$@\" >> '{}'\n{body}\n", log.display()),
        )
        .unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        (program, log)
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
        assert!(WgHost::new(Path::new("wg"), "wg0", d).is_err());
        assert!(WgHost::new(Path::new("/usr/bin/wg"), "wg0; rm", d).is_err());
        assert!(WgHost::new(Path::new("/usr/bin/wg"), "", d).is_err());
        assert!(WgHost::new(Path::new("/usr/bin/wg"), "wg0", d).is_ok());
    }

    #[test]
    fn add_and_remove_use_fixed_typed_arguments() {
        let (program, log) = stub("args", "exit 0");
        let host = WgHost::new(&program, "wg0", Duration::from_secs(5)).unwrap();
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
        let host = WgHost::new(&program, "wg0", Duration::from_secs(5)).unwrap();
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
        let host = WgHost::new(&program, "wg0", Duration::from_secs(5)).unwrap();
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
        let host = WgHost::new(&program, "wg0", Duration::from_secs(5)).unwrap();
        assert_eq!(host.observe(), Err(HostError::BadOutput));
        let (program, _) = stub("fail", "exit 1");
        let host = WgHost::new(&program, "wg0", Duration::from_secs(5)).unwrap();
        assert_eq!(host.observe(), Err(HostError::Failed));
    }

    #[test]
    fn a_program_that_hangs_is_stopped_at_the_deadline() {
        let (program, _) = stub("hang", "sleep 30");
        let host = WgHost::new(&program, "wg0", Duration::from_millis(200)).unwrap();
        let started = Instant::now();
        assert_eq!(host.observe(), Err(HostError::Timeout));
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
