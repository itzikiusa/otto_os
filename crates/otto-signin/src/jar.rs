//! The cookies of a sign-in: kept in the Keychain (`signin-jar-<id>`) and in this
//! process' memory, handed out for one exact https origin.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use otto_browser::live::BrowserCookie;
use otto_core::signin::is_access_host;
use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};
use url::Url;

pub const ACCESS_COOKIE: &str = "CF_Authorization";
const BINDING_COOKIE: &str = "CF_Binding";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Jar {
    pub cookies: Vec<BrowserCookie>,
}

fn on_host(cookie: &BrowserCookie, host: &str) -> bool {
    match cookie.domain.strip_prefix('.') {
        Some(d) => host == d || host.strip_suffix(d).is_some_and(|sub| sub.ends_with('.')),
        None => cookie.domain == host,
    }
}

fn on_path(cookie: &BrowserCookie, path: &str) -> bool {
    path.strip_prefix(cookie.path.as_str())
        .is_some_and(|rest| cookie.path.ends_with('/') || rest.is_empty() || rest.starts_with('/'))
}

impl Jar {
    pub fn key(id: &str) -> String {
        format!("signin-jar-{id}")
    }

    /// What a finished sign-in keeps: cookies of the app, of Cloudflare Access
    /// and of the confirmed identity hosts. Anything else a page set is dropped.
    pub fn kept(cookies: Vec<BrowserCookie>, app_host: &str, hosts: &[String]) -> Self {
        let cookies = cookies
            .into_iter()
            .filter(|c| {
                on_host(c, app_host)
                    || is_access_host(c.domain.trim_start_matches('.'))
                    || hosts.iter().any(|h| on_host(c, h))
            })
            .collect();
        Self { cookies }
    }

    /// The jar a renewal starts from: without the gate's own token for the
    /// app, or Cloudflare would keep answering with the old one.
    pub fn for_renewal(&self, app_host: &str) -> Vec<BrowserCookie> {
        self.cookies
            .iter()
            .filter(|c| !(on_host(c, app_host) && is_gate_cookie(&c.name)))
            .cloned()
            .collect()
    }

    fn access(&self, app_host: &str) -> Option<&BrowserCookie> {
        self.cookies
            .iter()
            .find(|c| c.name == ACCESS_COOKIE && on_host(c, app_host) && !c.value.is_empty())
    }

    pub fn passed_access(&self, app_host: &str) -> bool {
        self.access(app_host).is_some()
    }

    /// When the pass ends: Cloudflare's token says so itself (read, not
    /// verified: it only schedules the renewal).
    pub fn expires_at(&self, app_host: &str) -> Option<chrono::DateTime<chrono::Utc>> {
        let token = &self.access(app_host)?.value;
        let claims = URL_SAFE_NO_PAD.decode(token.split('.').nth(1)?).ok()?;
        let claims: serde_json::Value = serde_json::from_slice(&claims).ok()?;
        chrono::DateTime::from_timestamp(claims["exp"].as_i64()?, 0)
    }

    /// The `Cookie` header for `url`, or an error when `url` is not the
    /// sign-in's own https origin. Behind Cloudflare Access only its two
    /// cookies go out; otherwise what a browser would send.
    pub fn header_for(&self, signin_url: &str, url: &Url, now: f64) -> Result<Option<String>> {
        let own = Url::parse(signin_url).map_err(|_| Error::Invalid("sign-in address".into()))?;
        if url.scheme() != "https" || url.origin() != own.origin() {
            return Err(Error::Invalid(format!(
                "This sign-in is for {}, not for {}.",
                own.host_str().unwrap_or_default(),
                url.host_str().unwrap_or_default(),
            )));
        }
        let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
        let access = self.passed_access(&host);
        let mut cookies: Vec<&BrowserCookie> = self
            .cookies
            .iter()
            .filter(|c| on_host(c, &host) && on_path(c, url.path()))
            .filter(|c| c.expires.is_none_or(|e| e > now))
            .filter(|c| !access || is_gate_cookie(&c.name))
            .filter(|c| header_safe(&c.name) && header_safe(&c.value))
            .collect();
        if access && !cookies.iter().any(|c| c.name == ACCESS_COOKIE) {
            return Ok(None);
        }
        cookies.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
        let header = cookies
            .iter()
            .map(|c| format!("{}={}", c.name, c.value))
            .collect::<Vec<_>>()
            .join("; ");
        Ok(Some(header).filter(|h| !h.is_empty()))
    }
}

fn is_gate_cookie(name: &str) -> bool {
    name == ACCESS_COOKIE || name == BINDING_COOKIE
}

fn header_safe(s: &str) -> bool {
    s.bytes().all(|b| (0x20..0x7f).contains(&b) && b != b';')
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: &str = "https://jenkins.example.com/";

    fn cookie(name: &str, domain: &str) -> BrowserCookie {
        BrowserCookie {
            name: name.into(),
            value: format!("{name}-value"),
            domain: domain.into(),
            path: "/".into(),
            secure: true,
            http_only: true,
            same_site: None,
            expires: None,
        }
    }

    fn header(jar: &Jar, url: &str) -> Result<Option<String>> {
        jar.header_for(APP, &Url::parse(url).unwrap(), 1000.0)
    }

    #[test]
    fn cookies_leave_only_for_the_exact_https_origin() {
        let jar = Jar {
            cookies: vec![cookie(ACCESS_COOKIE, "jenkins.example.com")],
        };
        assert_eq!(
            header(&jar, "https://jenkins.example.com/api/json").unwrap(),
            Some("CF_Authorization=CF_Authorization-value".into())
        );
        for url in [
            "http://jenkins.example.com/",
            "https://jenkins.example.com:8443/",
            "https://example.com/",
            "https://sub.jenkins.example.com/",
            "https://jenkins.example.com.evil.example/",
            "wss://jenkins.example.com/",
        ] {
            assert!(header(&jar, url).is_err(), "{url}");
        }
    }

    #[test]
    fn behind_access_only_its_two_cookies_are_sent() {
        let mut jar = Jar {
            cookies: vec![
                cookie("JSESSIONID", "jenkins.example.com"),
                cookie(ACCESS_COOKIE, "jenkins.example.com"),
                cookie(BINDING_COOKIE, "jenkins.example.com"),
                cookie(ACCESS_COOKIE, "example.cloudflareaccess.com"),
            ],
        };
        assert_eq!(
            header(&jar, APP).unwrap().unwrap(),
            "CF_Authorization=CF_Authorization-value; CF_Binding=CF_Binding-value"
        );
        // An expired pass is no pass: never the app's own cookies instead.
        jar.cookies[1].expires = Some(999.0);
        assert_eq!(header(&jar, APP).unwrap(), None);
        // Without Access: what a browser would send, for this host only.
        jar.cookies.retain(|c| !is_gate_cookie(&c.name));
        jar.cookies.push(cookie("sso", ".example.com"));
        jar.cookies.push(cookie("other", "argocd.example.com"));
        assert_eq!(
            header(&jar, APP).unwrap().unwrap(),
            "JSESSIONID=JSESSIONID-value; sso=sso-value"
        );
    }

    #[test]
    fn a_cookie_cannot_smuggle_a_header() {
        let mut c = cookie("a", "jenkins.example.com");
        c.value = "x\r\nHost: evil".into();
        let jar = Jar { cookies: vec![c] };
        assert_eq!(header(&jar, APP).unwrap(), None);
    }

    #[test]
    fn a_jar_keeps_the_sign_ins_own_hosts_and_a_renewal_drops_the_old_pass() {
        let jar = Jar::kept(
            vec![
                cookie(ACCESS_COOKIE, "jenkins.example.com"),
                cookie(ACCESS_COOKIE, "example.cloudflareaccess.com"),
                cookie("ESTSAUTH", ".login.microsoftonline.com"),
                cookie("track", ".ads.example.net"),
            ],
            "jenkins.example.com",
            &["login.microsoftonline.com".into()],
        );
        assert_eq!(jar.cookies.len(), 3);
        let start = jar.for_renewal("jenkins.example.com");
        assert_eq!(start.len(), 2);
        assert!(start.iter().all(|c| c.domain != "jenkins.example.com"));
    }

    #[test]
    fn the_expiry_is_read_from_the_token() {
        let mut c = cookie(ACCESS_COOKIE, "jenkins.example.com");
        c.value = format!("h.{}.s", URL_SAFE_NO_PAD.encode(r#"{"exp":1800000000}"#));
        let jar = Jar { cookies: vec![c] };
        let at = jar.expires_at("jenkins.example.com").unwrap();
        assert_eq!(at.timestamp(), 1_800_000_000);
        let bad = Jar {
            cookies: vec![cookie(ACCESS_COOKIE, "jenkins.example.com")],
        };
        assert!(bad.expires_at("jenkins.example.com").is_none());
    }
}
