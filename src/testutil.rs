//! Test-only helpers: a tiny scripted HTTP/1.1 server and a zip builder. Nothing here is compiled
//! into the application.

use std::{
    collections::HashMap,
    io::{Cursor, Write},
    net::SocketAddr,
    sync::{Arc, Mutex},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

/// One scripted response.
#[derive(Clone, Debug)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn ok(body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            headers: Vec::new(),
            body: body.into(),
        }
    }

    pub fn status(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }
}

/// Routes are keyed `"<METHOD> <path>"`, falling back to `"* <path>"`. Unknown routes are 404.
pub struct Server {
    pub addr: SocketAddr,
    routes: Arc<Mutex<HashMap<String, Reply>>>,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Server {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let routes: Arc<Mutex<HashMap<String, Reply>>> = Arc::default();
        let requests: Arc<Mutex<Vec<String>>> = Arc::default();
        let (shared_routes, shared_requests) = (routes.clone(), requests.clone());
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let (routes, requests) = (shared_routes.clone(), shared_requests.clone());
                tokio::spawn(async move {
                    let mut buffer = Vec::new();
                    let mut chunk = [0u8; 2048];
                    while !buffer.windows(4).any(|w| w == b"\r\n\r\n") {
                        match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let head = String::from_utf8_lossy(&buffer).into_owned();
                    // Consume the request body so the client can finish sending it.
                    let wanted = head
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                        })
                        .unwrap_or(0);
                    let header_end = buffer
                        .windows(4)
                        .position(|w| w == b"\r\n\r\n")
                        .map_or(buffer.len(), |p| p + 4);
                    let mut body_read = buffer.len().saturating_sub(header_end);
                    while body_read < wanted {
                        match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => body_read += n,
                        }
                    }
                    let mut parts = head.lines().next().unwrap_or_default().split(' ');
                    let (method, path) = (
                        parts.next().unwrap_or_default().to_owned(),
                        parts.next().unwrap_or_default().to_owned(),
                    );
                    let ranged = head.to_ascii_lowercase().contains("\r\nrange:");
                    requests.lock().unwrap().push(format!(
                        "{method} {path}{}",
                        if ranged { " [range]" } else { "" }
                    ));
                    let route = {
                        let routes = routes.lock().unwrap();
                        routes
                            .get(&format!("{method} {path}"))
                            .or_else(|| routes.get(&format!("* {path}")))
                            .cloned()
                    };
                    let mut reply = route.unwrap_or_else(|| Reply::status(404));
                    if ranged && reply.status == 200 && method == "GET" {
                        reply.status = 206;
                        reply.body.truncate(1);
                    }
                    let mut out = format!("HTTP/1.1 {} X\r\nConnection: close\r\n", reply.status);
                    for (name, value) in &reply.headers {
                        out.push_str(&format!("{name}: {value}\r\n"));
                    }
                    out.push_str(&format!("Content-Length: {}\r\n\r\n", reply.body.len()));
                    let _ = socket.write_all(out.as_bytes()).await;
                    if method != "HEAD" {
                        let _ = socket.write_all(&reply.body).await;
                    }
                    let _ = socket.shutdown().await;
                });
            }
        });
        Self {
            addr,
            routes,
            requests,
        }
    }

    pub fn route(&self, method_and_path: &str, reply: Reply) {
        self.routes
            .lock()
            .unwrap()
            .insert(method_and_path.to_owned(), reply);
    }

    /// Routes `GET <prefix><relative path>` to every file below `root` (paths with `/`), as a
    /// static content base serves a publish folder. The files are read now.
    pub fn serve_dir(&self, prefix: &str, root: &std::path::Path) {
        fn walk(root: &std::path::Path, dir: &std::path::Path, out: &mut Vec<(String, Vec<u8>)>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(root, &path, out);
                } else {
                    let relative = path.strip_prefix(root).unwrap();
                    let name = (relative.components())
                        .map(|c| c.as_os_str().to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                        .join("/");
                    out.push((name, std::fs::read(&path).unwrap()));
                }
            }
        }
        let mut files = Vec::new();
        walk(root, root, &mut files);
        for (name, body) in files {
            self.route(&format!("GET {prefix}{name}"), Reply::ok(body));
        }
    }

    pub fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    /// `"<METHOD> <path>"` of every request so far, in arrival order.
    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

/// An in-memory zip with the given `(entry name, bytes)` pairs, stored uncompressed.
pub fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, data) in entries {
        if name.ends_with('/') {
            writer.add_directory(*name, options).unwrap();
        } else {
            writer.start_file(*name, options).unwrap();
            writer.write_all(data).unwrap();
        }
    }
    writer.finish().unwrap().into_inner()
}
