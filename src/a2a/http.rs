//! HTTP transport for the A2A JSON-RPC server.

use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use base64::Engine;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::config::Config;
use crate::protocol;

use super::{Server, is_streaming_method};

const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
const MAX_HEADER_LINE_BYTES: usize = 16 * 1024;
const MAX_HEADERS: usize = 100;
const MAX_CONNECTIONS: usize = 64;

struct HttpRequest {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

fn read_http_line(reader: &mut impl BufRead) -> io::Result<String> {
    let mut line = Vec::new();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            break;
        }
        let (used, done) = match available.iter().position(|byte| *byte == b'\n') {
            Some(index) => (index + 1, true),
            None => (available.len(), false),
        };
        if line.len() + used > MAX_HEADER_LINE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "HTTP header line too long",
            ));
        }
        line.extend_from_slice(&available[..used]);
        reader.consume(used);
        if done {
            break;
        }
    }
    while line
        .last()
        .is_some_and(|byte| *byte == b'\n' || *byte == b'\r')
    {
        line.pop();
    }
    String::from_utf8(line)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid UTF-8 header"))
}

fn read_request(
    reader: &mut impl BufRead,
    stream: &mut TcpStream,
) -> io::Result<Option<HttpRequest>> {
    let request_line = loop {
        let line = read_http_line(reader)?;
        if line.is_empty() {
            if reader.fill_buf()?.is_empty() {
                return Ok(None);
            }
            continue;
        }
        break line;
    };
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing method"))?
        .to_string();
    let target = parts
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing path"))?;
    let path = target.split('?').next().unwrap_or("/").to_string();
    let mut headers = BTreeMap::new();
    let mut header_count = 0usize;
    loop {
        let line = read_http_line(reader)?;
        if line.is_empty() {
            break;
        }
        header_count += 1;
        if header_count > MAX_HEADERS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "too many HTTP headers",
            ));
        }
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim().to_string();
            headers
                .entry(name)
                .and_modify(|existing: &mut String| {
                    existing.push_str(", ");
                    existing.push_str(&value);
                })
                .or_insert(value);
        }
    }
    if headers
        .get("expect")
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("100-continue"))
    {
        stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        stream.flush()?;
    }
    let body = if headers
        .get("transfer-encoding")
        .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"))
    {
        read_chunked(reader)?
    } else if let Some(length) = headers.get("content-length") {
        let length: usize = length
            .trim()
            .parse()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid Content-Length"))?;
        if length > MAX_BODY_BYTES {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "body too large"));
        }
        let mut body = vec![0u8; length];
        reader.read_exact(&mut body)?;
        body
    } else {
        Vec::new()
    };
    Ok(Some(HttpRequest {
        method,
        path,
        headers,
        body,
    }))
}

fn read_chunked(reader: &mut impl BufRead) -> io::Result<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let line = read_http_line(reader)?;
        let size_text = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid chunk size"))?;
        if size == 0 {
            loop {
                if read_http_line(reader)?.is_empty() {
                    break;
                }
            }
            break;
        }
        if body.len() + size > MAX_BODY_BYTES {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "body too large"));
        }
        let start = body.len();
        body.resize(start + size, 0);
        reader.read_exact(&mut body[start..])?;
        let mut crlf = [0u8; 2];
        reader.read_exact(&mut crlf)?;
    }
    Ok(body)
}

fn respond(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
    extra: &[(&str, String)],
) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n",
        body.len()
    )?;
    for (name, value) in extra {
        write!(stream, "{name}: {value}\r\n")?;
    }
    write!(stream, "\r\n")?;
    stream.write_all(body)?;
    stream.flush()
}

fn random_token() -> String {
    #[cfg(unix)]
    {
        use std::io::Read as _;
        if let Ok(mut file) = std::fs::File::open("/dev/urandom") {
            let mut bytes = [0u8; 32];
            if file.read_exact(&mut bytes).is_ok() {
                return base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
            }
        }
    }
    let mut hasher = Sha256::new();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    hasher.update(nanos.to_le_bytes());
    hasher.update(std::process::id().to_le_bytes());
    format!("{:x}", hasher.finalize())
}

fn constant_time_eq(left: &str, right: &str) -> bool {
    let left = left.as_bytes();
    let right = right.as_bytes();
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right) {
        diff |= a ^ b;
    }
    diff == 0
}

fn rpc_error(id: Value, code: i64, message: String, reason: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
            "data": [{
                "@type": "type.googleapis.com/google.rpc.ErrorInfo",
                "reason": reason,
                "domain": "a2a-protocol.org"
            }]
        }
    })
}

fn handle_connection(mut stream: TcpStream, server: Arc<Server>) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    let reader_stream = stream.try_clone()?;
    let mut reader = BufReader::new(reader_stream);
    let Some(request) = read_request(&mut reader, &mut stream)? else {
        return Ok(());
    };

    let host = request
        .headers
        .get("host")
        .map(String::as_str)
        .unwrap_or("");
    if !server.host_allowed(host) {
        return respond(
            &mut stream,
            403,
            "Forbidden",
            "application/json",
            br#"{"error":"invalid host"}"#,
            &[],
        );
    }
    if let Some(origin) = request.headers.get("origin") {
        let origin_host = origin
            .strip_prefix("http://")
            .or_else(|| origin.strip_prefix("https://"))
            .and_then(|rest| rest.split('/').next())
            .unwrap_or("");
        if !server.host_allowed(origin_host) {
            return respond(
                &mut stream,
                403,
                "Forbidden",
                "application/json",
                br#"{"error":"invalid origin"}"#,
                &[],
            );
        }
    }

    if request.method == "GET"
        && (request.path == "/.well-known/agent-card.json"
            || request.path == "/.well-known/agent.json")
    {
        let body = serde_json::to_vec_pretty(&server.card()).unwrap_or_default();
        let mut hasher = Sha256::new();
        hasher.update(&body);
        let etag = format!("\"{:x}\"", hasher.finalize());
        if request
            .headers
            .get("if-none-match")
            .is_some_and(|value| value.trim() == etag)
        {
            write!(
                stream,
                "HTTP/1.1 304 Not Modified\r\nETag: {etag}\r\nCache-Control: public, max-age=300\r\nConnection: close\r\n\r\n"
            )?;
            stream.flush()?;
            return Ok(());
        }
        return respond(
            &mut stream,
            200,
            "OK",
            "application/json",
            &body,
            &[
                ("Cache-Control", "public, max-age=300".into()),
                ("ETag", etag),
            ],
        );
    }

    if request.method == "GET" && request.path == "/health" {
        let body = serde_json::to_vec(&json!({
            "status": "ok",
            "name": "arsenal",
            "version": env!("CARGO_PKG_VERSION")
        }))
        .unwrap_or_default();
        return respond(&mut stream, 200, "OK", "application/json", &body, &[]);
    }

    if request.method != "POST" || !matches!(request.path.as_str(), "/" | "/a2a" | "/rpc") {
        return respond(
            &mut stream,
            404,
            "Not Found",
            "application/json",
            br#"{"error":"not found"}"#,
            &[],
        );
    }

    let content_type = request
        .headers
        .get("content-type")
        .and_then(|value| value.split(';').next())
        .map(|value| value.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(
        content_type.as_str(),
        "application/json" | "application/a2a+json"
    ) {
        return respond(
            &mut stream,
            415,
            "Unsupported Media Type",
            "application/json",
            br#"{"error":"Content-Type must be application/json or application/a2a+json"}"#,
            &[],
        );
    }

    if let Some(token) = server.token() {
        let expected = format!("Bearer {token}");
        let provided = request
            .headers
            .get("authorization")
            .map(|value| value.trim())
            .unwrap_or("");
        if !constant_time_eq(provided, &expected) {
            return respond(
                &mut stream,
                401,
                "Unauthorized",
                "application/json",
                br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32000,"message":"Unauthorized"}}"#,
                &[("WWW-Authenticate", "Bearer".into())],
            );
        }
    }

    let payload: Value = match serde_json::from_slice(&request.body) {
        Ok(value) => value,
        Err(error) => {
            let response = rpc_error(
                Value::Null,
                -32700,
                format!("Parse error: {error}"),
                "JSON_PARSE_ERROR",
            );
            let body = serde_json::to_vec(&response).unwrap_or_default();
            return respond(&mut stream, 200, "OK", "application/json", &body, &[]);
        }
    };
    let version = request.headers.get("a2a-version").map(String::as_str);
    let method = payload.get("method").and_then(Value::as_str).unwrap_or("");
    let started = Instant::now();
    if is_streaming_method(method) {
        let response = server.handle_rpc_version(&payload, version);
        let status = if response.get("error").is_some() {
            "error"
        } else {
            "ok"
        };
        protocol::log_request("a2a", method, status, started.elapsed());
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n"
        )?;
        writeln!(
            stream,
            "data: {}",
            serde_json::to_string(&response).unwrap_or_default()
        )?;
        writeln!(stream)?;
        stream.flush()?;
        return Ok(());
    }
    let response = server.handle_rpc_version(&payload, version);
    let status = if response.get("error").is_some() {
        "error"
    } else {
        "ok"
    };
    protocol::log_request("a2a", method, status, started.elapsed());
    let body = serde_json::to_vec(&response).unwrap_or_default();
    respond(&mut stream, 200, "OK", "application/json", &body, &[])
}

pub fn serve(
    cfg: Config,
    config_path: PathBuf,
    listen: &str,
    public_url: Option<&str>,
    token: Option<String>,
    max_tasks: usize,
    ttl_seconds: u64,
) -> Result<()> {
    let listener = TcpListener::bind(listen).with_context(|| format!("binding {listen}"))?;
    let local = listener.local_addr().context("reading listener address")?;
    let token = match token {
        Some(token) => token,
        None => {
            if !local.ip().is_loopback() {
                anyhow::bail!(
                    "refusing non-loopback A2A server on {local} without a bearer token; set --token or ARSENAL_A2A_TOKEN"
                );
            }
            let token = random_token();
            eprintln!(
                "arsenal a2a: generated bearer token (set --token or ARSENAL_A2A_TOKEN to choose one): {token}"
            );
            token
        }
    };
    let base_url = match public_url {
        Some(value) if !value.trim().is_empty() => value.trim().trim_end_matches('/').to_string(),
        _ => {
            if local.ip().is_unspecified() {
                anyhow::bail!(
                    "--public-url is required when listening on an unspecified address ({local})"
                );
            }
            format!("http://{local}")
        }
    };
    let store_path = crate::config::data_dir().join("a2a").join("tasks.json");
    let mut server = Server::new(cfg, config_path, base_url, Some(token)).with_store(
        store_path,
        max_tasks,
        ttl_seconds,
    );
    server.add_allowed_host(&local.to_string());
    server.add_allowed_host(&format!("localhost:{}", local.port()));
    server.add_allowed_host(&format!("[::1]:{}", local.port()));
    let server = Arc::new(server);
    let shutdown = Arc::new(AtomicBool::new(false));
    #[cfg(unix)]
    {
        signal_hook::flag::register(signal_hook::consts::signal::SIGINT, Arc::clone(&shutdown))
            .context("registering SIGINT handler")?;
        signal_hook::flag::register(signal_hook::consts::signal::SIGTERM, Arc::clone(&shutdown))
            .context("registering SIGTERM handler")?;
    }
    listener
        .set_nonblocking(true)
        .context("setting listener nonblocking")?;
    println!("arsenal a2a listening on http://{local}");
    io::stdout().flush().context("writing listener address")?;

    let active = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();
    while !shutdown.load(Ordering::SeqCst) {
        let mut stream = match listener.accept() {
            Ok((stream, _)) => {
                stream
                    .set_nonblocking(false)
                    .context("setting connection blocking")?;
                stream
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(20));
                continue;
            }
            Err(error) => {
                eprintln!("arsenal a2a: accept error: {error}");
                thread::sleep(Duration::from_millis(50));
                continue;
            }
        };
        let current = active.fetch_add(1, Ordering::SeqCst);
        if current >= MAX_CONNECTIONS {
            active.fetch_sub(1, Ordering::SeqCst);
            let _ = respond(
                &mut stream,
                503,
                "Service Unavailable",
                "application/json",
                br#"{"error":"too many connections"}"#,
                &[],
            );
            continue;
        }
        let server = Arc::clone(&server);
        let active = Arc::clone(&active);
        handles.push(thread::spawn(move || {
            let _ = handle_connection(stream, server);
            active.fetch_sub(1, Ordering::SeqCst);
        }));
    }
    for handle in handles {
        let _ = handle.join();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_time_equals_matches_only_equal_strings() {
        assert!(constant_time_eq("Bearer secret", "Bearer secret"));
        assert!(!constant_time_eq("Bearer secret", "Bearer wrong"));
        assert!(!constant_time_eq("Bearer secret", "Bearer secret "));
    }
}
