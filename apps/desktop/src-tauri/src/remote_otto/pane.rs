//! The remote web client owns its own connection and workspace. The local
//! app controls only its rectangle and lifetime, never remote page content.
use super::*;
use crate::native::{
    Document, LogicalPosition, LogicalSize, Rect, Webview, WebviewBuilder, Window,
};

#[derive(serde::Deserialize)]
pub struct Bounds {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}
impl Bounds {
    fn rect(&self) -> Result<Rect, String> {
        if !crate::panes_policy::valid_bounds(self.x, self.y, self.width, self.height) {
            return Err("Invalid remote view bounds.".into());
        }
        Ok(Rect {
            position: LogicalPosition::new(self.x, self.y).into(),
            size: LogicalSize::new(self.width, self.height).into(),
        })
    }
}

#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Sessions,
    Threads,
}

fn pane_url(mut url: Url, mode: Mode) -> Url {
    let (query, route) = match mode {
        Mode::Sessions => ("ottoPane=sessions", "/agents"),
        Mode::Threads => ("ottoPane=threads", "/threads"),
    };
    url.set_query(Some(query));
    url.set_fragment(Some(route));
    url
}

fn label(host: &str, instance: &str) -> Result<String, String> {
    let id = uuid::Uuid::parse_str(instance).map_err(|_| PREPARE)?;
    if !crate::panes_policy::host_label(host)
        || id.to_string() != instance
        || id.get_version_num() != 4
    {
        return Err(PREPARE.into());
    }
    Ok(format!("remote-otto-{host}-{instance}"))
}

fn child(host: &Webview, instance: &str) -> Result<Option<Webview>, String> {
    validate_caller(host)?;
    let target = host
        .app_handle()
        .get_webview(&label(host.label(), instance)?);
    if target
        .as_ref()
        .is_some_and(|w| w.window().label() != host.window().label())
    {
        return Err(PREPARE.into());
    }
    Ok(target)
}

/// A paired computer selection is ephemeral. A new workspace document has
/// neither its instance UUID nor a component that could ever close its view.
pub(crate) fn close_for_document(host: &Window) {
    let prefix = format!("remote-otto-{}-", host.label());
    for (name, view) in crate::native::app().webviews() {
        if name.starts_with(&prefix) && &view.window() == host {
            let _ = view.close();
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn open_remote_pane(
    caller: Document,
    origin: String,
    fingerprint: String,
    profile: Option<String>,
    mode: Mode,
    bounds: Bounds,
    instance: String,
) -> Result<(), String> {
    validate_caller(&caller.view)?;
    let name = label(caller.view.label(), &instance)?;
    let (url, pin) = pairing(&origin, &fingerprint)?;
    let store = profile_id(&url, Some(&pin), profile.as_deref())?;
    let url = pane_url(url, mode);
    let host = url
        .host_str()
        .ok_or(PREPARE)?
        .trim_matches(['[', ']'])
        .to_owned();
    let port = url.port_or_known_default().ok_or(PREPARE)?;
    let rect = bounds.rect()?;
    install_delegate(&caller.view).await?;
    let navigation = url.clone();
    let page = url.clone();
    let (done, loaded) = oneshot::channel();
    let done = Mutex::new(Some(done));
    let blank = Url::parse("about:blank").map_err(|_| PREPARE)?;
    let builder = WebviewBuilder::new(name, WebviewUrl::External(blank))
        .on_new_window(|_, _| NewWindowResponse::Deny)
        .deny_downloads()
        .on_navigation(move |next| allowed(&navigation, next))
        .on_page_load(move |event, url| {
            if connection::committed(&page, url, event) {
                if let Some(tx) = done.lock().unwrap_or_else(|p| p.into_inner()).take() {
                    let _ = tx.send(());
                }
            }
        });
    let builder = match store {
        Some(id) => builder.profile_identifier(id),
        None => builder.incognito(true),
    };
    let view = caller
        .with_window(|host| host.add_child(builder, rect.position, rect.size))
        .map_err(|_| PREPARE)?;
    let result: Result<(), &str> = async {
        view.hide().map_err(|_| PREPARE)?;
        let (checked, verified) = oneshot::channel();
        let (registered, ready) = oneshot::channel();
        view.with_webview(move |platform| {
            // SAFETY: a fresh, isolated, blank WKWebView on the main thread.
            let isolated = unsafe {
                room_trust::isolate_remote(
                    platform.inner(),
                    room_trust::ViewTrust::Pinned {
                        host,
                        port,
                        fingerprint: pin,
                        verified: checked,
                    },
                )
            };
            let _ = registered.send(isolated);
        })
        .map_err(|_| PREPARE)?;
        ready.await.map_err(|_| PREPARE)?.ok_or(PREPARE)?;
        view.navigate(url).map_err(|_| UNREACHABLE)?;
        connection::wait(verified, loaded).await?;
        caller.with_window(|_| view.show()).map_err(|_| PREPARE)?;
        Ok(())
    }
    .await;
    if result.is_err() {
        let _ = view.close();
    }
    result.map_err(String::from)
}

pub async fn update_remote_pane(
    webview: Webview,
    instance: String,
    bounds: Bounds,
    visible: Option<bool>,
) -> Result<(), String> {
    let view = child(&webview, &instance)?.ok_or(PREPARE)?;
    if visible == Some(false) {
        view.hide().map_err(|_| PREPARE.to_owned())
    } else {
        view.set_bounds(bounds.rect()?).map_err(|_| PREPARE)?;
        view.show().map_err(|_| PREPARE.to_owned())
    }
}

pub async fn close_remote_pane(webview: Webview, instance: String) -> Result<(), String> {
    if let Some(view) = child(&webview, &instance)? {
        let _ = view.hide();
        view.close().map_err(|_| PREPARE)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn child_names_are_owned_by_the_calling_window() {
        let id = "00000000-0000-4000-8000-000000000001";
        assert_ne!(label("main", id).unwrap(), label("w2", id).unwrap());
        assert!(label("remote-otto-1", id).is_err());
        assert!(label("main", "../foo").is_err());
    }
    #[test]
    fn pane_accepts_only_the_two_remote_views() {
        let url = destination("https://example.invalid:7701").unwrap();
        assert_eq!(
            pane_url(url.clone(), Mode::Sessions).as_str(),
            "https://example.invalid:7701/?ottoPane=sessions#/agents"
        );
        assert_eq!(
            pane_url(url, Mode::Threads).as_str(),
            "https://example.invalid:7701/?ottoPane=threads#/threads"
        );
        assert!(serde_json::from_str::<Mode>(r#""settings""#).is_err());
    }
}
