use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{BufRead as _, BufReader as StdBufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::TcpStream;
use tokio::sync::{Notify, oneshot};

pub const OBSERVER_JS: &str = include_str!("observer.js");

const CDP_CALL_TIMEOUT: Duration = Duration::from_secs(30);
const CHROME_STARTUP_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone)]
pub struct CdpEvent {
    pub ts_ms: f64,
    pub method: String,
    pub params: Value,
}

#[derive(Debug)]
pub struct BrowserProcess {
    child: Child,
    user_data_dir: PathBuf,
    pub debug_port: u16,
}

impl BrowserProcess {
    pub fn launch(
        chrome_override: Option<&Path>,
        proxy_port: u16,
        viewport: (u32, u32),
        headed: bool,
    ) -> Result<Self, String> {
        let bin = discover_chrome(chrome_override)?;
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let user_data_dir =
            env::temp_dir().join(format!("kelvac-inspect-{}-{unique}", std::process::id()));
        fs::create_dir_all(&user_data_dir).map_err(|err| {
            format!(
                "failed to create temp browser profile {}: {err}",
                user_data_dir.display()
            )
        })?;

        let mut cmd = Command::new(&bin);
        cmd.arg("--remote-debugging-port=0")
            .arg(format!("--user-data-dir={}", user_data_dir.display()))
            .arg("--no-first-run")
            .arg("--no-default-browser-check")
            .arg("--disable-background-networking")
            .arg("--disable-sync")
            .arg("--disable-default-apps")
            .arg("--metrics-recording-only")
            .arg("--disable-component-update")
            .arg("--no-pings")
            .arg(format!("--proxy-server=http://127.0.0.1:{proxy_port}"))
            .arg("--proxy-bypass-list=<-loopback>")
            .arg(format!("--window-size={},{}", viewport.0, viewport.1))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        if !headed {
            cmd.arg("--headless=new").arg("--disable-dev-shm-usage");
        }
        if env::var_os("CI").is_some() {
            cmd.arg("--no-sandbox");
        }
        cmd.arg("about:blank");

        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(err) => {
                let _ = fs::remove_dir_all(&user_data_dir);
                return Err(format!("failed to launch browser {}: {err}", bin.display()));
            }
        };

        let Some(stderr) = child.stderr.take() else {
            let _ = child.kill();
            let _ = child.wait();
            let _ = fs::remove_dir_all(&user_data_dir);
            return Err("browser stderr pipe unavailable".to_owned());
        };

        let (tx, rx) = std::sync::mpsc::channel::<Result<u16, String>>();
        std::thread::spawn(move || {
            let reader = StdBufReader::new(stderr);
            let mut lines_seen = Vec::new();
            let mut sent = false;
            for line in reader.lines() {
                let Ok(line) = line else {
                    break;
                };
                if !sent {
                    if let Some(port) = extract_devtools_port(&line) {
                        let _ = tx.send(Ok(port));
                        sent = true;
                        continue;
                    }
                    if lines_seen.len() < 12 {
                        lines_seen.push(line);
                    }
                }
            }
            if !sent {
                let _ = tx.send(Err(format!(
                    "browser exited before exposing DevTools port (stderr: {})",
                    lines_seen.join(" | ")
                )));
            }
        });

        let debug_port = match rx.recv_timeout(CHROME_STARTUP_TIMEOUT) {
            Ok(Ok(port)) => port,
            Ok(Err(err)) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = fs::remove_dir_all(&user_data_dir);
                return Err(err);
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = fs::remove_dir_all(&user_data_dir);
                return Err(format!(
                    "timed out waiting for DevTools WebSocket from {}",
                    bin.display()
                ));
            }
        };

        Ok(Self {
            child,
            user_data_dir,
            debug_port,
        })
    }
}

impl Drop for BrowserProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.user_data_dir);
    }
}

pub fn discover_chrome(chrome_override: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(path) = chrome_override {
        if path.is_file() {
            return Ok(path.to_path_buf());
        }
        return Err(format!(
            "--chrome binary does not exist: {}",
            path.display()
        ));
    }

    if let Ok(env_path) = env::var("KELVA_CHROME") {
        let trimmed = env_path.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_file() {
                return Ok(p);
            }
            return Err(format!(
                "KELVA_CHROME binary does not exist: {}",
                p.display()
            ));
        }
    }

    let candidates: &[&str] = if cfg!(target_os = "macos") {
        &[
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
            "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            "/Applications/Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary",
        ]
    } else if cfg!(target_os = "windows") {
        &[
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe",
        ]
    } else {
        &[
            "/usr/bin/google-chrome",
            "/usr/bin/google-chrome-stable",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/snap/bin/chromium",
            "/usr/bin/brave-browser",
            "/usr/bin/microsoft-edge",
        ]
    };

    for path in candidates {
        let p = Path::new(path);
        if p.is_file() {
            return Ok(p.to_path_buf());
        }
    }

    let path_names: &[&str] = if cfg!(target_os = "windows") {
        &["chrome.exe", "msedge.exe", "chromium.exe", "brave.exe"]
    } else {
        &[
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
            "brave-browser",
            "microsoft-edge",
        ]
    };
    if let Ok(path_var) = env::var("PATH") {
        for dir in env::split_paths(&path_var) {
            for name in path_names {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Ok(candidate);
                }
            }
        }
    }

    Err(
        "no Chrome, Chromium, Edge, or Brave binary found; pass --chrome <path> or set KELVA_CHROME"
            .to_owned(),
    )
}

fn extract_devtools_port(line: &str) -> Option<u16> {
    let idx = line.find("ws://127.0.0.1:")?;
    let rest = &line[idx + "ws://127.0.0.1:".len()..];
    let port_str = rest.split('/').next()?;
    port_str.parse::<u16>().ok()
}

pub async fn discover_page_ws_path(debug_port: u16) -> Result<String, String> {
    let body = http_get_local(debug_port, "/json/list").await?;
    let targets: Value = serde_json::from_str(&body)
        .map_err(|err| format!("failed to parse DevTools /json/list: {err}"))?;
    if let Some(arr) = targets.as_array() {
        for target in arr {
            if target.get("type").and_then(Value::as_str) == Some("page")
                && let Some(ws_url) = target.get("webSocketDebuggerUrl").and_then(Value::as_str)
                && let Some(path) = extract_ws_path(ws_url)
            {
                return Ok(path);
            }
        }
    }

    let created = http_local(debug_port, "PUT", "/json/new?about:blank").await?;
    let target: Value = serde_json::from_str(&created)
        .map_err(|err| format!("failed to parse DevTools /json/new: {err}"))?;
    let ws_url = target
        .get("webSocketDebuggerUrl")
        .and_then(Value::as_str)
        .ok_or_else(|| "DevTools target missing webSocketDebuggerUrl".to_owned())?;
    extract_ws_path(ws_url)
        .ok_or_else(|| format!("malformed DevTools webSocketDebuggerUrl: {ws_url}"))
}

fn extract_ws_path(ws_url: &str) -> Option<String> {
    let rest = ws_url.strip_prefix("ws://")?;
    let idx = rest.find('/')?;
    Some(rest[idx..].to_owned())
}

async fn http_get_local(port: u16, path: &str) -> Result<String, String> {
    http_local(port, "GET", path).await
}

async fn http_local(port: u16, method: &str, path: &str) -> Result<String, String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .map_err(|err| format!("failed to connect to DevTools on 127.0.0.1:{port}: {err}"))?;
    let req =
        format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream
        .write_all(req.as_bytes())
        .await
        .map_err(|err| format!("failed to send DevTools HTTP request: {err}"))?;
    stream
        .flush()
        .await
        .map_err(|err| format!("failed to flush DevTools HTTP request: {err}"))?;

    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    let status_n = reader
        .read_line(&mut status_line)
        .await
        .map_err(|err| format!("failed to read DevTools HTTP status: {err}"))?;
    if status_n == 0 {
        return Err("empty DevTools HTTP response".to_owned());
    }

    let mut content_length: Option<usize> = None;
    loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .await
            .map_err(|err| format!("failed to read DevTools HTTP header: {err}"))?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.trim_end_matches(['\r', '\n']).split_once(':')
            && k.trim().eq_ignore_ascii_case("content-length")
        {
            content_length = v.trim().parse::<usize>().ok();
        }
    }

    let mut body = Vec::new();
    if let Some(len) = content_length {
        body.resize(len, 0);
        reader
            .read_exact(&mut body)
            .await
            .map_err(|err| format!("failed to read DevTools HTTP body: {err}"))?;
    } else {
        reader
            .read_to_end(&mut body)
            .await
            .map_err(|err| format!("failed to read DevTools HTTP body: {err}"))?;
    }

    String::from_utf8(body).map_err(|err| format!("invalid UTF-8 in DevTools HTTP response: {err}"))
}

type PendingMap = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

#[derive(Debug)]
pub struct CdpClient {
    next_id: AtomicU64,
    writer: Arc<tokio::sync::Mutex<tokio::net::tcp::OwnedWriteHalf>>,
    pending: PendingMap,
    events: Arc<Mutex<Vec<CdpEvent>>>,
    event_notify: Arc<Notify>,
    closed: Arc<AtomicBool>,
}

impl CdpClient {
    pub async fn connect(port: u16, ws_path: &str, epoch: Instant) -> Result<Self, String> {
        let mut stream = TcpStream::connect(("127.0.0.1", port))
            .await
            .map_err(|err| format!("failed to connect to CDP WebSocket 127.0.0.1:{port}: {err}"))?;
        let _ = stream.set_nodelay(true);

        let key_bytes = make_ws_key_bytes();
        let ws_key = base64_encode(&key_bytes);
        let expected_accept = compute_ws_accept(&ws_key);

        let handshake = format!(
            "GET {ws_path} HTTP/1.1\r\n\
             Host: 127.0.0.1:{port}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {ws_key}\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        stream
            .write_all(handshake.as_bytes())
            .await
            .map_err(|err| format!("failed to write WebSocket handshake: {err}"))?;
        stream
            .flush()
            .await
            .map_err(|err| format!("failed to flush WebSocket handshake: {err}"))?;

        let mut reader = BufReader::new(stream);
        let mut status_line = String::new();
        reader
            .read_line(&mut status_line)
            .await
            .map_err(|err| format!("failed to read WebSocket handshake status: {err}"))?;
        if !status_line.contains("101") {
            return Err(format!(
                "CDP WebSocket upgrade rejected: {}",
                status_line.trim()
            ));
        }

        let mut accept_ok = false;
        loop {
            let mut line = String::new();
            let n = reader
                .read_line(&mut line)
                .await
                .map_err(|err| format!("failed to read WebSocket handshake header: {err}"))?;
            if n == 0 || line == "\r\n" || line == "\n" {
                break;
            }
            if let Some((k, v)) = line.trim_end_matches(['\r', '\n']).split_once(':')
                && k.trim().eq_ignore_ascii_case("sec-websocket-accept")
                && v.trim() == expected_accept
            {
                accept_ok = true;
            }
        }
        if !accept_ok {
            return Err("CDP WebSocket handshake Sec-WebSocket-Accept mismatch".to_owned());
        }

        let leftover = reader.buffer().to_vec();
        let stream = reader.into_inner();
        let (read_half, write_half) = stream.into_split();
        let writer = Arc::new(tokio::sync::Mutex::new(write_half));
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let events = Arc::new(Mutex::new(Vec::new()));
        let event_notify = Arc::new(Notify::new());
        let closed = Arc::new(AtomicBool::new(false));

        let reader_writer = Arc::clone(&writer);
        let reader_pending = Arc::clone(&pending);
        let reader_events = Arc::clone(&events);
        let reader_notify = Arc::clone(&event_notify);
        let reader_closed = Arc::clone(&closed);

        tokio::spawn(async move {
            let chained = tokio::io::AsyncReadExt::chain(std::io::Cursor::new(leftover), read_half);
            let mut rx = BufReader::new(chained);
            let mut frag_buf = Vec::new();
            let mut in_frag = false;

            loop {
                let Ok((fin, opcode, payload)) = read_ws_frame(&mut rx).await else {
                    break;
                };
                match opcode {
                    0x8 => break, // Close
                    0x9 => {
                        // Ping -> Pong
                        let mut guard = reader_writer.lock().await;
                        let _ = write_ws_frame(&mut *guard, 0xA, &payload).await;
                    }
                    0x1 | 0x2 => {
                        if fin {
                            dispatch_cdp_message(
                                &payload,
                                epoch,
                                &reader_pending,
                                &reader_events,
                                &reader_notify,
                            );
                        } else {
                            frag_buf.clear();
                            frag_buf.extend_from_slice(&payload);
                            in_frag = true;
                        }
                    }
                    0x0 if in_frag => {
                        frag_buf.extend_from_slice(&payload);
                        if fin {
                            in_frag = false;
                            dispatch_cdp_message(
                                &frag_buf,
                                epoch,
                                &reader_pending,
                                &reader_events,
                                &reader_notify,
                            );
                            frag_buf.clear();
                        }
                    }
                    _ => {}
                }
            }

            reader_closed.store(true, Ordering::Release);
            if let Ok(mut map) = reader_pending.lock() {
                for (_, tx) in map.drain() {
                    let _ = tx.send(Err("CDP WebSocket closed".to_owned()));
                }
            }
        });

        Ok(Self {
            next_id: AtomicU64::new(1),
            writer,
            pending,
            events,
            event_notify,
            closed,
        })
    }

    pub async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        if self.closed.load(Ordering::Acquire) {
            return Err(format!("CDP WebSocket closed before {method}"));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        if let Ok(mut map) = self.pending.lock() {
            map.insert(id, tx);
        }

        let payload = json!({
            "id": id,
            "method": method,
            "params": params,
        });
        let encoded = serde_json::to_vec(&payload)
            .map_err(|err| format!("failed to serialize CDP call {method}: {err}"))?;

        {
            let mut guard = self.writer.lock().await;
            write_ws_frame(&mut *guard, 0x1, &encoded)
                .await
                .map_err(|err| format!("failed to send CDP call {method}: {err}"))?;
        }

        match tokio::time::timeout(CDP_CALL_TIMEOUT, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(format!("CDP call {method} cancelled")),
            Err(_) => {
                if let Ok(mut map) = self.pending.lock() {
                    map.remove(&id);
                }
                Err(format!("CDP call {method} timed out"))
            }
        }
    }

    pub async fn eval_json(&self, expression: &str) -> Result<Value, String> {
        let res = self
            .call(
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": true,
                }),
            )
            .await?;
        if let Some(exc) = res.get("exceptionDetails") {
            let desc = exc
                .get("exception")
                .and_then(|e| e.get("description"))
                .and_then(Value::as_str)
                .or_else(|| exc.get("text").and_then(Value::as_str))
                .unwrap_or("JavaScript evaluation error");
            return Err(desc.to_owned());
        }
        Ok(res
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(Value::Null))
    }

    pub fn snapshot_events(&self) -> Vec<CdpEvent> {
        self.events.lock().map_or_default(|g| g.clone())
    }

    pub fn event_count(&self) -> usize {
        self.events.lock().map_or(0, |g| g.len())
    }

    pub async fn wait_for_event(
        &self,
        method: &str,
        since_index: usize,
        timeout: Duration,
    ) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if self.events.lock().is_ok_and(|g| {
                g.get(since_index..)
                    .is_some_and(|slice| slice.iter().any(|ev| ev.method == method))
            }) {
                return true;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let _ = tokio::time::timeout(
                remaining.min(Duration::from_millis(100)),
                self.event_notify.notified(),
            )
            .await;
        }
    }

    pub async fn capture_memory_snapshot(
        &self,
        ts_ms: f64,
        label: &str,
    ) -> Result<crate::inspect::record::MemorySnapshot, String> {
        let metrics = self.call("Performance.getMetrics", json!({})).await?;
        let mut js_heap_used = 0u64;
        let mut js_heap_total = 0u64;
        let mut dom_nodes = 0u64;
        let mut js_listeners = 0u64;
        if let Some(arr) = metrics.get("metrics").and_then(Value::as_array) {
            for item in arr {
                let name = item.get("name").and_then(Value::as_str).unwrap_or("");
                let val = item.get("value").and_then(Value::as_f64).unwrap_or(0.0);
                match name {
                    "JSHeapUsedSize" => js_heap_used = val as u64,
                    "JSHeapTotalSize" => js_heap_total = val as u64,
                    "Nodes" => dom_nodes = val as u64,
                    "JSEventListeners" => js_listeners = val as u64,
                    _ => {}
                }
            }
        }
        Ok(crate::inspect::record::MemorySnapshot {
            ts_ms,
            label: label.to_owned(),
            js_heap_used_bytes: js_heap_used,
            js_heap_total_bytes: js_heap_total,
            dom_nodes,
            js_event_listeners: js_listeners,
        })
    }

    pub async fn capture_screenshot(&self, path: &Path) -> Result<(), String> {
        let res = self
            .call("Page.captureScreenshot", json!({ "format": "png" }))
            .await?;
        let data = res
            .get("data")
            .and_then(Value::as_str)
            .ok_or_else(|| "Page.captureScreenshot returned no image data".to_owned())?;
        let png = base64_decode(data)?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|err| format!("failed to create {}: {err}", parent.display()))?;
        }
        fs::write(path, png)
            .map_err(|err| format!("failed to write screenshot {}: {err}", path.display()))
    }
}

fn dispatch_cdp_message(
    payload: &[u8],
    epoch: Instant,
    pending: &PendingMap,
    events: &Arc<Mutex<Vec<CdpEvent>>>,
    notify: &Arc<Notify>,
) {
    let Ok(val) = serde_json::from_slice::<Value>(payload) else {
        return;
    };
    if let Some(id) = val.get("id").and_then(Value::as_u64) {
        let tx = pending.lock().ok().and_then(|mut map| map.remove(&id));
        if let Some(tx) = tx {
            if let Some(err) = val.get("error") {
                let msg = err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("CDP protocol error")
                    .to_owned();
                let _ = tx.send(Err(msg));
            } else {
                let _ = tx.send(Ok(val.get("result").cloned().unwrap_or(Value::Null)));
            }
        }
        return;
    }

    if let Some(method) = val.get("method").and_then(Value::as_str) {
        let ts_ms = epoch.elapsed().as_secs_f64() * 1000.0;
        let params = val.get("params").cloned().unwrap_or(Value::Null);
        if let Ok(mut list) = events.lock() {
            list.push(CdpEvent {
                ts_ms,
                method: method.to_owned(),
                params,
            });
        }
        notify.notify_waiters();
    }
}

async fn read_ws_frame<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
) -> std::io::Result<(bool, u8, Vec<u8>)> {
    let mut header = [0u8; 2];
    reader.read_exact(&mut header).await?;
    let fin = (header[0] & 0x80) != 0;
    let opcode = header[0] & 0x0F;
    let masked = (header[1] & 0x80) != 0;
    let len_byte = header[1] & 0x7F;

    let payload_len: usize = match len_byte {
        0..=125 => usize::from(len_byte),
        126 => {
            let mut ext = [0u8; 2];
            reader.read_exact(&mut ext).await?;
            usize::from(u16::from_be_bytes(ext))
        }
        _ => {
            let mut ext = [0u8; 8];
            reader.read_exact(&mut ext).await?;
            u64::from_be_bytes(ext) as usize
        }
    };

    let mut mask = [0u8; 4];
    if masked {
        reader.read_exact(&mut mask).await?;
    }

    let mut payload = vec![0u8; payload_len];
    reader.read_exact(&mut payload).await?;
    if masked {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask[i & 3];
        }
    }

    Ok((fin, opcode, payload))
}

async fn write_ws_frame<W: tokio::io::AsyncWrite + Unpin>(
    writer: &mut W,
    opcode: u8,
    payload: &[u8],
) -> std::io::Result<()> {
    let mut header = Vec::with_capacity(14);
    header.push(0x80 | (opcode & 0x0F));
    let len = payload.len();
    if len < 126 {
        header.push(0x80 | (len as u8));
    } else if u16::try_from(len).is_ok() {
        header.push(0x80 | 0x7E);
        header.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        header.push(0x80 | 0x7F);
        header.extend_from_slice(&(len as u64).to_be_bytes());
    }

    let mask = make_mask_key();
    header.extend_from_slice(&mask);
    writer.write_all(&header).await?;

    let mut masked = Vec::with_capacity(len);
    for (i, &b) in payload.iter().enumerate() {
        masked.push(b ^ mask[i & 3]);
    }
    writer.write_all(&masked).await?;
    writer.flush().await
}

fn make_ws_key_bytes() -> [u8; 16] {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0x5EED_CAFE_u128, |d| d.as_nanos());
    let mut out = [0u8; 16];
    let bytes = nanos.to_le_bytes();
    out.copy_from_slice(&bytes);
    out[0] ^= (std::process::id() & 0xFF) as u8;
    out
}

fn make_mask_key() -> [u8; 4] {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0x1234_5678_u64, |d| d.as_nanos() as u64);
    (nanos as u32).to_le_bytes()
}

fn compute_ws_accept(ws_key: &str) -> String {
    const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
    let mut input = Vec::with_capacity(ws_key.len() + GUID.len());
    input.extend_from_slice(ws_key.as_bytes());
    input.extend_from_slice(GUID.as_bytes());
    let digest = sha1(&input);
    base64_encode(&digest)
}

/// Minimal safe-Rust SHA-1 strictly for RFC 6455 `Sec-WebSocket-Accept` verification.
#[allow(clippy::many_single_char_names)]
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];

    let bit_len = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999_u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1_u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC_u32),
                _ => (b ^ c ^ d, 0xCA62_C1D6_u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }

    let mut out = [0u8; 20];
    for (i, &word) in h.iter().enumerate() {
        out[i * 4..(i + 1) * 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity((input.len() * 3) / 4);
    let mut buf = 0u32;
    let mut bits = 0u32;
    for byte in input.bytes() {
        if byte.is_ascii_whitespace() || byte == b'=' {
            continue;
        }
        let val = match byte {
            b'A'..=b'Z' => u32::from(byte - b'A'),
            b'a'..=b'z' => u32::from(byte - b'a' + 26),
            b'0'..=b'9' => u32::from(byte - b'0' + 52),
            b'+' => 62,
            b'/' => 63,
            _ => return Err("invalid Base64 byte in screenshot payload".to_owned()),
        };
        buf = (buf << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Ok(out)
}
