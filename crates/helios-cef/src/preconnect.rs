//! Speculative DNS + TCP preconnect on hover (zero page download, zero renderer RAM).
//!
//! Warms the OS DNS cache and TCP route in a short-lived background thread with a
//! per-host cooldown so hovering over Quick Access tiles or search results makes clicks instant.

use std::collections::HashMap;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const PRECONNECT_COOLDOWN: Duration = Duration::from_secs(30);
const TCP_CONNECT_TIMEOUT: Duration = Duration::from_millis(650);

static RECENT_HOSTS: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();

/// Parses `(host, port)` from an `http://` or `https://` URL.
#[must_use]
pub fn extract_origin_host_port(url: &str) -> Option<(String, u16)> {
    let trimmed = url.trim();
    let (default_port, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (443u16, r)
    } else {
        let r = trimmed.strip_prefix("http://")?;
        (80u16, r)
    };

    let authority = rest.split('/').next()?.split('?').next()?.split('#').next()?;
    if authority.is_empty() {
        return None;
    }

    if let Some((host, port_str)) = authority.rsplit_once(':') {
        if let Ok(port) = port_str.parse::<u16>() {
            if !host.is_empty() {
                return Some((host.to_ascii_lowercase(), port));
            }
        }
    }
    Some((authority.to_ascii_lowercase(), default_port))
}

/// Triggers a non-blocking speculative DNS + TCP handshake for `url` on a background thread.
/// Respects a 30-second cooldown per host to avoid redundant socket chatter.
pub fn speculative_preconnect(url: &str) -> bool {
    let Some((host, port)) = extract_origin_host_port(url) else {
        return false;
    };
    if host == "localhost" || host == "127.0.0.1" {
        return false;
    }

    let map = RECENT_HOSTS.get_or_init(|| Mutex::new(HashMap::new()));
    let now = Instant::now();
    if let Ok(mut guard) = map.lock() {
        if let Some(last) = guard.get(&host) {
            if now.duration_since(*last) < PRECONNECT_COOLDOWN {
                return false;
            }
        }
        // Keep cache bounded to 64 hosts so memory stays negligible.
        if guard.len() >= 64 {
            guard.retain(|_, ts| now.duration_since(*ts) < PRECONNECT_COOLDOWN);
        }
        guard.insert(host.clone(), now);
    }

    let _ = std::thread::Builder::new()
        .name(format!("helios-preconnect-{host}"))
        .spawn(move || {
            if let Ok(addrs) = (host.as_str(), port).to_socket_addrs() {
                for addr in addrs.take(2) {
                    if TcpStream::connect_timeout(&addr, TCP_CONNECT_TIMEOUT).is_ok() {
                        tracing::trace!(host = %host, port, "Speculative preconnect warmed");
                        break;
                    }
                }
            }
        });

    true
}

#[cfg(test)]
mod tests {
    use super::extract_origin_host_port;

    #[test]
    fn parses_http_and_https_origins_cleanly() {
        assert_eq!(
            extract_origin_host_port("https://github.com/wzqdurl/helios-browser"),
            Some((String::from("github.com"), 443))
        );
        assert_eq!(
            extract_origin_host_port("http://example.org:8080/docs"),
            Some((String::from("example.org"), 8080))
        );
        assert_eq!(extract_origin_host_port("helios://home"), None);
    }
}
