//! Pure desired WireGuard gateway and router settings. Public data only.
//! No command rendering, sockets, filesystem or private key handling.
use std::net::{Ipv4Addr, SocketAddrV4};

use crate::wireguard::{reconcile, DesiredPeer, PlanError, PublicKey};

pub const GATEWAY_IP: Ipv4Addr = Ipv4Addr::new(100, 96, 0, 1);
pub const DEFAULT_KEEPALIVE_SECONDS: u16 = 25;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostRoute {
    address: Ipv4Addr,
}

impl HostRoute {
    pub fn address(self) -> Ipv4Addr {
        self.address
    }

    pub fn prefix_len(self) -> u8 {
        32
    }
}

/// Operator-supplied gateway settings, not tenant-supplied destinations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GatewayInput {
    pub interface_name: String,
    pub public_key: PublicKey,
    pub endpoint: SocketAddrV4,
    pub listen_port: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerSettings {
    public_key: PublicKey,
    allowed_ip: HostRoute,
}

impl PeerSettings {
    pub fn public_key(&self) -> PublicKey {
        self.public_key
    }

    pub fn allowed_ip(&self) -> HostRoute {
        self.allowed_ip
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouterSettings {
    router_public_key: PublicKey,
    address: HostRoute,
    gateway_peer: PeerSettings,
    gateway_endpoint: SocketAddrV4,
}

impl RouterSettings {
    pub fn router_public_key(&self) -> PublicKey {
        self.router_public_key
    }

    pub fn address(&self) -> HostRoute {
        self.address
    }

    pub fn gateway_peer(&self) -> &PeerSettings {
        &self.gateway_peer
    }

    pub fn gateway_endpoint(&self) -> SocketAddrV4 {
        self.gateway_endpoint
    }

    pub fn persistent_keepalive_seconds(&self) -> u16 {
        DEFAULT_KEEPALIVE_SECONDS
    }
}

/// Validated configuration. No arbitrary allowed-IPs or interface addresses
/// can be supplied by callers: these are derived from the overlay policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GatewayConfig {
    input: GatewayInput,
    peers: Vec<PeerSettings>,
    routers: Vec<RouterSettings>,
}

impl GatewayConfig {
    pub fn interface_name(&self) -> &str {
        &self.input.interface_name
    }

    pub fn public_key(&self) -> PublicKey {
        self.input.public_key
    }

    pub fn address(&self) -> HostRoute {
        HostRoute {
            address: GATEWAY_IP,
        }
    }

    pub fn listen_port(&self) -> u16 {
        self.input.listen_port
    }

    pub fn endpoint(&self) -> SocketAddrV4 {
        self.input.endpoint
    }

    pub fn peers(&self) -> &[PeerSettings] {
        &self.peers
    }

    pub fn routers(&self) -> &[RouterSettings] {
        &self.routers
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GatewayError {
    InvalidInterfaceName,
    InvalidGatewayKey,
    InvalidEndpoint,
    InvalidListenPort,
    GatewayKeyUsedByRouter,
    InvalidPeers(PlanError),
}

fn valid_name(name: &str) -> bool {
    // Dedicated names only, Linux IFNAMSIZ includes a trailing NUL.
    (4..=15).contains(&name.len())
        && name.starts_with("wg-")
        && name.as_bytes()[3].is_ascii_alphanumeric()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn valid_endpoint(endpoint: SocketAddrV4) -> bool {
    let ip = endpoint.ip();
    let octets = ip.octets();
    // Permit private lab or public operator endpoints; reject special-use
    // destinations that cannot be a usable unicast gateway. Reachability
    // and network ownership are not established by this pure validator.
    endpoint.port() != 0
        && octets[0] != 0
        && octets[0] < 224
        && !ip.is_loopback()
        && !ip.is_link_local()
        && !(octets[0] == 100 && octets[1] == 96)
}

pub fn build_gateway(
    input: GatewayInput,
    desired: &[DesiredPeer],
) -> Result<GatewayConfig, GatewayError> {
    if !valid_name(&input.interface_name) {
        return Err(GatewayError::InvalidInterfaceName);
    }
    if input.public_key == [0; 32] {
        return Err(GatewayError::InvalidGatewayKey);
    }
    if !valid_endpoint(input.endpoint) {
        return Err(GatewayError::InvalidEndpoint);
    }
    if input.listen_port == 0 {
        return Err(GatewayError::InvalidListenPort);
    }
    // Reuse the planner's desired-state validation so pool boundaries and
    // duplicate checks agree with peer reconciliation.
    reconcile(desired, &[]).map_err(GatewayError::InvalidPeers)?;
    if desired
        .iter()
        .any(|peer| peer.public_key == input.public_key)
    {
        return Err(GatewayError::GatewayKeyUsedByRouter);
    }
    let mut ordered: Vec<_> = desired.iter().collect();
    ordered.sort_unstable_by_key(|peer| peer.public_key);
    let mut peers = Vec::with_capacity(ordered.len());
    let mut routers = Vec::with_capacity(ordered.len());
    for peer in ordered {
        let address = HostRoute {
            address: peer.tunnel_ip,
        };
        peers.push(PeerSettings {
            public_key: peer.public_key,
            allowed_ip: address,
        });
        routers.push(RouterSettings {
            router_public_key: peer.public_key,
            address,
            gateway_peer: PeerSettings {
                public_key: input.public_key,
                allowed_ip: HostRoute {
                    address: GATEWAY_IP,
                },
            },
            gateway_endpoint: input.endpoint,
        });
    }
    Ok(GatewayConfig {
        input,
        peers,
        routers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> GatewayInput {
        GatewayInput {
            interface_name: "wg-stemic".into(),
            public_key: [1; 32],
            endpoint: SocketAddrV4::new(Ipv4Addr::new(192, 0, 2, 10), 51820),
            listen_port: 51820,
        }
    }

    fn peer(key: u8, last: u8) -> DesiredPeer {
        DesiredPeer {
            public_key: [key; 32],
            tunnel_ip: Ipv4Addr::new(100, 96, 0, last),
        }
    }

    #[test]
    fn reciprocal_host_routes_never_include_the_whole_overlay() {
        let a = peer(2, 2);
        let config = build_gateway(input(), std::slice::from_ref(&a));
        let Ok(config) = config else {
            panic!("valid gateway rejected");
        };
        assert_eq!(config.address().address(), GATEWAY_IP);
        assert_eq!(config.address().prefix_len(), 32);
        assert_eq!(config.interface_name(), "wg-stemic");
        assert_eq!(config.listen_port(), 51820);
        let hub_peer = &config.peers()[0];
        assert_eq!(hub_peer.public_key(), a.public_key);
        assert_eq!(hub_peer.allowed_ip().address(), a.tunnel_ip);
        assert_eq!(hub_peer.allowed_ip().prefix_len(), 32);
        let router = &config.routers()[0];
        assert_eq!(router.address().address(), a.tunnel_ip);
        assert_eq!(router.address().prefix_len(), 32);
        assert_eq!(router.router_public_key(), a.public_key);
        assert_eq!(router.gateway_peer().public_key(), config.public_key());
        assert_eq!(router.gateway_peer().allowed_ip().address(), GATEWAY_IP);
        assert_eq!(router.gateway_peer().allowed_ip().prefix_len(), 32);
        assert_eq!(router.gateway_endpoint(), config.endpoint());
        assert_eq!(router.persistent_keepalive_seconds(), 25);
    }

    #[test]
    fn deterministic_order_and_empty_gateway() {
        let a = peer(2, 2);
        let b = peer(3, 3);
        assert_eq!(
            build_gateway(input(), &[a.clone(), b.clone()]),
            build_gateway(input(), &[b, a])
        );
        assert!(build_gateway(input(), &[]).is_ok());
    }

    #[test]
    fn invalid_names_and_ports() {
        for name in ["eth0", "wg-", "wg--x", "wg-../bad", "wg-1234567890123"] {
            let mut i = input();
            i.interface_name = name.into();
            assert_eq!(
                build_gateway(i, &[]),
                Err(GatewayError::InvalidInterfaceName)
            );
        }
        let mut i = input();
        i.listen_port = 0;
        assert_eq!(build_gateway(i, &[]), Err(GatewayError::InvalidListenPort));
    }

    #[test]
    fn rejects_unsafe_endpoints_and_zero_port() {
        for address in [
            Ipv4Addr::UNSPECIFIED,
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::new(169, 254, 169, 254),
            Ipv4Addr::new(100, 96, 0, 2),
            Ipv4Addr::new(224, 0, 0, 1),
            Ipv4Addr::BROADCAST,
        ] {
            let mut i = input();
            i.endpoint = SocketAddrV4::new(address, 51820);
            assert_eq!(build_gateway(i, &[]), Err(GatewayError::InvalidEndpoint));
        }
        let mut i = input();
        i.endpoint.set_port(0);
        assert_eq!(build_gateway(i, &[]), Err(GatewayError::InvalidEndpoint));
    }

    #[test]
    fn rejects_invalid_and_ambiguous_peers() {
        let mut i = input();
        i.public_key = [0; 32];
        assert_eq!(build_gateway(i, &[]), Err(GatewayError::InvalidGatewayKey));
        assert_eq!(
            build_gateway(input(), &[peer(1, 2)]),
            Err(GatewayError::GatewayKeyUsedByRouter)
        );
        assert_eq!(
            build_gateway(input(), &[peer(2, 1)]),
            Err(GatewayError::InvalidPeers(PlanError::InvalidDesiredAddress))
        );
        assert_eq!(
            build_gateway(input(), &[peer(2, 2), peer(2, 3)]),
            Err(GatewayError::InvalidPeers(PlanError::DuplicateDesiredKey))
        );
        assert_eq!(
            build_gateway(input(), &[peer(2, 2), peer(3, 2)]),
            Err(GatewayError::InvalidPeers(
                PlanError::DuplicateDesiredAddress
            ))
        );
    }
}
