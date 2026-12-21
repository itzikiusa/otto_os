//! Small SFTP v3 request/response client for operations OpenSSH batch mode
//! cannot express reliably (readlink, exact attrs, conditional publication and
//! range verification). The system ssh client owns authentication and crypto.
//! Paths are length-prefixed data. Never invoke a shell or remote utility.
use super::{SftpSession, META_TIMEOUT};
use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};
use std::{io, path::Path, process::Stdio};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
};

pub const CHUNK: usize = 64 * 1024;
const POSIX_RENAME: &str = "posix-rename@openssh.com";
const STATVFS: &str = "statvfs@openssh.com";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Attributes {
    pub size: u64,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub modified: u32,
}
impl Attributes {
    pub fn file(&self) -> bool {
        self.mode & 0o170000 == 0o100000
    }
    pub fn directory(&self) -> bool {
        self.mode & 0o170000 == 0o040000
    }
}

fn failure(e: io::Error) -> Error {
    Error::Upstream(format!("SFTP connection interrupted: {e}"))
}
fn invalid() -> Error {
    Error::Upstream("Invalid response from SFTP server".into())
}
fn take<const N: usize>(data: &mut &[u8]) -> Result<[u8; N]> {
    let (value, rest) = data.split_at_checked(N).ok_or_else(invalid)?;
    *data = rest;
    value.try_into().map_err(|_| invalid())
}
fn number(data: &mut &[u8]) -> Result<u32> {
    Ok(u32::from_be_bytes(take(data)?))
}
fn long(data: &mut &[u8]) -> Result<u64> {
    Ok(u64::from_be_bytes(take(data)?))
}
fn field<'a>(data: &mut &'a [u8]) -> Result<&'a [u8]> {
    let size = number(data)? as usize;
    let (value, rest) = data.split_at_checked(size).ok_or_else(invalid)?;
    *data = rest;
    Ok(value)
}
fn append(out: &mut Vec<u8>, value: &[u8]) {
    out.extend((value.len() as u32).to_be_bytes());
    out.extend(value);
}
fn path_field(path: &str) -> Result<Vec<u8>> {
    if path.is_empty() || path.len() > 8192 || path.chars().any(char::is_control) {
        return Err(Error::Invalid("Invalid SFTP path".into()));
    }
    let mut out = Vec::new();
    append(&mut out, path.as_bytes());
    Ok(out)
}

pub struct Channel {
    process: Child,
    sequence: u32,
    pub atomic: bool,
    space: bool,
}
impl SftpSession {
    pub async fn channel(&self) -> Result<Channel> {
        let program = if self.program == Path::new("sftp") {
            Path::new("ssh")
        } else {
            &self.program
        };
        let process = Command::new(program)
            .args(self.client_args(true))
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(failure)?;
        let mut channel = Channel {
            process,
            sequence: 0,
            atomic: false,
            space: false,
        };
        let packet = channel.exchange(&[1, 0, 0, 0, 3]).await?;
        let mut input = packet.as_slice();
        if take::<1>(&mut input)? != [2] || number(&mut input)? != 3 {
            return Err(invalid());
        }
        while !input.is_empty() {
            let key = field(&mut input)?;
            let value = field(&mut input)?;
            if key == POSIX_RENAME.as_bytes() && value == b"1" {
                channel.atomic = true;
            }
            if key == STATVFS.as_bytes() && value == b"2" {
                channel.space = true;
            }
        }
        Ok(channel)
    }
}

impl Channel {
    async fn exchange(&mut self, data: &[u8]) -> Result<Vec<u8>> {
        tokio::time::timeout(META_TIMEOUT, async {
            let writer = self.process.stdin.as_mut().ok_or_else(invalid)?;
            writer.write_u32(data.len() as u32).await.map_err(failure)?;
            writer.write_all(data).await.map_err(failure)?;
            let reader = self.process.stdout.as_mut().ok_or_else(invalid)?;
            let len = reader.read_u32().await.map_err(failure)? as usize;
            if !(5..=256 * 1024).contains(&len) {
                return Err(invalid());
            }
            let mut packet = vec![0; len];
            reader.read_exact(&mut packet).await.map_err(failure)?;
            Ok(packet)
        })
        .await
        .map_err(|_| Error::Upstream("SFTP request timed out".into()))?
    }

    async fn request(&mut self, code: u8, body: Vec<u8>, expected: u8) -> Result<Vec<u8>> {
        self.sequence = self.sequence.wrapping_add(1);
        let mut request = vec![code];
        request.extend(self.sequence.to_be_bytes());
        request.extend(body);
        let response = self.exchange(&request).await?;
        let mut input = response.as_slice();
        let [kind] = take(&mut input)?;
        if number(&mut input)? != self.sequence {
            return Err(invalid());
        }
        if kind == 101 {
            let status = number(&mut input)?;
            return match status {
                0 if expected == 101 => Ok(Vec::new()),
                2 => Err(Error::NotFound("SFTP path".into())),
                3 => Err(Error::Forbidden("SFTP permission denied".into())),
                6 | 7 => Err(Error::Upstream("SFTP connection interrupted".into())),
                8 => Err(Error::Upstream(
                    "Operation unsupported by this SFTP server".into(),
                )),
                _ => Err(Error::Upstream(format!(
                    "SFTP server refused operation {code} (status {status})"
                ))),
            };
        }
        if kind != expected {
            return Err(invalid());
        }
        Ok(input.to_vec())
    }

    pub async fn attrs(&mut self, path: &str) -> Result<Option<Attributes>> {
        let packet = match self.request(7, path_field(path)?, 105).await {
            Ok(bytes) => bytes,
            Err(Error::NotFound(_)) => return Ok(None),
            Err(e) => return Err(e),
        };
        let mut input = packet.as_slice();
        if number(&mut input)? & 15 != 15 {
            return Err(Error::Upstream("Incomplete SFTP file attributes".into()));
        }
        let size = long(&mut input)?;
        let uid = number(&mut input)?;
        let gid = number(&mut input)?;
        let mode = number(&mut input)?;
        let _access = number(&mut input)?;
        let modified = number(&mut input)?;
        Ok(Some(Attributes {
            size,
            mode,
            uid,
            gid,
            modified,
        }))
    }

    pub async fn available(&mut self, path: &str) -> Result<Option<u64>> {
        if !self.space {
            return Ok(None);
        }
        let mut payload = path_field(STATVFS)?;
        payload.extend(path_field(path)?);
        let packet = self.request(200, payload, 201).await?;
        let mut input = packet.as_slice();
        let _block = long(&mut input)?;
        let unit = long(&mut input)?;
        let _total = long(&mut input)?;
        let _free = long(&mut input)?;
        Ok(long(&mut input)?.checked_mul(unit))
    }

    pub async fn readlink(&mut self, path: &str) -> Result<String> {
        let packet = self.request(19, path_field(path)?, 104).await?;
        let mut input = packet.as_slice();
        if number(&mut input)? != 1 {
            return Err(invalid());
        }
        String::from_utf8(field(&mut input)?.to_vec()).map_err(|_| invalid())
    }

    pub async fn open(&mut self, path: &str, write: bool, create: bool) -> Result<Vec<u8>> {
        let mut data = path_field(path)?;
        let flags: u32 = if create {
            0x2 | 0x8 | 0x20
        } else if write {
            0x2
        } else {
            1
        };
        data.extend(flags.to_be_bytes());
        // Newly staged deployments are private until verified.
        if create {
            data.extend(4u32.to_be_bytes());
            data.extend(0o600u32.to_be_bytes());
        } else {
            data.extend(0u32.to_be_bytes());
        }
        let packet = self.request(3, data, 102).await?;
        let mut handle = Vec::new();
        let raw = field(&mut packet.as_slice())?;
        if raw.len() > 256 {
            return Err(invalid());
        }
        append(&mut handle, raw);
        Ok(handle)
    }
    pub async fn close(&mut self, handle: Vec<u8>) -> Result<()> {
        self.request(4, handle, 101).await.map(|_| ())
    }
    pub async fn read(&mut self, handle: &[u8], offset: u64, limit: usize) -> Result<Vec<u8>> {
        let mut data = handle.to_vec();
        data.extend(offset.to_be_bytes());
        data.extend((limit.min(CHUNK) as u32).to_be_bytes());
        let packet = self.request(5, data, 103).await?;
        let bytes = field(&mut packet.as_slice())?;
        if bytes.is_empty() || bytes.len() > limit.min(CHUNK) {
            return Err(invalid());
        }
        Ok(bytes.to_vec())
    }
    pub async fn write(&mut self, handle: &[u8], offset: u64, bytes: &[u8]) -> Result<()> {
        if bytes.len() > CHUNK {
            return Err(invalid());
        }
        let mut data = handle.to_vec();
        data.extend(offset.to_be_bytes());
        append(&mut data, bytes);
        self.request(6, data, 101).await.map(|_| ())
    }
    pub async fn set_metadata(
        &mut self,
        handle: &[u8],
        mode: u32,
        modified: Option<u32>,
    ) -> Result<()> {
        let mut data = handle.to_vec();
        let flags: u32 = if modified.is_some() { 12 } else { 4 };
        data.extend(flags.to_be_bytes());
        data.extend((mode & 0o777).to_be_bytes());
        if let Some(time) = modified {
            data.extend(time.to_be_bytes());
            data.extend(time.to_be_bytes());
        }
        self.request(10, data, 101).await.map(|_| ())
    }
    pub async fn publish(&mut self, stage: &str, path: &str, overwrite: bool) -> Result<()> {
        let mut data = Vec::new();
        if overwrite {
            if !self.atomic {
                return Err(Error::Conflict(
                    "Server does not support atomic replacement".into(),
                ));
            }
            append(&mut data, POSIX_RENAME.as_bytes());
        }
        data.extend(path_field(stage)?);
        data.extend(path_field(path)?);
        self.request(if overwrite { 200 } else { 18 }, data, 101)
            .await
            .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_short_packets_and_invalid_paths() {
        assert!(field(&mut &[0, 0, 0, 2, 1][..]).is_err());
        assert!(path_field("/folder\n!x").is_err());
        assert_eq!(path_field("/a *").unwrap(), b"\0\0\0\x04/a *");
    }
}
