//! Single-resource loopback preview. The bearer token stays in a URL fragment and memory,
//! never in an HTTP path, cookie, referrer or saved capture.
use glc::{
    observations::{self, Query},
    trace::{self, Session},
};
use serde_json::json;
use std::{
    io::{self, Read, Write},
    net::{TcpListener, TcpStream},
    time::{Duration, Instant},
};

pub enum Source {
    Live(String),
    Saved(Session),
    Reference(String),
}

pub struct Viewer {
    listener: TcpListener,
    host: String,
    token: String,
    source: Source,
}
impl Viewer {
    pub fn new(source: Source) -> io::Result<Self> {
        if let Source::Live(id) = &source {
            trace::get(id)?;
        }
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        let host = listener.local_addr()?.to_string();
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).map_err(|_| io::ErrorKind::Other)?;
        let token = bytes.iter().map(|b| format!("{b:02x}")).collect();
        Ok(Self { listener, host, token, source })
    }
    pub fn url(&self) -> String {
        format!("http://{}/#{}", self.host, self.token)
    }
    pub fn serve(self) -> io::Result<()> {
        for stream in self.listener.incoming() {
            let _ = self.request(stream?);
        }
        Ok(())
    }
    fn request(&self, mut stream: TcpStream) -> io::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut buffer = [0; 8192];
        let mut n = 0;
        while !buffer[..n].ends_with(b"\r\n\r\n") {
            stream.set_read_timeout(Some(deadline.saturating_duration_since(Instant::now())))?;
            let count = stream.read(&mut buffer[n..])?;
            if count == 0 {
                return Ok(());
            }
            n += count;
        }
        let (status, kind, body) = match self.response(std::str::from_utf8(&buffer[..n]).unwrap_or_default()) {
            Some((kind, body)) => ("200 OK", kind, body),
            None => ("403 Forbidden", "text/plain", String::new()),
        };
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
        write!(
            stream,
            "HTTP/1.1 {status}\r\nConnection: close\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'\r\nContent-Type: {kind}; charset=utf-8\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )?;
        stream.write_all(body.as_bytes())
    }
    fn response(&self, request: &str) -> Option<(&'static str, String)> {
        let mut lines = request.lines();
        let first = lines.next()?;
        let mut host = false;
        let mut authorized = false;
        for line in lines.take_while(|s| !s.is_empty()) {
            let (key, value) = line.split_once(':')?;
            let value = value.trim();
            match key.to_ascii_lowercase().as_str() {
                "host" if !host && value == self.host => host = true,
                "authorization" if !authorized && value == format!("Bearer {}", self.token) => authorized = true,
                "host" | "authorization" | "transfer-encoding" | "content-length" => return None,
                "origin" if value != format!("http://{}", self.host) => return None,
                "sec-fetch-site" if !matches!(value, "none" | "same-origin") => return None,
                _ => {}
            }
        }
        if !host {
            return None;
        }
        if let Source::Reference(snapshot) = &self.source {
            return match first {
                "GET / HTTP/1.1" => Some(("text/html", include_str!("reference.html").to_owned())),
                "GET /api.json HTTP/1.1" if authorized => Some(("application/json", snapshot.clone())),
                _ => None,
            };
        }
        if first == "GET / HTTP/1.1" {
            return Some(("text/html", include_str!("viewer.html").to_owned()));
        }
        if !authorized || first != "GET /session HTTP/1.1" {
            return None;
        }
        let current;
        let s = match &self.source {
            Source::Reference(_) => return None,
            Source::Saved(s) => s,
            Source::Live(id) => {
                current = trace::get(id).ok()?;
                &current
            }
        };
        let q = Query { session: s.id.clone(), ..Default::default() };
        let mut session = observations::query(s, "sessions.get", q).ok()?;
        session["summaries"] = json!(s.list());
        session["live"] = json!(matches!(self.source, Source::Live(_)));
        Some(("application/json", session.to_string()))
    }
}
