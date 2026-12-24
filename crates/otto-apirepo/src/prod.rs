//! Is this environment or host production? The words of the page's guard
//! (`ui/src/modules/api/prodGuard.ts`) refuse. A name that says neither is not
//! proof of anything, so the person is asked: "nobody said production" is how
//! a production host with a plain name gets a request meant for staging.

const PROD: [&str; 4] = ["prod", "production", "prd", "live"];
const NON_PROD: [&str; 10] = [
    "staging",
    "stage",
    "stg",
    "uat",
    "dev",
    "local",
    "localhost",
    "test",
    "sandbox",
    "preprod",
];
/// More words that say "not production". They never excuse a production word
/// beside them, as the ones above do.
const CLEAR: [&str; 5] = [
    "development",
    "testing",
    "qa",
    "preproduction",
    "nonproduction",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Why nothing may be sent.
    Production(String),
    /// The environment or the host says it is something else.
    NotProduction,
    /// Neither says; the person must.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Says {
    Production,
    NotProduction,
    /// "prod test": both.
    Both,
    Nothing,
}

/// Words of a name or a host: split at everything that is not a letter or a
/// digit, without a trailing number (`payments-prod2.eu` → payments, prod, eu).
fn words(s: &str) -> Vec<String> {
    s.to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .map(|w| w.trim_end_matches(|c: char| c.is_ascii_digit()))
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

fn says(s: &str) -> Says {
    let words = words(s);
    let is = |w: &String, list: &[&str]| list.contains(&w.as_str());
    // "pre-prod", "non prod": the second word is not production by itself.
    let paired = |i: usize| i > 0 && matches!(words[i - 1].as_str(), "pre" | "non");
    let pair = words
        .iter()
        .enumerate()
        .any(|(i, w)| w.starts_with("prod") && paired(i));
    let prod = words
        .iter()
        .enumerate()
        .any(|(i, w)| is(w, &PROD) && !paired(i));
    let excused = pair || words.iter().any(|w| is(w, &NON_PROD) || w == "nonprod");
    let clear = excused || words.iter().any(|w| is(w, &CLEAR));
    match (prod, clear) {
        (true, _) if !excused => Says::Production,
        (true, _) => Says::Both,
        (false, true) => Says::NotProduction,
        (false, false) => Says::Nothing,
    }
}

fn loopback(host: &str) -> bool {
    let ip = host.trim_start_matches('[').trim_end_matches(']');
    host == "localhost"
        || host.ends_with(".localhost")
        || ip
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

fn host_says(host: &str, tunnelled: bool) -> Says {
    if loopback(host) {
        // Behind a tunnel it is the far machine, whatever that is.
        return if tunnelled {
            Says::Nothing
        } else {
            Says::NotProduction
        };
    }
    // `.local` is any name on a private network and `.dev` a public ending:
    // neither says what runs there.
    let name = host
        .strip_suffix(".local")
        .or_else(|| host.strip_suffix(".dev"))
        .unwrap_or(host);
    says(name)
}

/// What the name of `environment` and `host` say together. Either one saying
/// production is enough to refuse.
pub fn judge(environment: &str, host: Option<&str>, tunnelled: bool) -> Verdict {
    let env = says(environment);
    if env == Says::Production {
        return Verdict::Production(format!(
            "The environment \u{201c}{environment}\u{201d} is production"
        ));
    }
    let at = host.map_or(Says::Nothing, |h| host_says(h, tunnelled));
    if let (Says::Production, Some(host)) = (at, host) {
        return Verdict::Production(format!("The host {host} is production"));
    }
    if [env, at].contains(&Says::Both) {
        return Verdict::Unknown;
    }
    if [env, at].contains(&Says::NotProduction) {
        return Verdict::NotProduction;
    }
    Verdict::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(env: &str, host: Option<&str>) -> bool {
        matches!(judge(env, host, false), Verdict::Production(_))
    }

    #[test]
    fn production_by_name_or_host() {
        for env in [
            "Production",
            "payments-prod",
            "Live",
            "PRD",
            "prod2",
            "prod qa",
        ] {
            assert!(refused(env, None), "{env}");
        }
        for host in [
            "api.prod.example.com",
            "prod-api.example.com",
            "prod1.example.com",
            "api.prod.local",
            "api.prod.example.dev",
        ] {
            assert!(refused("Mine", Some(host)), "{host}");
        }
        // The other one saying "not production" does not help.
        assert!(refused("Staging", Some("api.prod.example.com")));
        assert!(refused("Production", Some("staging.example.com")));
        assert!(refused("Production", Some("localhost")));
    }

    #[test]
    fn either_one_can_say_it_is_not_production() {
        for env in [
            "Staging",
            "pre-prod",
            "Preprod",
            "non-prod",
            "Dev",
            "test2",
            "QA",
            "Development",
            "UAT eu",
        ] {
            let verdict = judge(env, Some("api.example.com"), false);
            assert_eq!(verdict, Verdict::NotProduction, "{env}");
        }
        for host in [
            "staging.example.com",
            "localhost",
            "127.0.0.1",
            "[::1]",
            "orders.test.local",
        ] {
            let verdict = judge("Mine", Some(host), false);
            assert_eq!(verdict, Verdict::NotProduction, "{host}");
        }
    }

    #[test]
    fn a_name_that_says_nothing_or_both_is_unknown() {
        for (env, host) in [
            ("Orders", "api.example.com"),
            ("Reproduce", "products.example.com"),
            ("Mine", "10.0.0.7"),
            ("Mine", "orders.local"),
            ("Mine", "api.example.dev"),
            ("prod test", "api.example.com"),
            ("prod test", "staging.example.com"),
            ("Staging", "prod-test.example.com"),
        ] {
            assert_eq!(
                judge(env, Some(host), false),
                Verdict::Unknown,
                "{env} {host}"
            );
        }
        assert_eq!(judge("Orders", None, false), Verdict::Unknown);
        // localhost at the end of a tunnel is somebody's server.
        assert_eq!(judge("Mine", Some("localhost"), true), Verdict::Unknown);
        assert_eq!(
            judge("Dev", Some("localhost"), true),
            Verdict::NotProduction
        );
    }
}
