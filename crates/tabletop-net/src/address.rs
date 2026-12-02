//! Addresses: checking what a player typed, and finding the addresses a host can share.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::Duration;

/// Why an address or port was rejected. The messages are meant for players.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AddressError {
    /// Not a number from 1 to 65535.
    #[error("the port must be a number from 1 to 65535")]
    Port,
    /// Nothing was entered.
    #[error("enter the host's address")]
    Empty,
    /// Four dot-separated numbers, but not a valid IPv4 address.
    #[error("\"{0}\" is not a valid IPv4 address (four numbers from 0 to 255, like 192.168.1.20)")]
    Ipv4(String),
    /// Neither an IP address nor a valid host name.
    #[error("\"{0}\" is not a valid IP address or host name")]
    Host(String),
}

/// Parse a TCP port (1–65535; port 0 means "any port" and cannot be joined).
///
/// # Errors
///
/// Returns [`AddressError::Port`] if `text` is not a valid port.
pub fn parse_port(text: &str) -> Result<u16, AddressError> {
    match text.trim().parse::<u16>() {
        Ok(port) if port > 0 => Ok(port),
        _ => Err(AddressError::Port),
    }
}

/// Check a host to connect to: an IPv4 address, an IPv6 address (optionally in brackets), or a
/// host name such as `my-pc.local`. Returns the trimmed host.
///
/// This only checks the form; whether the host exists is found out when connecting.
///
/// # Errors
///
/// Returns an [`AddressError`] describing what is wrong.
pub fn parse_host(text: &str) -> Result<String, AddressError> {
    let host = text.trim();
    if host.is_empty() {
        return Err(AddressError::Empty);
    }
    let unbracketed = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    if unbracketed.parse::<Ipv6Addr>().is_ok() {
        return Ok(unbracketed.to_owned());
    }
    if host.parse::<Ipv4Addr>().is_ok() {
        return Ok(host.to_owned());
    }
    // Something made only of digits and dots is a mistyped IPv4 address, not a host name.
    if host.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return Err(AddressError::Ipv4(host.to_owned()));
    }
    if is_host_name(host) {
        Ok(host.to_owned())
    } else {
        Err(AddressError::Host(host.to_owned()))
    }
}

/// RFC 1123 host name: dot-separated labels of letters, digits and inner hyphens.
fn is_host_name(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    host.len() <= 253
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
}

/// This machine's address on the local network (the one other machines on the same network
/// should use), or `None` if there is no network.
///
/// Nothing is sent: "connecting" a UDP socket only asks the operating system which interface
/// it would route through.
#[must_use]
pub fn local_ip() -> Option<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_unspecified() && !ip.is_loopback()).then_some(ip)
}

/// Services that answer a plain HTTP request with the caller's public IP address.
const PUBLIC_IP_SERVICES: [&str; 2] = ["api.ipify.org", "icanhazip.com"];

/// This machine's address as seen from the internet, asked from a public "what is my IP"
/// service over plain HTTP. Blocks for up to about `timeout` per service tried.
///
/// The address is assigned by the internet provider and may change over time. Players joining
/// over the internet usually also need the host's router to forward the game's port.
///
/// # Errors
///
/// Returns an error if no service could be reached or none gave a valid address.
pub fn public_ip(timeout: Duration) -> Result<IpAddr, std::io::Error> {
    let mut last_error = None;
    for service in PUBLIC_IP_SERVICES {
        match ask_public_ip(service, timeout) {
            Ok(ip) => return Ok(ip),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| std::io::Error::other("no service configured")))
}

fn ask_public_ip(service: &str, timeout: Duration) -> Result<IpAddr, std::io::Error> {
    let addr: SocketAddr = (service, 80)
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| std::io::Error::other("the service did not resolve"))?;
    let mut stream = TcpStream::connect_timeout(&addr, timeout)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    write!(
        stream,
        "GET / HTTP/1.1\r\nHost: {service}\r\nUser-Agent: tabletop-net\r\nAccept: text/plain\r\nConnection: close\r\n\r\n"
    )?;
    let mut response = String::new();
    stream.take(4096).read_to_string(&mut response)?;
    parse_ip_response(&response)
        .ok_or_else(|| std::io::Error::other("the service gave no IP address"))
}

/// Extract the IP address from an HTTP response whose body is just the address.
fn parse_ip_response(response: &str) -> Option<IpAddr> {
    let (head, body) = response.split_once("\r\n\r\n")?;
    let status_ok = head
        .lines()
        .next()
        .is_some_and(|status| status.split_whitespace().nth(1) == Some("200"));
    if !status_ok {
        return None;
    }
    body.split_whitespace().find_map(|word| word.parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports() {
        assert_eq!(parse_port(" 47321 "), Ok(47321));
        assert_eq!(parse_port("65535"), Ok(65535));
        for bad in ["", "0", "65536", "-1", "80a", "1.5"] {
            assert_eq!(parse_port(bad), Err(AddressError::Port), "{bad:?}");
        }
    }

    #[test]
    fn hosts() {
        for good in [
            "192.168.1.20",
            "127.0.0.1",
            "::1",
            "[fe80::1]",
            "localhost",
            "my-pc.local",
            "example.com.",
        ] {
            assert!(parse_host(good).is_ok(), "{good:?} should be accepted");
        }
        assert_eq!(parse_host(" 10.0.0.2 "), Ok("10.0.0.2".to_owned()));
        assert_eq!(parse_host("[::1]"), Ok("::1".to_owned()));
        assert_eq!(parse_host("  "), Err(AddressError::Empty));
        for bad in ["999.1.1.1", "192.168.1", "1.2.3.4.5", "1..2.3"] {
            assert!(
                matches!(parse_host(bad), Err(AddressError::Ipv4(_))),
                "{bad:?}"
            );
        }
        for bad in ["my pc", "-pc", "pc-", "a_b", "http://x", "x:80", "a..b"] {
            assert!(
                matches!(parse_host(bad), Err(AddressError::Host(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn ip_responses() {
        let ok = "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\n203.0.113.7\n";
        assert_eq!(parse_ip_response(ok), "203.0.113.7".parse().ok());
        let v6 = "HTTP/1.1 200 OK\r\n\r\n2001:db8::1";
        assert_eq!(parse_ip_response(v6), "2001:db8::1".parse().ok());
        assert_eq!(
            parse_ip_response("HTTP/1.1 403 Forbidden\r\n\r\n203.0.113.7"),
            None
        );
        assert_eq!(
            parse_ip_response("HTTP/1.1 200 OK\r\n\r\n<html>blocked</html>"),
            None
        );
    }
}
