//! Import connection profiles from other DB tools' config files.
//!
//! The daemon runs locally, so it reads each tool's config from its default
//! macOS location, or parses a file the user picked (`parse_import_file`:
//! Otto JSON/CSV, Navicat .ncx, RedisInsight JSON, or a copied tool config).
//! Parsers are PURE functions over file *content* (tested with synthetic
//! fixtures, never the user's real files); the locator handles default paths.
//!
//! Tools keep passwords encrypted or in an OS keychain, so most rows import
//! without one; for MongoDB we leave an Otto `{secret}` placeholder so the
//! password substitutes in once supplied. Navicat (AES with a public key),
//! Otto and RedisInsight files carry recoverable passwords: those travel as
//! `saved_password` (Navicat-AES hex, never plaintext) and the daemon decrypts
//! them into the secret store at create time.

use std::path::{Path, PathBuf};

use cbc::cipher::{block_padding::Pkcs7, BlockModeDecrypt, BlockModeEncrypt, KeyIvInit};
use otto_core::connection_credentials::encode_password;
use otto_core::domain::{Connection, ConnectionKind, Environment};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// A DB tool Otto can import connections from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportSource {
    #[default]
    MysqlWorkbench,
    Dbeaver,
    Datagrip,
    Nosqlbooster,
    /// File-only sources (no default location): picked by the user.
    Navicat,
    Otto,
    Redisinsight,
}

impl ImportSource {
    pub const ALL: [ImportSource; 4] = [
        ImportSource::MysqlWorkbench,
        ImportSource::Dbeaver,
        ImportSource::Datagrip,
        ImportSource::Nosqlbooster,
    ];

    /// Human-readable label for the picker.
    pub fn label(self) -> &'static str {
        match self {
            ImportSource::MysqlWorkbench => "MySQL Workbench",
            ImportSource::Dbeaver => "DBeaver",
            ImportSource::Datagrip => "DataGrip",
            ImportSource::Nosqlbooster => "NoSQLBooster",
            ImportSource::Navicat => "Navicat",
            ImportSource::Otto => "Otto",
            ImportSource::Redisinsight => "RedisInsight",
        }
    }
}

/// One tool's availability, as reported by the `sources` endpoint.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceStatus {
    pub source: ImportSource,
    pub label: String,
    /// True when a config file was found at the default location.
    pub present: bool,
    /// The resolved config path (first match), if any.
    pub path: Option<String>,
    /// How many connections were parsed out (cheap parse), if present.
    pub count: Option<usize>,
}

/// Connection kind recognized by the portable import/export pipeline: all
/// regular `ConnectionKind` variants plus `Kafka` (broker clusters).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportConnectionKind {
    Ssh,
    Mysql,
    Redis,
    Mongodb,
    Clickhouse,
    Postgres,
    Custom,
    Kafka,
}

impl From<ConnectionKind> for ImportConnectionKind {
    fn from(k: ConnectionKind) -> Self {
        match k {
            ConnectionKind::Ssh => Self::Ssh,
            ConnectionKind::Mysql => Self::Mysql,
            ConnectionKind::Redis => Self::Redis,
            ConnectionKind::Mongodb => Self::Mongodb,
            ConnectionKind::Clickhouse => Self::Clickhouse,
            ConnectionKind::Postgres => Self::Postgres,
            ConnectionKind::Custom => Self::Custom,
        }
    }
}

impl ImportConnectionKind {
    pub fn try_as_connection_kind(self) -> Option<ConnectionKind> {
        match self {
            Self::Ssh => Some(ConnectionKind::Ssh),
            Self::Mysql => Some(ConnectionKind::Mysql),
            Self::Redis => Some(ConnectionKind::Redis),
            Self::Mongodb => Some(ConnectionKind::Mongodb),
            Self::Clickhouse => Some(ConnectionKind::Clickhouse),
            Self::Postgres => Some(ConnectionKind::Postgres),
            Self::Custom => Some(ConnectionKind::Custom),
            Self::Kafka => None,
        }
    }
}

impl PartialEq<ConnectionKind> for ImportConnectionKind {
    fn eq(&self, other: &ConnectionKind) -> bool {
        *self == Self::from(*other)
    }
}

/// Decrypted Kafka cluster import payload passed from `otto-connections` to
/// `KafkaImporter` (implemented over `otto-brokers` in `otto-server`).
/// Deliberately no `Debug` because it can hold decrypted passwords.
pub struct KafkaImportItem {
    pub name: String,
    pub params: Value,
    pub environment: Option<Environment>,
    pub read_only: Option<bool>,
    pub section_id: Option<otto_core::Id>,
    pub sasl_password: Option<String>,
    pub schema_registry_password: Option<String>,
}

/// A single connection parsed from a tool's config, ready (when `supported`)
/// to feed back into Otto's create path.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ParsedConnection {
    pub source: ImportSource,
    pub name: String,
    /// `None` for an unsupported engine (still listed so the user sees why it
    /// was skipped).
    pub kind: Option<ImportConnectionKind>,
    /// Ready-to-create Otto params for a supported kind; `{}` otherwise.
    pub params: Value,
    /// False for an engine Otto doesn't support.
    pub supported: bool,
    /// True when the source had a username but no recoverable password — the
    /// user must add the password after import (MongoDB uses a `{secret}`
    /// placeholder in `conn_string`).
    pub needs_password: bool,
    /// Human note explaining a skip or a caveat.
    pub note: Option<String>,
    /// The source's saved password as Navicat-AES hex (never plaintext); sent
    /// back on create, where the daemon decrypts it into the secret store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_password: Option<String>,
    /// Secondary saved password (Kafka Schema Registry) as Navicat-AES hex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_sr_password: Option<String>,
    /// The source tool's folder path ("Prod/EU"), when it keeps folders.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// Environment and read-only flag carried by an Otto export.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<Environment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only: Option<bool>,
}

/// Result of scanning a single tool.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportScanResult {
    pub source: ImportSource,
    pub path: Option<String>,
    pub connections: Vec<ParsedConnection>,
    pub warnings: Vec<String>,
}

/// `POST …/connections/import/create` body.
#[derive(Debug, Clone, Deserialize)]
pub struct ImportCreateReq {
    pub connections: Vec<ImportCreateItem>,
    #[serde(default)]
    pub section_id: Option<otto_core::Id>,
}

/// One connection the user chose to create.
fn create_action() -> String {
    "create".into()
}
#[derive(Debug, Clone, Deserialize)]
pub struct ImportCreateItem {
    #[serde(default = "create_action")]
    pub action: String,
    #[serde(default)]
    pub target_id: Option<otto_core::Id>,
    pub name: String,
    pub kind: ImportConnectionKind,
    pub params: Value,
    #[serde(default)]
    pub environment: Option<otto_core::domain::Environment>,
    #[serde(default)]
    pub read_only: Option<bool>,
    /// `ParsedConnection::saved_password`, echoed back; stored on create only.
    #[serde(default)]
    pub saved_password: Option<String>,
    /// `ParsedConnection::saved_sr_password` (Kafka Schema Registry), stored on create only.
    #[serde(default)]
    pub saved_sr_password: Option<String>,
    /// Section for this row, overriding the request's `section_id`.
    #[serde(default)]
    pub section_id: Option<otto_core::Id>,
}

/// The upsert one import item becomes. An update keeps the target's name,
/// secret, command and (unless a section is chosen) folder; only a create
/// stores a saved password.
pub fn import_upsert(
    item: ImportCreateItem,
    section_id: Option<otto_core::Id>,
    existing: Option<&Connection>,
) -> otto_core::Result<otto_core::api::UpsertConnectionReq> {
    use otto_core::Error;
    let kind = item
        .kind
        .try_as_connection_kind()
        .ok_or_else(|| Error::Invalid("kafka profiles use the broker import path".into()))?;
    let section_id = item.section_id.or(section_id);
    let mut req = otto_core::api::UpsertConnectionReq {
        name: item.name,
        kind,
        params: item.params,
        secret: None,
        first_command: None,
        section_id: section_id.clone(),
        environment: item.environment,
        read_only: item.read_only,
    };
    match existing {
        Some(existing) => {
            if existing.kind != req.kind {
                return Err(Error::Invalid("import target kind does not match".into()));
            }
            let mut params = existing.params.as_object().cloned().unwrap_or_default();
            params.extend(req.params.as_object().cloned().unwrap_or_default());
            req.params = Value::Object(params);
            req.name = existing.name.clone();
            req.first_command = existing.first_command.clone();
            req.section_id = section_id.or_else(|| existing.section_id.clone());
        }
        None => {
            if let Some(token) = item.saved_password.as_deref() {
                req.secret = Some(navicat_decrypt(token).ok_or_else(|| {
                    Error::Invalid(
                        "the saved password could not be read; set it after import".into(),
                    )
                })?);
            }
        }
    }
    Ok(req)
}

/// Build the decrypted Kafka import payload. Passwords are decrypted ONLY on
/// create; updates preserve existing Keychain credentials.
pub fn build_kafka_import_item(
    item: ImportCreateItem,
    section_id: Option<otto_core::Id>,
    is_update: bool,
) -> otto_core::Result<KafkaImportItem> {
    use otto_core::Error;
    let (sasl_password, schema_registry_password) = if is_update {
        (None, None)
    } else {
        let sasl = match item.saved_password.as_deref() {
            Some(tok) => Some(navicat_decrypt(tok).ok_or_else(|| {
                Error::Invalid("the saved password could not be read; set it after import".into())
            })?),
            None => None,
        };
        let sr = match item.saved_sr_password.as_deref() {
            Some(tok) => Some(navicat_decrypt(tok).ok_or_else(|| {
                Error::Invalid(
                    "the saved schema registry password could not be read; set it after import"
                        .into(),
                )
            })?),
            None => None,
        };
        (sasl, sr)
    };
    Ok(KafkaImportItem {
        name: item.name,
        params: item.params,
        environment: item.environment,
        read_only: item.read_only,
        section_id: item.section_id.or(section_id),
        sasl_password,
        schema_registry_password,
    })
}

// ---------------------------------------------------------------------------
// Navicat password cipher (12+): AES-128-CBC/PKCS7, fixed public key and IV,
// upper-case hex. Obfuscation only — anyone with the file can decrypt it.
// ---------------------------------------------------------------------------

const NCX_KEY: &[u8; 16] = b"libcckeylibcckey";
const NCX_IV: &[u8; 16] = b"libcciv libcciv ";

/// Decrypt a Navicat 12+ password. `None` for anything else (Navicat 11's
/// Blowfish, a corrupt value, or text with control characters).
pub fn navicat_decrypt(hex_text: &str) -> Option<String> {
    let mut buf = hex::decode(hex_text.trim()).ok()?;
    if buf.is_empty() || buf.len() % 16 != 0 {
        return None;
    }
    let plain = cbc::Decryptor::<aes::Aes128>::new(NCX_KEY.into(), NCX_IV.into())
        .decrypt_padded::<Pkcs7>(&mut buf)
        .ok()?;
    let s = std::str::from_utf8(plain).ok()?;
    (!s.is_empty() && !s.chars().any(char::is_control)).then(|| s.to_string())
}

/// Encrypt like Navicat 12+, so a recoverable password from any file travels
/// to the browser and back in the same non-plaintext form.
pub fn navicat_encrypt(plain: &str) -> String {
    let n = plain.len();
    let mut buf = vec![0u8; n + 16 - n % 16];
    buf[..n].copy_from_slice(plain.as_bytes());
    match cbc::Encryptor::<aes::Aes128>::new(NCX_KEY.into(), NCX_IV.into())
        .encrypt_padded::<Pkcs7>(&mut buf, n)
    {
        Ok(ct) => hex::encode_upper(ct),
        Err(_) => String::new(),
    }
}

/// One connection that failed to create.
#[derive(Debug, Clone, Serialize)]
pub struct ImportFailure {
    pub name: String,
    pub error: String,
}

/// Result of a create batch (best-effort — partial successes are fine).
#[derive(Debug, Clone, Serialize)]
pub struct ImportCreateResult {
    pub updated: Vec<otto_core::domain::Connection>,
    pub skipped: Vec<String>,
    pub created: Vec<otto_core::domain::Connection>,
    pub failed: Vec<ImportFailure>,
    /// Created Kafka cluster profiles (`BrokerCluster` JSON objects).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub created_clusters: Vec<Value>,
    /// Updated Kafka cluster profiles (`BrokerCluster` JSON objects).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub updated_clusters: Vec<Value>,
}

// ---------------------------------------------------------------------------
// Engine → kind mapping (shared by every parser)
// ---------------------------------------------------------------------------

/// Map a tool's driver/provider/scheme token to an Otto kind, or describe why
/// it's unsupported. The token is matched case-insensitively on substrings so
/// it copes with `com.mysql.*`, `mysql8`, `mariadb`, `com_clickhouse`, etc.
fn kind_for_engine(token: &str) -> Result<ConnectionKind, String> {
    let t = token.to_ascii_lowercase();
    // Order matters: check the more specific engines before generic ones.
    if t.contains("clickhouse") {
        Ok(ConnectionKind::Clickhouse)
    } else if t.contains("mongo") {
        Ok(ConnectionKind::Mongodb)
    } else if t.contains("redis") {
        Ok(ConnectionKind::Redis)
    } else if t.contains("mariadb") || t.contains("mysql") {
        Ok(ConnectionKind::Mysql)
    } else if t.contains("postgre") || t.contains("postgis") {
        Ok(ConnectionKind::Postgres)
    } else if t.contains("sqlserver") || t.contains("mssql") || t.contains("microsoft") {
        Err("SQL Server is not supported by Otto".into())
    } else if t.contains("oracle") {
        Err("Oracle is not supported by Otto".into())
    } else if t.contains("sqlite") {
        Err("SQLite is not supported by Otto".into())
    } else {
        Err(format!("engine '{token}' is not supported by Otto"))
    }
}

// ---------------------------------------------------------------------------
// JDBC URL parsing (DataGrip + DBeaver fallback)
// ---------------------------------------------------------------------------

/// Parsed pieces of a JDBC URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JdbcParts {
    pub scheme: String,
    pub host: String,
    pub port: Option<u16>,
    pub db: Option<String>,
}

/// Parse a `jdbc:<scheme>://host[:port][/db][?params]` URL. Tolerant of a
/// missing port and a missing db; returns `None` when there's no usable host.
///
/// Also handles the JDBC-mongo shapes `jdbc:mongodb://…` / `jdbc:mongo://…`
/// and a leading `jdbc:` that some tools omit.
pub fn parse_jdbc_url(url: &str) -> Option<JdbcParts> {
    let url = url.trim();
    // Strip the leading `jdbc:` if present.
    let rest = url.strip_prefix("jdbc:").unwrap_or(url);
    let (scheme, after) = rest.split_once("://")?;
    let scheme = scheme.trim();
    if scheme.is_empty() {
        return None;
    }
    // authority is everything up to the first '/' or '?'.
    let auth_end = after.find(['/', '?']).unwrap_or(after.len());
    let authority = &after[..auth_end];
    // Drop any userinfo (`user:pass@`).
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, h)| h)
        .unwrap_or(authority);
    // A JDBC authority may list several hosts (mongo replica sets) — take the
    // first for host/port; the full URL is preserved by callers that need it.
    let first = host_port.split(',').next().unwrap_or(host_port);
    let (host, port) = split_host_port(first);
    if host.is_empty() {
        return None;
    }
    // db = the path segment after the authority, before '?'.
    let tail = &after[auth_end..];
    let db = tail
        .strip_prefix('/')
        .map(|s| s.split(['?', ';']).next().unwrap_or(s))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Some(JdbcParts {
        scheme: scheme.to_string(),
        host: host.to_string(),
        port,
        db,
    })
}

/// Split a `host[:port]` token. IPv6 in brackets (`[::1]:5432`) is handled.
fn split_host_port(s: &str) -> (&str, Option<u16>) {
    let s = s.trim();
    if let Some(rest) = s.strip_prefix('[') {
        // [ipv6]:port
        if let Some((h, p)) = rest.split_once("]:") {
            return (h, p.trim().parse().ok());
        }
        return (rest.trim_end_matches(']'), None);
    }
    match s.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() && p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty() => {
            (h, p.parse().ok())
        }
        _ => (s, None),
    }
}

// ---------------------------------------------------------------------------
// Param-builder helpers (emit the exact Otto create shapes)
// ---------------------------------------------------------------------------

/// URI authorities require brackets around literal IPv6 addresses.
fn mongo_host(host: &str, port: Option<u16>) -> String {
    let mut address = if host.parse::<std::net::Ipv6Addr>().is_ok() {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    if let Some(port) = port {
        use std::fmt::Write as _;
        let _ = write!(address, ":{port}");
    }
    address
}

/// Build a mongodb `conn_string` (mongosh URI) from parts. Uses the Otto
/// `{secret}` placeholder for the password when a username is known. Hosts is a
/// list of `host[:port]` strings (ports omitted for `+srv`).
fn build_mongo_conn_string(
    scheme: &str,
    username: Option<&str>,
    hosts: &[String],
    database: Option<&str>,
    options: &[(String, String)],
) -> String {
    let mut s = String::new();
    s.push_str(scheme);
    s.push_str("://");
    if let Some(u) = username.filter(|u| !u.is_empty()) {
        s.push_str(&encode_password(u));
        s.push_str(":{secret}@");
    }
    s.push_str(&hosts.join(","));
    s.push('/');
    if let Some(db) = database.filter(|d| !d.is_empty()) {
        s.push_str(&encode_password(db));
    }
    let qs: Vec<String> = options
        .iter()
        .filter(|(k, v)| !k.is_empty() && !v.is_empty())
        .map(|(k, v)| format!("{}={}", encode_password(k), encode_password(v)))
        .collect();
    if !qs.is_empty() {
        s.push('?');
        s.push_str(&qs.join("&"));
    }
    s
}

/// Attach an `ssh` tunnel block to host/port params, if a tunnel was found.
struct SshTunnel {
    host: String,
    port: Option<u16>,
    user: Option<String>,
    identity_file: Option<String>,
}

fn ssh_block(t: &SshTunnel) -> Value {
    let mut o = serde_json::Map::new();
    o.insert("host".into(), json!(t.host));
    if let Some(p) = t.port {
        o.insert("port".into(), json!(p));
    }
    if let Some(u) = &t.user {
        o.insert("user".into(), json!(u));
    }
    if let Some(k) = &t.identity_file {
        o.insert("identity_file".into(), json!(k));
    }
    Value::Object(o)
}

/// A `tls` params block. `mode` MUST be one of `disabled` / `preferred` /
/// `required` (the `TlsMode` variants). `verify` is emitted **explicitly** —
/// import defaults to NOT verifying the server certificate (accept self-signed /
/// private CAs), because import sources rarely carry a reliable CA-verify intent
/// and a forced `verify=true` breaks the common case of staging servers with
/// self-signed certs. A CA cert (or a source mode that explicitly verifies) flips
/// it back on.
fn tls_block(mode: &str, verify: bool, ca_cert: Option<&str>) -> Value {
    let mut o = serde_json::Map::new();
    o.insert("mode".into(), json!(mode));
    o.insert("verify".into(), json!(verify));
    if let Some(ca) = ca_cert.filter(|c| !c.is_empty()) {
        o.insert("ca_cert".into(), json!(ca));
    }
    Value::Object(o)
}

// ---------------------------------------------------------------------------
// 1. MySQL Workbench  (connections.xml — Borland-GRT)
// ---------------------------------------------------------------------------

/// Parse MySQL Workbench `connections.xml`. Always yields MySQL connections.
pub fn parse_mysql_workbench(content: &str) -> (Vec<ParsedConnection>, Vec<String>) {
    let mut out = Vec::new();
    let mut warnings = Vec::new();
    let doc = match roxmltree::Document::parse(content) {
        Ok(d) => d,
        Err(e) => {
            warnings.push(format!("could not parse connections.xml: {e}"));
            return (out, warnings);
        }
    };

    for node in doc
        .descendants()
        .filter(|n| n.attribute("struct-name") == Some("db.mgmt.Connection"))
    {
        // <value type="string" key="name">…</value>
        let name = child_value(&node, "name").unwrap_or_default();
        let name = if name.trim().is_empty() {
            "Unnamed".to_string()
        } else {
            name
        };
        // <value type="dict" key="parameterValues"> { hostName, port, userName, schema, useSSL, ssl* }
        let params_node = node
            .children()
            .find(|c| c.attribute("key") == Some("parameterValues"));
        let pv = params_node.as_ref();
        let host = pv
            .and_then(|n| dict_value(n, "hostName"))
            .unwrap_or_default();
        let port = pv
            .and_then(|n| dict_value(n, "port"))
            .and_then(|s| s.trim().parse::<u16>().ok());
        let user = pv
            .and_then(|n| dict_value(n, "userName"))
            .unwrap_or_default();
        let schema = pv.and_then(|n| dict_value(n, "schema")).unwrap_or_default();
        let use_ssl = pv
            .and_then(|n| dict_value(n, "useSSL"))
            .and_then(|s| s.trim().parse::<i64>().ok())
            .unwrap_or(0);
        let ssl_ca = pv.and_then(|n| dict_value(n, "sslCA"));

        if host.trim().is_empty() {
            // A connection with no host is unusable — skip with a warning.
            warnings.push(format!("'{name}' has no host — skipped"));
            continue;
        }

        let mut params = serde_json::Map::new();
        params.insert("host".into(), json!(host));
        if let Some(p) = port {
            params.insert("port".into(), json!(p));
        }
        if !user.trim().is_empty() {
            params.insert("user".into(), json!(user));
        }
        if !schema.trim().is_empty() {
            params.insert("db".into(), json!(schema));
        }
        // Workbench `useSSL`: 0=No, 1=If available, 2=Require, 3=Require+Verify CA,
        // 4=Require+Verify Identity. Map the level to mode + verify precisely so a
        // "Require" (2) connection is NOT silently forced to verify the cert — the
        // exact surprise that broke imports. A provided CA implies verification.
        if use_ssl >= 1 {
            // Only levels 3/4 verify the certificate; 1/2 just encrypt. The CA is
            // still carried through (harmless when not verifying) so the user can
            // flip verification on later without re-entering it.
            let (mode, verify) = match use_ssl {
                1 => ("preferred", false),
                2 => ("required", false),
                _ => ("required", true), // 3 = verify CA, 4 = verify identity
            };
            params.insert("tls".into(), tls_block(mode, verify, ssl_ca.as_deref()));
        }
        // "Standard TCP/IP over SSH": sshHost is `host[:port]`.
        if let Some(ssh_host) = pv.and_then(|n| dict_value(n, "sshHost")) {
            let (host, port) = split_host_port(&ssh_host);
            let tunnel = SshTunnel {
                host: host.to_string(),
                port,
                user: pv.and_then(|n| dict_value(n, "sshUserName")),
                identity_file: pv.and_then(|n| dict_value(n, "sshKeyFile")),
            };
            params.insert("ssh".into(), ssh_block(&tunnel));
        }
        let params = Value::Object(params);

        out.push(ParsedConnection {
            source: ImportSource::MysqlWorkbench,
            name,
            kind: Some(ImportConnectionKind::Mysql),
            note: tls_note(&params),
            params,
            supported: true,
            needs_password: !user.trim().is_empty(),
            ..Default::default()
        });
    }
    (out, warnings)
}

/// A direct `<value key="…">text</value>` child of an element.
fn child_value(node: &roxmltree::Node, key: &str) -> Option<String> {
    node.children()
        .find(|c| c.attribute("key") == Some(key))
        .and_then(|c| c.text())
        .map(str::to_string)
}

/// A `<value key="…">text</value>` inside a `parameterValues` dict node.
fn dict_value(dict: &roxmltree::Node, key: &str) -> Option<String> {
    dict.children()
        .find(|c| c.attribute("key") == Some(key))
        .and_then(|c| c.text())
        .map(str::to_string)
        .filter(|s| !s.is_empty())
}

// ---------------------------------------------------------------------------
// 2. DBeaver  (data-sources.json)
// ---------------------------------------------------------------------------

/// Parse DBeaver `data-sources.json`.
pub fn parse_dbeaver(content: &str) -> (Vec<ParsedConnection>, Vec<String>) {
    let mut out = Vec::new();
    let mut warnings = Vec::new();
    let root: Value = match serde_json::from_str(content) {
        Ok(v) => v,
        Err(e) => {
            warnings.push(format!("could not parse data-sources.json: {e}"));
            return (out, warnings);
        }
    };
    let conns = match root.get("connections").and_then(Value::as_object) {
        Some(m) => m,
        None => return (out, warnings),
    };

    for (_id, c) in conns {
        let name = c
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Unnamed")
            .to_string();
        let provider = c.get("provider").and_then(Value::as_str).unwrap_or("");
        let driver = c.get("driver").and_then(Value::as_str).unwrap_or("");
        let cfg = c.get("configuration").cloned().unwrap_or_else(|| json!({}));

        // provider is the most reliable engine token; fall back to driver/url.
        let url = cfg.get("url").and_then(Value::as_str).unwrap_or("");
        let jdbc = parse_jdbc_url(url);
        let token = if !provider.is_empty() && !provider.eq_ignore_ascii_case("generic") {
            provider
        } else if !driver.is_empty() {
            driver
        } else {
            // A host or database name may contain another engine's name.
            jdbc.as_ref().map_or("", |j| j.scheme.as_str())
        };
        let kind = match kind_for_engine(token) {
            Ok(k) => k,
            Err(note) => {
                out.push(unsupported(ImportSource::Dbeaver, name, note));
                continue;
            }
        };

        let host = cfg.get("host").and_then(Value::as_str).unwrap_or("");
        let port = json_port(cfg.get("port"));
        let database = cfg
            .get("database")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty());
        // DBeaver does not store the username in the clear here (it lives in the
        // encrypted credentials store), but the JDBC URL sometimes carries it.
        let url_user = jdbc.as_ref().and_then(|_| user_from_jdbc(url));

        // SSH tunnel handler.
        let ssh = dbeaver_ssh_tunnel(&cfg);
        // SSL: any handler key containing "ssl" that is enabled, or a `*-ssl`.
        // DBeaver only says SSL is on, not whether it verifies: import
        // required-without-verify (self-signed staging servers connect) and say so.
        let tls = dbeaver_ssl(&cfg).then(|| tls_block("required", false, None));

        // DBeaver may store only part of the endpoint outside its URL.
        // Keep explicit settings. Never borrow a port from a different host.
        let fallback = jdbc
            .as_ref()
            .filter(|j| host.is_empty() || host.eq_ignore_ascii_case(&j.host));
        let host = if host.is_empty() {
            let Some(j) = fallback else {
                warnings.push(format!("'{name}' has no host — skipped"));
                continue;
            };
            &j.host
        } else {
            host
        };
        let params = build_db_params(
            kind,
            host,
            port.or_else(|| fallback.and_then(|j| j.port)),
            url_user.as_deref(),
            database.or_else(|| fallback.and_then(|j| j.db.as_deref())),
            url,
            ssh.as_ref(),
            tls,
        );

        out.push(ParsedConnection {
            source: ImportSource::Dbeaver,
            name,
            kind: Some(kind.into()),
            note: tls_note(&params),
            params,
            supported: true,
            // username is in the encrypted store → always treat as needing a
            // password later.
            needs_password: true,
            // DBeaver writes a folder's full path ("Prod/EU").
            folder: c
                .get("folder")
                .and_then(Value::as_str)
                .filter(|f| !f.is_empty())
                .map(str::to_string),
            ..Default::default()
        });
    }
    (out, warnings)
}

/// Pull a `user:pass@`-style username out of a JDBC URL authority, if present.
fn user_from_jdbc(url: &str) -> Option<String> {
    let rest = url.strip_prefix("jdbc:").unwrap_or(url);
    let (_, after) = rest.split_once("://")?;
    let auth_end = after.find(['/', '?']).unwrap_or(after.len());
    let authority = &after[..auth_end];
    let (userinfo, _) = authority.rsplit_once('@')?;
    let user = userinfo.split(':').next().unwrap_or(userinfo);
    Some(user.to_string()).filter(|u| !u.is_empty())
}

/// Extract a DBeaver SSH tunnel block, if enabled.
fn dbeaver_ssh_tunnel(cfg: &Value) -> Option<SshTunnel> {
    let h = cfg.get("handlers")?.get("ssh_tunnel")?;
    // Honor the enabled flag (defaults to present-but-true if absent).
    if h.get("enabled").and_then(Value::as_bool) == Some(false) {
        return None;
    }
    let p = h.get("properties")?;
    let host = p.get("host").and_then(Value::as_str)?.to_string();
    if host.is_empty() {
        return None;
    }
    Some(SshTunnel {
        host,
        port: json_port(p.get("port")),
        user: p
            .get("userName")
            .or_else(|| p.get("user"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        identity_file: p
            .get("keyPath")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
    })
}

/// True when any DBeaver handler indicates SSL is enabled.
fn dbeaver_ssl(cfg: &Value) -> bool {
    let handlers = match cfg.get("handlers").and_then(Value::as_object) {
        Some(h) => h,
        None => return false,
    };
    handlers
        .iter()
        .any(|(k, v)| k.contains("ssl") && v.get("enabled").and_then(Value::as_bool) != Some(false))
}

// ---------------------------------------------------------------------------
// 3. DataGrip  (dataSources.xml + dataSources.local.xml)
// ---------------------------------------------------------------------------

/// Side-channel user/SSL info from a `dataSources.local.xml`, keyed by uuid.
#[derive(Debug, Clone, Default)]
pub struct DatagripLocal {
    /// uuid → username
    pub users: std::collections::HashMap<String, String>,
    /// uuid → `<ssl-config><mode>` (e.g. `VERIFY_FULL`; empty when unset), only for enabled SSL
    pub ssl: std::collections::HashMap<String, String>,
    /// uuids whose data source goes through an SSH tunnel
    pub ssh: std::collections::HashSet<String>,
}

/// Parse a DataGrip `dataSources.local.xml` for `<user-name>` + `<ssl-config>`,
/// keyed by data-source `uuid`. Missing/garbled → empty maps.
pub fn parse_datagrip_local(content: &str) -> DatagripLocal {
    let mut local = DatagripLocal::default();
    let doc = match roxmltree::Document::parse(content) {
        Ok(d) => d,
        Err(_) => return local,
    };
    for ds in doc.descendants().filter(|n| n.has_tag_name("data-source")) {
        let uuid = match ds.attribute("uuid") {
            Some(u) => u.to_string(),
            None => continue,
        };
        if let Some(user) = ds
            .descendants()
            .find(|n| n.has_tag_name("user-name"))
            .and_then(|n| n.text())
            .filter(|s| !s.is_empty())
        {
            local.users.insert(uuid.clone(), user.to_string());
        }
        // <ssl-config><mode>…</mode></ssl-config> or an `enabled` attr.
        if let Some(ssl) = ds.descendants().find(|n| n.has_tag_name("ssl-config")) {
            let mode = ssl
                .descendants()
                .find(|n| n.has_tag_name("mode"))
                .and_then(|n| n.text())
                .unwrap_or("")
                .trim()
                .to_ascii_uppercase();
            if ssl.attribute("enabled") != Some("false") && mode != "DISABLED" {
                local.ssl.insert(uuid.clone(), mode);
            }
        }
        let ssh_on = ds
            .descendants()
            .find(|n| n.has_tag_name("ssh-properties"))
            .and_then(|n| n.descendants().find(|c| c.has_tag_name("enabled")))
            .and_then(|n| n.text())
            .is_some_and(|t| t.trim() == "true");
        if ssh_on {
            local.ssh.insert(uuid);
        }
    }
    local
}

/// Parse a DataGrip `dataSources.xml`, joining in a parsed `.local.xml`.
pub fn parse_datagrip(
    content: &str,
    local: &DatagripLocal,
) -> (Vec<ParsedConnection>, Vec<String>) {
    let mut out = Vec::new();
    let mut warnings = Vec::new();
    let doc = match roxmltree::Document::parse(content) {
        Ok(d) => d,
        Err(e) => {
            warnings.push(format!("could not parse dataSources.xml: {e}"));
            return (out, warnings);
        }
    };

    for ds in doc.descendants().filter(|n| n.has_tag_name("data-source")) {
        let name = ds
            .attribute("name")
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Unnamed")
            .to_string();
        let uuid = ds.attribute("uuid").unwrap_or("");

        // <driver-ref>mysql / mariadb / clickhouse / mongo / postgresql / redis</driver-ref>
        let driver_ref = ds
            .descendants()
            .find(|n| n.has_tag_name("driver-ref"))
            .and_then(|n| n.text())
            .unwrap_or("")
            .trim()
            .to_string();
        let jdbc_url = ds
            .descendants()
            .find(|n| n.has_tag_name("jdbc-url"))
            .and_then(|n| n.text())
            .unwrap_or("")
            .trim()
            .to_string();

        // Engine: prefer driver-ref; the jdbc scheme is the fallback.
        let token = if !driver_ref.is_empty() {
            driver_ref.clone()
        } else {
            parse_jdbc_url(&jdbc_url)
                .map(|j| j.scheme)
                .unwrap_or_default()
        };
        let kind = match kind_for_engine(&token) {
            Ok(k) => k,
            Err(note) => {
                out.push(unsupported(ImportSource::Datagrip, name, note));
                continue;
            }
        };

        let parts = match parse_jdbc_url(&jdbc_url) {
            Some(p) => p,
            None => {
                warnings.push(format!("'{name}' has no parseable JDBC URL — skipped"));
                continue;
            }
        };
        // Picked dataSources.xml files often arrive without a local sidecar.
        let url_user = user_from_jdbc(&jdbc_url);
        let user = local
            .users
            .get(uuid)
            .map(String::as_str)
            .or(url_user.as_deref());
        let tls = local
            .ssl
            .get(uuid)
            .map(|mode| tls_block("required", mode.starts_with("VERIFY"), None));

        let params = build_db_params(
            kind,
            &parts.host,
            parts.port,
            user,
            parts.db.as_deref(),
            &jdbc_url,
            None,
            tls,
        );
        let note = if local.ssh.contains(uuid) {
            Some("SSH tunnel not imported — add it in the form".to_string())
        } else {
            tls_note(&params)
        };

        out.push(ParsedConnection {
            source: ImportSource::Datagrip,
            name,
            kind: Some(kind.into()),
            params,
            supported: true,
            needs_password: user.is_some(),
            note,
            folder: ds
                .attribute("group")
                .filter(|g| !g.is_empty())
                .map(str::to_string),
            ..Default::default()
        });
    }
    (out, warnings)
}

// ---------------------------------------------------------------------------
// 4. NoSQLBooster  (app.json)
// ---------------------------------------------------------------------------

/// Parse NoSQLBooster `app.json`. Always yields MongoDB connections.
pub fn parse_nosqlbooster(content: &str) -> (Vec<ParsedConnection>, Vec<String>) {
    let mut out = Vec::new();
    let mut warnings = Vec::new();
    let root: Value = match serde_json::from_str(content) {
        Ok(v) => v,
        Err(e) => {
            warnings.push(format!("could not parse app.json: {e}"));
            return (out, warnings);
        }
    };
    let conns = match root.get("connections").and_then(Value::as_array) {
        Some(a) => a,
        None => return (out, warnings),
    };

    for c in conns {
        let name = c
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Unnamed")
            .to_string();
        let uri = match c.get("uri").and_then(Value::as_object) {
            Some(u) => u,
            None => {
                // Some entries may carry a raw connection string instead.
                if let Some(raw) = c.get("uri").and_then(Value::as_str) {
                    out.push(ParsedConnection {
                        source: ImportSource::Nosqlbooster,
                        name,
                        kind: Some(ImportConnectionKind::Mongodb),
                        params: json!({ "conn_string": raw }),
                        supported: true,
                        needs_password: raw.contains('@'),
                        note: None,
                        ..Default::default()
                    });
                } else {
                    warnings.push(format!("'{name}' has no URI — skipped"));
                }
                continue;
            }
        };

        let scheme = uri
            .get("scheme")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("mongodb");
        let is_srv = scheme.eq_ignore_ascii_case("mongodb+srv");
        let username = uri.get("username").and_then(Value::as_str);
        let database = uri.get("database").and_then(Value::as_str);

        // hosts: [{ host, port? }, …]; ports omitted for +srv.
        let hosts: Vec<String> = uri
            .get("hosts")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|h| {
                        let host = h.get("host").and_then(Value::as_str)?;
                        if host.is_empty() {
                            return None;
                        }
                        let port = json_port(h.get("port"));
                        Some(mongo_host(host, port.filter(|_| !is_srv)))
                    })
                    .collect()
            })
            .unwrap_or_default();

        if hosts.is_empty() {
            warnings.push(format!("'{name}' has no hosts — skipped"));
            continue;
        }

        // options → query string (authSource, ssl, replicaSet, …).
        let options: Vec<(String, String)> = uri
            .get("options")
            .and_then(Value::as_object)
            .map(|o| {
                o.iter()
                    .filter_map(|(k, v)| {
                        let val = match v {
                            Value::String(s) => s.clone(),
                            Value::Bool(b) => b.to_string(),
                            Value::Number(n) => n.to_string(),
                            _ => return None,
                        };
                        Some((k.clone(), val))
                    })
                    .collect()
            })
            .unwrap_or_default();

        let conn_string = build_mongo_conn_string(scheme, username, &hosts, database, &options);

        out.push(ParsedConnection {
            source: ImportSource::Nosqlbooster,
            name,
            kind: Some(ImportConnectionKind::Mongodb),
            params: json!({ "conn_string": conn_string }),
            supported: true,
            needs_password: username.map(|u| !u.is_empty()).unwrap_or(false),
            note: None,
            ..Default::default()
        });
    }
    (out, warnings)
}

// ---------------------------------------------------------------------------
// 5. Picked files: Navicat .ncx, Otto export, RedisInsight JSON
// ---------------------------------------------------------------------------

/// Largest picked file the scan accepts.
pub const MAX_IMPORT_FILE_BYTES: usize = 8 * 1024 * 1024;

/// Parse a file the user picked, detecting its format from the content.
pub fn parse_import_file(content: &str) -> ImportScanResult {
    use ImportSource::*;
    let text = content.trim_start_matches('\u{feff}').trim();
    let json = serde_json::from_str::<Value>(text).ok();
    let (source, (connections, warnings)) = match &json {
        _ if text.starts_with('<') && text.contains("<Connections") => (Navicat, parse_navicat_ncx(text)),
        _ if text.starts_with('<') && text.contains("db.mgmt.Connection") => {
            (MysqlWorkbench, parse_mysql_workbench(text))
        }
        _ if text.starts_with('<') && text.contains("<data-source") => {
            (Datagrip, parse_datagrip(text, &DatagripLocal::default()))
        }
        Some(root) if root["format"] == "otto-connections" => {
            let records = root["connections"].as_array().cloned().unwrap_or_default();
            (Otto, (parse_otto_export(&records), vec![]))
        }
        Some(root) if root["connections"].is_object() => (Dbeaver, parse_dbeaver(text)),
        Some(root) if root["connections"].is_array() => (Nosqlbooster, parse_nosqlbooster(text)),
        Some(Value::Array(items)) if items.iter().any(|r| r.get("host").is_some()) => {
            (Redisinsight, (parse_redisinsight(items), vec![]))
        }
        _ => match otto_csv_records(text) {
            Some((records, warnings)) => (Otto, (parse_otto_export(&records), warnings)),
            None => (Otto, (vec![], vec!["Not a connection file Otto can read. Pick an Otto export (.json or .csv), a Navicat .ncx, a RedisInsight export, or a MySQL Workbench, DBeaver, DataGrip or NoSQLBooster config file.".into()])),
        },
    };
    ImportScanResult {
        source,
        path: None,
        connections,
        warnings,
    }
}

/// The records of an Otto CSV export (its last column is `record_json`).
fn otto_csv_records(text: &str) -> Option<(Vec<Value>, Vec<String>)> {
    let rows = crate::conn_export::parse_csv(text).ok()?;
    let (head, rows) = rows.split_first()?;
    if head.last()?.as_str() != "record_json" {
        return None;
    }
    let mut records = Vec::new();
    let mut warnings = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let record = row
            .last()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok());
        match record {
            Some(value) if value.is_object() && row.len() == head.len() => records.push(value),
            _ => warnings.push(format!(
                "Skipped CSV record {} with invalid record_json or column count.",
                i + 2
            )),
        }
    }
    Some((records, warnings))
}

/// Otto's own export records (JSON or CSV `record_json`); every kind imports,
/// including Kafka clusters (`kind: "kafka"`).
pub fn parse_otto_export(records: &[Value]) -> Vec<ParsedConnection> {
    records
        .iter()
        .map(|r| {
            let name = r["name"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("Unnamed")
                .to_string();
            let Ok(kind) = serde_json::from_value::<ImportConnectionKind>(r["kind"].clone()) else {
                return unsupported(
                    ImportSource::Otto,
                    name,
                    format!("kind {} is not known to this Otto", r["kind"]),
                );
            };
            let params = r
                .get("params")
                .filter(|p| p.is_object())
                .cloned()
                .unwrap_or_else(|| json!({}));
            let password = r["password"].as_str().filter(|p| !p.is_empty());
            let (needs_password, saved_sr_password) = if kind == ImportConnectionKind::Kafka {
                let sr_pw = r["schema_registry_password"]
                    .as_str()
                    .filter(|p| !p.is_empty());
                let wants_sasl = params["sasl_username"]
                    .as_str()
                    .is_some_and(|u| !u.is_empty())
                    || matches!(
                        params["security_protocol"].as_str(),
                        Some("sasl_plaintext" | "sasl_ssl")
                    );
                let wants_sr = params["schema_registry_username"]
                    .as_str()
                    .is_some_and(|u| !u.is_empty());
                (
                    (password.is_none() && wants_sasl) || (sr_pw.is_none() && wants_sr),
                    sr_pw.map(navicat_encrypt),
                )
            } else {
                let wants_secret = params["user"].as_str().is_some_and(|u| !u.is_empty())
                    || params["conn_string"]
                        .as_str()
                        .is_some_and(|s| s.contains("{secret}"));
                (password.is_none() && wants_secret, None)
            };
            ParsedConnection {
                source: ImportSource::Otto,
                name,
                kind: Some(kind),
                params,
                supported: true,
                needs_password,
                saved_password: password.map(navicat_encrypt),
                saved_sr_password,
                environment: serde_json::from_value(r["environment"].clone()).ok(),
                read_only: r["read_only"].as_bool(),
                ..Default::default()
            }
        })
        .collect()
}

/// RedisInsight's JSON export (the shape Otto's own RedisInsight export writes).
pub fn parse_redisinsight(items: &[Value]) -> Vec<ParsedConnection> {
    items
        .iter()
        .filter_map(|r| {
            let host = r["host"].as_str().filter(|h| !h.is_empty())?;
            let mut p = serde_json::Map::new();
            p.insert("host".into(), json!(host));
            if let Some(port) = json_port(r.get("port")) {
                p.insert("port".into(), json!(port));
            }
            if let Some(db) = r["db"].as_u64().filter(|d| *d > 0) {
                p.insert("db".into(), json!(db.to_string()));
            }
            if let Some(user) = r["username"]
                .as_str()
                .filter(|u| !u.is_empty() && *u != "default")
            {
                p.insert("user".into(), json!(user));
            }
            if r["tls"].as_bool() == Some(true) {
                let verify = r["verifyServerCert"].as_bool().unwrap_or(false);
                let mut tls = tls_block("required", verify, r["caCert"]["certificate"].as_str());
                for (key, v) in [
                    ("client_cert", &r["clientCert"]["certificate"]),
                    ("client_key", &r["clientCert"]["key"]),
                    ("server_name", &r["tlsServername"]),
                ] {
                    if let Some(s) = v.as_str().filter(|s| !s.is_empty()) {
                        tls[key] = json!(s);
                    }
                }
                p.insert("tls".into(), tls);
            }
            let params = Value::Object(p);
            Some(ParsedConnection {
                source: ImportSource::Redisinsight,
                name: r["name"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(host)
                    .to_string(),
                kind: Some(ImportConnectionKind::Redis),
                note: tls_note(&params),
                params,
                supported: true,
                saved_password: r["password"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(navicat_encrypt),
                ..Default::default()
            })
        })
        .collect()
}

/// A Navicat attribute, matched case-insensitively; empty means absent.
fn ncx_attr<'a>(node: &roxmltree::Node<'a, '_>, key: &str) -> Option<&'a str> {
    node.attributes()
        .find(|a| a.name().eq_ignore_ascii_case(key))
        .map(|a| a.value().trim())
        .filter(|v| !v.is_empty())
}

fn ncx_true(node: &roxmltree::Node, key: &str) -> bool {
    ncx_attr(node, key).is_some_and(|v| v.eq_ignore_ascii_case("true"))
}

/// Navicat's `ConnType`: a numeric code or an engine name; the port decides
/// when it is missing.
fn navicat_kind(conn_type: &str, port: Option<u16>) -> Result<ConnectionKind, String> {
    use ConnectionKind::*;
    match conn_type {
        "1" | "5" => Ok(Mysql),
        "2" => Ok(Postgres),
        "8" => Ok(Mongodb),
        "9" => Ok(Redis),
        "3" => kind_for_engine("sqlite"),
        "4" => kind_for_engine("oracle"),
        "7" => kind_for_engine("sqlserver"),
        "" => match port {
            Some(3306) => Ok(Mysql),
            Some(5432) => Ok(Postgres),
            Some(27017) => Ok(Mongodb),
            Some(6379) => Ok(Redis),
            _ => Err("Navicat connection type is missing".into()),
        },
        t => kind_for_engine(t),
    }
}

/// A mongodb URI from a Navicat node: replica-set members (or Host/Port) and
/// the options Navicat keeps as attributes. The user is added later.
fn navicat_mongo_uri(
    c: &roxmltree::Node,
    host: &str,
    port: Option<u16>,
    db: Option<&str>,
) -> String {
    let srv = ncx_true(c, "UseSRVRecord") || ncx_true(c, "SRV");
    let addr = |h: &str, p: Option<u16>| mongo_host(h, p.filter(|_| !srv));
    let mut hosts: Vec<String> = c
        .descendants()
        .filter(|n| n.tag_name().name().eq_ignore_ascii_case("member"))
        .filter_map(|m| {
            Some(addr(
                ncx_attr(&m, "Host")?,
                ncx_attr(&m, "Port").and_then(|p| p.parse().ok()),
            ))
        })
        .collect();
    if hosts.is_empty() {
        hosts.push(addr(host, port));
    }
    let options: Vec<(String, String)> = [
        ("ReplicaSetName", "replicaSet"),
        ("AuthSource", "authSource"),
        ("AuthMechanism", "authMechanism"),
        ("ReadPreference", "readPreference"),
    ]
    .iter()
    .filter_map(|(attr, opt)| ncx_attr(c, attr).map(|v| (opt.to_string(), v.to_string())))
    .collect();
    build_mongo_conn_string(
        if srv { "mongodb+srv" } else { "mongodb" },
        None,
        &hosts,
        db,
        &options,
    )
}

/// Parse a Navicat `.ncx` export (File → Export Connections): one
/// `<Connection …/>` element per connection, everything in attributes.
pub fn parse_navicat_ncx(content: &str) -> (Vec<ParsedConnection>, Vec<String>) {
    let mut out = Vec::new();
    let mut warnings = Vec::new();
    let doc = match roxmltree::Document::parse(content) {
        Ok(d) => d,
        Err(e) => {
            warnings.push(format!("could not parse the .ncx file: {e}"));
            return (out, warnings);
        }
    };
    for c in doc.descendants().filter(|n| n.has_tag_name("Connection")) {
        let a = |key: &str| ncx_attr(&c, key);
        let name = a("ConnectionName").unwrap_or("Unnamed").to_string();
        let port = a("Port").and_then(|p| p.parse::<u16>().ok());
        if ncx_true(&c, "HTTP") {
            out.push(unsupported(
                ImportSource::Navicat,
                name,
                "HTTP tunnel is not supported by Otto".into(),
            ));
            continue;
        }
        let kind = match navicat_kind(a("ConnType").unwrap_or(""), port) {
            Ok(k) => k,
            Err(note) => {
                out.push(unsupported(ImportSource::Navicat, name, note));
                continue;
            }
        };
        let Some(host) = a("Host") else {
            warnings.push(format!("'{name}' has no host — skipped"));
            continue;
        };
        let user = a("UserName");
        let mut notes: Vec<&str> = Vec::new();

        let ssh_password =
            a("SSH_AuthenMethod").is_some_and(|m| m.eq_ignore_ascii_case("PASSWORD"));
        let ssh = if ncx_true(&c, "SSH") {
            a("SSH_Host").map(|h| SshTunnel {
                host: h.to_string(),
                port: a("SSH_Port").and_then(|p| p.parse().ok()),
                user: a("SSH_UserName").map(str::to_string),
                identity_file: a("SSH_PrivateKey")
                    .filter(|_| !ssh_password)
                    .map(str::to_string),
            })
        } else {
            None
        };
        if ssh.is_some() && ssh_password {
            notes.push("the SSH tunnel signs in with a password; Otto tunnels use a key or the agent, so add one in the form");
        }
        let tls = ncx_true(&c, "SSL").then(|| {
            let mode = a("SSL_PGSSLMode").unwrap_or("").to_ascii_uppercase();
            let ca = a("SSL_CACert");
            let level = if matches!(mode.as_str(), "PREFER" | "ALLOW") {
                "preferred"
            } else {
                "required"
            };
            let mut tls = tls_block(level, ca.is_some() || mode.starts_with("VERIFY"), ca);
            for (key, attr) in [
                ("client_cert", "SSL_ClientCert"),
                ("client_key", "SSL_ClientKey"),
            ] {
                if let Some(path) = a(attr) {
                    tls[key] = json!(path);
                }
            }
            tls
        });
        let mongo = (kind == ConnectionKind::Mongodb)
            .then(|| navicat_mongo_uri(&c, host, port, a("Database")));
        let params = build_db_params(
            kind,
            host,
            port,
            user,
            a("Database"),
            mongo.as_deref().unwrap_or(""),
            ssh.as_ref(),
            tls,
        );
        if tls_note(&params).is_some() {
            notes.push("TLS on, certificate not verified");
        }
        let (saved_password, needs_password) = match a("Password") {
            Some(hex) if navicat_decrypt(hex).is_some() => (Some(hex.to_string()), false),
            Some(_) => {
                notes.push(
                    "the saved password could not be read (older Navicat?), so set it after import",
                );
                (None, true)
            }
            None => (None, user.is_some()),
        };
        out.push(ParsedConnection {
            source: ImportSource::Navicat,
            name,
            kind: Some(kind.into()),
            params,
            supported: true,
            needs_password,
            note: (!notes.is_empty()).then(|| notes.join("; ")),
            saved_password,
            ..Default::default()
        });
    }
    (out, warnings)
}

// ---------------------------------------------------------------------------
// Shared param assembly
// ---------------------------------------------------------------------------

/// Build the Otto `params` object for a supported DB kind. MongoDB collapses
/// host/port/db/user into a `conn_string`; the others use host/port/user/db.
#[allow(clippy::too_many_arguments)]
fn build_db_params(
    kind: ConnectionKind,
    host: &str,
    port: Option<u16>,
    user: Option<&str>,
    db: Option<&str>,
    full_url: &str,
    ssh: Option<&SshTunnel>,
    tls: Option<Value>,
) -> Value {
    let mut p = serde_json::Map::new();
    match kind {
        ConnectionKind::Mongodb => {
            // Keep a mongodb URI whole (every replica-set host and option);
            // only its password becomes the `{secret}` placeholder.
            let url = full_url.trim();
            let url = url.strip_prefix("jdbc:").unwrap_or(url);
            let conn_string = if url.starts_with("mongodb://") || url.starts_with("mongodb+srv://")
            {
                mongo_uri_with_secret(url, user)
            } else {
                let hosts = vec![mongo_host(host, port)];
                build_mongo_conn_string("mongodb", user, &hosts, db, &[])
            };
            p.insert("conn_string".into(), json!(conn_string));
        }
        ConnectionKind::Redis => {
            p.insert("host".into(), json!(host));
            if let Some(port) = port {
                p.insert("port".into(), json!(port));
            }
            // redis db is numeric; only emit when the path was a bare number.
            // Both readers (terminal builder, Explorer config) read a string.
            if let Some(db) = db.and_then(|d| d.trim().parse::<u64>().ok()) {
                p.insert("db".into(), json!(db.to_string()));
            }
        }
        // mysql / clickhouse share { host, port, user, db }.
        _ => {
            p.insert("host".into(), json!(host));
            if let Some(port) = port {
                p.insert("port".into(), json!(port));
            }
            if let Some(user) = user.filter(|u| !u.is_empty()) {
                p.insert("user".into(), json!(user));
            }
            if let Some(db) = db.filter(|d| !d.is_empty()) {
                p.insert("db".into(), json!(db));
            }
        }
    }
    if let Some(ssh) = ssh {
        p.insert("ssh".into(), ssh_block(ssh));
    }
    if let Some(tls) = tls {
        p.insert("tls".into(), tls);
    }
    Value::Object(p)
}

/// The note for a row whose TLS does not verify the server certificate.
fn tls_note(params: &Value) -> Option<String> {
    (params["tls"]["verify"] == json!(false)).then(|| "TLS on, certificate not verified".into())
}

/// A mongodb URI with any inline password swapped for `{secret}`, and
/// `user:{secret}@` added when the URI has no userinfo but a user is known.
fn mongo_uri_with_secret(url: &str, user: Option<&str>) -> String {
    if let Ok(Some((template, _))) = otto_core::connection_credentials::extract_password(url) {
        return template;
    }
    let (scheme, rest) = url.split_once("://").unwrap_or(("mongodb", url));
    let auth_end = rest.find(['/', '?']).unwrap_or(rest.len());
    match user.filter(|u| !u.is_empty()) {
        Some(u) if !rest[..auth_end].contains('@') => {
            format!("{scheme}://{}:{{secret}}@{rest}", encode_password(u))
        }
        _ => url.to_string(),
    }
}

/// A `ParsedConnection` for an engine Otto doesn't support.
fn unsupported(source: ImportSource, name: String, note: String) -> ParsedConnection {
    ParsedConnection {
        source,
        name,
        kind: None,
        params: json!({}),
        supported: false,
        needs_password: false,
        note: Some(note),
        ..Default::default()
    }
}

/// Read a port from a JSON value that may be a number or a (possibly float)
/// string. DBeaver writes ports as strings and SSH ports sometimes as `22.0`.
fn json_port(v: Option<&Value>) -> Option<u16> {
    let port = match v? {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    (port.fract() == 0.0 && (1.0..=f64::from(u16::MAX)).contains(&port)).then_some(port as u16)
}

// ---------------------------------------------------------------------------
// Locator — default macOS config-file discovery
// ---------------------------------------------------------------------------

/// Expand a leading `~` to `$HOME`.
fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_default())
}

/// Locate + read + parse a tool, returning the scan result. Pure parsing is
/// delegated to the `parse_*` fns; this is the only place that touches disk.
pub fn scan_source(source: ImportSource) -> ImportScanResult {
    scan_source_in(&home(), source)
}

fn scan_source_in(home_dir: &Path, source: ImportSource) -> ImportScanResult {
    match source {
        ImportSource::MysqlWorkbench => scan_single(
            source,
            &home_dir.join("Library/Application Support/MySQL/Workbench/connections.xml"),
            parse_mysql_workbench,
        ),
        ImportSource::Dbeaver => scan_dbeaver(home_dir),
        ImportSource::Datagrip => scan_datagrip(home_dir),
        ImportSource::Nosqlbooster => scan_single(
            source,
            &home_dir.join("Library/Application Support/NoSQLBooster for MongoDB/app.json"),
            parse_nosqlbooster,
        ),
        ImportSource::Navicat | ImportSource::Otto | ImportSource::Redisinsight => {
            ImportScanResult {
                warnings: vec![format!(
                    "{} connections are imported from an exported file: choose the file",
                    source.label()
                )],
                ..empty_scan(source)
            }
        }
    }
}

/// Read a config file: `None` when absent; any other error becomes a
/// warning, so a permission problem never reads as "no connections".
#[allow(clippy::disallowed_methods)] // sync helper: only reached via scan_source, which http.rs runs in spawn_blocking
fn read_config(path: &Path, warnings: &mut Vec<String>) -> Option<String> {
    match std::fs::read_to_string(path) {
        Ok(content) => Some(content),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            warnings.push(format!(
                "found {} but could not read it: {e}",
                path.display()
            ));
            None
        }
    }
}

/// Scan a tool that keeps one config file.
fn scan_single(
    source: ImportSource,
    path: &Path,
    parse: fn(&str) -> (Vec<ParsedConnection>, Vec<String>),
) -> ImportScanResult {
    let mut warnings = Vec::new();
    let Some(content) = read_config(path, &mut warnings) else {
        return ImportScanResult {
            warnings,
            ..empty_scan(source)
        };
    };
    let (connections, more) = parse(&content);
    warnings.extend(more);
    ImportScanResult {
        source,
        path: Some(path.to_string_lossy().into_owned()),
        connections,
        warnings,
    }
}

/// Cheap presence probe for a tool (used by the `sources` endpoint).
/// Checks default locations with `stat` only — never reads or parses config
/// files and bounds project-dir probing so the chooser avoids doing the full
/// scan work before a user picks a tool.
pub fn source_status(source: ImportSource) -> SourceStatus {
    source_status_in(&home(), source)
}

fn source_status_in(home_dir: &Path, source: ImportSource) -> SourceStatus {
    let path = probe_source_path(home_dir, source);
    let present = path.is_some();
    SourceStatus {
        source,
        label: source.label().to_string(),
        present,
        path,
        count: None,
    }
}

#[allow(clippy::disallowed_methods)] // sync helper: only reached via source_status, which http.rs runs in spawn_blocking
fn probe_source_path(home_dir: &Path, source: ImportSource) -> Option<String> {
    match source {
        ImportSource::MysqlWorkbench => {
            let path = home_dir.join("Library/Application Support/MySQL/Workbench/connections.xml");
            path.is_file().then(|| path.to_string_lossy().into_owned())
        }
        ImportSource::Nosqlbooster => {
            let path =
                home_dir.join("Library/Application Support/NoSQLBooster for MongoDB/app.json");
            path.is_file().then(|| path.to_string_lossy().into_owned())
        }
        ImportSource::Dbeaver => {
            let base = home_dir.join("Library/DBeaverData");
            for ws in glob_dirs(&base, "workspace") {
                for cand in dbeaver_candidates(&ws) {
                    if cand.is_file() {
                        return Some(cand.to_string_lossy().into_owned());
                    }
                }
            }
            None
        }
        ImportSource::Datagrip => {
            let jb = home_dir.join("Library/Application Support/JetBrains");
            for ide in glob_dirs(&jb, "DataGrip") {
                let xml = ide.join("options/dataSources.xml");
                if xml.is_file() {
                    return Some(xml.to_string_lossy().into_owned());
                }
            }
            find_idea_datasources_in(home_dir, 1, MAX_IDEA_SCAN_DIRS)
                .into_iter()
                .next()
                .map(|p| p.to_string_lossy().into_owned())
        }
        ImportSource::Navicat | ImportSource::Otto | ImportSource::Redisinsight => None,
    }
}

fn scan_dbeaver(home_dir: &Path) -> ImportScanResult {
    // workspace6 is current; older/newer variants exist. Glob all and merge.
    let base = home_dir.join("Library/DBeaverData");
    let mut found = Vec::new();
    let mut warnings = Vec::new();
    let mut first_path: Option<String> = None;
    for ws in glob_dirs(&base, "workspace") {
        // <ws>/<project>/.dbeaver/data-sources.json AND <ws>/.dbeaver/…
        for cand in dbeaver_candidates(&ws) {
            if let Some(content) = read_config(&cand, &mut warnings) {
                if first_path.is_none() {
                    first_path = Some(cand.to_string_lossy().into_owned());
                }
                let (conns, mut w) = parse_dbeaver(&content);
                found.extend(conns);
                warnings.append(&mut w);
            }
        }
    }
    ImportScanResult {
        source: ImportSource::Dbeaver,
        path: first_path,
        connections: dedupe(found),
        warnings: dedupe_warnings(warnings),
    }
}

/// All `.dbeaver/data-sources.json` files under one DBeaver workspace dir:
/// `<ws>/.dbeaver/…` plus each `<ws>/<project>/.dbeaver/…`.
#[allow(clippy::disallowed_methods)] // sync helper: only reached via scan_source, which http.rs runs in spawn_blocking
fn dbeaver_candidates(ws: &Path) -> Vec<PathBuf> {
    let mut out = vec![ws.join(".dbeaver/data-sources.json")];
    if let Ok(rd) = std::fs::read_dir(ws) {
        for e in rd.flatten() {
            if e.path().is_dir() {
                out.push(e.path().join(".dbeaver/data-sources.json"));
            }
        }
    }
    out
}

fn scan_datagrip(home_dir: &Path) -> ImportScanResult {
    let mut found = Vec::new();
    let mut warnings = Vec::new();
    let mut first_path: Option<String> = None;

    // (a) IDE-global: ~/Library/Application Support/JetBrains/DataGrip*/options/dataSources.xml
    let jb = home_dir.join("Library/Application Support/JetBrains");
    for ide in glob_dirs(&jb, "DataGrip") {
        let xml = ide.join("options/dataSources.xml");
        let local = ide.join("options/dataSources.local.xml");
        if let Some(content) = read_config(&xml, &mut warnings) {
            if first_path.is_none() {
                first_path = Some(xml.to_string_lossy().into_owned());
            }
            let local_parsed = std::fs::read_to_string(&local)
                .map(|c| parse_datagrip_local(&c))
                .unwrap_or_default();
            let (conns, mut w) = parse_datagrip(&content, &local_parsed);
            found.extend(conns);
            warnings.append(&mut w);
        }
    }

    // (b) Project-level: bounded walk of $HOME for **/.idea/dataSources.xml.
    for xml in find_idea_datasources_in(home_dir, MAX_IDEA_FILES, MAX_IDEA_SCAN_DIRS) {
        let local = xml.with_file_name("dataSources.local.xml");
        if let Some(content) = read_config(&xml, &mut warnings) {
            if first_path.is_none() {
                first_path = Some(xml.to_string_lossy().into_owned());
            }
            let local_parsed = std::fs::read_to_string(&local)
                .map(|c| parse_datagrip_local(&c))
                .unwrap_or_default();
            let (conns, mut w) = parse_datagrip(&content, &local_parsed);
            found.extend(conns);
            warnings.append(&mut w);
        }
    }

    ImportScanResult {
        source: ImportSource::Datagrip,
        path: first_path,
        connections: dedupe(found),
        warnings: dedupe_warnings(warnings),
    }
}

fn empty_scan(source: ImportSource) -> ImportScanResult {
    ImportScanResult {
        source,
        path: None,
        connections: Vec::new(),
        warnings: Vec::new(),
    }
}

/// Immediate child dirs of `base` whose name starts with `prefix`.
#[allow(clippy::disallowed_methods)] // sync helper: only reached via scan_source, which http.rs runs in spawn_blocking
fn glob_dirs(base: &Path, prefix: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(base) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                    if name.starts_with(prefix) {
                        out.push(p);
                    }
                }
            }
        }
    }
    // Stable order so "first existing" is deterministic.
    out.sort();
    out
}

/// Directories never worth descending into during the project-level DataGrip
/// scan (huge, irrelevant, or system).
const SKIP_DIRS: &[&str] = &[
    "Library",
    "node_modules",
    ".Trash",
    ".git",
    "target",
    ".cargo",
    "Music",
    "Movies",
    "Pictures",
];

/// Max `.idea/dataSources.xml` files to collect during the bounded scan.
const MAX_IDEA_FILES: usize = 50;
/// Max directories to visit during the bounded project-level DataGrip scan so
/// a miss on a large home directory cannot walk unbounded subtrees.
const MAX_IDEA_SCAN_DIRS: usize = 2_000;
/// Bounded BFS of `$HOME` (maxdepth 4) for `.idea/dataSources.xml`, skipping
/// the heavy/system dirs in [`SKIP_DIRS`]. Capped at [`MAX_IDEA_FILES`] and
/// [`MAX_IDEA_SCAN_DIRS`].
#[allow(clippy::disallowed_methods)] // sync helper: only reached via scan_source / source_status, which http.rs runs in spawn_blocking
fn find_idea_datasources_in(root: &Path, max_files: usize, max_dirs: usize) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut visited_dirs = 0usize;
    // (dir, depth)
    let mut queue: std::collections::VecDeque<(PathBuf, usize)> = std::collections::VecDeque::new();
    queue.push_back((root.to_path_buf(), 0));
    while let Some((dir, depth)) = queue.pop_front() {
        if found.len() >= max_files || depth > 4 || visited_dirs >= max_dirs {
            continue;
        }
        visited_dirs += 1;
        let rd = match std::fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(_) => continue,
        };
        for e in rd.flatten() {
            let p = e.path();
            let name = match p.file_name().and_then(|n| n.to_str()) {
                Some(n) => n,
                None => continue,
            };
            if !p.is_dir() {
                continue;
            }
            if name == ".idea" {
                let xml = p.join("dataSources.xml");
                if xml.is_file() {
                    found.push(xml);
                    if found.len() >= max_files {
                        return found;
                    }
                }
                // Don't descend into .idea further.
                continue;
            }
            if SKIP_DIRS.contains(&name) || name.starts_with('.') {
                continue;
            }
            queue.push_back((p, depth + 1));
        }
    }
    found
}

/// Dedupe parsed connections by (name, params) so merging multiple DBeaver
/// workspaces or DataGrip projects doesn't list the same profile twice.
fn dedupe(conns: Vec<ParsedConnection>) -> Vec<ParsedConnection> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(conns.len());
    for c in conns {
        let key = format!("{}|{}", c.name, c.params);
        if seen.insert(key) {
            out.push(c);
        }
    }
    out
}

/// Drop repeated warnings, keeping first-seen order. JetBrains copies
/// `dataSources.xml` forward on every IDE upgrade (and DBeaver workspaces
/// repeat profiles), so one bad data source yields the same "skipped" line
/// per installed version — and the import preview keys its list by text.
fn dedupe_warnings(warnings: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    warnings
        .into_iter()
        .filter(|w| seen.insert(w.clone()))
        .collect()
}

#[cfg(test)]
mod tests;
