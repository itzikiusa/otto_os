//! The part of STOMP 1.2 (and 1.1) a sender needs: frames, sign-in, one SEND
//! at a time with a receipt. Kept here instead of a crate: the published
//! clients own their socket, so they can't use an address the network guard
//! picked, a tunnel, or this connection's TLS, and none ties a receipt or an
//! ERROR to the message it is about.

use otto_core::{Error, Result};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::reason;
use crate::resolve::Outgoing;
use crate::types::{DestinationKind, JmsType, MessageTarget};

/// The largest frame read from a broker; answers to a sender are small.
const FRAME_MAX: usize = 1024 * 1024;

/// Headers of a SEND frame that mean something to STOMP or the broker: a
/// property of the same name would change the message instead of describing it.
const RESERVED: &[&str] = &[
    "destination",
    "destination-type",
    "content-length",
    "receipt",
    "transaction",
    "persistent",
    "priority",
    "expires",
    "timestamp",
    "correlation-id",
    "reply-to",
    "type",
    "message-id",
    "amq-msg-type",
    "transformation",
    "login",
    "passcode",
];

/// A stream that carries STOMP.
pub trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub command: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Frame {
    pub fn new(command: &str) -> Self {
        Self {
            command: command.into(),
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    pub fn with(mut self, key: &str, value: impl Into<String>) -> Self {
        self.headers.push((key.into(), value.into()));
        self
    }

    /// The first value wins, as the protocol says.
    pub fn header(&self, key: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    pub fn encode(&self) -> Vec<u8> {
        // CONNECT and CONNECTED are never escaped, for STOMP 1.0's sake.
        let raw = matches!(self.command.as_str(), "CONNECT" | "CONNECTED");
        let mut out = Vec::with_capacity(self.body.len() + 256);
        out.extend_from_slice(self.command.as_bytes());
        out.push(b'\n');
        for (key, value) in &self.headers {
            if raw {
                out.extend_from_slice(key.as_bytes());
                out.push(b':');
                out.extend_from_slice(value.as_bytes());
            } else {
                out.extend_from_slice(escape(key).as_bytes());
                out.push(b':');
                out.extend_from_slice(escape(value).as_bytes());
            }
            out.push(b'\n');
        }
        out.push(b'\n');
        out.extend_from_slice(&self.body);
        out.push(0);
        out
    }

    /// The first whole frame of `buf` and how many bytes it took; `None` when
    /// more has to arrive.
    pub fn decode(buf: &[u8]) -> Result<Option<(Frame, usize)>> {
        // Line ends between frames are heartbeats.
        let start = buf
            .iter()
            .position(|b| !matches!(b, b'\n' | b'\r'))
            .unwrap_or(buf.len());
        let mut headers = Vec::new();
        let mut command: Option<String> = None;
        let mut at = start;
        loop {
            let Some(end) = buf[at..].iter().position(|b| *b == b'\n') else {
                return Ok(None);
            };
            let line = &buf[at..at + end];
            let line = match line {
                [head @ .., b'\r'] => head,
                whole => whole,
            };
            at += end + 1;
            let line = std::str::from_utf8(line)
                .map_err(|_| Error::Upstream("the broker's answer is not STOMP".into()))?;
            match &command {
                None => command = Some(line.to_string()),
                Some(_) if line.is_empty() => break,
                Some(name) => {
                    let (key, value) = line.split_once(':').ok_or_else(|| {
                        Error::Upstream("the broker's answer is not STOMP".into())
                    })?;
                    headers.push(if name == "CONNECTED" {
                        (key.to_string(), value.to_string())
                    } else {
                        (unescape(key), unescape(value))
                    });
                }
            }
        }
        let mut frame = Frame {
            command: command.unwrap_or_default(),
            headers,
            body: Vec::new(),
        };
        let length = frame
            .header("content-length")
            .and_then(|v| v.trim().parse::<usize>().ok());
        let end = match length {
            Some(length) if length > FRAME_MAX => {
                return Err(Error::Upstream("the broker's answer is too long".into()))
            }
            Some(length) => {
                if buf.len() <= at + length {
                    return Ok(None);
                }
                at + length
            }
            None => match buf[at..].iter().position(|b| *b == 0) {
                Some(end) => at + end,
                None => return Ok(None),
            },
        };
        frame.body = buf[at..end].to_vec();
        Ok(Some((frame, end + 1)))
    }
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            ':' => out.push_str("\\c"),
            c => out.push(c),
        }
    }
    out
}

fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('c') => out.push(':'),
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

/// Refuse properties that would be read as something else.
pub fn check_properties(m: &Outgoing) -> Result<()> {
    for field in m.headers() {
        if RESERVED.contains(&field.key.to_ascii_lowercase().as_str()) {
            return Err(Error::Invalid(format!(
                "'{}' is a STOMP header, not a property: use its own field",
                field.key
            )));
        }
        if field.key.chars().any(char::is_control) || field.value.contains('\0') {
            return Err(Error::Invalid(format!(
                "the property '{}' holds a control character",
                field.key.escape_debug()
            )));
        }
    }
    Ok(())
}

/// The SEND frame of `m`. Both ActiveMQ families give JMS consumers a
/// BytesMessage when the frame says its length and a TextMessage when it does
/// not, so the length is left out on purpose for text.
pub fn send_frame(m: &Outgoing, artemis: bool, receipt: &str, now_ms: i64) -> Result<Frame> {
    let MessageTarget::Activemq {
        destination_kind,
        destination,
        ..
    } = &m.settings.target
    else {
        return Err(Error::Internal("not an ActiveMQ message".into()));
    };
    let mut frame = Frame::new("SEND");
    let topic = *destination_kind == DestinationKind::Topic;
    let prefix = if topic { "/topic/" } else { "/queue/" };
    let name = destination.strip_prefix(prefix).unwrap_or(destination);
    // Classic reads the kind from the prefix; Artemis takes the address as it
    // is and the kind from its own header.
    frame = if artemis {
        frame.with("destination", name).with(
            "destination-type",
            if topic { "MULTICAST" } else { "ANYCAST" },
        )
    } else {
        frame.with("destination", format!("{prefix}{name}"))
    };
    let s = &m.settings;
    frame = frame
        .with("receipt", receipt)
        .with("persistent", s.persistent.to_string());
    if let Some(priority) = s.priority {
        frame = frame.with("priority", priority.to_string());
    }
    if let Some(ttl) = s.ttl_ms.filter(|ttl| *ttl > 0) {
        let ttl = i64::try_from(ttl).unwrap_or(i64::MAX);
        frame = frame.with("expires", now_ms.saturating_add(ttl).to_string());
    }
    for (key, value) in [
        ("correlation-id", &s.correlation_id),
        ("reply-to", &s.reply_to),
        ("type", &s.message_type),
    ] {
        if !value.is_empty() {
            frame = frame.with(key, value.as_str());
        }
    }
    for field in m.headers() {
        frame = frame.with(&field.key, field.value.as_str());
    }
    if s.jms_type == JmsType::Bytes {
        frame = frame.with("content-length", m.body.len().to_string());
    }
    frame.body = m.body.clone();
    Ok(frame)
}

/// How a SEND ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Answer {
    Receipt,
    /// The broker's ERROR; it closes the connection after one.
    Refused(String),
    /// The connection ended or broke after the frame was (partly) written.
    Lost(String),
}

pub struct Client {
    io: Box<dyn Io>,
    buf: Vec<u8>,
}

impl Client {
    pub fn new(io: impl Io + 'static) -> Self {
        Self {
            io: Box::new(io),
            buf: Vec::new(),
        }
    }

    async fn write(&mut self, frame: &Frame) -> std::io::Result<()> {
        self.io.write_all(&frame.encode()).await?;
        self.io.flush().await
    }

    /// The next frame; `Ok(None)` when the broker closed the connection.
    async fn read(&mut self) -> Result<Option<Frame>> {
        loop {
            if let Some((frame, used)) = Frame::decode(&self.buf)? {
                self.buf.drain(..used);
                return Ok(Some(frame));
            }
            if self.buf.len() > FRAME_MAX {
                return Err(Error::Upstream("the broker's answer is too long".into()));
            }
            let mut chunk = [0u8; 8 * 1024];
            let n = self
                .io
                .read(&mut chunk)
                .await
                .map_err(|e| Error::Upstream(format!("connection to the broker broke: {e}")))?;
            if n == 0 {
                return Ok(None);
            }
            self.buf.extend_from_slice(&chunk[..n]);
        }
    }

    /// Sign in. Nothing has been sent when this fails.
    pub async fn connect(&mut self, vhost: &str, login: &str, passcode: &str) -> Result<()> {
        if [vhost, login, passcode]
            .iter()
            .any(|v| v.chars().any(char::is_control))
        {
            return Err(Error::Invalid(
                "the user, password or virtual host holds a control character".into(),
            ));
        }
        let mut frame = Frame::new("CONNECT")
            .with("accept-version", "1.1,1.2")
            .with("host", vhost)
            .with("heart-beat", "0,0");
        if !login.is_empty() {
            frame = frame.with("login", login).with("passcode", passcode);
        }
        self.write(&frame)
            .await
            .map_err(|e| Error::Upstream(format!("connection to the broker broke: {e}")))?;
        match self.read().await? {
            Some(answer) if answer.command == "CONNECTED" => match answer.header("version") {
                Some("1.1" | "1.2") => Ok(()),
                other => Err(Error::Upstream(format!(
                    "the broker speaks STOMP {}, Otto needs 1.1 or 1.2",
                    other.unwrap_or("1.0")
                ))),
            },
            Some(answer) if answer.command == "ERROR" => Err(Error::Upstream(format!(
                "the broker refused the sign-in: {}",
                error_text(&answer)
            ))),
            Some(_) => Err(Error::Upstream("the broker's answer is not STOMP".into())),
            None => Err(Error::Upstream(
                "the broker closed the connection at sign-in: check that this is its STOMP port \
                 and whether it expects TLS"
                    .into(),
            )),
        }
    }

    /// Send one frame that asks for `receipt` and wait for the answer to it.
    pub async fn send(&mut self, frame: &Frame, receipt: &str) -> Answer {
        if let Err(e) = self.write(frame).await {
            // A refusal may be the reason the broker closed on us.
            return match self.read().await {
                Ok(Some(answer)) if answer.command == "ERROR" => {
                    Answer::Refused(error_text(&answer))
                }
                _ => Answer::Lost(format!("the connection broke while sending: {e}")),
            };
        }
        loop {
            match self.read().await {
                Ok(Some(answer)) => match answer.command.as_str() {
                    "RECEIPT" if answer.header("receipt-id") == Some(receipt) => {
                        return Answer::Receipt
                    }
                    "ERROR" => return Answer::Refused(error_text(&answer)),
                    _ => {}
                },
                Ok(None) => {
                    return Answer::Lost(
                        "the broker closed the connection without a receipt".into(),
                    )
                }
                Err(e) => return Answer::Lost(reason(&e)),
            }
        }
    }

    /// Leave politely; whatever was sent already has its receipt.
    pub async fn disconnect(mut self) {
        let _ = self
            .write(&Frame::new("DISCONNECT").with("receipt", "bye"))
            .await;
        let _ = self.io.shutdown().await;
    }
}

/// The broker's reason: its `message` header, else the first line of the body
/// (the rest is a Java stack trace).
fn error_text(frame: &Frame) -> String {
    let body = String::from_utf8_lossy(&frame.body);
    let text = frame
        .header("message")
        .filter(|m| !m.trim().is_empty())
        .unwrap_or_else(|| body.lines().next().unwrap_or(""));
    let mut text: String = text.trim().chars().take(500).collect();
    if text.is_empty() {
        text = "no reason given".into();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resolve::resolve;
    use crate::types::MessageSettings;
    use serde_json::{json, Map, Value};

    fn outgoing(extra: Value) -> Result<Outgoing> {
        let mut base = json!({
            "target": {"kind": "activemq", "connection_id": "c", "destination": "orders"},
            "body_format": "text"
        });
        base.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let settings: MessageSettings = serde_json::from_value(base).unwrap();
        resolve(&settings, "hello", &Map::new(), 1)
    }

    #[test]
    fn frames_survive_the_trip() {
        let mut frame = Frame::new("SEND")
            .with("destination", "/queue/a")
            .with("odd:name", "line\nbreak \\ colon:\r");
        frame.body = b"hi".to_vec();
        let bytes = frame.encode();
        let (back, used) = Frame::decode(&bytes).unwrap().unwrap();
        assert_eq!(back, frame);
        assert_eq!(used, bytes.len());
        for cut in 0..bytes.len() {
            assert!(Frame::decode(&bytes[..cut]).unwrap().is_none(), "{cut}");
        }
    }

    #[test]
    fn a_length_lets_a_body_hold_zero_bytes() {
        let mut frame = Frame::new("MESSAGE").with("content-length", "3");
        frame.body = vec![0, 1, 0];
        let mut bytes = vec![b'\n', b'\n'];
        bytes.extend(frame.encode());
        bytes.extend(b"\nRECEIPT\n");
        let (back, used) = Frame::decode(&bytes).unwrap().unwrap();
        assert_eq!(back.body, [0, 1, 0]);
        assert!(Frame::decode(&bytes[used..]).unwrap().is_none());
    }

    #[test]
    fn text_has_no_length_and_bytes_do() {
        let text = send_frame(&outgoing(json!({})).unwrap(), false, "r1", 0).unwrap();
        assert_eq!(text.header("content-length"), None);
        assert_eq!(text.header("destination"), Some("/queue/orders"));
        assert_eq!(text.header("persistent"), Some("true"));
        let bytes = outgoing(json!({"jms_type": "bytes", "persistent": false})).unwrap();
        let bytes = send_frame(&bytes, false, "r1", 0).unwrap();
        assert_eq!(bytes.header("content-length"), Some("5"));
        assert_eq!(bytes.header("persistent"), Some("false"));
    }

    #[test]
    fn artemis_gets_the_address_and_the_kind_apart() {
        let m = outgoing(json!({
            "target": {"kind": "activemq", "connection_id": "c", "destination_kind": "topic", "destination": "news"},
            "ttl_ms": 1000, "priority": 7, "correlation_id": "x",
            "headers": [{"key": "tenant", "value": "blue"}]
        }))
        .unwrap();
        let frame = send_frame(&m, true, "r1", 5000).unwrap();
        assert_eq!(frame.header("destination"), Some("news"));
        assert_eq!(frame.header("destination-type"), Some("MULTICAST"));
        assert_eq!(frame.header("expires"), Some("6000"));
        assert_eq!(frame.header("priority"), Some("7"));
        assert_eq!(frame.header("correlation-id"), Some("x"));
        assert_eq!(frame.header("tenant"), Some("blue"));
        let classic = send_frame(&m, false, "r1", 0).unwrap();
        assert_eq!(classic.header("destination"), Some("/topic/news"));
    }

    #[test]
    fn a_property_can_not_take_over_a_header() {
        let err = outgoing(json!({"headers": [{"key": "Destination", "value": "/queue/other"}]}));
        assert!(err.is_err());
        let err = outgoing(json!({"headers": [{"key": "a\nreceipt", "value": "x"}]}));
        assert!(err.is_err());
    }
}
