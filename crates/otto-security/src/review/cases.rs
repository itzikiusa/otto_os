//! Agent test cases as data (`otto.security_run_cases`,
//! docs/design/security-review-flow.md §b): the agent describes a case, the
//! daemon sends it through [`SecurityClient::send`] (scope, methods, limiter,
//! budget, log, redaction) and judges it. Probe payloads come only from the
//! [`probes`] catalog; a case carrying its own payload does not parse.

use std::collections::BTreeMap;

use otto_core::{Error, Result};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::log::{cut, EXCERPT_BYTES};
use super::probes::{self, alike, Family, Member, CATALOG_VERSION};
use super::send::{SecurityClient, SendOutcome, SendRequest, Tamper};
use super::targets::SecurityTarget;

pub const MAX_CASES: usize = 50;
const SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaseKind {
    /// A request the agent describes, judged by its `expect`.
    Request,
    /// As the primary account, then as the target's secondary (IDOR / BOLA).
    SwapIdentity,
    /// With the credential, then without.
    DropCredential,
    /// With the token, then a forged copy ([`Tamper`], default `alg_none`).
    TamperToken,
    /// A catalog family on one parameter.
    Probe,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reference {
    Primary,
    Unauthenticated,
}

/// What a secure answer looks like. Empty on an identity case: the second
/// answer must not be the primary's (a 2xx with the same body).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Expect {
    pub status: Vec<u16>,
    pub same_body_as: Option<Reference>,
    pub body_contains: Option<String>,
    pub body_lacks: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Case {
    pub id: String,
    #[serde(default)]
    pub lane: String,
    /// A target name of this run.
    pub target: String,
    pub kind: CaseKind,
    /// The identity; swap / drop / tamper default to the target's primary.
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default = "get")]
    pub method: String,
    /// A path on the target; `{name}` placeholders are filled from `params`.
    pub path: String,
    #[serde(default)]
    pub params: BTreeMap<String, String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body: Option<Value>,
    #[serde(default)]
    pub family: Option<Family>,
    /// The probed parameter: a `{name}` in the path, else a query parameter.
    #[serde(default)]
    pub param: Option<String>,
    #[serde(default)]
    pub tamper: Option<Tamper>,
    #[serde(default)]
    pub expect: Expect,
    #[serde(default)]
    pub rationale: String,
}

fn get() -> String {
    "GET".into()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CaseVerdict {
    Expected,
    Unexpected,
    /// Not sent, or stopped: outside the scope, a method not allowed, the
    /// budget, or a malformed case.
    Refused,
    Error,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CaseResult {
    pub id: String,
    pub verdict: CaseVerdict,
    pub reason: String,
    pub request_ids: Vec<String>,
    pub status: Option<u16>,
    /// Redacted, ≤ 8 KiB.
    pub response_excerpt: String,
}

/// The accounts the person picked for one target of the run (profile names,
/// `None` = no account): the only profiles the run's requests to it may use,
/// and the primary / secondary of the identity cases and checks. The host maps
/// the run's `SecurityRunTarget` profile ids to these names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Picks {
    pub primary: Option<String>,
    pub secondary: Option<String>,
}

impl Picks {
    /// Refuses (Forbidden) a profile the person did not pick for this run.
    pub(crate) fn check(&self, profile: Option<&str>) -> Result<()> {
        match profile {
            Some(p)
                if self.primary.as_deref() != Some(p) && self.secondary.as_deref() != Some(p) =>
            {
                Err(Error::Forbidden(format!(
                    "Profile {p} is not one of the accounts picked for this run."
                )))
            }
            _ => Ok(()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CasesOutcome {
    pub results: Vec<CaseResult>,
    /// Requests left per target name.
    pub budget_left: BTreeMap<String, u32>,
}

/// Runs `cases` (raw JSON, so one malformed case is refused alone) against
/// the run's `targets`, each with the accounts picked for it: a case naming
/// any other profile is refused.
pub async fn run_cases(
    client: &SecurityClient,
    run_id: &str,
    caller: &str,
    targets: &[(SecurityTarget, Picks)],
    cases: Vec<Value>,
) -> Result<CasesOutcome> {
    if cases.len() > MAX_CASES {
        return Err(Error::Invalid(format!(
            "At most {MAX_CASES} cases per call."
        )));
    }
    let mut results = Vec::new();
    for raw in cases {
        let id = raw["id"].as_str().unwrap_or_default().to_string();
        let mut run = Run {
            client,
            run_id,
            caller,
            ids: Vec::new(),
        };
        let judged = match serde_json::from_value::<Case>(raw) {
            Ok(case) => run.case(targets, &case).await,
            Err(e) => Err(Error::Invalid(format!("Not a valid case: {e}"))),
        };
        let (verdict, reason, response) = match judged {
            Ok((ok, reason, r)) => (
                if ok {
                    CaseVerdict::Expected
                } else {
                    CaseVerdict::Unexpected
                },
                reason,
                Some(r),
            ),
            Err(Error::Forbidden(m) | Error::Invalid(m)) => (CaseVerdict::Refused, m, None),
            Err(e) => (CaseVerdict::Error, e.to_string(), None),
        };
        results.push(CaseResult {
            id,
            verdict,
            reason,
            request_ids: run.ids,
            status: response.as_ref().map(|r| r.status),
            response_excerpt: response.map_or_else(String::new, |r| cut(&r.body, EXCERPT_BYTES).0),
        });
    }
    let mut budget_left = BTreeMap::new();
    for (t, _) in targets {
        budget_left.insert(
            t.spec.name.clone(),
            client.budget_left(run_id, &t.id).await?,
        );
    }
    Ok(CasesOutcome {
        results,
        budget_left,
    })
}

/// A judged case: as expected, why, and the answer judged.
type Judged = (bool, String, SendOutcome);

struct Run<'a> {
    client: &'a SecurityClient,
    run_id: &'a str,
    caller: &'a str,
    ids: Vec<String>,
}

impl Run<'_> {
    async fn send(
        &mut self,
        (target, picks): &(SecurityTarget, Picks),
        case: &Case,
        profile: Option<&str>,
        path: &str,
        tamper: Option<Tamper>,
    ) -> Result<SendOutcome> {
        picks.check(profile)?;
        let req = SendRequest {
            run_id: self.run_id.into(),
            caller: self.caller.into(),
            target_id: target.id.clone(),
            profile: profile.map(String::from),
            method: case.method.clone(),
            path: path.into(),
            headers: case.headers.clone(),
            body: case.body.clone(),
            note: Some(format!("case {}", case.id)),
        };
        let out = self.client.send_tampered(req, tamper).await?;
        self.ids.push(out.request_id.clone());
        Ok(out)
    }

    async fn case(&mut self, targets: &[(SecurityTarget, Picks)], case: &Case) -> Result<Judged> {
        let invalid = |m: &str| Err(Error::Invalid(m.to_string()));
        let target = targets
            .iter()
            .find(|(t, _)| t.spec.name == case.target)
            .ok_or_else(|| {
                Error::Forbidden(format!("Target {} is not part of this run.", case.target))
            })?;
        let probe = case.kind == CaseKind::Probe;
        if probe != case.family.is_some() || probe != case.param.is_some() {
            return invalid("family and param belong to probe cases, and a probe needs both.");
        }
        if probe
            && (!case.method.eq_ignore_ascii_case("GET")
                || case.body.is_some()
                || !case.headers.is_empty())
        {
            return invalid(
                "A probe is a GET with no body or headers; its payloads come from the catalog.",
            );
        }
        if case.tamper.is_some() && case.kind != CaseKind::TamperToken {
            return invalid("tamper belongs to tamper_token cases.");
        }
        let picks = &target.1;
        let primary = case.profile.clone().or_else(|| picks.primary.clone());
        if probe {
            return self.probe(target, case).await;
        }
        let path = fill(&case.path, &case.params, None)?;
        if case.kind == CaseKind::Request {
            let e = &case.expect;
            if e.status.is_empty()
                && e.same_body_as.is_none()
                && e.body_contains.is_none()
                && e.body_lacks.is_none()
            {
                return invalid("A request case needs an expectation.");
            }
            let r = self
                .send(target, case, case.profile.as_deref(), &path, None)
                .await?;
            return self
                .judge(target, case, &path, primary.as_deref(), r, None)
                .await;
        }
        let Some(p) = primary else {
            return invalid("This case needs a profile; none was picked for the target.");
        };
        let first = self.send(target, case, Some(&p), &path, None).await?;
        let second = match case.kind {
            CaseKind::SwapIdentity => {
                let Some(s) = picks.secondary.clone().filter(|s| *s != p) else {
                    return invalid(
                        "swap_identity needs a secondary account picked for the target.",
                    );
                };
                self.send(target, case, Some(&s), &path, None).await?
            }
            CaseKind::DropCredential => self.send(target, case, None, &path, None).await?,
            _ => {
                let t = case.tamper.unwrap_or(Tamper::AlgNone);
                self.send(target, case, Some(&p), &path, Some(t)).await?
            }
        };
        self.judge(target, case, &path, Some(&p), second, Some(first))
            .await
    }

    async fn judge(
        &mut self,
        target: &(SecurityTarget, Picks),
        case: &Case,
        path: &str,
        primary: Option<&str>,
        r: SendOutcome,
        primary_answer: Option<SendOutcome>,
    ) -> Result<Judged> {
        let e = &case.expect;
        let defaults = e.status.is_empty()
            && e.same_body_as.is_none()
            && e.body_contains.is_none()
            && e.body_lacks.is_none();
        if let (true, Some(p)) = (defaults, &primary_answer) {
            let leaked = (200..300).contains(&r.status) && alike(&r, p);
            let reason = if leaked {
                format!("answered {} exactly as for the primary account", r.status)
            } else {
                format!("answered {} (the primary got {})", r.status, p.status)
            };
            return Ok((!leaked, reason, r));
        }
        let mut misses = Vec::new();
        if !e.status.is_empty() && !e.status.contains(&r.status) {
            misses.push(format!("status {} is not one of {:?}", r.status, e.status));
        }
        if let Some(want) = e.same_body_as {
            let reference = match (want, primary_answer) {
                (Reference::Primary, Some(p)) => p,
                (Reference::Primary, None) => self.send(target, case, primary, path, None).await?,
                (Reference::Unauthenticated, _) => {
                    self.send(target, case, None, path, None).await?
                }
            };
            if !alike(&r, &reference) {
                misses.push(format!("the answer differs from the {want:?} one").to_lowercase());
            }
        }
        if let Some(s) = e.body_contains.as_ref().filter(|s| !r.body.contains(*s)) {
            misses.push(format!("the body lacks {s:?}"));
        }
        if let Some(s) = e.body_lacks.as_ref().filter(|s| r.body.contains(*s)) {
            misses.push(format!("the body contains {s:?}"));
        }
        let reason = if misses.is_empty() {
            format!("answered {} as expected", r.status)
        } else {
            misses.join("; ")
        };
        Ok((misses.is_empty(), reason, r))
    }

    /// The family's pair on `case.param`: both members fire → confirmed, one →
    /// questionable, none → as expected.
    async fn probe(&mut self, target: &(SecurityTarget, Picks), case: &Case) -> Result<Judged> {
        let (family, param) = (case.family.unwrap(), case.param.as_deref().unwrap());
        let value = case
            .params
            .get(param)
            .cloned()
            .unwrap_or_else(|| "1".into());
        let profile = case.profile.as_deref();
        let at = |key: &str, v: &str| fill(&case.path, &case.params, Some((param, key, v)));
        let baseline = self
            .send(target, case, profile, &at("", &value)?, None)
            .await?;
        let v = |t: &str| t.replace("{v}", &value);
        let mut fired = Vec::new();
        let mut last = baseline.clone();
        for (n, member) in probes::members(family).iter().enumerate() {
            let hit = match member {
                Member::Marker { value, hit, at: on } => {
                    last = self
                        .send(target, case, profile, &at("", &v(value))?, None)
                        .await?;
                    probes::seen(&last, *on).contains(hit)
                        && !probes::seen(&baseline, *on).contains(hit)
                }
                Member::Error { value, signatures } => {
                    last = self
                        .send(target, case, profile, &at("", &v(value))?, None)
                        .await?;
                    signatures
                        .iter()
                        .any(|s| last.body.contains(s) && !baseline.body.contains(s))
                }
                Member::Differ {
                    key,
                    a,
                    b,
                    a_is_baseline,
                } => {
                    let first = self
                        .send(target, case, profile, &at(key.0, &v(a))?, None)
                        .await?;
                    last = self
                        .send(target, case, profile, &at(key.1, &v(b))?, None)
                        .await?;
                    !alike(&first, &last) && (!a_is_baseline || alike(&first, &baseline))
                }
            };
            if hit {
                fired.push(n + 1);
            }
        }
        let name = format!("{family:?}").to_lowercase();
        let reason = match fired.as_slice() {
            [] => format!("no {name} signal (probe catalog v{CATALOG_VERSION})"),
            [one] => format!("questionable: member {one} of the {name} pair fired"),
            _ => format!("confirmed: both members of the {name} pair fired"),
        };
        Ok((fired.is_empty(), reason, last))
    }
}

/// Fills `{name}` placeholders (path-segment encoded) and, with `probe` =
/// (param, key suffix, value), sets that parameter: its placeholder when the
/// path has one, else the query parameter `param + suffix`.
fn fill(
    template: &str,
    params: &BTreeMap<String, String>,
    probe: Option<(&str, &str, &str)>,
) -> Result<String> {
    let enc = |v: &str| percent_encoding::utf8_percent_encode(v, SEGMENT).to_string();
    let mut path = template.to_string();
    let mut query = None;
    if let Some((param, key, value)) = probe {
        let slot = format!("{{{param}}}");
        if path.contains(&slot) {
            path = path.replace(&slot, &enc(value));
        } else {
            query = Some((format!("{param}{key}"), param, value));
        }
    }
    for (k, v) in params {
        path = path.replace(&format!("{{{k}}}"), &enc(v));
    }
    if path.contains(['{', '}']) {
        return Err(Error::Invalid(format!(
            "{template:?} has a placeholder no param fills."
        )));
    }
    let Some((name, param, value)) = query else {
        return Ok(path);
    };
    let mut url = Url::parse(&format!("http://case.invalid{path}"))
        .map_err(|_| Error::Invalid(format!("{template:?} is not a path.")))?;
    let kept: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(k, _)| k != param && *k != name)
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    url.query_pairs_mut()
        .clear()
        .extend_pairs(kept)
        .append_pair(&name, value);
    Ok(format!(
        "{}?{}",
        url.path(),
        url.query().unwrap_or_default()
    ))
}
