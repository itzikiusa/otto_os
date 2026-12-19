//! Destination paths never cross IPC. The bundled document gets a one-use
//! ticket, then sends bounded chunks. AppKit and the Tokio executor never
//! wait for disk writes or for someone to dismiss the Save sheet.
use super::{assets, bridge, on_main, Result, Webview};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use serde_json::Value;
use std::{
    ffi::{c_char, c_void, CStr, CString, OsStr},
    fs::{self, File, OpenOptions},
    io::Write,
    os::unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, Weak,
    },
    time::{Duration, Instant},
};
use tokio::sync::oneshot;
use uuid::Uuid;

const CHUNK_BYTES: usize = 256 * 1024;
const IDLE: Duration = Duration::from_secs(120);
const EXPIRED: &str = "This export ended. Start a new export.";
const BUSY: &str = "Wait for the current export to finish.";
const UNAVAILABLE: &str = "Close the other dialog or return to the original window and try again.";
const WRITE_FAILED: &str = "The file couldn't be saved. Check the destination and free space.";

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub(super) enum Request {
    Choose {
        name: String,
        size: u64,
    },
    Chunk {
        ticket: String,
        offset: u64,
        data: String,
    },
    Abort {
        ticket: String,
    },
}

fn permitted(label: &str, url: &url::Url) -> bool {
    bridge::local_view(label)
        && !crate::windows::is_aux(label)
        && assets::document(url)
        && crate::panes_policy::local_document(
            url.scheme(),
            url.host_str(),
            url.path(),
            url.fragment(),
        )
}

// The name comes from the exported document and can include URL components,
// a Content-Disposition header, or characters that hide the real extension.
fn suggestion(raw: &str) -> String {
    let name: String = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(*c, ':' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .collect();
    let name = name.trim().trim_start_matches('.').trim();
    if name.is_empty() || name.len() > 255 {
        "Otto export".to_owned()
    } else {
        name.to_owned()
    }
}

type Choice = Result<Option<PathBuf>>;
type Sender = oneshot::Sender<Choice>;
extern "C" {
    fn otto_choose_export(window: *mut c_void, suggestion: *const c_char, context: *mut c_void);
}

#[no_mangle]
extern "C" fn otto_export_choice(context: *mut c_void, path: *const c_char, cancelled: bool) {
    // SAFETY: download.m calls finish once per Box allocated in choose, and
    // borrows the file URL's filesystem representation only during this call.
    let sender = unsafe { Box::from_raw(context.cast::<Sender>()) };
    let result = if cancelled {
        Ok(None)
    } else if path.is_null() {
        Err(UNAVAILABLE.to_owned())
    } else {
        let bytes = unsafe { CStr::from_ptr(path) }.to_bytes();
        Ok(Some(PathBuf::from(OsStr::from_bytes(bytes))))
    };
    let _ = sender.send(result);
}

pub(super) type Source = Weak<Document>;

/// Called in the WebKit message callback. Holding a queued command or an open
/// Save sheet never extends the lifetime of the originating document.
pub(super) fn capture(view: &Webview) -> Option<Source> {
    if !permitted(view.label(), &view.url().ok()?) {
        return None;
    }
    Some(Arc::downgrade(&view.exports().ok()?))
}

async fn choose(view: &Webview, source: &Source, name: &str) -> Choice {
    let suggestion = CString::new(suggestion(name)).map_err(|_| "Invalid filename")?;
    let (tx, rx) = oneshot::channel::<Choice>();
    on_main(|| -> Result<()> {
        let window = view.window().ns_window()?;
        source.upgrade().ok_or(EXPIRED)?.can_choose()?;
        if !permitted(view.label(), &view.url()?) {
            return Err(UNAVAILABLE.into());
        }
        // SAFETY: live AppKit window on the main queue. The string is copied
        // synchronously and the callback owns the sender from this point.
        unsafe {
            otto_choose_export(
                window,
                suggestion.as_ptr(),
                Box::into_raw(Box::new(tx)).cast(),
            )
        };
        Ok(())
    })?;
    rx.await.map_err(|_| UNAVAILABLE)?
}

// Each View owns a new Document on every committed navigation. Closing a view,
// reloading or losing the WebContent process invalidates its tickets, even if
// the same view label is immediately reused.
#[derive(Default)]
pub(super) struct Document {
    closed: AtomicBool,
    transfer: Mutex<Option<Transfer>>,
}

impl Document {
    pub(super) fn invalidate(&self) {
        self.closed.store(true, Ordering::Release);
    }

    fn check(&self) -> Result<()> {
        if self.closed.load(Ordering::Acquire) {
            Err(EXPIRED.into())
        } else {
            Ok(())
        }
    }

    fn can_choose(&self) -> Result<()> {
        self.check()?;
        // Don't block AppKit on a transfer writing to a slow destination.
        if self.transfer.try_lock().map_err(|_| BUSY)?.is_some() {
            return Err(BUSY.into());
        }
        Ok(())
    }

    fn begin(&self, destination: Option<PathBuf>, size: u64) -> Result<Value> {
        let Some(destination) = destination else {
            return Ok(Value::Null);
        };
        let mut active = self.transfer.lock().map_err(|_| EXPIRED)?;
        self.check()?;
        if active.is_some() {
            return Err(BUSY.into());
        }
        let transfer = Transfer::new(destination, size)?;
        let ticket = transfer.ticket.clone();
        *active = Some(transfer);
        Ok(Value::String(ticket))
    }

    fn update(&self, ticket: &str, chunk: Option<(u64, String)>) -> Result<Value> {
        let mut active = self.transfer.lock().map_err(|_| EXPIRED)?;
        self.check()?;
        if !active.as_ref().is_some_and(|t| t.ticket == ticket) {
            return Err(EXPIRED.into());
        }
        // Removing before any fallible operation ensures cancellation and
        // malformed or interrupted writes drop the private partial file.
        let mut transfer = active.take().ok_or(EXPIRED)?;
        let Some((offset, data)) = chunk else {
            return Ok(Value::Null);
        };
        transfer.append(offset, data)?;
        if transfer.written == transfer.size {
            transfer.commit(self)?;
            Ok(Value::Bool(true))
        } else {
            *active = Some(transfer);
            Ok(Value::Bool(false))
        }
    }

    fn expire(&self, ticket: &str) -> bool {
        let Ok(mut active) = self.transfer.lock() else {
            return true;
        };
        let Some(t) = active.as_ref().filter(|t| t.ticket == ticket) else {
            return true;
        };
        if t.last_write.elapsed() < IDLE {
            return false;
        }
        active.take();
        true
    }
}

#[derive(PartialEq, Eq)]
struct Existing {
    dev: u64,
    inode: u64,
    len: u64,
    modified: std::time::SystemTime,
}

fn existing(path: &Path) -> Result<Option<Existing>> {
    use std::os::unix::fs::MetadataExt;
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => Ok(Some(Existing {
            dev: m.dev(),
            inode: m.ino(),
            len: m.len(),
            modified: m.modified().map_err(|_| WRITE_FAILED)?,
        })),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => Err("Choose a regular file as the export destination.".into()),
    }
}

struct Transfer {
    ticket: String,
    size: u64,
    written: u64,
    last_write: Instant,
    destination: PathBuf,
    previous: Option<Existing>,
    temporary: PathBuf,
    file: File,
}

impl Drop for Transfer {
    fn drop(&mut self) {
        if !self.temporary.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.temporary);
        }
    }
}

impl Transfer {
    fn new(destination: PathBuf, size: u64) -> Result<Self> {
        let previous = existing(&destination)?;
        let dir = destination
            .parent()
            .filter(|d| d.is_absolute())
            .ok_or(WRITE_FAILED)?;
        let temporary = dir.join(format!(".otto-{}.partial", Uuid::new_v4()));
        let file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&temporary)
            .map_err(|_| WRITE_FAILED)?;
        Ok(Self {
            ticket: Uuid::new_v4().to_string(),
            size,
            written: 0,
            last_write: Instant::now(),
            destination,
            previous,
            temporary,
            file,
        })
    }

    fn append(&mut self, offset: u64, encoded: String) -> Result<()> {
        if offset != self.written || encoded.len() > CHUNK_BYTES.div_ceil(3) * 4 {
            return Err("Invalid export position or chunk size.".into());
        }
        let bytes = STANDARD
            .decode(encoded)
            .map_err(|_| "Invalid export bytes.")?;
        if bytes.len() > CHUNK_BYTES
            || bytes.len() as u64 > self.size - self.written
            || (bytes.is_empty() && self.size != 0)
        {
            return Err("Invalid export length.".into());
        }
        self.file.write_all(&bytes).map_err(|_| WRITE_FAILED)?;
        self.written += bytes.len() as u64;
        self.last_write = Instant::now();
        Ok(())
    }

    fn commit(&mut self, document: &Document) -> Result<()> {
        self.file.sync_all().map_err(|_| WRITE_FAILED)?;
        if self.previous != existing(&self.destination)? {
            return Err(
                "The destination changed during export. Save again to choose a new file.".into(),
            );
        }
        document.check()?;
        if self.previous.is_some() {
            // NSSavePanel already asked for confirmation before replacing it.
            fs::rename(&self.temporary, &self.destination).map_err(|_| WRITE_FAILED)?;
        } else {
            let from =
                CString::new(self.temporary.as_os_str().as_bytes()).map_err(|_| WRITE_FAILED)?;
            let to =
                CString::new(self.destination.as_os_str().as_bytes()).map_err(|_| WRITE_FAILED)?;
            // SAFETY: both paths are NUL-terminated. RENAME_EXCL keeps a
            // newly created file at the chosen name intact.
            if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) } != 0 {
                return Err(WRITE_FAILED.into());
            }
        }
        self.temporary.clear();
        Ok(())
    }
}

pub(super) async fn save(view: &Webview, source: Source, request: Request) -> Result<Value> {
    match request {
        Request::Choose { name, size } => {
            let destination = choose(view, &source, &name).await?;
            let document = source.upgrade().ok_or(EXPIRED)?;
            let result = tokio::task::spawn_blocking(move || document.begin(destination, size))
                .await
                .map_err(|_| WRITE_FAILED)??;
            if let Value::String(ticket) = result.clone() {
                // Also clean abandoned transfers when a live document stops
                // responding. The timeout never extends the view's lifetime.
                tokio::spawn(async move {
                    loop {
                        tokio::time::sleep(IDLE).await;
                        let Some(owner) = source.upgrade() else { break };
                        let id = ticket.clone();
                        if tokio::task::spawn_blocking(move || owner.expire(&id))
                            .await
                            .unwrap_or(true)
                        {
                            break;
                        }
                    }
                });
            }
            Ok(result)
        }
        Request::Chunk {
            ticket,
            offset,
            data,
        } => tokio::task::spawn_blocking(move || {
            source
                .upgrade()
                .ok_or(EXPIRED)?
                .update(&ticket, Some((offset, data)))
        })
        .await
        .map_err(|_| WRITE_FAILED)?,
        Request::Abort { ticket } => tokio::task::spawn_blocking(move || {
            source.upgrade().ok_or(EXPIRED)?.update(&ticket, None)
        })
        .await
        .map_err(|_| WRITE_FAILED)?,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("otto-export-test-{}", Uuid::new_v4()));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
        fn path(&self) -> PathBuf {
            self.0.join("output.bin")
        }
        fn begin(&self, doc: &Document, size: u64) -> String {
            doc.begin(Some(self.path()), size)
                .unwrap()
                .as_str()
                .unwrap()
                .to_owned()
        }
        fn count(&self) -> usize {
            fs::read_dir(&self.0).unwrap().count()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn bundled_views_only_and_no_path_argument() {
        let index = url::Url::parse("tauri://localhost/index.html#/database").unwrap();
        for label in [
            "main",
            "w2",
            "otto-pane-w2",
            "popout-1",
            "host-room-1",
            "ide-2",
        ] {
            assert!(permitted(label, &index));
        }
        for label in [
            "otto-clipboard",
            "otto-tray",
            "otto-bar",
            "room-1",
            "remote-otto-2",
            "otto-browser-1",
        ] {
            assert!(!permitted(label, &index));
        }
        for other in [
            "tauri://localhost/#/room/guest",
            "tauri://localhost/#/s/token",
            "otto-preview://localhost/view",
            "https://example.com/",
        ] {
            assert!(!permitted("main", &url::Url::parse(other).unwrap()));
        }
        let extra =
            serde_json::json!({"kind":"choose","name":"ok","size":1,"destination":"elsewhere"});
        assert!(serde_json::from_value::<Request>(extra).is_err());
        assert_eq!(suggestion("/folder/fi:le\u{202e}\0.png"), "file.png");
        assert_eq!(suggestion("..\\.."), "Otto export");
        assert_eq!(suggestion("תמונה.png"), "תמונה.png");
    }

    #[tokio::test]
    async fn cancelled_sheet_returns_null_and_writes_nothing() {
        let (sender, receiver) = oneshot::channel::<Choice>();
        otto_export_choice(
            Box::into_raw(Box::new(sender)).cast(),
            std::ptr::null(),
            true,
        );
        let doc = Document::default();
        assert!(doc
            .begin(receiver.await.unwrap().unwrap(), 0)
            .unwrap()
            .is_null());
        assert!(doc.transfer.lock().unwrap().is_none());
    }

    #[test]
    fn private_staging_exact_binary_round_trip_and_one_shot_ticket() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = Fixture::new();
        let doc = Document::default();
        let sealed = vec![0xff; CHUNK_BYTES];
        let ticket = fixture.begin(&doc, (sealed.len() + 3) as u64);
        assert_eq!(
            doc.update(&ticket, Some((0, STANDARD.encode(&sealed))))
                .unwrap(),
            false
        );
        assert!(!fixture.path().exists());
        assert_eq!(fixture.count(), 1);
        let file = fs::read_dir(&fixture.0).unwrap().next().unwrap().unwrap();
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o077, 0);
        assert_eq!(
            doc.update(
                &ticket,
                Some((sealed.len() as u64, STANDARD.encode([0, 1, 2])))
            )
            .unwrap(),
            true
        );
        assert_eq!(
            fs::read(fixture.path()).unwrap(),
            [sealed, vec![0, 1, 2]].concat()
        );
        assert!(doc.update(&ticket, None).is_err());
        assert_eq!(fixture.count(), 1);
    }

    #[test]
    fn prior_file_is_untouched_until_confirmed_complete_write() {
        let fixture = Fixture::new();
        fs::write(fixture.path(), "old").unwrap();
        let doc = Document::default();
        let ticket = fixture.begin(&doc, 2);
        doc.update(&ticket, Some((0, STANDARD.encode("a"))))
            .unwrap();
        assert_eq!(fs::read(fixture.path()).unwrap(), b"old");
        assert_eq!(doc.update(&ticket, None).unwrap(), Value::Null);
        assert_eq!(fixture.count(), 1);
        let ticket = fixture.begin(&doc, 2);
        fs::write(fixture.path(), "changed").unwrap();
        assert!(doc
            .update(&ticket, Some((0, STANDARD.encode("ab"))))
            .is_err());
        assert_eq!(fs::read(fixture.path()).unwrap(), b"changed");
        let ticket = fixture.begin(&doc, 0);
        assert_eq!(doc.update(&ticket, Some((0, String::new()))).unwrap(), true);
        assert_eq!(fs::metadata(fixture.path()).unwrap().len(), 0);
        assert_eq!(fixture.count(), 1);
    }

    #[test]
    fn queued_requests_cannot_outlive_or_switch_documents() {
        let fixture = Fixture::new();
        let original = Arc::new(Document::default());
        let queued = Arc::downgrade(&original);
        assert!(original.can_choose().is_ok());
        fixture.begin(&original, 2);
        assert_eq!(original.can_choose().unwrap_err(), BUSY);
        original.invalidate();
        assert_eq!(queued.upgrade().unwrap().can_choose().unwrap_err(), EXPIRED);
        drop(original);
        let replacement = Arc::new(Document::default());
        assert!(queued.upgrade().is_none());
        assert!(replacement.can_choose().is_ok());
        assert_eq!(fixture.count(), 0);
    }

    #[test]
    fn discard_malformed_stale_expired_and_interrupted_transfers() {
        let fixture = Fixture::new();
        for (offset, data) in [
            (1, STANDARD.encode("z")),
            (0, "!!".to_owned()),
            (0, String::new()),
            (0, STANDARD.encode("extra")),
            (0, STANDARD.encode(vec![1; CHUNK_BYTES + 1])),
        ] {
            let doc = Document::default();
            let ticket = fixture.begin(&doc, 1);
            assert!(doc.update(&ticket, Some((offset, data))).is_err());
            assert_eq!(fixture.count(), 0);
        }
        let doc = Document::default();
        let ticket = fixture.begin(&doc, 1);
        assert!(!doc.expire(&ticket));
        doc.transfer.lock().unwrap().as_mut().unwrap().last_write -= IDLE;
        assert!(doc.expire(&ticket));
        assert_eq!(fixture.count(), 0);
        let next = fixture.begin(&doc, 1);
        assert!(doc.update(&ticket, None).is_err());
        assert!(Document::default().update(&next, None).is_err());
        assert!(doc.begin(Some(fixture.path()), 1).is_err());
        assert_eq!(fixture.count(), 1);
        doc.invalidate();
        assert!(doc.update(&next, Some((0, STANDARD.encode("z")))).is_err());
        drop(doc);
        assert_eq!(fixture.count(), 0);
    }
}
