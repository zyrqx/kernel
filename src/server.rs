//! `kernel map`: the live map page on a local web server.
//!
//! Binds to 127.0.0.1 only, answers GET requests from this machine, and
//! serves source only for files in the index. A background thread rescans
//! when the code changes; the page polls `/api/version` and redraws.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::json;

use crate::query::{self, Project, Scope};
use crate::{index, viz};

/// How often to check whether the code changed.
const WATCH_EVERY: Duration = Duration::from_millis(1500);
/// Source previews stop here.
const MAX_SOURCE: usize = 512 * 1024;
const MAX_REQUEST: usize = 16 * 1024;

pub struct Server {
    root: PathBuf,
    db: PathBuf,
    port: u16,
    version: AtomicU64,
    /// The graph JSON for a version, so polling pages don't rebuild it.
    graph: Mutex<Option<(u64, String)>>,
}

/// Bind to the first free port from `port` (0 = any free port).
pub fn bind(port: u16) -> Result<TcpListener> {
    if port == 0 {
        return Ok(TcpListener::bind(("127.0.0.1", 0))?);
    }
    for p in port..port.saturating_add(20) {
        if let Ok(l) = TcpListener::bind(("127.0.0.1", p)) {
            return Ok(l);
        }
    }
    bail!(
        "ports {port}-{} are all in use; pass --port",
        port.saturating_add(19)
    )
}

impl Server {
    pub fn new(root: &Path, db: Option<PathBuf>, listener: &TcpListener) -> Result<Arc<Self>> {
        let root = root
            .canonicalize()
            .with_context(|| format!("cannot open {}", root.display()))?;
        let db = db.unwrap_or_else(|| index::default_path(&root));
        index::refresh_if_stale(&root, &db)?;
        Ok(Arc::new(Self {
            root,
            db,
            port: listener.local_addr()?.port(),
            version: AtomicU64::new(1),
            graph: Mutex::new(None),
        }))
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn run(self: Arc<Self>, listener: TcpListener) -> Result<()> {
        let watcher = Arc::clone(&self);
        thread::spawn(move || watcher.watch());
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let me = Arc::clone(&self);
            thread::spawn(move || {
                let _ = me.handle(stream);
            });
        }
        Ok(())
    }

    fn watch(&self) {
        loop {
            thread::sleep(WATCH_EVERY);
            if let Ok(Some(_)) = index::refresh_if_stale(&self.root, &self.db) {
                self.version.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    fn open(&self) -> Result<Project> {
        Project::open(&self.root, Some(self.db.clone()))
    }

    fn handle(&self, mut stream: TcpStream) -> Result<()> {
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut reader = BufReader::new((&stream).take(MAX_REQUEST as u64));
        let mut request_line = String::new();
        reader.read_line(&mut request_line)?;
        let mut host = String::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 || line == "\r\n" || line == "\n" {
                break;
            }
            if let Some((k, v)) = line.split_once(':')
                && k.eq_ignore_ascii_case("host")
            {
                host = v.trim().to_string();
            }
        }

        let mut parts = request_line.split_whitespace();
        let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or("/"));
        // Only this machine's own page may talk to us: refuse other Host
        // headers, which is how DNS rebinding attacks get in.
        let allowed = [
            format!("127.0.0.1:{}", self.port),
            format!("localhost:{}", self.port),
            format!("[::1]:{}", self.port),
        ];
        let response = if !allowed.contains(&host) {
            Response::text(403, "forbidden")
        } else if method != "GET" {
            Response::text(405, "only GET")
        } else {
            let (path, query) = target.split_once('?').unwrap_or((target, ""));
            match self.route(path, query) {
                Ok(r) => r,
                Err(e) => Response::json(400, json!({ "error": format!("{e:#}") }).to_string()),
            }
        };
        response.write(&mut stream)
    }

    fn route(&self, path: &str, query: &str) -> Result<Response> {
        let param = |key: &str| {
            query
                .split('&')
                .filter_map(|kv| kv.split_once('='))
                .find(|(k, _)| *k == key)
                .map(|(_, v)| decode(v))
        };
        Ok(match path {
            "/" | "/index.html" => Response::html(viz::page(None)?),
            "/fonts/regular.ttf" => Response::font(viz::FONT_REGULAR),
            "/fonts/bold.ttf" => Response::font(viz::FONT_BOLD),
            "/fonts/LICENSE.txt" => Response::text(200, viz::FONT_LICENSE),
            "/api/version" => Response::json(
                200,
                json!({ "version": self.version.load(Ordering::SeqCst) }).to_string(),
            ),
            "/api/graph" => Response::json(200, self.graph_json()?),
            "/api/impact" => {
                let targets: Vec<String> = param("targets")
                    .context("`targets` is required")?
                    .split(',')
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect();
                let p = self.open()?;
                Response::json(
                    200,
                    serde_json::to_string(&query::impact(&p, Scope::Files(targets), 0, None)?)?,
                )
            }
            "/api/find" => {
                let name = param("name").context("`name` is required")?;
                Response::json(
                    200,
                    serde_json::to_string(&query::find(&self.open()?, &name)?)?,
                )
            }
            "/api/source" => {
                let file = param("path").context("`path` is required")?;
                let p = self.open()?;
                // Only files the index knows: never an arbitrary path.
                if !p.graph.files.contains(&file) {
                    return Ok(Response::json(
                        404,
                        json!({ "error": "not an indexed file" }).to_string(),
                    ));
                }
                let bytes = std::fs::read(p.root.join(&file))?;
                let truncated = bytes.len() > MAX_SOURCE;
                let text =
                    String::from_utf8_lossy(&bytes[..bytes.len().min(MAX_SOURCE)]).into_owned();
                Response::json(
                    200,
                    json!({ "path": file, "text": text, "truncated": truncated }).to_string(),
                )
            }
            _ => Response::text(404, "not found"),
        })
    }

    fn graph_json(&self) -> Result<String> {
        let version = self.version.load(Ordering::SeqCst);
        if let Some((v, json)) = &*self.graph.lock().unwrap()
            && *v == version
        {
            return Ok(json.clone());
        }
        let p = self.open()?;
        if p.refreshed.is_some() {
            self.version.fetch_add(1, Ordering::SeqCst);
        }
        let json = serde_json::to_string(&viz::graph_data(&p)?)?;
        *self.graph.lock().unwrap() = Some((self.version.load(Ordering::SeqCst), json.clone()));
        Ok(json)
    }
}

/// Undo URL percent-encoding (`%23` → `#`, `+` → space).
fn decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                match u8::from_str_radix(
                    std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("zz"),
                    16,
                ) {
                    Ok(b) => {
                        out.push(b);
                        i += 2;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

struct Response {
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
    cache: bool,
}

impl Response {
    fn text(status: u16, body: &str) -> Self {
        Self {
            status,
            content_type: "text/plain; charset=utf-8",
            body: body.as_bytes().to_vec(),
            cache: false,
        }
    }
    fn json(status: u16, body: String) -> Self {
        Self {
            status,
            content_type: "application/json",
            body: body.into_bytes(),
            cache: false,
        }
    }
    fn html(body: String) -> Self {
        Self {
            status: 200,
            content_type: "text/html; charset=utf-8",
            body: body.into_bytes(),
            cache: false,
        }
    }
    fn font(bytes: &[u8]) -> Self {
        Self {
            status: 200,
            content_type: "font/ttf",
            body: bytes.to_vec(),
            cache: true,
        }
    }

    fn write(&self, stream: &mut TcpStream) -> Result<()> {
        let reason = match self.status {
            200 => "OK",
            400 => "Bad Request",
            403 => "Forbidden",
            404 => "Not Found",
            _ => "Method Not Allowed",
        };
        let cache = if self.cache {
            "public, max-age=86400"
        } else {
            "no-store"
        };
        write!(
            stream,
            "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: {cache}\r\n\
             X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n",
            self.status,
            self.content_type,
            self.body.len()
        )?;
        stream.write_all(&self.body)?;
        stream.flush()?;
        Ok(())
    }
}

pub fn open_browser(url: &str) {
    let result = if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(url).spawn()
    } else if cfg!(target_os = "windows") {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn()
    } else {
        std::process::Command::new("xdg-open").arg(url).spawn()
    };
    if result.is_err() {
        eprintln!("Open {url} in your browser");
    }
}

#[cfg(test)]
mod tests {
    use super::decode;

    #[test]
    fn decodes_query_values() {
        assert_eq!(decode("src%2Fa.ts%23login"), "src/a.ts#login");
        assert_eq!(decode("a+b"), "a b");
        assert_eq!(decode("100%"), "100%");
        assert_eq!(decode("%zz"), "%zz");
    }
}
