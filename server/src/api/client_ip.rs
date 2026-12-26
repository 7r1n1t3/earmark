//! The address a request really comes from.

use std::net::{IpAddr, SocketAddr};

use axum::{
    extract::{ConnectInfo, FromRequestParts},
    http::{HeaderMap, StatusCode, request::Parts},
};

use crate::error::AppError;

/// The client's address, for rate limits.
pub struct ClientIp(pub IpAddr);

impl<S: Send + Sync> FromRequestParts<S> for ClientIp {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, AppError> {
        let ConnectInfo(peer) = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .ok_or(AppError(StatusCode::INTERNAL_SERVER_ERROR, "internal"))?;
        Ok(ClientIp(client_ip(peer.ip(), &parts.headers)))
    }
}

/// The peer, unless it is on a local network and so is our own reverse proxy:
/// then the last `X-Forwarded-For` entry, the one the proxy added itself.
fn client_ip(peer: IpAddr, headers: &HeaderMap) -> IpAddr {
    let peer = peer.to_canonical();
    let local = match peer {
        IpAddr::V4(ip) => ip.is_loopback() || ip.is_private(),
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local(),
    };
    if !local {
        return peer;
    }
    headers
        .get_all("x-forwarded-for")
        .iter()
        .next_back()
        .and_then(|value| value.to_str().ok())
        .and_then(|list| list.rsplit(',').next())
        .and_then(|last| last.trim().parse().ok())
        .unwrap_or(peer)
}

#[cfg(test)]
mod tests {
    use axum::http::{HeaderMap, HeaderName};

    use super::*;

    fn ip(peer: &str, forwarded: &[&str]) -> String {
        let mut headers = HeaderMap::new();
        for value in forwarded {
            let name = HeaderName::from_static("x-forwarded-for");
            headers.append(name, value.parse().unwrap());
        }
        client_ip(peer.parse().unwrap(), &headers).to_string()
    }

    #[test]
    fn a_proxy_on_a_local_network_names_the_client_last() {
        for peer in [
            "127.0.0.1",
            "::1",
            "10.1.2.3",
            "172.18.0.2",
            "192.168.1.1",
            "fd00::2",
            "::ffff:172.18.0.2",
        ] {
            assert_eq!(ip(peer, &["1.1.1.1, 2.2.2.2"]), "2.2.2.2", "{peer}");
            assert_eq!(ip(peer, &["1.1.1.1", "2.2.2.2"]), "2.2.2.2", "{peer}");
        }
    }

    #[test]
    fn a_public_peer_is_not_believed() {
        assert_eq!(ip("203.0.113.5", &["1.1.1.1"]), "203.0.113.5");
        assert_eq!(ip("2001:db8::1", &["1.1.1.1"]), "2001:db8::1");
    }

    #[test]
    fn the_peer_stands_in_for_a_header_that_names_nobody() {
        assert_eq!(ip("127.0.0.1", &[]), "127.0.0.1");
        assert_eq!(ip("127.0.0.1", &["1.1.1.1, unknown"]), "127.0.0.1");
    }
}
