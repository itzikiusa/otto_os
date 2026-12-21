//! Host-access options on container create — ROOT ONLY (AZ-01).
//!
//! `docker run -v /Users/me:/h` hands the container (and anyone who can `exec`
//! into it) read/write access to the Mac owner's files, and `-v
//! /var/run/docker.sock` hands it the whole Docker engine. That is host
//! authority, like S3 `download-to` and SFTP host paths, so it is root-only:
//! a non-root person with `Containers: Edit`, a paired phone's device token
//! (whatever its role) and an agent credential are refused. Named and
//! anonymous volumes stay plain Edit.
//!
//! [`require_host_access`] is the ONE gate every container-create path calls.
//! Today `POST /containers/run` is the only one: `RunContainerReq` has no
//! `privileged` / network / pid / ipc / device / cap-add fields (unknown body
//! fields never reach Docker — the HostConfig is built field by field), and
//! stacks only start/stop/restart existing containers. A new create path or a
//! new HostConfig field must be classified here.

use otto_core::auth::{root_authority, AuthContext};
use otto_core::domain::User;
use otto_core::{Error, Result};

use crate::types::RunContainerReq;

/// True iff the `-v` / `Binds` entry mounts something from the HOST rather
/// than a named (or anonymous) Docker volume.
///
/// Docker reads `SRC:DST[:OPTS]`; a lone `DST` is an anonymous volume. `SRC`
/// is a named volume only when it is a valid volume name
/// (`[A-Za-z0-9][A-Za-z0-9_.-]*`); anything else — `/abs`, `~/x`, `./rel`,
/// `../rel`, `rel/dir`, `/var/run/docker.sock` — is a host path. Long
/// `--mount` syntax (`type=bind,source=…`) is classified as host access
/// unless it is explicitly `type=volume` with a valid name, and `type=tmpfs`
/// is allowed. Unclassifiable input fails closed (host access).
pub fn is_host_bind(spec: &str) -> bool {
    let spec = spec.trim();
    if spec.contains('=') {
        return long_syntax_is_host(spec);
    }
    let parts: Vec<&str> = spec.split(':').collect();
    match parts.as_slice() {
        // Anonymous volume: container path only.
        [dst] => !dst.starts_with('/'),
        [src, ..] => !is_volume_name(src),
        [] => true,
    }
}

fn long_syntax_is_host(spec: &str) -> bool {
    let mut kind = None;
    let mut source = None;
    for kv in spec.split(',') {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        match k.trim().to_ascii_lowercase().as_str() {
            "type" => kind = Some(v.trim().to_ascii_lowercase()),
            "source" | "src" => source = Some(v.trim().to_string()),
            _ => {}
        }
    }
    match kind.as_deref() {
        Some("tmpfs") => false,
        Some("volume") => source.is_some_and(|s| !is_volume_name(&s)),
        _ => true,
    }
}

fn is_volume_name(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// The host-access options `req` asks for, as user-facing labels (empty when
/// the request is plain Edit).
pub fn host_access_options(req: &RunContainerReq) -> Vec<String> {
    req.volumes
        .iter()
        .filter(|v| is_host_bind(v))
        .map(|v| {
            let src = v.split(':').next().unwrap_or(v);
            if src.contains("docker.sock") {
                format!("Docker socket mount `{src}`")
            } else {
                format!("host bind mount `{src}`")
            }
        })
        .collect()
}

/// Refuse host-access options unless the caller holds root authority with a
/// person's own credential at the Mac (not a device token, not an agent).
pub fn require_host_access(
    req: &RunContainerReq,
    user: Option<&User>,
    auth: Option<&AuthContext>,
) -> Result<()> {
    let refused = host_access_options(req);
    if refused.is_empty() {
        return Ok(());
    }
    let device = auth.is_some_and(|a| a.device_id.is_some());
    let root = user.is_some_and(|u| root_authority(u) && !u.disabled);
    if root && !device && !otto_core::auth::request_is_agent() {
        return Ok(());
    }
    let who = if device {
        "a paired phone cannot"
    } else {
        "only the root user can"
    };
    Err(Error::Forbidden(format!(
        "{who} give a container access to the Otto host computer — refused: {}. \
         Use a named volume instead",
        refused.join(", ")
    )))
}
