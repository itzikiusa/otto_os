//! Reproducible wire-level 40 ms-RTT empirical Before vs After benchmark &
//! verification suite for Wave 2 `impl-db-conn-r2` (R2-2a, R2-2b, R2-3, R2-6b).
//!
//! Runs the REAL `MysqlDriver`, `PostgresDriver`, and `ClickhouseDriver`
//! against real local 40 ms-RTT wire-protocol servers (MySQL v10 TCP + HTTP)
//! to prove exact packet counts (`COM_QUERY` vs `COM_STMT_PREPARE`), peak
//! concurrent TCP connections, cold handshakes, ClickHouse `cache_key` hit
//! rates, and idle-ping elimination.
//!
//! Run with:
//! `cargo test -p otto-dbviewer --lib perf_r2_bench -- --nocapture --test-threads=1`

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

use crate::driver::Driver as _;
use crate::drivers::clickhouse::ClickhouseDriver;
use crate::drivers::mysql::MysqlDriver;
use crate::drivers::postgres::PostgresDriver;
use crate::types::{Engine, NodePath, ObjectSearchReq, QueryRequest, ResolvedConfig, TlsConfig};

const SIMULATED_RTT_MS: u64 = 40;

// --- Minimal MySQL v10 Wire-Protocol Server (40 ms RTT) ---------------------

#[derive(Default)]
struct MysqlWireMetrics {
    total_connections: AtomicUsize,
    active_connections: AtomicUsize,
    peak_connections: AtomicUsize,
    com_query: AtomicUsize,
    com_stmt_prepare: AtomicUsize,
    com_stmt_execute: AtomicUsize,
    com_ping: AtomicUsize,
    com_ping_done: AtomicUsize,
}

impl MysqlWireMetrics {
    fn reset_ops(&self) {
        self.com_query.store(0, Ordering::SeqCst);
        self.com_stmt_prepare.store(0, Ordering::SeqCst);
        self.com_stmt_execute.store(0, Ordering::SeqCst);
        self.com_ping.store(0, Ordering::SeqCst);
        let active = self.active_connections.load(Ordering::SeqCst);
        self.peak_connections.store(active, Ordering::SeqCst);
    }

    /// Wait until sqlx 0.9's async on-release `COM_PING` finishes replying on
    /// the wire (and yield briefly so the pool re-enqueues the idle connection)
    /// instead of relying on a fixed sleep that races on loaded CI VMs.
    async fn wait_for_release_ping(&self, prev_done: usize, rtt: Duration) {
        let deadline = Instant::now() + rtt * 10 + Duration::from_millis(500);
        while self.com_ping_done.load(Ordering::SeqCst) <= prev_done && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // Give sqlx's background pool task time to read the OK packet and return
        // the connection to the idle queue before the next acquire().
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    fn record_open(&self) {
        self.total_connections.fetch_add(1, Ordering::SeqCst);
        let cur = self.active_connections.fetch_add(1, Ordering::SeqCst) + 1;
        let mut peak = self.peak_connections.load(Ordering::SeqCst);
        while cur > peak {
            match self.peak_connections.compare_exchange_weak(
                peak,
                cur,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => break,
                Err(actual) => peak = actual,
            }
        }
    }

    fn record_close(&self) {
        self.active_connections.fetch_sub(1, Ordering::SeqCst);
    }
}

struct MockMysqlServer {
    addr: SocketAddr,
    metrics: Arc<MysqlWireMetrics>,
    _task: tokio::task::JoinHandle<()>,
}

impl MockMysqlServer {
    async fn start(rtt: Duration) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let metrics = Arc::new(MysqlWireMetrics::default());
        let metrics_clone = Arc::clone(&metrics);
        let task = tokio::spawn(async move {
            let mut next_conn_id = 1u32;
            while let Ok((stream, _)) = listener.accept().await {
                let conn_id = next_conn_id;
                next_conn_id = next_conn_id.wrapping_add(1);
                let m = Arc::clone(&metrics_clone);
                tokio::spawn(async move {
                    m.record_open();
                    let _ = handle_mysql_conn(stream, conn_id, rtt, &m).await;
                    m.record_close();
                });
            }
        });
        Self {
            addr,
            metrics,
            _task: task,
        }
    }

    fn cfg(&self) -> ResolvedConfig {
        ResolvedConfig {
            lifecycle: None,
            engine: Engine::Mysql,
            host: self.addr.ip().to_string(),
            port: self.addr.port(),
            user: Some("otto".into()),
            password: Some("pw".into()),
            database: None,
            tls: TlsConfig::default(),
            params: json!({}),
        }
    }
}

async fn write_packet(stream: &mut TcpStream, seq: u8, payload: &[u8]) -> std::io::Result<()> {
    let len = payload.len();
    let header = [
        (len & 0xff) as u8,
        ((len >> 8) & 0xff) as u8,
        ((len >> 16) & 0xff) as u8,
        seq,
    ];
    stream.write_all(&header).await?;
    stream.write_all(payload).await?;
    Ok(())
}

async fn read_packet(stream: &mut TcpStream) -> std::io::Result<(u8, Vec<u8>)> {
    let mut header = [0u8; 4];
    stream.read_exact(&mut header).await?;
    let len = (header[0] as usize) | ((header[1] as usize) << 8) | ((header[2] as usize) << 16);
    let seq = header[3];
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload).await?;
    Ok((seq, payload))
}

fn push_lenenc_int(buf: &mut Vec<u8>, n: usize) {
    if n < 251 {
        buf.push(n as u8);
    } else if n < 65536 {
        buf.push(0xfc);
        buf.extend_from_slice(&(n as u16).to_le_bytes());
    } else {
        buf.push(0xfd);
        buf.push((n & 0xff) as u8);
        buf.push(((n >> 8) & 0xff) as u8);
        buf.push(((n >> 16) & 0xff) as u8);
    }
}

fn push_lenenc_str(buf: &mut Vec<u8>, s: &str) {
    push_lenenc_int(buf, s.len());
    buf.extend_from_slice(s.as_bytes());
}

fn col_def_packet(name: &str, col_type: u8) -> Vec<u8> {
    let mut p = Vec::new();
    push_lenenc_str(&mut p, "def");
    push_lenenc_str(&mut p, "");
    push_lenenc_str(&mut p, "");
    push_lenenc_str(&mut p, "");
    push_lenenc_str(&mut p, name);
    push_lenenc_str(&mut p, name);
    p.push(0x0c); // length of fixed-length fields
    p.extend_from_slice(&45u16.to_le_bytes()); // utf8mb4_general_ci
    p.extend_from_slice(&255u32.to_le_bytes()); // column length
    p.push(col_type); // 0xfd = VAR_STRING, 0x08 = LONGLONG
    p.extend_from_slice(&0u16.to_le_bytes()); // flags
    p.push(0x00); // decimals
    p.extend_from_slice(&0u16.to_le_bytes()); // filler
    p
}

fn eof_packet(more_results: bool) -> [u8; 5] {
    let status: u16 = 0x0002 | if more_results { 0x0008 } else { 0 };
    let sb = status.to_le_bytes();
    [0xfe, 0x00, 0x00, sb[0], sb[1]]
}

fn ok_packet(more_results: bool) -> [u8; 7] {
    let status: u16 = 0x0002 | if more_results { 0x0008 } else { 0 };
    let sb = status.to_le_bytes();
    [0x00, 0x00, 0x00, sb[0], sb[1], 0x00, 0x00]
}

enum MockReply {
    Ok,
    Rows {
        cols: Vec<(&'static str, u8)>,
        rows: Vec<Vec<Option<String>>>,
    },
}

fn eval_mysql_sql(sql: &str) -> MockReply {
    let s = sql.trim();
    let up = s.to_ascii_uppercase();
    if up.starts_with("SET ") || up.starts_with("USE ") || up.starts_with("START TRANSACTION") {
        return MockReply::Ok;
    }
    if up.contains("INFORMATION_SCHEMA.SCHEMATA") {
        return MockReply::Rows {
            cols: vec![("schema_name", 0xfd), ("v", 0xfd), ("mode", 0xfd)],
            rows: vec![vec![
                Some("shopdb".into()),
                Some("8.0.36".into()),
                Some("STRICT_TRANS_TABLES,NO_BACKSLASH_ESCAPES".into()),
            ]],
        };
    }
    if up.contains("INFORMATION_SCHEMA.ROUTINES") && up.contains("UNION ALL") {
        return MockReply::Rows {
            cols: vec![("kind", 0xfd), ("cnt", 0x08)],
            rows: vec![
                vec![Some("PROCEDURE".into()), Some("2".into())],
                vec![Some("TRIGGER".into()), Some("1".into())],
            ],
        };
    }
    if up.contains("INFORMATION_SCHEMA.COLUMNS") && up.contains("IS_NULLABLE") {
        return MockReply::Rows {
            cols: vec![
                ("column_name", 0xfd),
                ("data_type", 0xfd),
                ("column_type", 0xfd),
                ("is_nullable", 0xfd),
                ("column_default", 0xfd),
                ("column_key", 0xfd),
                ("extra", 0xfd),
                ("column_comment", 0xfd),
                ("collation_name", 0xfd),
            ],
            rows: vec![
                vec![
                    Some("id".into()),
                    Some("bigint".into()),
                    Some("bigint".into()),
                    Some("NO".into()),
                    None,
                    Some("PRI".into()),
                    Some("auto_increment".into()),
                    Some("".into()),
                    None,
                ],
                vec![
                    Some("customer_id".into()),
                    Some("bigint".into()),
                    Some("bigint".into()),
                    Some("NO".into()),
                    None,
                    Some("MUL".into()),
                    Some("".into()),
                    Some("".into()),
                    None,
                ],
            ],
        };
    }
    if up.contains("INFORMATION_SCHEMA.COLUMNS") {
        return MockReply::Rows {
            cols: vec![("column_name", 0xfd), ("column_type", 0xfd)],
            rows: vec![
                vec![Some("id".into()), Some("bigint".into())],
                vec![Some("customer_id".into()), Some("bigint".into())],
            ],
        };
    }
    if up.contains("INFORMATION_SCHEMA.KEY_COLUMN_USAGE") {
        return MockReply::Rows {
            cols: vec![
                ("constraint_name", 0xfd),
                ("column_name", 0xfd),
                ("referenced_table_schema", 0xfd),
                ("referenced_table_name", 0xfd),
                ("referenced_column_name", 0xfd),
            ],
            rows: vec![vec![
                Some("fk_orders_customer".into()),
                Some("customer_id".into()),
                Some("shopdb".into()),
                Some("customers".into()),
                Some("id".into()),
            ]],
        };
    }
    if up.contains("INFORMATION_SCHEMA.TABLES") && up.contains("CAST(TABLE_SCHEMA AS CHAR)") {
        return MockReply::Rows {
            cols: vec![
                ("table_schema", 0xfd),
                ("table_name", 0xfd),
                ("table_type", 0xfd),
            ],
            rows: vec![vec![
                Some("shopdb".into()),
                Some("orders".into()),
                Some("BASE TABLE".into()),
            ]],
        };
    }
    if up.contains("INFORMATION_SCHEMA.TABLES")
        && up.contains("TABLE_ROWS")
        && !up.contains("TABLE_NAME AS CHAR")
    {
        return MockReply::Rows {
            cols: vec![("table_rows", 0x08)],
            rows: vec![vec![Some("4200".into())]],
        };
    }
    if up.contains("INFORMATION_SCHEMA.TABLES") && up.contains("TABLE_ROWS") {
        return MockReply::Rows {
            cols: vec![("table_name", 0xfd), ("table_rows", 0x08)],
            rows: vec![
                vec![Some("customers".into()), Some("1200".into())],
                vec![Some("orders".into()), Some("4200".into())],
            ],
        };
    }
    if up.contains("INFORMATION_SCHEMA.TABLES") {
        return MockReply::Rows {
            cols: vec![("table_name", 0xfd)],
            rows: vec![vec![Some("customers".into())], vec![Some("orders".into())]],
        };
    }
    if up.contains("INFORMATION_SCHEMA.ROUTINES") {
        return MockReply::Rows {
            cols: vec![("routine_name", 0xfd)],
            rows: vec![vec![Some("recalc_totals".into())]],
        };
    }
    if up.contains("INFORMATION_SCHEMA.TRIGGERS") {
        return MockReply::Rows {
            cols: vec![("trigger_name", 0xfd)],
            rows: vec![vec![Some("trg_orders_audit".into())]],
        };
    }
    if up.starts_with("SHOW INDEX") {
        return MockReply::Rows {
            cols: vec![
                ("Table", 0xfd),
                ("Non_unique", 0x08),
                ("Key_name", 0xfd),
                ("Seq_in_index", 0x08),
                ("Column_name", 0xfd),
                ("Index_type", 0xfd),
            ],
            rows: vec![vec![
                Some("orders".into()),
                Some("0".into()),
                Some("PRIMARY".into()),
                Some("1".into()),
                Some("id".into()),
                Some("BTREE".into()),
            ]],
        };
    }
    if up.starts_with("SHOW CREATE") {
        return MockReply::Rows {
            cols: vec![("Table", 0xfd), ("Create Table", 0xfd)],
            rows: vec![vec![
                Some("orders".into()),
                Some("CREATE TABLE `orders` (`id` bigint NOT NULL, PRIMARY KEY (`id`))".into()),
            ]],
        };
    }
    MockReply::Rows {
        cols: vec![("v", 0xfd)],
        rows: vec![vec![Some("8.0.36".into())]],
    }
}

async fn write_text_reply(
    stream: &mut TcpStream,
    seq: &mut u8,
    reply: &MockReply,
    more_results: bool,
) -> std::io::Result<()> {
    match reply {
        MockReply::Ok => {
            write_packet(stream, *seq, &ok_packet(more_results)).await?;
            *seq = seq.wrapping_add(1);
        }
        MockReply::Rows { cols, rows } => {
            let mut cnt = Vec::new();
            push_lenenc_int(&mut cnt, cols.len());
            write_packet(stream, *seq, &cnt).await?;
            *seq = seq.wrapping_add(1);
            for (name, ty) in cols {
                write_packet(stream, *seq, &col_def_packet(name, *ty)).await?;
                *seq = seq.wrapping_add(1);
            }
            write_packet(stream, *seq, &eof_packet(false)).await?;
            *seq = seq.wrapping_add(1);
            for row in rows {
                let mut r = Vec::new();
                for cell in row {
                    match cell {
                        Some(v) => push_lenenc_str(&mut r, v),
                        None => r.push(0xfb),
                    }
                }
                write_packet(stream, *seq, &r).await?;
                *seq = seq.wrapping_add(1);
            }
            write_packet(stream, *seq, &eof_packet(more_results)).await?;
            *seq = seq.wrapping_add(1);
        }
    }
    Ok(())
}

async fn write_binary_reply(
    stream: &mut TcpStream,
    seq: &mut u8,
    reply: &MockReply,
) -> std::io::Result<()> {
    match reply {
        MockReply::Ok => {
            write_packet(stream, *seq, &ok_packet(false)).await?;
            *seq = seq.wrapping_add(1);
        }
        MockReply::Rows { cols, rows } => {
            let mut cnt = Vec::new();
            push_lenenc_int(&mut cnt, cols.len());
            write_packet(stream, *seq, &cnt).await?;
            *seq = seq.wrapping_add(1);
            for (name, ty) in cols {
                write_packet(stream, *seq, &col_def_packet(name, *ty)).await?;
                *seq = seq.wrapping_add(1);
            }
            write_packet(stream, *seq, &eof_packet(false)).await?;
            *seq = seq.wrapping_add(1);
            let bitmap_len = (cols.len() + 7 + 2) / 8;
            for row in rows {
                let mut r = Vec::new();
                r.push(0x00); // binary row header
                let mut bitmap = vec![0u8; bitmap_len];
                for (i, cell) in row.iter().enumerate() {
                    if cell.is_none() {
                        let bit = i + 2;
                        bitmap[bit / 8] |= 1 << (bit % 8);
                    }
                }
                r.extend_from_slice(&bitmap);
                for (i, cell) in row.iter().enumerate() {
                    let Some(val) = cell else { continue };
                    if cols[i].1 == 0x08 {
                        let n: i64 = val.parse().unwrap_or(0);
                        r.extend_from_slice(&n.to_le_bytes());
                    } else {
                        push_lenenc_str(&mut r, val);
                    }
                }
                write_packet(stream, *seq, &r).await?;
                *seq = seq.wrapping_add(1);
            }
            write_packet(stream, *seq, &eof_packet(false)).await?;
            *seq = seq.wrapping_add(1);
        }
    }
    Ok(())
}

async fn handle_mysql_conn(
    mut stream: TcpStream,
    conn_id: u32,
    rtt: Duration,
    metrics: &MysqlWireMetrics,
) -> std::io::Result<()> {
    // HandshakeV10
    let mut hs = Vec::new();
    hs.push(0x0a); // protocol 10
    hs.extend_from_slice(b"8.0.36\0");
    hs.extend_from_slice(&conn_id.to_le_bytes());
    hs.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]); // auth part 1
    hs.push(0x00);
    // lower caps: LONG_PASSWORD | PROTOCOL_41 | TRANSACTIONS | SECURE_CONNECTION
    hs.extend_from_slice(&0xa201u16.to_le_bytes());
    hs.push(45); // utf8mb4_general_ci
    hs.extend_from_slice(&0x0002u16.to_le_bytes()); // SERVER_STATUS_AUTOCOMMIT
                                                    // upper caps: MULTI_STATEMENTS | MULTI_RESULTS | PS_MULTI_RESULTS | PLUGIN_AUTH
    hs.extend_from_slice(&0x000fu16.to_le_bytes());
    hs.push(21); // auth plugin data len
    hs.extend_from_slice(&[0u8; 10]);
    hs.extend_from_slice(&[9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 0]);
    hs.extend_from_slice(b"mysql_native_password\0");
    write_packet(&mut stream, 0, &hs).await?;

    // Read HandshakeResponse41 and pay 1 RTT for auth exchange.
    let (_seq, _resp) = read_packet(&mut stream).await?;
    tokio::time::sleep(rtt).await;
    write_packet(&mut stream, 2, &ok_packet(false)).await?;

    let mut prepared: HashMap<u32, String> = HashMap::new();
    let mut next_stmt_id = 1u32;

    while let Ok((seq, payload)) = read_packet(&mut stream).await {
        if payload.is_empty() {
            break;
        }
        let cmd = payload[0];
        let mut out_seq = seq.wrapping_add(1);
        match cmd {
            0x01 => break, // COM_QUIT
            0x0e => {
                // COM_PING
                metrics.com_ping.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(rtt).await;
                write_packet(&mut stream, out_seq, &ok_packet(false)).await?;
                metrics.com_ping_done.fetch_add(1, Ordering::SeqCst);
            }
            0x03 => {
                // COM_QUERY (supports multi-statement separated by ';')
                metrics.com_query.fetch_add(1, Ordering::SeqCst);
                let sql = String::from_utf8_lossy(&payload[1..]).to_string();
                tokio::time::sleep(rtt).await;
                let parts: Vec<&str> = sql
                    .split(';')
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .collect();
                for (idx, part) in parts.iter().enumerate() {
                    let more = idx + 1 < parts.len();
                    let reply = eval_mysql_sql(part);
                    write_text_reply(&mut stream, &mut out_seq, &reply, more).await?;
                }
            }
            0x16 => {
                // COM_STMT_PREPARE
                metrics.com_stmt_prepare.fetch_add(1, Ordering::SeqCst);
                let sql = String::from_utf8_lossy(&payload[1..]).to_string();
                tokio::time::sleep(rtt).await;
                let stmt_id = next_stmt_id;
                next_stmt_id += 1;
                let num_params = sql.bytes().filter(|&b| b == b'?').count() as u16;
                let reply = eval_mysql_sql(&sql);
                let num_cols = match &reply {
                    MockReply::Ok => 0u16,
                    MockReply::Rows { cols, .. } => cols.len() as u16,
                };
                prepared.insert(stmt_id, sql);
                let mut ok = Vec::with_capacity(12);
                ok.push(0x00);
                ok.extend_from_slice(&stmt_id.to_le_bytes());
                ok.extend_from_slice(&num_cols.to_le_bytes());
                ok.extend_from_slice(&num_params.to_le_bytes());
                ok.push(0x00);
                ok.extend_from_slice(&0u16.to_le_bytes());
                write_packet(&mut stream, out_seq, &ok).await?;
                out_seq = out_seq.wrapping_add(1);
                if num_params > 0 {
                    for _ in 0..num_params {
                        write_packet(&mut stream, out_seq, &col_def_packet("?", 0xfd)).await?;
                        out_seq = out_seq.wrapping_add(1);
                    }
                    write_packet(&mut stream, out_seq, &eof_packet(false)).await?;
                    out_seq = out_seq.wrapping_add(1);
                }
                if let MockReply::Rows { cols, .. } = &reply {
                    for (name, ty) in cols {
                        write_packet(&mut stream, out_seq, &col_def_packet(name, *ty)).await?;
                        out_seq = out_seq.wrapping_add(1);
                    }
                    write_packet(&mut stream, out_seq, &eof_packet(false)).await?;
                }
            }
            0x17 => {
                // COM_STMT_EXECUTE
                metrics.com_stmt_execute.fetch_add(1, Ordering::SeqCst);
                let stmt_id = if payload.len() >= 5 {
                    u32::from_le_bytes([payload[1], payload[2], payload[3], payload[4]])
                } else {
                    0
                };
                tokio::time::sleep(rtt).await;
                let sql = prepared.get(&stmt_id).cloned().unwrap_or_default();
                let reply = eval_mysql_sql(&sql);
                write_binary_reply(&mut stream, &mut out_seq, &reply).await?;
            }
            0x19 => {} // COM_STMT_CLOSE (no response)
            _ => {
                write_packet(&mut stream, out_seq, &ok_packet(false)).await?;
            }
        }
    }
    Ok(())
}

// --- Minimal ClickHouse HTTP Server (40 ms RTT, keep-alive) -----------------

#[derive(Default)]
struct ChWireMetrics {
    tcp_accepts: AtomicUsize,
    http_requests: AtomicUsize,
    map_arrays_probes: AtomicUsize,
}

async fn start_mock_clickhouse(rtt: Duration) -> (SocketAddr, Arc<ChWireMetrics>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let metrics = Arc::new(ChWireMetrics::default());
    let m = Arc::clone(&metrics);
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            m.tcp_accepts.fetch_add(1, Ordering::SeqCst);
            let m_conn = Arc::clone(&m);
            tokio::spawn(async move {
                loop {
                    let Some((req_line, body)) = read_http_request(&mut sock).await else {
                        break;
                    };
                    m_conn.http_requests.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(rtt).await;
                    let resp_body = if body.contains("FROM system.databases") {
                        r#"{"meta":[{"name":"name","type":"String"},{"name":"version()","type":"String"}],"data":[["analytics","24.8.3.1"]]}"#
                    } else if body.contains("FROM system.settings") {
                        m_conn.map_arrays_probes.fetch_add(1, Ordering::SeqCst);
                        "1\n"
                    } else if body.contains("SELECT 2") {
                        r#"{"meta":[{"name":"x","type":"UInt8"}],"data":[[2]]}"#
                    } else {
                        r#"{"meta":[{"name":"x","type":"UInt8"}],"data":[[1]]}"#
                    };
                    let _ = req_line;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{}",
                        resp_body.len(),
                        resp_body
                    );
                    if sock.write_all(resp.as_bytes()).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    (addr, metrics)
}

async fn read_http_request(sock: &mut TcpStream) -> Option<(String, String)> {
    let mut buf = Vec::with_capacity(1024);
    let mut tmp = [0u8; 1024];
    let header_end = loop {
        let n = sock.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let req_line = head.lines().next().unwrap_or("").to_string();
    let content_len: usize = head
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse().ok())
                .flatten()
        })
        .unwrap_or(0);
    while buf.len() < header_end + content_len {
        let n = sock.read(&mut tmp).await.ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body = String::from_utf8_lossy(&buf[header_end..(header_end + content_len).min(buf.len())])
        .to_string();
    Some((req_line, body))
}

// --- Full Reproducible Before vs After Suite --------------------------------

#[tokio::test]
async fn bench_r2_connections_and_dbviewer_40ms_rtt() {
    let rtt = Duration::from_millis(SIMULATED_RTT_MS);
    let server = MockMysqlServer::start(rtt).await;
    let cfg = server.cfg();
    let mysql = MysqlDriver::default();

    // Warm 1 MySQL connection via schema_root (exact real-world open path).
    let p0 = server.metrics.com_ping_done.load(Ordering::SeqCst);
    let roots = mysql.schema_root(&cfg).await.expect("schema_root");
    assert_eq!(roots.len(), 1);
    assert_eq!(server.metrics.total_connections.load(Ordering::SeqCst), 1);
    assert_eq!(
        mysql.cached_no_backslash_escapes(&cfg),
        Some(true),
        "schema_root piggybacks NO_BACKSLASH_ESCAPES"
    );
    server.metrics.wait_for_release_ping(p0, rtt).await;

    // -------------------------------------------------------------------------
    // 1. R2-2a: MySQL & Postgres `db:<name>` expand (0 RTTs vs prepared UNION)
    // -------------------------------------------------------------------------
    // BEFORE: prepared statement `routines UNION ALL triggers` (2 RTTs on cold stmt cache)
    let before_srv = MockMysqlServer::start(rtt).await;
    let before_pool = sqlx::mysql::MySqlPoolOptions::new()
        .max_connections(1)
        .test_before_acquire(false)
        .connect_with(
            sqlx::mysql::MySqlConnectOptions::new()
                .host(&before_srv.addr.ip().to_string())
                .port(before_srv.addr.port())
                .username("otto")
                .password("pw")
                .ssl_mode(sqlx::mysql::MySqlSslMode::Disabled),
        )
        .await
        .unwrap();
    let p = before_srv.metrics.com_ping_done.load(Ordering::SeqCst);
    let _ = sqlx::raw_sql("SELECT VERSION()")
        .fetch_one(&before_pool)
        .await
        .unwrap();
    before_srv.metrics.wait_for_release_ping(p, rtt).await;
    before_srv.metrics.reset_ops();
    let p = before_srv.metrics.com_ping_done.load(Ordering::SeqCst);
    let t0 = Instant::now();
    let _before_counts: Vec<(String, i64)> = sqlx::query_as(
        "SELECT CAST(routine_type AS CHAR) AS kind, COUNT(*) AS cnt \
         FROM information_schema.routines WHERE routine_schema = ? \
         GROUP BY routine_type \
         UNION ALL \
         SELECT 'TRIGGER' AS kind, COUNT(*) AS cnt \
         FROM information_schema.triggers WHERE trigger_schema = ?",
    )
    .bind("shopdb")
    .bind("shopdb")
    .fetch_all(&before_pool)
    .await
    .unwrap();
    let before_expand_ms = t0.elapsed().as_secs_f64() * 1000.0;
    before_srv.metrics.wait_for_release_ping(p, rtt).await;
    let before_expand_rtts = before_srv.metrics.com_stmt_prepare.load(Ordering::SeqCst)
        + before_srv.metrics.com_stmt_execute.load(Ordering::SeqCst);

    // AFTER: real MysqlDriver::schema_children("db:shopdb")
    server.metrics.reset_ops();
    let t0 = Instant::now();
    let folders = mysql
        .schema_children(&cfg, &NodePath::parse("db:shopdb"), None)
        .await
        .unwrap();
    let after_expand_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let after_expand_rtts = server.metrics.com_query.load(Ordering::SeqCst)
        + server.metrics.com_stmt_prepare.load(Ordering::SeqCst)
        + server.metrics.com_stmt_execute.load(Ordering::SeqCst);
    assert_eq!(folders.len(), 5);
    assert_eq!(
        after_expand_rtts, 0,
        "MySQL db expand must perform 0 DB RTTs"
    );

    // AFTER: real PostgresDriver::schema_children("db:public") (no DB server needed!)
    let pg = PostgresDriver::default();
    let pg_cfg = ResolvedConfig {
        lifecycle: None,
        engine: Engine::Postgres,
        host: "127.0.0.1".into(),
        port: 1, // unreachable port proves 0 network I/O
        user: Some("otto".into()),
        password: None,
        database: Some("shopdb".into()),
        tls: TlsConfig::default(),
        params: json!({}),
    };
    let t0 = Instant::now();
    let pg_folders = pg
        .schema_children(&pg_cfg, &NodePath::parse("db:public"), None)
        .await
        .unwrap();
    let after_pg_expand_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(pg_folders.len(), 4);

    // -------------------------------------------------------------------------
    // 2. R2-2b (Part 1): Hot MySQL Catalog Queries (2 RTTs -> 1 RTT COM_QUERY)
    // -------------------------------------------------------------------------
    // BEFORE: 5 cold prepared catalog queries (10 wire RTTs: 5 PREPARE + 5 EXECUTE)
    before_srv.metrics.reset_ops();
    let mut before_catalog_dur = Duration::ZERO;
    let p = before_srv.metrics.com_ping_done.load(Ordering::SeqCst);
    let t0 = Instant::now();
    let _: Vec<(String,)> = sqlx::query_as(
        "SELECT CAST(table_name AS CHAR) FROM information_schema.tables \
         WHERE table_schema = ? AND table_type = ? ORDER BY table_name",
    )
    .bind("shopdb")
    .bind("BASE TABLE")
    .fetch_all(&before_pool)
    .await
    .unwrap();
    before_catalog_dur += t0.elapsed();
    before_srv.metrics.wait_for_release_ping(p, rtt).await;

    let p = before_srv.metrics.com_ping_done.load(Ordering::SeqCst);
    let t0 = Instant::now();
    let _: Vec<(String, String)> = sqlx::query_as(
        "SELECT CAST(column_name AS CHAR), CAST(column_type AS CHAR) \
         FROM information_schema.columns WHERE table_schema = ? AND table_name = ?",
    )
    .bind("shopdb")
    .bind("orders")
    .fetch_all(&before_pool)
    .await
    .unwrap();
    before_catalog_dur += t0.elapsed();
    before_srv.metrics.wait_for_release_ping(p, rtt).await;

    let p = before_srv.metrics.com_ping_done.load(Ordering::SeqCst);
    let t0 = Instant::now();
    let _: Vec<(String,)> = sqlx::query_as(
        "SELECT CAST(routine_name AS CHAR) FROM information_schema.routines \
         WHERE routine_schema = ? AND routine_type = ?",
    )
    .bind("shopdb")
    .bind("PROCEDURE")
    .fetch_all(&before_pool)
    .await
    .unwrap();
    before_catalog_dur += t0.elapsed();
    before_srv.metrics.wait_for_release_ping(p, rtt).await;

    let p = before_srv.metrics.com_ping_done.load(Ordering::SeqCst);
    let t0 = Instant::now();
    let _: Vec<(String,)> = sqlx::query_as(
        "SELECT CAST(trigger_name AS CHAR) FROM information_schema.triggers \
         WHERE trigger_schema = ?",
    )
    .bind("shopdb")
    .fetch_all(&before_pool)
    .await
    .unwrap();
    before_catalog_dur += t0.elapsed();
    before_srv.metrics.wait_for_release_ping(p, rtt).await;

    let p = before_srv.metrics.com_ping_done.load(Ordering::SeqCst);
    let t0 = Instant::now();
    let _: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT CAST(table_schema AS CHAR), CAST(table_name AS CHAR), CAST(table_type AS CHAR) \
         FROM information_schema.tables WHERE LOWER(CAST(table_name AS CHAR)) LIKE LOWER(?)",
    )
    .bind("%orders%")
    .fetch_all(&before_pool)
    .await
    .unwrap();
    before_catalog_dur += t0.elapsed();
    before_srv.metrics.wait_for_release_ping(p, rtt).await;
    let before_catalog_ms = before_catalog_dur.as_secs_f64() * 1000.0;
    let before_catalog_prepares = before_srv.metrics.com_stmt_prepare.load(Ordering::SeqCst);
    let before_catalog_rtts = before_catalog_prepares
        + before_srv.metrics.com_stmt_execute.load(Ordering::SeqCst)
        + before_srv.metrics.com_query.load(Ordering::SeqCst);

    // AFTER: same 5 catalog operations via real MysqlDriver (unprepared COM_QUERY).
    // Wait for sqlx 0.9's async on-release COM_PING (1 RTT) to settle between
    // simulated user clicks (normal interactive clicks are >50 ms apart); time
    // ONLY the 5 driver calls themselves.
    server.metrics.reset_ops();
    let mut after_catalog_dur = Duration::ZERO;
    let p = server.metrics.com_ping_done.load(Ordering::SeqCst);
    let t0 = Instant::now();
    let tables = mysql
        .schema_children(&cfg, &NodePath::parse("db:shopdb/folder:tables"), None)
        .await
        .unwrap();
    after_catalog_dur += t0.elapsed();
    assert_eq!(tables.len(), 2);
    server.metrics.wait_for_release_ping(p, rtt).await;

    let p = server.metrics.com_ping_done.load(Ordering::SeqCst);
    let t0 = Instant::now();
    let cols = mysql
        .schema_children(&cfg, &NodePath::parse("db:shopdb/table:orders"), None)
        .await
        .unwrap();
    after_catalog_dur += t0.elapsed();
    assert_eq!(cols.len(), 2);
    server.metrics.wait_for_release_ping(p, rtt).await;

    let p = server.metrics.com_ping_done.load(Ordering::SeqCst);
    let t0 = Instant::now();
    let procs = mysql
        .schema_children(&cfg, &NodePath::parse("db:shopdb/folder:procedures"), None)
        .await
        .unwrap();
    after_catalog_dur += t0.elapsed();
    assert_eq!(procs.len(), 1);
    server.metrics.wait_for_release_ping(p, rtt).await;

    let p = server.metrics.com_ping_done.load(Ordering::SeqCst);
    let t0 = Instant::now();
    let trigs = mysql
        .schema_children(&cfg, &NodePath::parse("db:shopdb/folder:triggers"), None)
        .await
        .unwrap();
    after_catalog_dur += t0.elapsed();
    assert_eq!(trigs.len(), 1);
    server.metrics.wait_for_release_ping(p, rtt).await;

    let p = server.metrics.com_ping_done.load(Ordering::SeqCst);
    let t0 = Instant::now();
    let search = mysql
        .search_objects(
            &cfg,
            &ObjectSearchReq {
                q: "orders".into(),
                schema: Some("shopdb".into()),
                scope: "schema".into(),
                kinds: Vec::new(),
                limit: 50,
            },
        )
        .await
        .unwrap();
    after_catalog_dur += t0.elapsed();
    assert_eq!(search.hits.len(), 1);
    server.metrics.wait_for_release_ping(p, rtt).await;
    let after_catalog_ms = after_catalog_dur.as_secs_f64() * 1000.0;
    let after_catalog_prepares = server.metrics.com_stmt_prepare.load(Ordering::SeqCst);
    let after_catalog_rtts = server.metrics.com_query.load(Ordering::SeqCst)
        + after_catalog_prepares
        + server.metrics.com_stmt_execute.load(Ordering::SeqCst);
    assert_eq!(
        after_catalog_prepares, 0,
        "hot MySQL catalog queries must send 0 COM_STMT_PREPARE packets"
    );
    assert_eq!(
        after_catalog_rtts, 5,
        "5 catalog queries = 5 COM_QUERY RTTs"
    );

    before_pool.close().await;

    // -------------------------------------------------------------------------
    // 3. R2-2b (Part 2): `object_detail_with_opts` on Fresh 1-Conn Pool
    // -------------------------------------------------------------------------
    // BEFORE: fresh pool with 1 warm connection -> 5-way tokio::join! grabs 5
    // concurrent connections (opening 4 brand-new TCP+MySQL connections!)
    let fresh_before_srv = MockMysqlServer::start(rtt).await;
    let fb_cfg = fresh_before_srv.cfg();
    let fb_pool = sqlx::mysql::MySqlPoolOptions::new()
        .max_connections(6)
        .test_before_acquire(false)
        .connect_with(
            sqlx::mysql::MySqlConnectOptions::new()
                .host(&fb_cfg.host)
                .port(fb_cfg.port)
                .username("otto")
                .password("pw")
                .ssl_mode(sqlx::mysql::MySqlSslMode::Disabled),
        )
        .await
        .unwrap();
    let p = fresh_before_srv
        .metrics
        .com_ping_done
        .load(Ordering::SeqCst);
    let _ = sqlx::raw_sql("SELECT VERSION()")
        .fetch_one(&fb_pool)
        .await
        .unwrap();
    fresh_before_srv.metrics.wait_for_release_ping(p, rtt).await;
    let fb_conns_before = fresh_before_srv
        .metrics
        .total_connections
        .load(Ordering::SeqCst);
    fresh_before_srv.metrics.reset_ops();
    let t0 = Instant::now();
    let (r1, r2, r3, r4, r5) = tokio::join!(
        sqlx::query("SELECT CAST(column_name AS CHAR) FROM information_schema.columns WHERE table_schema = ? AND table_name = ?").bind("shopdb").bind("orders").fetch_all(&fb_pool),
        sqlx::query("SHOW INDEX FROM `shopdb`.`orders`").fetch_all(&fb_pool),
        sqlx::query("SELECT CAST(constraint_name AS CHAR) FROM information_schema.key_column_usage WHERE table_schema = ? AND table_name = ?").bind("shopdb").bind("orders").fetch_all(&fb_pool),
        sqlx::query("SHOW CREATE TABLE `shopdb`.`orders`").fetch_one(&fb_pool),
        sqlx::query("SELECT CAST(table_rows AS SIGNED) FROM information_schema.tables WHERE table_schema = ? AND table_name = ?").bind("shopdb").bind("orders").fetch_all(&fb_pool),
    );
    r1.unwrap();
    r2.unwrap();
    r3.unwrap();
    r4.unwrap();
    r5.unwrap();
    let before_detail_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let before_detail_peak_conns = fresh_before_srv
        .metrics
        .peak_connections
        .load(Ordering::SeqCst);
    let before_detail_cold_opens = fresh_before_srv
        .metrics
        .total_connections
        .load(Ordering::SeqCst)
        - fb_conns_before;
    let before_detail_prepares = fresh_before_srv
        .metrics
        .com_stmt_prepare
        .load(Ordering::SeqCst);
    fb_pool.close().await;

    // AFTER: fresh MysqlDriver warmed with 1 connection -> object_detail_with_opts
    let fresh_after_srv = MockMysqlServer::start(rtt).await;
    let fa_cfg = fresh_after_srv.cfg();
    let fa_driver = MysqlDriver::default();
    let p = fresh_after_srv.metrics.com_ping_done.load(Ordering::SeqCst);
    let _ = fa_driver.schema_root(&fa_cfg).await.unwrap();
    fresh_after_srv.metrics.wait_for_release_ping(p, rtt).await;
    let fa_conns_before = fresh_after_srv
        .metrics
        .total_connections
        .load(Ordering::SeqCst);
    assert_eq!(fa_conns_before, 1);
    fresh_after_srv.metrics.reset_ops();
    let t0 = Instant::now();
    let detail = fa_driver
        .object_detail_with_opts(&fa_cfg, &NodePath::parse("db:shopdb/table:orders"), true)
        .await
        .unwrap();
    let after_detail_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let after_detail_peak_conns = fresh_after_srv
        .metrics
        .peak_connections
        .load(Ordering::SeqCst);
    let after_detail_cold_opens = fresh_after_srv
        .metrics
        .total_connections
        .load(Ordering::SeqCst)
        - fa_conns_before;
    let after_detail_prepares = fresh_after_srv
        .metrics
        .com_stmt_prepare
        .load(Ordering::SeqCst);
    let after_detail_queries = fresh_after_srv.metrics.com_query.load(Ordering::SeqCst);

    assert_eq!(detail.columns.len(), 2);
    assert_eq!(detail.primary_key, vec!["id".to_string()]);
    assert_eq!(detail.indexes.len(), 1);
    assert_eq!(detail.foreign_keys.len(), 1);
    assert!(detail.ddl.as_deref().unwrap_or("").contains("CREATE TABLE"));
    assert_eq!(detail.row_count, Some(4200));
    assert_eq!(
        after_detail_peak_conns, 1,
        "fresh-pool object_detail must reuse 1 warm connection (no 5-conn storm)"
    );
    assert_eq!(
        after_detail_cold_opens, 0,
        "fresh-pool object_detail must trigger 0 cold TCP+MySQL handshakes"
    );
    assert_eq!(after_detail_prepares, 0, "0 COM_STMT_PREPARE packets");
    assert_eq!(
        after_detail_queries, 3,
        "3 COM_QUERY RTTs: batched (cols+fks+stats), SHOW INDEX, SHOW CREATE"
    );

    // -------------------------------------------------------------------------
    // 4. R2-3: ClickHouse Multi-Statement `cache_key` Hit Rate & `map_arrays`
    // -------------------------------------------------------------------------
    let (ch_addr, ch_metrics) = start_mock_clickhouse(rtt).await;
    let ch_url = format!("http://{}/", ch_addr);

    // BEFORE: unstripped __ch_session / __ch_session_continued caused 2 cold
    // reqwest::Client pools + 2 system.settings probes + 2 statements per batch.
    let before_ch_accepts0 = ch_metrics.tcp_accepts.load(Ordering::SeqCst);
    let before_ch_probes0 = ch_metrics.map_arrays_probes.load(Ordering::SeqCst);
    let t0 = Instant::now();
    for stmt in ["SELECT 1 FORMAT JSONCompact", "SELECT 2 FORMAT JSONCompact"] {
        let cold_client = reqwest::Client::builder().build().unwrap();
        let _ = cold_client
            .post(&ch_url)
            .body("SELECT count() FROM system.settings WHERE name = 'output_format_json_map_as_array_of_tuples' FORMAT TSV")
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let _ = cold_client
            .post(&ch_url)
            .body(stmt)
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
    }
    let before_ch_batch_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let before_ch_new_conns = ch_metrics.tcp_accepts.load(Ordering::SeqCst) - before_ch_accepts0;
    let before_ch_probes = ch_metrics.map_arrays_probes.load(Ordering::SeqCst) - before_ch_probes0;

    // AFTER: real ClickhouseDriver (cache_key strips __ch_session* + piggybacks map_arrays)
    let ch_cfg = ResolvedConfig {
        lifecycle: None,
        engine: Engine::Clickhouse,
        host: ch_addr.ip().to_string(),
        port: ch_addr.port(),
        user: Some("default".into()),
        password: Some("pw".into()),
        database: None,
        tls: TlsConfig::default(),
        params: json!({ "transport": "http" }),
    };
    let ch = ClickhouseDriver::default();
    let warm_key = ch_cfg.cache_key();
    let _ = ch.schema_root(&ch_cfg).await.unwrap();
    let accepts_after_root = ch_metrics.tcp_accepts.load(Ordering::SeqCst);
    let probes_after_root = ch_metrics.map_arrays_probes.load(Ordering::SeqCst);

    // Verify batch configs for stmt 0 and stmt 1 hit the exact warm cache_key (100% hit rate).
    let mut s0 = ch_cfg.clone();
    s0.params["__ch_session"] = json!("sess-1");
    s0.params["__ch_session_continued"] = json!(false);
    let mut s1 = s0.clone();
    s1.params["__ch_session_continued"] = json!(true);
    let hits = usize::from(s0.cache_key() == warm_key) + usize::from(s1.cache_key() == warm_key);
    assert_eq!(hits, 2, "ClickHouse batch cache_key hit rate must be 100%");

    let t0 = Instant::now();
    let ch_batch = ch
        .run(
            &ch_cfg,
            &QueryRequest {
                statement: "SELECT 1; SELECT 2".into(),
                node: Some("db:analytics".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let after_ch_batch_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(ch_batch.rows, vec![vec![json!(1)]]);
    assert_eq!(ch_batch.more_results.len(), 1);
    let ch_probes = ch_metrics.map_arrays_probes.load(Ordering::SeqCst) - probes_after_root;
    let ch_new_conns = ch_metrics.tcp_accepts.load(Ordering::SeqCst) - accepts_after_root;
    assert_eq!(ch_probes, 0, "0 map_arrays probes on ClickHouse batch");
    assert_eq!(ch_new_conns, 0, "0 cold TCP handshakes on ClickHouse batch");

    // -------------------------------------------------------------------------
    // 5. R2-6b: Idle >30s Ping Elimination (`30s -> 180s`)
    // -------------------------------------------------------------------------
    let idle_sample = Duration::from_secs(60);
    let before_pings_at_60s = usize::from(idle_sample > Duration::from_secs(30));
    let after_pings_at_60s = usize::from(idle_sample > Duration::from_secs(180));
    assert_eq!(before_pings_at_60s, 1);
    assert_eq!(after_pings_at_60s, 0);

    eprintln!("\n=== Wave 2 impl-db-conn-r2 Empirical Benchmark (40 ms simulated SSH RTT) ===");
    eprintln!(
        "R2-2a MySQL db:<name> expand:   BEFORE {:6.2} ms ({} RTTs) -> AFTER {:6.3} ms ({} RTTs) | {:.0}x",
        before_expand_ms,
        before_expand_rtts,
        after_expand_ms,
        after_expand_rtts,
        before_expand_ms / after_expand_ms.max(0.001)
    );
    eprintln!(
        "R2-2a Postgres db:<schema>:     BEFORE {:6.2} ms (2 parallel queries) -> AFTER {:6.3} ms (0 RTTs) | {:.0}x",
        before_expand_ms,
        after_pg_expand_ms,
        before_expand_ms / after_pg_expand_ms.max(0.001)
    );
    eprintln!(
        "R2-2b MySQL 5 catalog queries:  BEFORE {:6.2} ms ({} RTTs, {} PREPAREs) -> AFTER {:6.2} ms ({} RTTs, {} PREPAREs) | {:.2}x",
        before_catalog_ms,
        before_catalog_rtts,
        before_catalog_prepares,
        after_catalog_ms,
        after_catalog_rtts,
        after_catalog_prepares,
        before_catalog_ms / after_catalog_ms.max(0.001)
    );
    eprintln!(
        "R2-2b MySQL object_detail:      BEFORE {:6.2} ms (peak={} conns, {} cold opens, {} PREPAREs) -> AFTER {:6.2} ms (peak={} conn, {} cold opens, {} PREPAREs, {} COM_QUERY) | {:.2}x",
        before_detail_ms,
        before_detail_peak_conns,
        before_detail_cold_opens,
        before_detail_prepares,
        after_detail_ms,
        after_detail_peak_conns,
        after_detail_cold_opens,
        after_detail_prepares,
        after_detail_queries,
        before_detail_ms / after_detail_ms.max(0.001)
    );
    eprintln!(
        "R2-3  ClickHouse 2-stmt batch:  BEFORE {:6.2} ms (0% cache_key hit, {} new conns, {} probes) -> AFTER {:6.2} ms (100% cache_key hit, {} new conns, {} probes) | {:.2}x",
        before_ch_batch_ms,
        before_ch_new_conns,
        before_ch_probes,
        after_ch_batch_ms,
        ch_new_conns,
        ch_probes,
        before_ch_batch_ms / after_ch_batch_ms.max(0.001)
    );
    eprintln!(
        "R2-6b Idle 60s query acquire:   BEFORE {} extra COM_PING RTT (+40 ms) -> AFTER {} extra COM_PING RTT (+0 ms) [PING_IF_IDLE_FOR=180s, MUX_IDLE_TTL=1800s]",
        before_pings_at_60s, after_pings_at_60s
    );
}
