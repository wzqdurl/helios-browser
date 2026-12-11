//! Optional local-only HTTP/JSON automation API bound strictly to `127.0.0.1`
//! and protected by a random per-session Bearer token (disabled by default: 0 RAM / 0 sockets).

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use uuid::Uuid;

/// Lightweight local HTTP/JSON automation server bound to `127.0.0.1`.
pub struct LocalApiServer {
    addr: SocketAddr,
    token: String,
    running: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl LocalApiServer {
    /// Starts the local API on `127.0.0.1:port` (pass `0` for ephemeral OS port) with a random Bearer token.
    pub fn start(port: u16) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", port))?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let token = Uuid::new_v4().simple().to_string();
        let running = Arc::new(AtomicBool::new(true));

        let running_bg = Arc::clone(&running);
        let token_bg = token.clone();
        let handle = thread::Builder::new()
            .name(String::from("helios-local-api"))
            .spawn(move || {
                while running_bg.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            handle_connection(&mut stream, &token_bg);
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(25));
                        }
                        Err(_) => break,
                    }
                }
            })?;

        Ok(Self {
            addr,
            token,
            running,
            handle: Some(handle),
        })
    }

    #[must_use]
    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }

    #[must_use]
    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for LocalApiServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn handle_connection(stream: &mut TcpStream, expected_token: &str) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut buf = [0u8; 4096];
    let n = match stream.read(&mut buf) {
        Ok(n) if n > 0 => n,
        _ => return,
    };
    let req = String::from_utf8_lossy(&buf[..n]);
    let first_line = req.lines().next().unwrap_or("");
    let expected_header = format!("Bearer {expected_token}");
    let auth_ok = req.lines().any(|line| {
        line.split_once(':').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("authorization") && v.trim() == expected_header
        })
    });

    if !auth_ok {
        let _ = write_json(stream, "401 Unauthorized", r#"{"error":"unauthorized"}"#);
        return;
    }

    if first_line.starts_with("GET /health") {
        let _ = write_json(
            stream,
            "200 OK",
            r#"{"status":"ok","service":"helios-local-api"}"#,
        );
    } else if first_line.starts_with("GET /profiles") {
        let _ = write_json(stream, "200 OK", r#"{"profiles":[]}"#);
    } else if first_line.starts_with("POST /tabs/open") {
        let _ = write_json(stream, "200 OK", r#"{"queued":true}"#);
    } else {
        let _ = write_json(stream, "404 Not Found", r#"{"error":"not_found"}"#);
    }
}

fn write_json(stream: &mut TcpStream, status: &str, body: &str) -> std::io::Result<()> {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(resp.as_bytes())
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpStream;

    use super::LocalApiServer;

    #[test]
    fn local_api_enforces_bearer_token_and_responds_on_loopback() {
        let mut server = LocalApiServer::start(0).expect("start local api");
        let addr = server.addr();

        // Request without token -> 401
        let mut s1 = TcpStream::connect(addr).expect("connect 1");
        s1.write_all(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .expect("write 1");
        let mut r1 = String::new();
        s1.read_to_string(&mut r1).expect("read 1");
        assert!(r1.starts_with("HTTP/1.1 401 Unauthorized"));

        // Request with valid Bearer token -> 200 OK
        let mut s2 = TcpStream::connect(addr).expect("connect 2");
        let auth_req = format!(
            "GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\n\r\n",
            server.token()
        );
        s2.write_all(auth_req.as_bytes()).expect("write 2");
        let mut r2 = String::new();
        s2.read_to_string(&mut r2).expect("read 2");
        assert!(r2.starts_with("HTTP/1.1 200 OK"));
        assert!(r2.contains("helios-local-api"));

        server.stop();
    }
}
