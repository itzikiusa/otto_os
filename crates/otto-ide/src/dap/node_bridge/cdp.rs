//! RFC 6455 loopback WebSocket client and `node --inspect-brk=127.0.0.1:0` process spawner
//! for the built-in Node.js / V8 Inspector-to-DAP bridge.

use std::collections::VecDeque;
use std::io::{self, ErrorKind};
use std::time::Duration;

use otto_core::{Error, Result};
use otto_ssh::SshTunnel;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

use super::NodeInspectorBridgeSpec;
use crate::dap::wire;
use crate::dap::{spawn_target_process, ssh_tunnel_config, BridgeGuard};
use crate::types::{IdeSshSpec, IdeTargetKind, IdeTargetSpec};

const CDP_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_HANDSHAKE_LINES: usize = 64;
const MAX_HANDSHAKE_BYTES: usize = 64 * 1024;
const MAX_DISCOVER_BYTES: u64 = 1024 * 1024;

const MAX_PENDING_PONGS: usize = 16;

/// Event produced by cancel-safe [`InspectorWs::next_event`].
pub(super) enum CdpEvent {
    Json(Value),
    /// A WebSocket Ping arrived; its Pong payload is queued in `pending_pongs`
    /// and must be flushed outside `select!` via [`InspectorWs::flush_pongs`].
    Ping,
}

pub(super) struct InspectorWs {
    reader: BufReader<tokio::net::tcp::OwnedReadHalf>,
    writer: tokio::net::tcp::OwnedWriteHalf,
    /// Bytes read but not yet framed, and the fragments of the message being
    /// assembled: kept here so a cancelled [`Self::next_event`] loses nothing.
    rx: Vec<u8>,
    message: Vec<u8>,
    /// Queued Pong payloads buffered during cancel-safe reads so `next_event`
    /// never writes to `writer` inside `tokio::select!`.
    pending_pongs: VecDeque<Vec<u8>>,
}

impl InspectorWs {
    pub async fn connect(port: u16, ws_path: &str) -> Result<Self> {
        Self::connect_with_timeout(port, ws_path, CDP_HANDSHAKE_TIMEOUT).await
    }

    pub(super) async fn connect_with_timeout(
        port: u16,
        ws_path: &str,
        timeout: Duration,
    ) -> Result<Self> {
        let work = async {
            let stream = TcpStream::connect(("127.0.0.1", port)).await.map_err(|e| {
                Error::Upstream(format!("connect V8 inspector 127.0.0.1:{port}: {e}"))
            })?;
            let _ = stream.set_nodelay(true);
            let (read_half, mut writer) = stream.into_split();
            let mut reader = BufReader::new(read_half);
            let req = format!(
                "GET {ws_path} HTTP/1.1\r\n\
                 Host: 127.0.0.1:{port}\r\n\
                 Upgrade: websocket\r\n\
                 Connection: Upgrade\r\n\
                 Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
                 Sec-WebSocket-Version: 13\r\n\r\n"
            );
            writer
                .write_all(req.as_bytes())
                .await
                .map_err(|e| Error::Upstream(format!("inspector handshake write: {e}")))?;
            writer
                .flush()
                .await
                .map_err(|e| Error::Upstream(format!("inspector handshake flush: {e}")))?;

            let mut status_ok = false;
            let mut total_bytes = 0usize;
            for _ in 0..MAX_HANDSHAKE_LINES {
                let mut line = String::new();
                let n = (&mut reader)
                    .take((MAX_HANDSHAKE_BYTES.saturating_sub(total_bytes) + 1) as u64)
                    .read_line(&mut line)
                    .await
                    .map_err(|e| Error::Upstream(format!("inspector handshake read: {e}")))?;
                if n == 0 {
                    return Err(Error::Upstream("V8 inspector closed before upgrade".into()));
                }
                total_bytes += n;
                if total_bytes > MAX_HANDSHAKE_BYTES {
                    return Err(Error::Upstream(
                        "V8 inspector handshake response exceeded size cap".into(),
                    ));
                }
                if line.starts_with("HTTP/1.1 101") || line.starts_with("HTTP/1.0 101") {
                    status_ok = true;
                }
                if line == "\r\n" || line == "\n" {
                    if !status_ok {
                        return Err(Error::Upstream(
                            "V8 inspector rejected WebSocket upgrade".into(),
                        ));
                    }
                    return Ok(Self {
                        reader,
                        writer,
                        rx: Vec::new(),
                        message: Vec::new(),
                        pending_pongs: VecDeque::new(),
                    });
                }
            }
            Err(Error::Upstream(
                "V8 inspector handshake exceeded header line limit".into(),
            ))
        };
        tokio::time::timeout(timeout, work)
            .await
            .map_err(|_| Error::Upstream("V8 inspector handshake timed out".into()))?
    }

    pub async fn flush_pongs(&mut self) -> io::Result<()> {
        while let Some(payload) = self.pending_pongs.pop_front() {
            Self::write_masked_frame(&mut self.writer, 0x8a, &payload).await?;
        }
        Ok(())
    }

    pub async fn send_json(&mut self, val: &Value) -> io::Result<()> {
        self.flush_pongs().await?;
        let payload = serde_json::to_vec(val)
            .map_err(|e| io::Error::new(ErrorKind::InvalidData, e.to_string()))?;
        Self::write_masked_frame(&mut self.writer, 0x81, &payload).await
    }

    async fn write_masked_frame(
        writer: &mut tokio::net::tcp::OwnedWriteHalf,
        first_byte: u8,
        payload: &[u8],
    ) -> io::Result<()> {
        let mask: [u8; 4] = [0x37, 0xfa, 0x21, 0x3d];
        let mut header = Vec::with_capacity(14);
        header.push(first_byte);
        let len = payload.len();
        if len < 126 {
            header.push(0x80 | (len as u8));
        } else if len <= 65535 {
            header.push(0x80 | 126);
            header.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            header.push(0x80 | 127);
            header.extend_from_slice(&(len as u64).to_be_bytes());
        }
        header.extend_from_slice(&mask);
        let masked: Vec<u8> = payload
            .iter()
            .enumerate()
            .map(|(i, b)| b ^ mask[i & 3])
            .collect();
        writer.write_all(&header).await?;
        writer.write_all(&masked).await?;
        writer.flush().await
    }

    /// Next CDP event, `None` once the inspector closes. Strictly cancel-safe:
    /// only awaits `reader.read_buf` and never writes to `writer` (WebSocket
    /// Pings are queued into `pending_pongs` and flushed outside `select!`).
    pub async fn next_event(&mut self) -> io::Result<Option<CdpEvent>> {
        loop {
            while let Some((fin, opcode, payload)) = self.take_frame()? {
                match opcode {
                    0x8 => return Ok(None),
                    0x9 => {
                        if self.pending_pongs.len() >= MAX_PENDING_PONGS {
                            self.pending_pongs.pop_front();
                        }
                        self.pending_pongs.push_back(payload);
                        return Ok(Some(CdpEvent::Ping));
                    }
                    0x0 | 0x1 => {
                        if self.message.len().saturating_add(payload.len())
                            > wire::MAX_MESSAGE_BYTES
                        {
                            self.message.clear();
                            return Err(io::Error::new(
                                ErrorKind::InvalidData,
                                "V8 inspector fragmented message exceeds 16 MiB",
                            ));
                        }
                        self.message.extend_from_slice(&payload);
                        if fin {
                            let msg = std::mem::take(&mut self.message);
                            return serde_json::from_slice(&msg)
                                .map(|v| Some(CdpEvent::Json(v)))
                                .map_err(|e| {
                                    io::Error::new(ErrorKind::InvalidData, format!("cdp json: {e}"))
                                });
                        }
                    }
                    _ => {}
                }
            }
            // `read_buf` is cancel-safe: no bytes are consumed unless it returns.
            if !matches!(self.reader.read_buf(&mut self.rx).await, Ok(n) if n > 0) {
                return Ok(None);
            }
        }
    }

    /// Next CDP JSON message, buffering any incoming Pings without writing to
    /// `writer` so `next_json` remains cancel-safe inside `select!`.
    #[cfg(test)]
    pub async fn next_json(&mut self) -> io::Result<Option<Value>> {
        loop {
            match self.next_event().await? {
                Some(CdpEvent::Json(v)) => return Ok(Some(v)),
                Some(CdpEvent::Ping) => continue,
                None => return Ok(None),
            }
        }
    }

    /// Pops one complete frame `(fin, opcode, unmasked payload)` off `rx`.
    fn take_frame(&mut self) -> io::Result<Option<(bool, u8, Vec<u8>)>> {
        let b = &self.rx;
        if b.len() < 2 {
            return Ok(None);
        }
        let (mut len, mut at) = ((b[1] & 0x7f) as usize, 2);
        if len == 126 {
            if b.len() < 4 {
                return Ok(None);
            }
            (len, at) = (u16::from_be_bytes([b[2], b[3]]) as usize, 4);
        } else if len == 127 {
            if b.len() < 10 {
                return Ok(None);
            }
            let ext = u64::from_be_bytes([b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9]]);
            (len, at) = (usize::try_from(ext).unwrap_or(usize::MAX), 10);
        }
        if len > wire::MAX_MESSAGE_BYTES {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "V8 inspector frame exceeds 16 MiB",
            ));
        }
        let mask_at = at;
        if b[1] & 0x80 != 0 {
            at += 4;
        }
        if b.len() < at + len {
            return Ok(None);
        }
        let mut payload = b[at..at + len].to_vec();
        if at > mask_at {
            for (i, byte) in payload.iter_mut().enumerate() {
                *byte ^= b[mask_at + (i & 3)];
            }
        }
        let (fin, opcode) = (b[0] & 0x80 != 0, b[0] & 0x0f);
        self.rx.drain(..at + len);
        Ok(Some((fin, opcode, payload)))
    }
}

pub(super) async fn discover_attach_ws_path(
    port: u16,
    requested_url: Option<&str>,
) -> Result<String> {
    discover_attach_ws_path_for(port, requested_url, CDP_HANDSHAKE_TIMEOUT).await
}

#[cfg(test)]
pub(super) async fn discover_attach_ws_path_with_timeout(
    port: u16,
    timeout: Duration,
) -> Result<String> {
    discover_attach_ws_path_for(port, None, timeout).await
}

async fn discover_attach_ws_path_for(
    port: u16,
    requested_url: Option<&str>,
    timeout: Duration,
) -> Result<String> {
    let raw = tokio::time::timeout(timeout, async {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.map_err(|e| {
            Error::Upstream(format!("connect Node inspector 127.0.0.1:{port}: {e}"))
        })?;
        let req = format!(
            "GET /json/list HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        );
        stream
            .write_all(req.as_bytes())
            .await
            .map_err(|e| Error::Upstream(format!("query /json/list: {e}")))?;
        let mut raw = Vec::new();
        let mut chunk = [0u8; 8192];
        // Node 26 keeps the connection open after its answer: stop at Content-Length.
        while !http_response_complete(&raw) {
            let n = stream
                .read(&mut chunk)
                .await
                .map_err(|e| Error::Upstream(format!("read /json/list: {e}")))?;
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&chunk[..n]);
            if raw.len() as u64 > MAX_DISCOVER_BYTES {
                return Err(Error::Upstream(
                    "Node inspector /json/list response exceeded 1 MiB cap".into(),
                ));
            }
        }
        Ok(raw)
    })
    .await
    .map_err(|_| Error::Upstream("Node inspector /json/list timed out".into()))??;
    let text = String::from_utf8_lossy(&raw);
    let body = text
        .split_once("\r\n\r\n")
        .map(|(_, b)| b)
        .unwrap_or(text.as_ref());
    let arr: Value = serde_json::from_str(body.trim())
        .map_err(|e| Error::Upstream(format!("parse /json/list: {e}")))?;
    let ws_url = select_cdp_target_ws_url_for(&arr, requested_url).ok_or_else(|| {
        if let Some(u) = requested_url {
            Error::NotFound(format!("No open browser tab matched requested URL '{u}'"))
        } else {
            Error::Upstream("Node/Browser inspector returned no debuggable target".into())
        }
    })?;
    extract_ws_port_and_path(&ws_url)
        .map(|(_, path)| path)
        .ok_or_else(|| Error::Upstream(format!("invalid webSocketDebuggerUrl '{ws_url}'")))
}

/// Pick the best debuggable WebSocket URL from a CDP `/json/list` payload:
/// when `requested_url` is provided (BUG-28), match only a `"page"` target whose URL
/// matches `requested_url` (normalized trailing slash); otherwise prefer `"node"`,
/// else a web `"page"` target (skipping `devtools://` and `chrome-extension://`).
pub(crate) fn select_cdp_target_ws_url_for(
    arr: &Value,
    requested_url: Option<&str>,
) -> Option<String> {
    let items = arr.as_array()?;
    let ws_of = |item: &Value| -> Option<String> {
        item.get("webSocketDebuggerUrl")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(String::from)
    };
    if let Some(req_url) = requested_url.map(str::trim).filter(|s| !s.is_empty()) {
        let norm_req = req_url.trim_end_matches('/');
        let is_page = |i: &&Value| i.get("type").and_then(Value::as_str) == Some("page");
        // Pass 1 (BUG-28): prefer an exact normalized URL match over descendants/query variants.
        if let Some(ws) = items
            .iter()
            .filter(is_page)
            .find(|i| {
                i.get("url")
                    .and_then(Value::as_str)
                    .is_some_and(|u| u.trim_end_matches('/') == norm_req)
            })
            .and_then(ws_of)
        {
            return Some(ws);
        }
        // Pass 2: same-app descendant or query/fragment variant if no exact match is open.
        return items
            .iter()
            .filter(is_page)
            .find(|i| {
                i.get("url").and_then(Value::as_str).is_some_and(|u| {
                    let norm_u = u.trim_end_matches('/');
                    norm_u.starts_with(&format!("{norm_req}/"))
                        || norm_u.starts_with(&format!("{norm_req}?"))
                        || norm_u.starts_with(&format!("{norm_req}#"))
                })
            })
            .and_then(ws_of);
    }
    if let Some(ws) = items
        .iter()
        .find(|i| i.get("type").and_then(Value::as_str) == Some("node"))
        .and_then(ws_of)
    {
        return Some(ws);
    }
    if let Some(ws) = items
        .iter()
        .find(|i| {
            i.get("type").and_then(Value::as_str) == Some("page")
                && i.get("url").and_then(Value::as_str).is_some_and(|u| {
                    (u.starts_with("http://") || u.starts_with("https://"))
                        && !u.starts_with("devtools://")
                        && !u.starts_with("chrome-extension://")
                })
        })
        .and_then(ws_of)
    {
        return Some(ws);
    }
    items.iter().find_map(ws_of)
}

#[cfg(test)]
pub(crate) fn select_cdp_target_ws_url(arr: &Value) -> Option<String> {
    select_cdp_target_ws_url_for(arr, None)
}

pub(super) fn extract_ws_port_and_path(line: &str) -> Option<(u16, String)> {
    let idx = line.find("ws://")?;
    let rest = &line[idx + 5..];
    let token = rest.split_whitespace().next()?;
    let (host_port, path_part) = match token.split_once('/') {
        Some((hp, p)) => (hp, format!("/{p}")),
        None => (token, "/".to_string()),
    };
    let port: u16 = host_port.rsplit_once(':')?.1.parse().ok()?;
    Some((port, path_part))
}

pub(super) async fn maybe_tunnel_port(
    target: &IdeTargetSpec,
    ssh: Option<&IdeSshSpec>,
    guard: &BridgeGuard,
    remote_port: u16,
) -> Result<u16> {
    if target.kind == IdeTargetKind::Ssh {
        let ssh_spec = ssh.ok_or_else(|| Error::Invalid("missing SSH spec".into()))?;
        let tunnel =
            SshTunnel::open(&ssh_tunnel_config(ssh_spec)?, "127.0.0.1", remote_port).await?;
        let lp = tunnel.local_port();
        guard.push_tunnel(tunnel);
        Ok(lp)
    } else {
        Ok(remote_port)
    }
}

pub(super) async fn spawn_inspected_node(
    target: &IdeTargetSpec,
    ssh: Option<&IdeSshSpec>,
    spec: &NodeInspectorBridgeSpec,
    guard: &BridgeGuard,
    out_tx: &mpsc::UnboundedSender<(String, String)>,
) -> Result<(u16, String)> {
    // A runner that opens the inspector in its own worker (vitest `--inspect-brk`) gets none
    // here: the bridge attaches to the worker's endpoint instead.
    let runner_inspects = spec.args.iter().any(|a| a.starts_with("--inspect-brk"));
    let mut argv = Vec::new();
    if !runner_inspects {
        argv.push("--inspect-brk=127.0.0.1:0".to_string());
    }
    argv.extend(spec.node_flags.clone());
    argv.push(spec.program.clone());
    argv.extend(spec.args.clone());

    let mut child =
        spawn_target_process(target, ssh, &spec.node_bin, &argv, &spec.cwd, &spec.env).await?;
    let stdout = child.stdout.take();
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| Error::Internal("missing node stderr pipe".into()))?;

    if let Some(out) = stdout {
        let tx = out_tx.clone();
        crate::line_reader::spawn_line_drain(
            out,
            crate::line_reader::MAX_OUTPUT_LINE_BYTES,
            move |line| {
                let _ = tx.send(("stdout".into(), format!("{line}\n")));
            },
        );
    }

    let mut err_lines =
        crate::line_reader::LossyLines::new(stderr, crate::line_reader::MAX_OUTPUT_LINE_BYTES);
    let mut found: Option<(u16, String)> = None;
    let mut boot_err = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_secs(3), err_lines.next_line()).await {
            Ok(Some(line)) => {
                if let Some(parsed) = extract_ws_port_and_path(&line) {
                    found = Some(parsed);
                    break;
                }
                if boot_err.len() < 4096 {
                    boot_err.push_str(&line);
                    boot_err.push('\n');
                }
            }
            Ok(None) => break,
            Err(_) => {}
        }
    }
    let Some(res) = found else {
        let _ = child.start_kill();
        return Err(Error::Upstream(format!(
            "node --inspect-brk did not expose inspector endpoint: {}",
            boot_err.trim()
        )));
    };

    let tx_err = out_tx.clone();
    tokio::spawn(async move {
        while let Some(line) = err_lines.next_line().await {
            if !line.starts_with("Debugger listening on ")
                && !line.starts_with("For help, see: https://nodejs.org")
                && !line.starts_with("Debugger attached.")
                && !line.starts_with("Waiting for the debugger to disconnect")
            {
                let _ = tx_err.send(("stderr".into(), format!("{line}\n")));
            }
        }
    });

    guard.push_child(child);
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    /// The bridge polls `next_json` inside `select!`, so a frame that arrives in two
    /// TCP reads must survive the read being cancelled between them.
    #[tokio::test]
    async fn next_json_survives_cancellation_mid_frame() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (go_tx, go_rx) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req = BufReader::new(&mut sock);
            let mut line = String::new();
            while req.read_line(&mut line).await.unwrap() > 0 && line != "\r\n" {
                line.clear();
            }
            sock.write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
                .await
                .unwrap();
            let payload = br#"{"method":"Debugger.paused","params":{}}"#;
            let mut frame = vec![0x81, payload.len() as u8];
            frame.extend_from_slice(payload);
            sock.write_all(&frame[..10]).await.unwrap();
            go_rx.await.unwrap();
            sock.write_all(&frame[10..]).await.unwrap();
            sock
        });

        let mut ws = InspectorWs::connect(port, "/x").await.unwrap();
        tokio::select! {
            got = ws.next_json() => panic!("half a frame must not parse: {got:?}"),
            _ = tokio::time::sleep(Duration::from_millis(100)) => {}
        }
        go_tx.send(()).unwrap();
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next_json())
            .await
            .expect("frame completed after the cancelled read")
            .unwrap()
            .unwrap();
        assert_eq!(msg["method"], "Debugger.paused");
        drop(server);
    }

    #[tokio::test]
    async fn connect_and_discover_time_out_on_silent_peer() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let _hold = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((sock, _)) = listener.accept().await {
                held.push(sock);
            }
        });
        let err = InspectorWs::connect_with_timeout(port, "/x", Duration::from_millis(120))
            .await
            .err()
            .expect("silent handshake must time out");
        assert!(err.to_string().contains("timed out"), "unexpected: {err}");

        let err2 = discover_attach_ws_path_with_timeout(port, Duration::from_millis(120))
            .await
            .unwrap_err();
        assert!(err2.to_string().contains("timed out"), "unexpected: {err2}");
    }

    #[tokio::test]
    async fn next_json_rejects_accumulated_fragments_over_cap() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req = BufReader::new(&mut sock);
            let mut line = String::new();
            while req.read_line(&mut line).await.unwrap() > 0 && line != "\r\n" {
                line.clear();
            }
            sock.write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
                .await
                .unwrap();
            // Send three 6 MiB non-final fragments (each < 16 MiB, total 18 MiB > 16 MiB).
            let chunk = vec![b'a'; 6 * 1024 * 1024];
            for i in 0..3 {
                let first = if i == 0 { 0x01u8 } else { 0x00u8 };
                let mut hdr = vec![first, 127];
                hdr.extend_from_slice(&(chunk.len() as u64).to_be_bytes());
                if sock.write_all(&hdr).await.is_err() || sock.write_all(&chunk).await.is_err() {
                    break;
                }
            }
            sock
        });

        let mut ws = InspectorWs::connect(port, "/x").await.unwrap();
        let err = tokio::time::timeout(Duration::from_secs(5), ws.next_json())
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidData);
        assert!(
            err.to_string().contains("exceeds 16 MiB"),
            "unexpected err: {err}"
        );
        drop(server);
    }

    #[tokio::test]
    async fn ping_buffered_in_cancel_safe_read_flushes_cleanly_before_outbound_json() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req = BufReader::new(&mut sock);
            let mut line = String::new();
            while req.read_line(&mut line).await.unwrap() > 0 && line != "\r\n" {
                line.clear();
            }
            sock.write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
                .await
                .unwrap();
            // Send a Ping frame (`0x89`) with payload "hi".
            sock.write_all(&[0x89, 2, b'h', b'i']).await.unwrap();
            // Read back the client's Pong (`0x8a`) + outbound JSON text frame (`0x81`).
            async fn read_masked_frame(sock: &mut TcpStream) -> (u8, Vec<u8>) {
                let mut hdr = [0u8; 2];
                sock.read_exact(&mut hdr).await.unwrap();
                let opcode = hdr[0] & 0x0f;
                assert_ne!(hdr[1] & 0x80, 0, "client frames must be masked");
                let len = (hdr[1] & 0x7f) as usize;
                let mut mask = [0u8; 4];
                sock.read_exact(&mut mask).await.unwrap();
                let mut data = vec![0u8; len];
                sock.read_exact(&mut data).await.unwrap();
                for (i, b) in data.iter_mut().enumerate() {
                    *b ^= mask[i & 3];
                }
                (opcode, data)
            }
            let pong = read_masked_frame(&mut sock).await;
            let text = read_masked_frame(&mut sock).await;
            (pong, text)
        });

        let mut ws = InspectorWs::connect(port, "/x").await.unwrap();
        // Cancel `next_json` after the Ping arrives (no JSON frame follows yet).
        tokio::select! {
            got = ws.next_json() => panic!("ping alone must not yield JSON: {got:?}"),
            _ = tokio::time::sleep(Duration::from_millis(80)) => {}
        }
        // Flushing outbound JSON must flush the buffered Pong first, cleanly framed.
        ws.send_json(&serde_json::json!({"id": 1, "method": "Debugger.resume"}))
            .await
            .unwrap();
        let ((pong_op, pong_body), (text_op, text_body)) = server.await.unwrap();
        assert_eq!(pong_op, 0x0a);
        assert_eq!(pong_body, b"hi");
        assert_eq!(text_op, 0x01);
        let parsed: Value = serde_json::from_slice(&text_body).unwrap();
        assert_eq!(parsed["method"], "Debugger.resume");
    }
}

/// The headers are in and the body has its `Content-Length`.
fn http_response_complete(raw: &[u8]) -> bool {
    let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return false;
    };
    let head = String::from_utf8_lossy(&raw[..end]);
    head.lines()
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.trim().parse::<usize>().ok())
        .is_some_and(|len| raw.len() >= end + 4 + len)
}

#[cfg(test)]
mod discover_tests {
    use super::*;

    /// Node 26's inspector answers `/json/list` and leaves the socket open.
    #[tokio::test]
    async fn json_list_is_read_by_content_length_when_the_inspector_keeps_the_socket_open() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf).await;
            let body = format!(
                "[{{\"type\":\"node\",\"webSocketDebuggerUrl\":\"ws://127.0.0.1:{port}/abc\"}}]"
            );
            let resp = format!(
                "HTTP/1.0 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            s.write_all(resp.as_bytes()).await.unwrap();
            tokio::time::sleep(Duration::from_secs(30)).await;
        });
        let path = discover_attach_ws_path_with_timeout(port, Duration::from_secs(3))
            .await
            .unwrap();
        assert_eq!(path, "/abc");
    }
}
