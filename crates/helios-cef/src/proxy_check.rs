//! Lightweight Exit-IP, country, and timezone verifier for per-profile proxies & tunnels
//! (supports direct, HTTP proxy, and SOCKS5 local tunnels like WireGuard/Hysteria2).

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use helios_core::{ExitIpCheckResult, ProxyConfig};

const CHECK_TIMEOUT: Duration = Duration::from_secs(4);
const IP_API_HOST: &str = "ip-api.com";
const IP_API_PORT: u16 = 80;

/// Checks the real exit IP, country, and IANA timezone through `proxy` (or direct if empty).
pub fn check_exit_ip(proxy: &ProxyConfig) -> Result<ExitIpCheckResult, String> {
    let start = Instant::now();
    let via_proxy = proxy.is_enabled();

    let mut stream = if let Some(uri) = proxy.cef_proxy_server() {
        connect_via_proxy(uri)?
    } else {
        connect_tcp(IP_API_HOST, IP_API_PORT)?
    };

    let _ = stream.set_read_timeout(Some(CHECK_TIMEOUT));
    let _ = stream.set_write_timeout(Some(CHECK_TIMEOUT));

    let req = format!(
        "GET http://{IP_API_HOST}/json/?fields=status,query,country,timezone HTTP/1.1\r\n\
         Host: {IP_API_HOST}\r\n\
         User-Agent: helios-ip-check/0.1\r\n\
         Connection: close\r\n\r\n"
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|err| format!("failed sending IP check request: {err}"))?;

    let mut raw = Vec::with_capacity(1024);
    stream
        .read_to_end(&mut raw)
        .map_err(|err| format!("failed reading IP check response: {err}"))?;
    let latency_ms = u32::try_from(start.elapsed().as_millis()).unwrap_or(u32::MAX);

    let text = String::from_utf8_lossy(&raw);
    let body = text
        .split_once("\r\n\r\n")
        .map(|(_, b)| b)
        .unwrap_or(text.as_ref());

    let parsed: serde_json::Value =
        serde_json::from_str(body.trim()).map_err(|err| format!("invalid JSON from IP check: {err}"))?;

    let ip = parsed
        .get("query")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let country = parsed
        .get("country")
        .and_then(|v| v.as_str())
        .unwrap_or("Unknown")
        .to_string();
    let timezone = parsed
        .get("timezone")
        .and_then(|v| v.as_str())
        .unwrap_or("UTC")
        .to_string();

    Ok(ExitIpCheckResult {
        ip,
        country,
        timezone,
        latency_ms,
        via_proxy,
    })
}

fn connect_tcp(host: &str, port: u16) -> Result<TcpStream, String> {
    let addrs = (host, port)
        .to_socket_addrs()
        .map_err(|err| format!("DNS resolution failed for {host}:{port}: {err}"))?;
    for addr in addrs {
        if let Ok(stream) = TcpStream::connect_timeout(&addr, CHECK_TIMEOUT) {
            return Ok(stream);
        }
    }
    Err(format!("unable to connect to {host}:{port}"))
}

fn connect_via_proxy(uri: &str) -> Result<TcpStream, String> {
    let lower = uri.trim().to_ascii_lowercase();
    let (is_socks5, rest) = if let Some(r) = lower.strip_prefix("socks5://") {
        (true, r)
    } else if let Some(r) = lower.strip_prefix("http://") {
        (false, r)
    } else if let Some(r) = lower.strip_prefix("https://") {
        (false, r)
    } else {
        (false, lower.as_str())
    };

    let host_port = rest.rsplit('@').next().unwrap_or(rest).split('/').next().unwrap_or(rest);
    let (host, port_str) = host_port
        .rsplit_once(':')
        .ok_or_else(|| format!("proxy URI must include :port (got '{uri}')"))?;
    let port: u16 = port_str
        .parse()
        .map_err(|_| format!("invalid proxy port '{port_str}'"))?;

    let mut stream = connect_tcp(host, port)?;
    let _ = stream.set_read_timeout(Some(CHECK_TIMEOUT));
    let _ = stream.set_write_timeout(Some(CHECK_TIMEOUT));

    if is_socks5 {
        // SOCKS5 handshake (no-auth method 0x00)
        stream
            .write_all(&[0x05, 0x01, 0x00])
            .map_err(|err| format!("SOCKS5 greeting failed: {err}"))?;
        let mut resp = [0u8; 2];
        stream
            .read_exact(&mut resp)
            .map_err(|err| format!("SOCKS5 greeting reply failed: {err}"))?;
        if resp[0] != 0x05 || resp[1] != 0x00 {
            return Err(String::from("SOCKS5 proxy rejected no-auth handshake"));
        }

        // CONNECT to IP_API_HOST:80 (ATYP = 0x03 domain name)
        let host_bytes = IP_API_HOST.as_bytes();
        let mut req = Vec::with_capacity(7 + host_bytes.len());
        req.extend_from_slice(&[0x05, 0x01, 0x00, 0x03]);
        req.push(u8::try_from(host_bytes.len()).unwrap_or(0));
        req.extend_from_slice(host_bytes);
        req.extend_from_slice(&IP_API_PORT.to_be_bytes());
        stream
            .write_all(&req)
            .map_err(|err| format!("SOCKS5 connect request failed: {err}"))?;

        let mut head = [0u8; 4];
        stream
            .read_exact(&mut head)
            .map_err(|err| format!("SOCKS5 connect reply failed: {err}"))?;
        if head[1] != 0x00 {
            return Err(format!("SOCKS5 proxy connect error code {}", head[1]));
        }
        // Drain bound address bytes per RFC 1928
        match head[3] {
            0x01 => {
                let mut skip = [0u8; 6];
                let _ = stream.read_exact(&mut skip);
            }
            0x03 => {
                let mut len = [0u8; 1];
                let _ = stream.read_exact(&mut len);
                let mut skip = vec![0u8; usize::from(len[0]) + 2];
                let _ = stream.read_exact(&mut skip);
            }
            0x04 => {
                let mut skip = [0u8; 18];
                let _ = stream.read_exact(&mut skip);
            }
            _ => {}
        }
    }

    Ok(stream)
}
