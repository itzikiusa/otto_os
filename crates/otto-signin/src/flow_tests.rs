use super::*;

const APP: &str = "jenkins.example.com";
const IDP: &str = "login.microsoftonline.com";
const ACCESS: &str = "example.cloudflareaccess.com";

fn target() -> Target {
    Target {
        app_host: APP.into(),
        hosts: vec![IDP.into()],
        username: "p@example.com".into(),
        provider: None,
    }
}

fn on(host: &str, kind: Kind) -> Facts {
    Facts {
        kind,
        host: host.into(),
        https: true,
        top: true,
        ..Facts::default()
    }
}

fn s(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn idp(kind: Kind) -> Facts {
    on(IDP, kind)
}

/// Every step of a run over `pages`, one second apart.
fn run(m: &mut Machine, pages: &[Facts]) -> Vec<Step> {
    pages
        .iter()
        .enumerate()
        .map(|(i, f)| m.step(f, false, s(i as u64)))
        .collect()
}

#[test]
fn a_whole_sign_in_leaves_only_the_second_factor_to_the_person() {
    let mut m = Machine::new(Mode::Interactive, target());
    let number = Facts {
        number: Some("47".into()),
        ..idp(Kind::Push)
    };
    let steps = run(
        &mut m,
        &[
            on(ACCESS, Kind::Provider),
            idp(Kind::Loading),
            idp(Kind::Username),
            idp(Kind::Password),
            number,
        ],
    );
    assert_eq!(
        steps,
        [
            Step::Do(Act::Press(Press::Provider)),
            Step::Wait,
            Step::Do(Act::Username),
            Step::Do(Act::Password),
            Step::Wait,
        ]
    );
    assert_eq!(m.shown.state, SigninState::Waiting2fa);
    let shown = m.shown.two_factor.clone().unwrap();
    assert_eq!(
        (shown.kind, shown.number.as_deref()),
        (TwoFactorKind::Number, Some("47"))
    );
    assert_eq!(
        m.step(&idp(Kind::StaySignedIn), false, s(20)),
        Step::Do(Act::Press(Press::StaySignedIn))
    );
    assert_eq!(m.step(&on(APP, Kind::App), true, s(21)), Step::Done);
}

#[test]
fn the_password_goes_out_once_whatever_the_pages_do() {
    // Every order of pages a hostile or broken provider could show.
    let kinds = [
        Kind::Password,
        Kind::Username,
        Kind::Loading,
        Kind::Unknown,
        Kind::Account,
    ];
    for seed in 0..625usize {
        let mut m = Machine::new(Mode::Interactive, target());
        let mut sent = 0;
        let mut n = seed;
        for t in 0..40u64 {
            let kind = kinds[n % kinds.len()];
            n = n / kinds.len() + (t as usize * 7 + seed) % 97;
            match m.step(&idp(kind), false, s(t * 3)) {
                Step::Do(Act::Password) => sent += 1,
                Step::Stop(_) => break,
                _ => {}
            }
        }
        assert!(sent <= 1, "seed {seed}: sent {sent} times");
    }
}

#[test]
fn a_refused_password_stops_the_run() {
    for (error, reason) in [
        (PageError::Refused, Reason::WrongPassword),
        (PageError::Locked, Reason::AccountLocked),
    ] {
        let mut m = Machine::new(Mode::Interactive, target());
        assert_eq!(
            m.step(&idp(Kind::Password), false, s(0)),
            Step::Do(Act::Password)
        );
        let again = Facts {
            error: Some(error),
            ..idp(Kind::Password)
        };
        let Step::Stop(shown) = m.step(&again, false, s(2)) else {
            panic!("must stop");
        };
        assert_eq!(
            (shown.state, shown.reason),
            (SigninState::Failed, Some(reason))
        );
    }
    // Asked again without a word: still only once.
    let mut m = Machine::new(Mode::Interactive, target());
    m.step(&idp(Kind::Password), false, s(0));
    m.step(&idp(Kind::Loading), false, s(1));
    assert_eq!(m.step(&idp(Kind::Password), false, s(2)), Step::Wait);
    let Step::Stop(shown) = m.step(&idp(Kind::Password), false, s(8)) else {
        panic!("must stop");
    };
    assert_eq!(shown.reason, Some(Reason::PasswordAskedAgain));
}

#[test]
fn nothing_is_typed_on_a_host_the_person_did_not_confirm() {
    for kind in [
        Kind::Password,
        Kind::Username,
        Kind::Account,
        Kind::OtherAccount,
        Kind::StaySignedIn,
    ] {
        for facts in [
            on("login.microsoftonline.com.evil.example", kind),
            on(APP, kind),
            Facts {
                https: false,
                ..idp(kind)
            },
            Facts {
                top: false,
                ..idp(kind)
            },
        ] {
            let mut m = Machine::new(Mode::Interactive, target());
            assert_eq!(m.step(&facts, false, s(0)), Step::Wait, "{facts:?}");
            assert_eq!(m.shown.reason, Some(Reason::HostNotAllowed), "{facts:?}");
            assert!(!m.password_sent());
        }
    }
}

/// A number from any other page could approve the sign-in of whoever made it.
#[test]
fn a_second_factor_counts_only_on_a_confirmed_host() {
    let number = |f: Facts| Facts {
        number: Some("47".into()),
        ..f
    };
    for (page, reason) in [
        (number(on(APP, Kind::Push)), Reason::HostNotAllowed),
        (on("login.evil.example", Kind::Push), Reason::HostNotAllowed),
        (on("login.evil.example", Kind::Code), Reason::HostNotAllowed),
        (on(ACCESS, Kind::Code), Reason::UnknownPage),
        (
            Facts {
                top: false,
                ..number(idp(Kind::Push))
            },
            Reason::HostNotAllowed,
        ),
        (
            Facts {
                https: false,
                ..number(idp(Kind::Push))
            },
            Reason::HostNotAllowed,
        ),
    ] {
        let mut m = Machine::new(Mode::Interactive, target());
        assert_eq!(m.step(&page, false, s(0)), Step::Wait);
        assert_eq!(m.shown.two_factor, None, "{page:?}");
        assert_eq!(
            (m.shown.state, m.shown.reason),
            (SigninState::NeedsYou, Some(reason)),
            "{page:?}"
        );
        // Nor while the person has the page: they see it themselves.
        let mut m = Machine::new(Mode::Interactive, target());
        m.person_took_over();
        m.step(&page, false, s(0));
        assert_eq!(m.shown.two_factor, None, "{page:?}");
    }
    let mut m = Machine::new(Mode::Interactive, target());
    m.step(&number(idp(Kind::Push)), false, s(0));
    assert_eq!(m.shown.at_host.as_deref(), Some(IDP));
}

/// The page that got the password never changed and says nothing: a slow
/// provider. Calling that a refusal would send the person to change a good one.
#[test]
fn a_slow_provider_is_not_a_refused_password() {
    let mut m = Machine::new(Mode::Interactive, target());
    let sent = m.step(&idp(Kind::Password), false, s(0));
    assert_eq!(sent, Step::Do(Act::Password));
    assert_eq!(m.step(&idp(Kind::Password), false, s(11)), Step::Wait);
    assert_eq!(m.step(&idp(Kind::Password), false, s(12)), Step::Wait);
    assert_eq!(
        (m.shown.state, m.shown.reason),
        (SigninState::NeedsYou, Some(Reason::Stuck))
    );
}

#[test]
fn only_a_page_behind_the_password_says_it_was_taken() {
    let mut m = Machine::new(Mode::Interactive, target());
    assert!(!m.password_taken(&idp(Kind::Push)), "none was typed");
    m.step(&idp(Kind::Password), false, s(0));
    for kind in [Kind::Push, Kind::Code, Kind::StaySignedIn, Kind::Consent] {
        assert!(m.password_taken(&idp(kind)), "{kind:?}");
    }
    for page in [
        idp(Kind::Loading),
        idp(Kind::Password),
        idp(Kind::Username),
        idp(Kind::Unknown),
        idp(Kind::Blocked),
        on(ACCESS, Kind::Provider),
        on("login.evil.example", Kind::Push),
    ] {
        assert!(!m.password_taken(&page), "{page:?}");
    }
}

#[test]
fn a_page_for_the_person_is_never_touched() {
    for (kind, reason) in [
        (Kind::BotCheck, Reason::BotCheck),
        (Kind::Consent, Reason::Consent),
        (Kind::MoreInfo, Reason::MoreInfo),
        (Kind::ChooseMethod, Reason::ChooseMethod),
        (Kind::Passkey, Reason::Passkey),
        (Kind::NewPassword, Reason::NewPassword),
        (Kind::ProviderChoice, Reason::ChooseProvider),
        (Kind::Unknown, Reason::UnknownPage),
    ] {
        let mut m = Machine::new(Mode::Interactive, target());
        for t in 0..30 {
            assert_eq!(m.step(&idp(kind), false, s(t)), Step::Wait, "{kind:?}");
        }
        assert_eq!(
            (m.shown.state, m.shown.reason),
            (SigninState::NeedsYou, Some(reason))
        );
    }
    for kind in [Kind::Push, Kind::Code] {
        let mut m = Machine::new(Mode::Interactive, target());
        for t in 0..600 {
            assert_eq!(m.step(&idp(kind), false, s(t)), Step::Wait);
        }
        assert_eq!(m.shown.state, SigninState::Waiting2fa);
    }
}

#[test]
fn once_the_person_has_the_page_otto_only_watches() {
    let mut m = Machine::new(Mode::Interactive, target());
    m.person_took_over();
    for (t, kind) in [
        Kind::Provider,
        Kind::Username,
        Kind::Password,
        Kind::StaySignedIn,
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(m.step(&idp(kind), false, s(t as u64)), Step::Wait);
    }
    // It still sees the second factor and the end.
    m.step(&idp(Kind::Push), false, s(5));
    assert_eq!(m.shown.state, SigninState::Waiting2fa);
    assert_eq!(m.step(&on(APP, Kind::App), true, s(6)), Step::Done);
}

#[test]
fn a_silent_renewal_presses_the_provider_and_nothing_else() {
    let mut m = Machine::new(Mode::Silent, target());
    assert_eq!(
        m.step(&on(ACCESS, Kind::Provider), false, s(0)),
        Step::Do(Act::Press(Press::Provider))
    );
    assert_eq!(m.step(&on(APP, Kind::App), true, s(2)), Step::Done);

    for kind in [
        Kind::Username,
        Kind::Password,
        Kind::Account,
        Kind::OtherAccount,
        Kind::StaySignedIn,
        Kind::Push,
        Kind::Code,
        Kind::Consent,
        Kind::ChooseMethod,
        Kind::ProviderChoice,
        Kind::NoAccess,
    ] {
        let mut m = Machine::new(Mode::Silent, target());
        let Step::Stop(shown) = m.step(&idp(kind), false, s(0)) else {
            panic!("{kind:?} must end a renewal");
        };
        assert_eq!(
            (shown.state, shown.reason),
            (SigninState::SignedOut, Some(Reason::RenewalNeedsYou))
        );
    }
    let mut m = Machine::new(Mode::Silent, target());
    assert!(matches!(
        m.step(&idp(Kind::Loading), false, s(61)),
        Step::Stop(_)
    ));
}

#[test]
fn an_app_without_cloudflare_is_done_once_it_stays() {
    let mut m = Machine::new(Mode::Interactive, target());
    assert_eq!(m.step(&on(APP, Kind::App), false, s(0)), Step::Wait);
    assert_eq!(m.step(&on(APP, Kind::App), false, s(2)), Step::Done);
    // Its own page with the named choice: pressed, not taken for the end.
    let mut m = Machine::new(Mode::Interactive, target());
    let own = Facts {
        provider: true,
        ..on(APP, Kind::App)
    };
    assert_eq!(
        m.step(&own, false, s(0)),
        Step::Do(Act::Press(Press::Provider))
    );
    // The gate's cookie on another host is not the end.
    let mut m = Machine::new(Mode::Interactive, target());
    assert_ne!(m.step(&on(ACCESS, Kind::Unknown), true, s(0)), Step::Done);
}

#[test]
fn a_page_that_refuses_the_password_does_not_get_another_try() {
    let mut m = Machine::new(Mode::Interactive, target());
    let page = idp(Kind::Password);
    assert_eq!(m.step(&page, false, s(0)), Step::Do(Act::Password));
    m.refused(&page, Refusal::Form);
    assert_eq!(m.shown.reason, Some(Reason::UnsafeForm));
    for t in 1..60 {
        assert!(!matches!(m.step(&page, false, s(t)), Step::Do(_)));
    }
}

#[test]
fn a_page_nobody_answers_is_closed_and_still_says_what_it_needs() {
    let mut m = Machine::new(Mode::Interactive, target());
    m.step(&idp(Kind::Consent), false, s(0));
    m.step(&idp(Kind::Consent), false, s(1));
    let Step::Stop(shown) = m.step(&idp(Kind::Consent), false, s(16 * 60)) else {
        panic!("must end");
    };
    assert_eq!(shown.reason, Some(Reason::Consent));
    let mut m = Machine::new(Mode::Interactive, target());
    m.step(&idp(Kind::Push), false, s(0));
    let Step::Stop(shown) = m.step(&idp(Kind::Push), false, s(16 * 60)) else {
        panic!("must end");
    };
    assert_eq!(shown.reason, Some(Reason::TimedOut));
}
