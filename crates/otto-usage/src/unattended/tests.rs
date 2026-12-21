use super::*;

fn plan() -> Config {
    Config {
        login: "codex:account:fixture".into(),
        window: "primary".into(),
        reserve_percent: 40,
        interval_minutes: 30,
        timezone: "Asia/Jerusalem".into(),
        stop_at: "2026-12-15T02:00".into(),
        renew_until: Some("2026-12-15T04:00".into()),
    }
}

fn at(minutes: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 15, 0, 0, 0).unwrap() + Duration::minutes(minutes)
}

fn reading(minutes: i64, left: f64) -> Reading {
    Reading {
        pace: None,
        login: plan().login,
        window: plan().window,
        label: "Fixture".into(),
        left_percent: Some(left),
        observed_at: Some(at(minutes)),
        resets_at: None,
        current: true,
    }
}

fn permits(
    c: &Config,
    rows: &[Reading],
    at: DateTime<Utc>,
) -> std::result::Result<DateTime<Utc>, &'static str> {
    allow_until(c, &schedule(c).unwrap(), rows, at)
}

#[test]
fn forty_is_a_stop_and_concurrent_workers_do_not_share_an_old_permit() {
    assert_eq!(permits(&plan(), &[reading(-2, 41.)], at(-2)), Ok(at(0)));
    let rows = [reading(-1, 40.)];
    std::thread::scope(|scope| {
        for _ in 0..12 {
            scope.spawn(|| {
                assert!(permits(&plan(), &rows, at(-1))
                    .unwrap_err()
                    .contains("reserve"));
            });
        }
    });
}

#[test]
fn two_am_renewal_requires_evidence_from_each_interval_after_restart_or_sleep() {
    let cfg = plan();
    assert_eq!(schedule(&cfg).unwrap().stop, at(0));
    assert!(permits(&cfg, &[reading(-1, 41.)], at(0))
        .unwrap_err()
        .contains("Renewal"));
    assert_eq!(permits(&cfg, &[reading(0, 41.)], at(0)), Ok(at(30)));
    let restarted: Config = serde_json::from_value(serde_json::to_value(&cfg).unwrap()).unwrap();
    assert!(permits(&restarted, &[], at(1)).is_err());
    assert!(permits(&restarted, &[reading(29, 41.)], at(30)).is_err());
    assert!(permits(&restarted, &[reading(30, 41.)], at(96)).is_err());
    assert_eq!(
        permits(&restarted, &[reading(90, 41.)], at(96)),
        Ok(at(120))
    );
    assert!(permits(&cfg, &[reading(120, 99.)], at(120))
        .unwrap_err()
        .contains("stop time"));
    assert!(permits(
        &Config {
            renew_until: None,
            ..cfg
        },
        &[reading(0, 99.)],
        at(0)
    )
    .is_err());
}

#[test]
fn missing_future_stale_ambiguous_or_reset_evidence_pauses_work() {
    let cfg = plan();
    let mut row = reading(-3, 90.);
    assert!(permits(&cfg, &[row.clone(), row.clone()], at(-1)).is_err());
    assert!(permits(&cfg, &[reading(-31, 90.)], at(-1)).is_err());
    assert!(permits(&cfg, &[reading(0, 90.)], at(-1)).is_err());
    row.resets_at = Some(at(-1));
    assert_eq!(permits(&cfg, &[row.clone()], at(-2)), Ok(at(-1)));
    assert!(permits(&cfg, &[row.clone()], at(-1)).is_err());
    row.resets_at = None;
    row.current = false;
    assert!(permits(&cfg, &[row.clone()], at(-1)).is_err());
    row.current = true;
    row.left_percent = None;
    assert!(permits(&cfg, &[row.clone()], at(-1)).is_err());
    row.left_percent = Some(90.);
    row.window = "secondary".into();
    assert!(permits(&cfg, &[row], at(-1)).is_err());
}

#[test]
fn invalid_intervals_and_dst_ambiguities_are_never_silently_rounded() {
    let mut cfg = plan();
    cfg.interval_minutes = 10;
    assert!(schedule(&cfg).is_err());
    cfg.interval_minutes = 15;
    assert!(permits(&cfg, &[reading(-17, 91.)], at(-1)).is_err());
    cfg.timezone = "America/New_York".into();
    for invalid in ["2026-11-01T01:15", "2026-03-08T02:30", "2026-12-15T03:70"] {
        cfg.stop_at = invalid.into();
        assert!(schedule(&cfg).is_err());
    }
}

#[tokio::test]
async fn disabled_or_disabling_never_resolves_provider_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let pool = otto_state::open(&dir.path().join("state.db"))
        .await
        .unwrap();
    let guard = || Guard {
        pool: &pool,
        data_dir: dir.path(),
        providers: async { panic!("disabled policy must not discover providers") },
    };
    guard().admit().await.unwrap();
    let owner = String::from("fixture");
    let saved = serde_json::to_value(Saved {
        owner: owner.clone(),
        config: plan(),
    })
    .unwrap();
    SettingsRepo::new(pool.clone())
        .put(KEY, &saved)
        .await
        .unwrap();
    let status = guard()
        .status(&owner, Some(UnattendedUpdate::Disable))
        .await
        .unwrap();
    assert!(status.config.is_none() && status.windows.is_empty());
    guard().admit().await.unwrap();
}

#[test]
fn reserve_uses_only_the_chosen_window_and_never_projects_across_a_reset() {
    let mut row = reading(-2, 50.);
    row.resets_at = Some(at(60));
    row.pace = Some(otto_core::api::QuotaPace {
        since: at(-12),
        samples: 3,
        points_per_hour: 15.,
        slow: 10.,
        fast: 20.,
    });
    let mut other = reading(-1, 90.);
    other.login = "codex:account:other".into();
    assert!(permits(&plan(), &[other.clone(), row.clone()], at(-1))
        .unwrap_err()
        .contains("next interval"));
    row.resets_at = Some(at(5));
    assert_eq!(permits(&plan(), &[other.clone(), row], at(-1)), Ok(at(0)));
    assert_eq!(permits(&plan(), &[other], at(-1)), Err(MISSING));
}
