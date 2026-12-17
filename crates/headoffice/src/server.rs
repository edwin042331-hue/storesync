//! Runs the routes on `tiny_http`, one request at a time.
//!
//! Requests are served sequentially on one thread that owns the database
//! connection, so batches from different stores never interleave.

use std::io::{self, Read};
use std::sync::Arc;
use std::thread::JoinHandle;

use crate::api;
use crate::store::HeadOffice;

/// Largest accepted request body.
pub const MAX_BODY_BYTES: u64 = 16 * 1024 * 1024;

/// A running head office. Dropping it stops the server.
pub struct Server {
    url: String,
    port: u16,
    inner: Arc<tiny_http::Server>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    /// Starts serving on `addr` (`127.0.0.1:0` picks a free port).
    pub fn start(mut hq: HeadOffice, addr: &str, log: bool) -> io::Result<Server> {
        let inner = Arc::new(tiny_http::Server::http(addr).map_err(io::Error::other)?);
        let local = inner
            .server_addr()
            .to_ip()
            .ok_or_else(|| io::Error::other("not listening on an IP address"))?;
        let worker = Arc::clone(&inner);
        let thread = std::thread::spawn(move || {
            for mut req in worker.incoming_requests() {
                let method = req.method().to_string();
                let url = req.url().to_string();
                let mut body = Vec::new();
                let read = req
                    .as_reader()
                    .take(MAX_BODY_BYTES + 1)
                    .read_to_end(&mut body);
                let resp = match read {
                    Err(e) => api::Response {
                        status: 400,
                        content_type: "text/plain; charset=utf-8",
                        body: format!("cannot read body: {e}"),
                    },
                    Ok(n) if n as u64 > MAX_BODY_BYTES => api::Response {
                        status: 413,
                        content_type: "text/plain; charset=utf-8",
                        body: "body too large".to_string(),
                    },
                    Ok(_) => api::handle(&mut hq, &method, &url, &body, crate::now_unix()),
                };
                if log {
                    eprintln!("{method} {url} -> {}", resp.status);
                }
                let header = tiny_http::Header::from_bytes(&b"Content-Type"[..], resp.content_type)
                    .expect("static header is valid");
                let reply = tiny_http::Response::from_string(resp.body)
                    .with_status_code(resp.status)
                    .with_header(header);
                if let Err(e) = req.respond(reply) {
                    eprintln!("headoffice: could not send reply: {e}");
                }
            }
        });
        Ok(Server {
            url: format!("http://{local}"),
            port: local.port(),
            inner,
            thread: Some(thread),
        })
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Blocks until the server thread ends.
    pub fn wait(mut self) {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.inner.unblock();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
