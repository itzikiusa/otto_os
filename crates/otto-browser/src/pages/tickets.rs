//! Tickets of local pages. One stands for the login that asked, not for a
//! permission: [`super::serve`] asks everything again on every request.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::Json;
use otto_core::auth::{AuthContext, BearerToken};
use otto_core::domain::{Capability, Feature};
use otto_core::Id;
use serde::{Deserialize, Serialize};

use super::files::{page_facts, page_file_work};
use super::{Caller, Ctx, PagesResult};

/// A ticket not used for this long is gone…
const FILE_TICKET_IDLE: Duration = Duration::from_secs(30 * 60);
/// …and none lives longer than this.
const FILE_TICKET_MAX_AGE: Duration = Duration::from_secs(12 * 60 * 60);
const FILE_TICKETS_MAX: usize = 2_048;

/// No `Debug`: it holds a credential.
#[derive(Clone)]
pub(super) struct FileTicket {
    /// The login that asked. It ends with it: signed out, expired, phone
    /// removed, person disabled.
    pub(super) bearer: String,
    pub(super) user_id: Id,
    pub(super) device_id: Option<Id>,
    /// The feature that let this person ask: asked again on every request.
    pub(super) needs: (Feature, Capability),
    /// The status page it shows, and that page's workspace. Unpinned, it ends.
    pub(super) pin: Option<(Id, Id)>,
    /// The page itself (canonical).
    pub(super) page: PathBuf,
    /// Its folder, when the files beside it may be served too.
    pub(super) folder: Option<PathBuf>,
    pub(super) minted: Instant,
    pub(super) used: Instant,
}

/// In memory on purpose: a daemon restart ends every ticket.
static FILE_TICKETS: LazyLock<Mutex<HashMap<String, FileTicket>>> = LazyLock::new(Default::default);

fn mint_file_ticket(ticket: FileTicket) -> String {
    use rand::rand_core::UnwrapErr;
    use rand::rngs::SysRng;
    use rand::Rng;
    let mut bytes = [0u8; 32];
    UnwrapErr(SysRng).fill_bytes(&mut bytes);
    let id = hex::encode(bytes);
    let mut map = FILE_TICKETS.lock().unwrap_or_else(|p| p.into_inner());
    let now = ticket.minted;
    map.retain(|_, t| is_live(t, now));
    // Someone watching a page asks again and again. While half its life is
    // left, the same person gets the same address for the same page.
    if let Some((id, held)) = map.iter_mut().find(|(_, t)| can_reuse(t, &ticket)) {
        held.used = now;
        return id.clone();
    }
    if map.len() >= FILE_TICKETS_MAX {
        if let Some(oldest) = map
            .iter()
            .min_by_key(|(_, t)| t.used)
            .map(|(k, _)| k.clone())
        {
            map.remove(&oldest);
        }
    }
    map.insert(id.clone(), ticket);
    id
}

/// Is `held` the same person's ticket for the same page and files as `asked`,
/// with more than half its life left?
fn can_reuse(held: &FileTicket, asked: &FileTicket) -> bool {
    held.bearer == asked.bearer
        && held.user_id == asked.user_id
        && held.device_id == asked.device_id
        && held.pin == asked.pin
        && held.needs == asked.needs
        && held.page == asked.page
        && held.folder == asked.folder
        && asked.minted.saturating_duration_since(held.minted) < FILE_TICKET_MAX_AGE / 2
}

fn is_live(t: &FileTicket, now: Instant) -> bool {
    now.saturating_duration_since(t.used) < FILE_TICKET_IDLE
        && now.saturating_duration_since(t.minted) < FILE_TICKET_MAX_AGE
}

pub(super) fn use_file_ticket(id: &str, now: Instant) -> Option<FileTicket> {
    let mut map = FILE_TICKETS.lock().unwrap_or_else(|p| p.into_inner());
    let ticket = map.get_mut(id)?;
    if !is_live(ticket, now) {
        map.remove(id);
        return None;
    }
    ticket.used = now;
    Some(ticket.clone())
}

/// The login behind a live ticket, for the phones' tunnel: a frame cannot send
/// a token, so there the ticket has to say whose request this is.
pub fn ticket_login(id: &str) -> Option<String> {
    let map = FILE_TICKETS.lock().unwrap_or_else(|p| p.into_inner());
    map.get(id)
        .filter(|t| is_live(t, Instant::now()))
        .map(|t| t.bearer.clone())
}

/// The address of `page` behind a new ticket, below the daemon's own address.
pub(super) fn ticket_address(
    auth: &AuthContext,
    BearerToken(bearer): BearerToken,
    needs: (Feature, Capability),
    pin: Option<(Id, Id)>,
    page: PathBuf,
    folder: Option<PathBuf>,
) -> String {
    let name = page
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let now = Instant::now();
    let ticket = mint_file_ticket(FileTicket {
        bearer,
        user_id: auth.effective_user.id.clone(),
        device_id: auth.device_id.clone(),
        needs,
        pin,
        page,
        folder,
        minted: now,
        used: now,
    });
    // `Url` writes the name as one path segment (spaces, `#`, `?`, `%`).
    let mut url = reqwest::Url::parse("http://otto/browser/file/").expect("static url");
    if let Ok(mut segments) = url.path_segments_mut() {
        segments.pop_if_empty().push(&ticket).push(&name);
    }
    url.path().to_string()
}

#[derive(Deserialize)]
pub(super) struct FileTicketReq {
    path: String,
    /// The person allowed the folder of a page that starts alone.
    #[serde(default)]
    neighbours: bool,
}

#[derive(Serialize)]
pub(super) struct FileTicketResp {
    /// Path below the daemon's address (`/browser/file/…`).
    url: String,
    /// The canonical path.
    path: String,
    size: u64,
    version: Option<String>,
    /// `false`: the files beside the page are not served…
    neighbours: bool,
    /// …because of this: `wide`, `downloaded` or `shared`.
    alone: Option<&'static str>,
    /// The page loads module scripts, which do not run in a sandboxed frame.
    modules: bool,
}

/// `POST /browser/file-ticket` — `{path, neighbours?}`. Same feature tier as `/fs/read`
/// (Agents Edit), a person only.
pub(super) async fn file_ticket(
    State(ctx): State<Ctx>,
    Caller(auth): Caller,
    axum::Extension(bearer): axum::Extension<BearerToken>,
    Json(req): Json<FileTicketReq>,
) -> PagesResult<Json<FileTicketResp>> {
    auth.require_human()?;
    ctx.may_open_files(&auth).await?;
    let restricted = !auth.effective_user.is_root;
    let data_dir = ctx.data_dir().to_path_buf();
    let facts =
        page_file_work(move || page_facts(&req.path, restricted, &data_dir, req.neighbours))
            .await?;
    Ok(Json(FileTicketResp {
        path: facts.page.to_string_lossy().into_owned(),
        size: facts.size,
        version: facts.version,
        neighbours: facts.folder.is_ok(),
        alone: facts.folder.as_ref().err().map(|why| why.name()),
        modules: facts.modules,
        url: ticket_address(
            &auth,
            bearer,
            (Feature::Agents, Capability::Edit),
            None,
            facts.page,
            facts.folder.ok(),
        ),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ticket_ends_with_time() {
        let now = Instant::now();
        let id = mint_file_ticket(a_ticket("boss", "/tmp/a.html", None, now));
        assert!(use_file_ticket(&id, now + FILE_TICKET_IDLE - Duration::from_secs(1)).is_some());
        // Use keeps it alive…
        assert!(use_file_ticket(&id, now + FILE_TICKET_IDLE + Duration::from_secs(60)).is_some());
        // …idling, or half a day, does not.
        assert!(use_file_ticket(&id, now + FILE_TICKET_MAX_AGE).is_none());
        assert!(use_file_ticket(&id, now).is_none(), "gone for good");
    }

    fn a_ticket(user: &str, page: &str, folder: Option<&str>, minted: Instant) -> FileTicket {
        FileTicket {
            bearer: format!("login of {user}"),
            user_id: user.into(),
            device_id: None,
            needs: (Feature::Browser, Capability::View),
            pin: None,
            page: PathBuf::from(page),
            folder: folder.map(PathBuf::from),
            minted,
            used: minted,
        }
    }

    #[test]
    fn asking_again_gives_the_same_ticket_only_to_the_same_person_for_the_same_page() {
        let now = Instant::now();
        let ticket = a_ticket;
        let page = "/tmp/reuse/a.html";
        let id = mint_file_ticket(ticket("reuse-a", page, None, now));
        assert_eq!(mint_file_ticket(ticket("reuse-a", page, None, now)), id);
        for other in [
            ticket("reuse-b", page, None, now),
            ticket("reuse-a", "/tmp/reuse/b.html", None, now),
            ticket("reuse-a", page, Some("/tmp/reuse"), now),
            FileTicket {
                needs: (Feature::Agents, Capability::Edit),
                ..ticket("reuse-a", page, None, now)
            },
            FileTicket {
                bearer: "another login".into(),
                ..ticket("reuse-a", page, None, now)
            },
            FileTicket {
                device_id: Some("phone".into()),
                ..ticket("reuse-a", page, None, now)
            },
            FileTicket {
                pin: Some(("p1".into(), "w1".into())),
                ..ticket("reuse-a", page, None, now)
            },
        ] {
            assert_ne!(mint_file_ticket(other), id);
        }
        // Replaced once half its life is over, so a page that is watched never
        // loses its address mid-way. (Not through the shared map: a time that far
        // ahead would end the tickets of tests running beside this one.)
        let held = ticket("reuse-a", page, None, now);
        let half = now + FILE_TICKET_MAX_AGE / 2;
        let before = half - Duration::from_secs(1);
        assert!(can_reuse(&held, &ticket("reuse-a", page, None, before)));
        assert!(!can_reuse(&held, &ticket("reuse-a", page, None, half)));
    }
}
