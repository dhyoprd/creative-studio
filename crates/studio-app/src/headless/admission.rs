//! Which WebSocket upgrades are admitted (ADR-0008, ADR-0034): no browser
//! `Origin`, a loopback `Host` name, and the bearer token.

use std::net::IpAddr;

use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request};
use tokio_tungstenite::tungstenite::http::{StatusCode, header};

use crate::token::AccessToken;

/// Admits the upgrade, or says why not as the HTTP response that refuses it.
/// Native clients send no `Origin`; a web page always does, and checking
/// `Host` stops a DNS-rebound page that reaches us under its own name.
pub(super) fn admit(request: &Request, token: &AccessToken) -> Result<(), ErrorResponse> {
    let headers = request.headers();
    if headers.contains_key(header::ORIGIN) {
        return Err(refusal(
            StatusCode::FORBIDDEN,
            "browser origins are refused: connect from a native client",
        ));
    }
    let host = headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok());
    if !host.is_some_and(is_loopback_name) {
        return Err(refusal(
            StatusCode::FORBIDDEN,
            "the Host must be a loopback name: localhost, 127.0.0.1 or [::1]",
        ));
    }
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, token)| token);
    if !bearer.is_some_and(|presented| token.admits(presented.trim())) {
        let mut response = refusal(
            StatusCode::UNAUTHORIZED,
            "present the engine's token as `Authorization: Bearer <token>`",
        );
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            header::HeaderValue::from_static("Bearer"),
        );
        return Err(response);
    }
    Ok(())
}

/// Whether a `Host` header names this machine's loopback interface: the name
/// `localhost` or a loopback address, with or without a port.
fn is_loopback_name(host: &str) -> bool {
    let name = match host.strip_prefix('[') {
        Some(bracketed) => match bracketed.split_once(']') {
            Some((address, rest)) if rest.is_empty() || is_port(rest) => address,
            _ => return false,
        },
        None => match host.split_once(':') {
            Some((name, port)) if is_port(&format!(":{port}")) => name,
            Some(_) => return false,
            None => host,
        },
    };
    name.eq_ignore_ascii_case("localhost")
        || name.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Whether `rest` is `:` followed by a port number.
fn is_port(rest: &str) -> bool {
    rest.strip_prefix(':')
        .is_some_and(|port| port.parse::<u16>().is_ok())
}

fn refusal(status: StatusCode, reason: &str) -> ErrorResponse {
    let mut response = ErrorResponse::new(Some(format!("{reason}\n")));
    *response.status_mut() = status;
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_names_are_localhost_or_loopback_addresses_with_an_optional_port() {
        for host in [
            "localhost",
            "LocalHost:80",
            "127.0.0.1",
            "127.0.0.1:47810",
            "[::1]",
            "[::1]:1",
        ] {
            assert!(is_loopback_name(host), "{host}");
        }
        for host in [
            "",
            "attacker.example",
            "localhost.attacker.example",
            "192.168.1.2:80",
            "localhost:",
            "localhost:http",
            "::1",
            "[::1]x",
            "[2001:db8::1]:80",
        ] {
            assert!(!is_loopback_name(host), "{host}");
        }
    }
}
