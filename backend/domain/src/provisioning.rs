//! Pure RouterOS provisioning values for one authorized router.
//! These are intended settings, not commands, observed state or proof of
//! activation. A caller must authorize tenant/router access before calling.
use std::net::SocketAddrV4;

use crate::gateway::{GatewayConfig, HostRoute};
use crate::wireguard::PublicKey;

pub const ROUTER_INTERFACE: &str = "stemic-wg";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProvisioningError {
    UnknownRouter,
    InvalidApiSslPort,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouterProvisioning {
    router_public_key: PublicKey,
    interface_address: HostRoute,
    gateway_public_key: PublicKey,
    gateway_endpoint: SocketAddrV4,
    gateway_allowed_address: HostRoute,
    persistent_keepalive_seconds: u16,
    api_ssl_port: u16,
}

impl RouterProvisioning {
    pub fn interface_name(&self) -> &'static str {
        ROUTER_INTERFACE
    }

    /// The operator generates the local key on the device and verifies that
    /// its public key matches this registration before any application.
    pub fn router_public_key(&self) -> PublicKey {
        self.router_public_key
    }

    pub fn interface_address(&self) -> HostRoute {
        self.interface_address
    }

    pub fn gateway_public_key(&self) -> PublicKey {
        self.gateway_public_key
    }

    pub fn gateway_endpoint(&self) -> SocketAddrV4 {
        self.gateway_endpoint
    }

    pub fn gateway_allowed_address(&self) -> HostRoute {
        self.gateway_allowed_address
    }

    /// Explicit host route through the dedicated WireGuard interface.
    pub fn route_destination(&self) -> HostRoute {
        self.gateway_allowed_address
    }

    pub fn persistent_keepalive_seconds(&self) -> u16 {
        self.persistent_keepalive_seconds
    }

    /// Intended firewall source and management service port. No firewall
    /// rule is installed by this value object.
    pub fn management_source(&self) -> HostRoute {
        self.gateway_allowed_address
    }

    pub fn api_ssl_port(&self) -> u16 {
        self.api_ssl_port
    }
}

/// Select exactly one router from validated gateway configuration. The
/// API-SSL port must be supplied from the authorized inventory binding,
/// never a tenant-selected network destination. No credentials or private
/// keys are required, accepted or returned.
pub fn build_router_provisioning(
    gateway: &GatewayConfig,
    router_public_key: PublicKey,
    api_ssl_port: u16,
) -> Result<RouterProvisioning, ProvisioningError> {
    if api_ssl_port == 0 {
        return Err(ProvisioningError::InvalidApiSslPort);
    }
    // GatewayConfig has private fields and build_gateway sorts by public key.
    let index = gateway
        .routers()
        .binary_search_by_key(&router_public_key, |router| router.router_public_key())
        .map_err(|_| ProvisioningError::UnknownRouter)?;
    let router = &gateway.routers()[index];
    Ok(RouterProvisioning {
        router_public_key,
        interface_address: router.address(),
        gateway_public_key: router.gateway_peer().public_key(),
        gateway_endpoint: router.gateway_endpoint(),
        gateway_allowed_address: router.gateway_peer().allowed_ip(),
        persistent_keepalive_seconds: router.persistent_keepalive_seconds(),
        api_ssl_port,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::{build_gateway, GatewayInput, GATEWAY_IP};
    use crate::wireguard::DesiredPeer;
    use std::net::Ipv4Addr;

    fn gateway() -> GatewayConfig {
        let input = GatewayInput {
            interface_name: "wg-stemic".into(),
            public_key: [1; 32],
            endpoint: SocketAddrV4::new(Ipv4Addr::new(192, 0, 2, 10), 51820),
            listen_port: 51820,
        };
        let peers = [
            DesiredPeer {
                public_key: [3; 32],
                tunnel_ip: Ipv4Addr::new(100, 96, 0, 3),
            },
            DesiredPeer {
                public_key: [2; 32],
                tunnel_ip: Ipv4Addr::new(100, 96, 0, 2),
            },
        ];
        let Ok(config) = build_gateway(input, &peers) else {
            panic!("invalid test fixture");
        };
        config
    }

    #[test]
    fn router_specific_values_are_exact_host_routes() {
        let gateway = gateway();
        let Ok(settings) = build_router_provisioning(&gateway, [2; 32], 8729) else {
            panic!("known router rejected");
        };
        assert_eq!(settings.interface_name(), ROUTER_INTERFACE);
        assert_eq!(settings.router_public_key(), [2; 32]);
        assert_eq!(
            settings.interface_address().address(),
            Ipv4Addr::new(100, 96, 0, 2)
        );
        assert_eq!(settings.interface_address().prefix_len(), 32);
        assert_eq!(settings.gateway_public_key(), gateway.public_key());
        assert_eq!(settings.gateway_endpoint(), gateway.endpoint());
        assert_eq!(settings.gateway_allowed_address().address(), GATEWAY_IP);
        assert_eq!(settings.gateway_allowed_address().prefix_len(), 32);
        assert_eq!(
            settings.route_destination(),
            settings.gateway_allowed_address()
        );
        assert_eq!(
            settings.management_source(),
            settings.gateway_allowed_address()
        );
        assert_eq!(settings.api_ssl_port(), 8729);
        assert_eq!(settings.persistent_keepalive_seconds(), 25);
    }

    #[test]
    fn rejects_unknown_router() {
        let gateway = gateway();
        assert_eq!(
            build_router_provisioning(&gateway, [4; 32], 8729),
            Err(ProvisioningError::UnknownRouter)
        );
    }

    #[test]
    fn rejects_zero_api_ssl_port() {
        let gateway = gateway();
        assert_eq!(
            build_router_provisioning(&gateway, [2; 32], 0),
            Err(ProvisioningError::InvalidApiSslPort)
        );
    }

    #[test]
    fn finds_every_router_from_unsorted_gateway_input() {
        let input = GatewayInput {
            interface_name: "wg-stemic".into(),
            public_key: [1; 32],
            endpoint: SocketAddrV4::new(Ipv4Addr::new(192, 0, 2, 10), 51820),
            listen_port: 51820,
        };
        let peers: Vec<_> = [7, 3, 9, 2, 5]
            .into_iter()
            .map(|n| DesiredPeer {
                public_key: [n; 32],
                tunnel_ip: Ipv4Addr::new(100, 96, 0, n),
            })
            .collect();
        let Ok(gateway) = build_gateway(input, &peers) else {
            panic!("invalid fixture");
        };
        for peer in peers {
            let Ok(settings) = build_router_provisioning(&gateway, peer.public_key, 8729) else {
                panic!("registered router not found");
            };
            assert_eq!(settings.router_public_key(), peer.public_key);
            assert_eq!(settings.interface_address().address(), peer.tunnel_ip);
        }
    }

    #[test]
    fn deterministic_and_never_returns_other_router_settings() {
        let gateway = gateway();
        let first = build_router_provisioning(&gateway, [2; 32], 8729);
        assert_eq!(first, build_router_provisioning(&gateway, [2; 32], 8729));
        let Ok(second) = build_router_provisioning(&gateway, [3; 32], 18729) else {
            panic!("second known router rejected");
        };
        assert_eq!(
            second.interface_address().address(),
            Ipv4Addr::new(100, 96, 0, 3)
        );
        assert_eq!(second.router_public_key(), [3; 32]);
        assert_eq!(second.api_ssl_port(), 18729);
        assert_ne!(first, Ok(second));
    }
}
