//! Where a silent renewal may go. It must never put a prompt on the person's
//! phone, so it never loads an identity provider's page: every top-level
//! request is decided here before it is sent.
//!
//! * the app and Cloudflare Access' own hosts: as they are;
//! * an OpenID Connect authorize request to a confirmed identity host: with
//!   `prompt=none`, so the provider answers with a redirect or an error, never
//!   with a page;
//! * everything else (a password page, SAML, a federated provider): blocked,
//!   and the renewal ends.

use std::sync::atomic::{AtomicBool, Ordering};

use otto_browser::live::{NavDecision, NavPolicy};
use otto_core::signin::is_access_host;
use url::Url;

pub struct SilentPolicy {
    app_host: String,
    hosts: Vec<String>,
    username: String,
    stopped: AtomicBool,
}

impl SilentPolicy {
    pub fn new(app_host: String, hosts: Vec<String>, username: String) -> Self {
        Self {
            app_host,
            hosts,
            username,
            stopped: AtomicBool::new(false),
        }
    }

    /// The provider wants the person: the renewal is over.
    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    fn block(&self) -> NavDecision {
        self.stopped.store(true, Ordering::Release);
        NavDecision::Block
    }
}

fn param(url: &Url, name: &str) -> Option<String> {
    url.query_pairs()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.into_owned())
}

impl NavPolicy for SilentPolicy {
    fn decide(&self, method: &str, raw: &str) -> NavDecision {
        let Ok(url) = Url::parse(raw) else {
            return self.block();
        };
        if raw == "about:blank" {
            return NavDecision::Continue;
        }
        if url.scheme() != "https" {
            return self.block();
        }
        let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
        let ours = |h: &str| h == self.app_host || is_access_host(h);
        if ours(&host) {
            // The provider's answer to prompt=none: "I would have to ask".
            let refused = matches!(
                param(&url, "error").as_deref(),
                Some(
                    "login_required"
                        | "interaction_required"
                        | "consent_required"
                        | "account_selection_required"
                )
            );
            return if refused {
                self.block()
            } else {
                NavDecision::Continue
            };
        }
        let authorize = method.eq_ignore_ascii_case("GET")
            && self.hosts.contains(&host)
            && param(&url, "client_id").is_some()
            && param(&url, "response_type").is_some()
            // A signed request object could carry its own prompt.
            && param(&url, "request").is_none()
            && param(&url, "request_uri").is_none()
            && param(&url, "redirect_uri")
                .and_then(|r| Url::parse(&r).ok())
                .is_some_and(|r| {
                    r.scheme() == "https"
                        && ours(&r.host_str().unwrap_or_default().to_ascii_lowercase())
                });
        if !authorize {
            return self.block();
        }
        match param(&url, "prompt").as_deref() {
            Some("none") => return NavDecision::Continue,
            // The service insists on asking the person.
            Some(p) if !p.is_empty() => return self.block(),
            _ => {}
        }
        let hint = param(&url, "login_hint").is_none() && !self.username.is_empty();
        let kept: Vec<(String, String)> = url
            .query_pairs()
            .filter(|(k, _)| k != "prompt")
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        let mut to = url.clone();
        {
            let mut q = to.query_pairs_mut();
            q.clear().extend_pairs(&kept).append_pair("prompt", "none");
            if hint {
                q.append_pair("login_hint", &self.username);
            }
        }
        NavDecision::Rewrite(to.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AUTHORIZE: &str = "https://login.microsoftonline.com/t/oauth2/v2.0/authorize?client_id=c&response_type=code&redirect_uri=https%3A%2F%2Fexample.cloudflareaccess.com%2Fcdn-cgi%2Faccess%2Fcallback&state=s%20t&nonce=n";

    fn policy() -> SilentPolicy {
        SilentPolicy::new(
            "jenkins.example.com".into(),
            vec!["login.microsoftonline.com".into()],
            "p@example.com".into(),
        )
    }

    #[test]
    fn an_authorize_request_is_sent_with_prompt_none() {
        let p = policy();
        let NavDecision::Rewrite(to) = p.decide("GET", AUTHORIZE) else {
            panic!("must be rewritten");
        };
        let url = Url::parse(&to).unwrap();
        assert_eq!(url.host_str(), Some("login.microsoftonline.com"));
        assert_eq!(url.path(), "/t/oauth2/v2.0/authorize");
        assert_eq!(param(&url, "prompt").as_deref(), Some("none"));
        assert_eq!(param(&url, "state").as_deref(), Some("s t"));
        assert_eq!(param(&url, "login_hint").as_deref(), Some("p@example.com"));
        assert!(!p.stopped());
    }

    #[test]
    fn the_app_and_cloudflare_are_reached_as_they_are() {
        let p = policy();
        for (method, url) in [
            ("GET", "https://jenkins.example.com/"),
            (
                "GET",
                "https://example.cloudflareaccess.com/cdn-cgi/access/login/x",
            ),
            (
                "POST",
                "https://example.cloudflareaccess.com/cdn-cgi/access/callback",
            ),
        ] {
            assert_eq!(p.decide(method, url), NavDecision::Continue, "{url}");
        }
    }

    #[test]
    fn whatever_could_prompt_the_person_ends_the_renewal() {
        for (method, url) in [
            // A page of the provider, a posted form, a SAML request.
            ("GET", "https://login.microsoftonline.com/common/login".to_string()),
            ("POST", AUTHORIZE.to_string()),
            ("GET", "https://login.microsoftonline.com/t/saml2?SAMLRequest=x".into()),
            // Asks for the person, or hides what it asks for.
            ("GET", format!("{AUTHORIZE}&prompt=login")),
            ("GET", format!("{AUTHORIZE}&prompt=select_account")),
            ("GET", format!("{AUTHORIZE}&request=eyJ")),
            ("GET", format!("{AUTHORIZE}&request_uri=https%3A%2F%2Fx")),
            // Hosts nobody confirmed, near misses included.
            ("GET", AUTHORIZE.replace("microsoftonline.com/", "microsoftonline.com.evil.example/")),
            ("GET", AUTHORIZE.replace("example.cloudflareaccess.com", "evil.example")),
            ("GET", "http://jenkins.example.com/".into()),
            // The provider's own "I would have to ask".
            ("GET", "https://example.cloudflareaccess.com/cdn-cgi/access/callback?error=interaction_required".into()),
        ] {
            let p = policy();
            assert_eq!(p.decide(method, &url), NavDecision::Block, "{method} {url}");
            assert!(p.stopped());
        }
    }
}
