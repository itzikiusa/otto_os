//! Explicit, owner-only checks. Never return process arguments or ssh logs.
use otto_core::{api::TestConnectionResp, domain::ConnectionKind, Error, Result};
use serde::{Deserialize, Serialize};
use std::{process::Stdio, time::Duration};
use tokio::{net::TcpListener, process::Command, time::timeout};

#[derive(Copy, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Inspect {
    LocalPort,
    ApiTunnel,
    SshConfig,
    SshDns,
    SshTransport,
    SshIdentity,
    Ssh,
}

#[derive(Deserialize)]
pub(crate) struct TestOptions {
    pub inspect: Option<Inspect>,
}

#[derive(Debug, Default, Serialize)]
pub(crate) struct Observations {
    pub dns: String,
    pub transport: String,
    pub identity: String,
    pub authentication: String,
    pub observed: Option<String>,
    pub saved: Vec<String>,
    pub endpoint: String,
    pub hops: Vec<String>,
    pub port: u16,
}

async fn owner(port: u16) -> Option<String> {
    let output = timeout(
        Duration::from_secs(2),
        Command::new("/usr/sbin/lsof")
            .args([
                "-nP",
                "-a",
                &format!("-i4TCP:{port}"),
                "-sTCP:LISTEN",
                "-Fpcn",
            ])
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    listener_label(&String::from_utf8_lossy(&output.stdout), port)
}

fn listener_label(text: &str, port: u16) -> Option<String> {
    let mut pid = None;
    let mut name = None;
    for line in text.lines() {
        if let Some(value) = line.strip_prefix('p') {
            pid = value.parse::<u32>().ok();
            name = None;
        } else if let Some(value) = line.strip_prefix('c') {
            name = Some(
                value
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(64)
                    .collect::<String>(),
            );
        } else if line == format!("n127.0.0.1:{port}") || line == format!("n*:{port}") {
            return Some(format!("{} (PID {})", name?, pid?));
        }
    }
    None
}

async fn check_port(params: &serde_json::Value) -> Result<TestConnectionResp> {
    let port = params
        .get("local_port")
        .and_then(|v| v.as_u64())
        .and_then(|p| u16::try_from(p).ok())
        .filter(|p| *p >= 1024)
        .ok_or_else(|| Error::Invalid("choose a local port from 1024 through 65535".into()))?;
    let ok = TcpListener::bind(("127.0.0.1", port)).await.is_ok();
    let message = if ok {
        format!("127.0.0.1:{port} is available now. It will be checked again at launch.")
    } else if let Some(label) = owner(port).await {
        format!(
            "127.0.0.1:{port} is in use by {label}. Choose another port or use a temporary one."
        )
    } else {
        format!("127.0.0.1:{port} is unavailable. Choose another port or use a temporary one.")
    };
    Ok(TestConnectionResp {
        ok,
        message,
        ..Default::default()
    })
}

fn fingerprint(line: &str) -> Option<String> {
    line.split_ascii_whitespace()
        .find(|word| {
            word.strip_prefix("SHA256:").is_some_and(|hash| {
                hash.len() == 43
                    && hash
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"+/".contains(&b))
            })
        })
        .map(str::to_owned)
}

fn report(log: &str, success: bool, hop: bool) -> Observations {
    let observed = log
        .lines()
        .filter_map(|line| line.strip_prefix("debug1: Server host key: "))
        .find_map(fingerprint);
    let line = |prefix: &str| log.lines().any(|l| l.starts_with(prefix));
    let verified = success
        || log
            .lines()
            .any(|l| l.starts_with("debug1: Host '") && l.contains("is known and matches"))
        || line("debug1: Authentications that can continue:");
    let connected = verified
        || observed.is_some()
        || line("debug1: Connection established.")
        || line("debug1: Remote protocol version");
    let resolved = connected || line("debug1: Connecting to ");
    let stage = |passed, attempted| {
        if passed {
            "Passed"
        } else if attempted {
            "Failed"
        } else {
            "Unknown"
        }
        .to_string()
    };
    Observations {
        dns: if hop {
            "Via SSH".to_string()
        } else {
            stage(resolved, log.contains("Could not resolve hostname"))
        },
        transport: stage(connected, resolved || log.contains("Connection closed")),
        identity: stage(
            verified,
            observed.is_some() || log.contains("Host key verification failed"),
        ),
        authentication: stage(
            success,
            verified && line("debug1: Authentications that can continue:"),
        ),
        observed,
        ..Default::default()
    }
}

fn ssh_args(params: &serde_json::Value) -> Result<Vec<String>> {
    let mut fields = params.clone();
    if let Some(port) = params.get("port").and_then(|p| p.as_str()) {
        let number = port
            .parse::<u16>()
            .map_err(|_| Error::Invalid("invalid SSH port".into()))?;
        fields["port"] = number.into();
    }
    let mut cfg: otto_ssh::SshTunnelConfig = serde_json::from_value(fields)
        .map_err(|_| Error::Invalid("invalid SSH settings".into()))?;
    cfg.proxy_jump = params
        .get("jump")
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .or(cfg.proxy_jump);
    cfg.validate()?;
    if cfg.port == 0 {
        return Err(Error::Invalid("invalid SSH port".into()));
    }
    let mut args = vec![
        "-oBatchMode=yes".into(),
        "-oStrictHostKeyChecking=yes".into(),
        "-oUpdateHostKeys=no".into(),
        "-oControlMaster=no".into(),
        "-oControlPath=none".into(),
        "-oConnectTimeout=5".into(),
        "-oClearAllForwardings=yes".into(),
        "-oLogLevel=DEBUG1".into(),
    ];
    if params.get("port").is_some() {
        args.extend(["-p".into(), cfg.port.to_string()]);
    }
    if let Some(path) = &cfg.identity_file {
        args.extend(["-i".into(), path.clone(), "-oIdentitiesOnly=yes".into()]);
    }
    if let Some(jump) = cfg.proxy_jump {
        args.extend(otto_ssh::inspection_jump_args(
            &jump,
            cfg.identity_file.as_deref(),
        ));
    }
    args.push("--".into());
    args.push(if cfg.user.is_empty() {
        cfg.host
    } else {
        format!("{}@{}", cfg.user, cfg.host)
    });
    Ok(args)
}

async fn run_tool(mut cmd: Command) -> Result<std::process::Output> {
    timeout(
        Duration::from_secs(12),
        cmd.kill_on_drop(true).stdin(Stdio::null()).output(),
    )
    .await
    .map_err(|_| Error::Upstream("SSH inspection timed out".into()))?
    .map_err(|_| Error::Upstream("Could not run the SSH inspection tool".into()))
}

/// Effective endpoint from OpenSSH. Proxy commands are never returned.
fn endpoint(text: &str) -> Result<(&str, u16, String)> {
    let get = |prefix: &str| text.lines().find_map(|line| line.strip_prefix(prefix));
    let host = get("hostname ")
        .filter(|s| otto_ssh::valid_ssh_host(s))
        .ok_or_else(|| Error::Invalid("SSH did not resolve a valid destination".into()))?;
    let host = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    let port = get("port ")
        .and_then(|s| s.parse::<u16>().ok())
        .filter(|p| *p > 0)
        .ok_or_else(|| Error::Invalid("SSH did not resolve a valid port".into()))?;
    let label = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    Ok((host, port, label))
}

async fn config_text(args: &[String]) -> Result<String> {
    let mut config = Command::new("ssh");
    config.arg("-G").args(args);
    let resolved = run_tool(config).await?;
    if !resolved.status.success() {
        return Err(Error::Invalid(
            "SSH couldn’t read the destination settings".into(),
        ));
    }
    Ok(String::from_utf8_lossy(&resolved.stdout).into_owned())
}

fn jump_settings(raw: &str) -> Result<serde_json::Value> {
    let mut params = serde_json::json!({});
    let address = if let Some((user, address)) = raw.rsplit_once('@') {
        params["user"] = user.into();
        address
    } else {
        raw
    };
    let host = match address.rsplit_once(':') {
        Some((host, port)) if host.ends_with(']') || !host.contains(':') => {
            params["port"] = port
                .parse::<u16>()
                .map_err(|_| Error::Invalid("invalid jump port".into()))?
                .into();
            host
        }
        _ => address,
    };
    params["host"] = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host)
        .into();
    Ok(params)
}

async fn jump_labels(chain: &str) -> Result<Vec<String>> {
    let mut hops = Vec::new();
    for hop in chain.split(',').take(8) {
        let args = ssh_args(&jump_settings(hop)?)?;
        let config = config_text(&args).await?;
        hops.push(endpoint(&config)?.2);
    }
    if chain.split(',').count() > hops.len() {
        hops.push("Additional hops".into());
    }
    Ok(hops)
}

async fn inspect_ssh(
    params: &serde_json::Value,
    mode: Inspect,
) -> Result<(TestConnectionResp, Observations)> {
    let args = ssh_args(params)?;
    let text = config_text(&args).await?;
    let get = |prefix: &str| text.lines().find_map(|line| line.strip_prefix(prefix));
    let (host, port, destination) = endpoint(&text)?;
    let chain = params
        .get("jump")
        .or_else(|| params.get("proxy_jump"))
        .and_then(|v| v.as_str())
        .or_else(|| get("proxyjump "))
        .filter(|s| !s.is_empty() && *s != "none");
    let hop = chain.is_some() || get("proxycommand ").is_some_and(|s| s != "none");
    let mut result = Observations {
        endpoint: destination,
        port,
        ..report("", false, hop)
    };
    let response = |ok: bool, message: &str| TestConnectionResp {
        ok,
        message: message.into(),
        ..Default::default()
    };
    if mode == Inspect::SshConfig {
        return Ok((response(true, "SSH settings resolved"), result));
    }
    if let Some(chain) = chain {
        result.hops = match timeout(Duration::from_secs(3), jump_labels(chain)).await {
            Ok(Ok(labels)) => labels,
            _ => vec!["Jump settings unavailable".into()],
        };
    } else if hop {
        result.hops.push("Custom SSH proxy".into());
    }
    if mode == Inspect::SshDns {
        // Never attempt to resolve private destinations on the local network
        // when SSH is delegating name resolution to a proxy.
        if hop {
            return Ok((
                response(
                    true,
                    "The SSH proxy resolves this destination. Check transport to verify the route.",
                ),
                result,
            ));
        }
        let resolved = timeout(
            Duration::from_secs(5),
            tokio::net::lookup_host((host, port)),
        )
        .await;
        let ok = resolved
            .ok()
            .and_then(|r| r.ok())
            .and_then(|mut addresses| addresses.next())
            .is_some();
        result.dns = if ok { "Passed" } else { "Failed" }.into();
        return Ok((
            response(
                ok,
                if ok {
                    "Name resolved"
                } else {
                    "Name lookup failed"
                },
            ),
            result,
        ));
    }
    let mut ssh = Command::new("ssh");
    if mode != Inspect::Ssh {
        // Use the configured proxy chain even for the handshake-only stages.
        // Do not offer credentials to the destination for these checks.
        ssh.arg("-oPreferredAuthentications=none");
    }
    ssh.args(args).arg("exit").stdout(Stdio::null());
    let output = run_tool(ssh).await?;
    let authenticated = output.status.success();
    let stages = report(&String::from_utf8_lossy(&output.stderr), authenticated, hop);
    result.dns = stages.dns;
    result.transport = stages.transport;
    if mode == Inspect::SshTransport {
        let ok = result.transport == "Passed";
        return Ok((
            response(
                ok,
                if ok {
                    "SSH transport reached"
                } else {
                    "SSH transport unavailable"
                },
            ),
            result,
        ));
    }
    result.observed = stages.observed;
    result.identity = stages.identity;
    let ok = if mode == Inspect::SshIdentity {
        result.identity == "Passed"
    } else {
        result.authentication = stages.authentication;
        authenticated
    };
    let lookup = if let Some(alias) = get("hostkeyalias ").filter(|s| otto_ssh::valid_ssh_host(s)) {
        alias.to_owned()
    } else if port == 22 {
        host.to_owned()
    } else {
        format!("[{host}]:{port}")
    };
    let mut keys = Command::new("ssh-keygen");
    keys.args(["-l", "-F", &lookup]);
    if let Ok(output) = run_tool(keys).await {
        result.saved = String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(fingerprint)
            .collect();
    }
    let message = if ok {
        "SSH check passed"
    } else {
        "SSH check failed. Verify the destination and host key before retrying."
    };
    Ok((
        TestConnectionResp {
            ok,
            message: message.into(),
            ..Default::default()
        },
        result,
    ))
}

pub(crate) async fn inspect(
    mode: Inspect,
    kind: ConnectionKind,
    params: &serde_json::Value,
    ctx: &dyn crate::ConnectionsCtx,
    user: &otto_core::domain::User,
) -> Result<(TestConnectionResp, Option<Observations>)> {
    if kind != ConnectionKind::Ssh {
        return Err(Error::Invalid(
            "SSH inspection requires an SSH profile".into(),
        ));
    }
    match mode {
        Inspect::ApiTunnel => {
            let id = params
                .get("ssh_connection_id")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| Error::Invalid("choose a saved SSH connection".into()))?
                .to_owned();
            let expected = params
                .get("expected")
                .filter(|v| v.is_object())
                .ok_or_else(|| Error::Invalid("review the saved SSH route".into()))?;
            let conn = ctx.connections().get(&id).await?;
            crate::http::check_conn_role(
                ctx,
                user,
                &conn,
                otto_core::domain::WorkspaceRole::Editor,
            )
            .await?;
            ctx.warm_api_tunnel(&id, &user.id, expected).await?;
            Ok((
                TestConnectionResp {
                    ok: true,
                    message: "API tunnel ready. No requests sent.".into(),
                    ..Default::default()
                },
                None,
            ))
        }
        Inspect::LocalPort => Ok((check_port(params).await?, None)),
        Inspect::Ssh
        | Inspect::SshConfig
        | Inspect::SshDns
        | Inspect::SshTransport
        | Inspect::SshIdentity => inspect_ssh(params, mode)
            .await
            .map(|(r, obs)| (r, Some(obs))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_hops_retain_distinct_ports_without_revealing_proxy_arguments() {
        let (host, port, label) =
            endpoint("hostname 2001:db8::10\nport 2203\nproxycommand do-not-display").unwrap();
        assert_eq!(host, "2001:db8::10");
        assert_eq!(port, 2203);
        assert_eq!(label, "[2001:db8::10]:2203");
        let params = jump_settings("ops@[2001:db8::10]:2203").unwrap();
        assert_eq!(
            params,
            serde_json::json!({"user":"ops","host":"2001:db8::10","port":2203})
        );
        assert!(jump_settings("office:invalid").is_err());
        assert!(endpoint("hostname -bad\nport 22").is_err());
        assert!(endpoint("hostname office\nport 0").is_err());
    }

    #[test]
    fn owner_is_limited_to_the_local_listener() {
        let list = "p12\ncprivate\nn10.0.0.1:5432\np94\ncpostgres\nn127.0.0.1:5432";
        assert_eq!(
            listener_label(list, 5432).as_deref(),
            Some("postgres (PID 94)")
        );
        assert!(listener_label(list, 543).is_none());
    }

    #[test]
    fn changed_host_and_disconnect_are_distinct() {
        let observed = format!("SHA256:{}", "B".repeat(43));
        let log = format!(
            "debug1: Server host key: ssh-ed25519 {observed}\nHost key verification failed."
        );
        let changed = report(&log, false, true);
        assert_eq!(changed.observed.as_deref(), Some(observed.as_str()));
        assert_eq!(changed.identity, "Failed");
        assert_eq!(changed.authentication, "Unknown");
        let disconnected = report("Connection closed", false, true);
        assert_eq!(disconnected.transport, "Failed");
        assert!(disconnected.observed.is_none());
        let banner = report(
            "Remote banner: Authenticated to host. Host is known and matches",
            false,
            false,
        );
        assert_eq!(banner.identity, "Unknown");
        assert_eq!(banner.authentication, "Unknown");
    }

    #[test]
    fn each_probe_keeps_its_own_target_via_the_shared_gateway() {
        for host in ["first.internal", "second.internal"] {
            let args = ssh_args(&serde_json::json!({"host":host,"jump":"gateway"})).unwrap();
            assert_eq!(args.last().unwrap(), host);
            assert!(args.windows(2).any(|pair| pair == ["-J", "gateway"]));
            assert!(args.iter().any(|a| a == "-oStrictHostKeyChecking=yes"));
        }
        assert!(ssh_args(&serde_json::json!({"host":"db","jump":"-bad"})).is_err());
        let args = ssh_args(&serde_json::json!({"host":"db","jump":"gateway","identity_file":"/keys/StrictHostKeyChecking=accept-new"})).unwrap();
        let proxy = args
            .iter()
            .find(|a| a.starts_with("ProxyCommand="))
            .unwrap();
        assert!(proxy.contains("'/keys/StrictHostKeyChecking=accept-new'"));
        assert!(proxy.contains(" -o StrictHostKeyChecking=yes -o UpdateHostKeys=no "));
    }
}
