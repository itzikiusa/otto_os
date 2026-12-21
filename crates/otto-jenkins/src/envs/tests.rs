//! Template filling, overrides, parsing, and the git reads against local
//! bare repositories in temp dirs (no network).
#![allow(clippy::disallowed_methods)] // fixture setup: blocking git and fs

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use super::git::{self, Reader, RefKind};
use super::*;

fn g(dir: &Path, args: &[&str]) -> String {
    // Pinned dates: the fixture's commits (and so the versions naming them)
    // are the same on every run.
    let out = otto_git_cmd::test_git()
        .current_dir(dir)
        .env("GIT_AUTHOR_DATE", "2026-01-02T03:04:05Z")
        .env("GIT_COMMITTER_DATE", "2026-01-02T03:04:05Z")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn commit(work: &Path, file: &str, text: &str, msg: &str) -> String {
    let at = work.join(file);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(at, text).unwrap();
    g(work, &["add", file]);
    g(work, &["commit", "-q", "-m", msg]);
    g(work, &["rev-parse", "HEAD"])
}

fn preset(name: &str, branch: &str, app: Option<&str>) -> EnvPreset {
    EnvPreset {
        name: name.into(),
        branch: branch.into(),
        argocd_app: app.map(String::from),
        ..Default::default()
    }
}

fn set() -> PresetSet {
    PresetSet {
        name: "Shop".into(),
        deploy_repo: "git@example.com:acme/deploy.git".into(),
        version_file: "values.yml".into(),
        version_key: "app.service.version".into(),
        presets: vec![
            preset(
                "Staging",
                "eu/staging/{project}/{name}",
                Some("{name}-stg-{project}"),
            ),
            preset("Production", "eu/production/{project}/{name}", None),
        ],
    }
}

fn link(name: &str, project: &str) -> JobLink {
    JobLink {
        deploy_name: name.into(),
        project: project.into(),
        ..Default::default()
    }
}

#[test]
fn templates_fill_name_and_project() {
    assert_eq!(
        fill("eu/prod/{project}/{name}", "gateway", "shop").unwrap(),
        "eu/prod/shop/gateway"
    );
    assert_eq!(
        fill("deploy/{name}", "gateway", "").unwrap(),
        "deploy/gateway"
    );
    assert_eq!(fill("{name}-{name}", "a", "").unwrap(), "a-a");
    assert_eq!(fill("plain", "a", "b").unwrap(), "plain");
    // {project} with no project, and a filler that does not exist.
    assert!(fill("eu/{project}/{name}", "gateway", "").is_err());
    let e = fill("{name}-{envCode}", "gateway", "shop")
        .unwrap_err()
        .to_string();
    assert!(e.contains("{envCode}"), "{e}");
}

#[test]
fn a_link_resolves_against_the_presets() {
    let r = resolve(Some(&set()), &link("gateway", "shop")).unwrap();
    assert_eq!(r.deploy_repo, "git@example.com:acme/deploy.git");
    assert_eq!(r.version_key, "app.service.version");
    assert_eq!(
        r.environments,
        vec![
            ResolvedEnv {
                name: "Staging".into(),
                branch: "eu/staging/shop/gateway".into(),
                path: String::new(),
                version_path: "values.yml".into(),
                web_url: None,
                argocd_app: Some("gateway-stg-shop".into())
            },
            ResolvedEnv {
                name: "Production".into(),
                branch: "eu/production/shop/gateway".into(),
                path: String::new(),
                version_path: "values.yml".into(),
                web_url: None,
                argocd_app: None
            },
        ]
    );
    // Project in the name: a template with {project} then needs one.
    assert!(resolve(Some(&set()), &link("shop/gateway", "")).is_err());
}

#[test]
fn every_field_can_be_overridden_per_job() {
    let mut l = link("wallet", "shop");
    l.deploy_repo = Some("https://example.com/acme/other.git".into());
    l.version_file = Some("chart/values.yaml".into());
    l.version_key = Some("image.tag".into());
    l.source_repo = Some("git@example.com:acme/wallet.git".into());
    l.releases_filter = " release, hf ".into();
    l.environments = Some(vec![preset("Dev", "dev/by-hand", None)]);
    let r = resolve(Some(&set()), &l).unwrap();
    assert_eq!(r.deploy_repo, "https://example.com/acme/other.git");
    assert_eq!(r.version_file, "chart/values.yaml");
    assert_eq!(r.version_key, "image.tag");
    assert_eq!(
        r.source_repo.as_deref(),
        Some("git@example.com:acme/wallet.git")
    );
    assert_eq!(r.releases_filter, "release, hf");
    assert_eq!(r.environments.len(), 1);
    assert_eq!(r.environments[0].branch, "dev/by-hand");
    // Blank overrides fall back to the presets.
    let mut blank = link("wallet", "shop");
    blank.deploy_repo = Some("  ".into());
    assert_eq!(
        resolve(Some(&set()), &blank).unwrap().deploy_repo,
        set().deploy_repo
    );
    // No presets at all: the link carries everything itself, defaults apply.
    let mut alone = link("wallet", "");
    alone.deploy_repo = Some("/srv/deploy.git".into());
    alone.environments = Some(vec![preset("Prod", "prod/{name}", None)]);
    let r = resolve(None, &alone).unwrap();
    assert_eq!(r.version_file, DEFAULT_VERSION_FILE);
    assert_eq!(r.version_key, "");
    assert_eq!(r.environments[0].branch, "prod/wallet");
    // …and without a repository it says so.
    assert!(resolve(None, &link("wallet", "")).is_err());
    assert!(resolve(Some(&set()), &link(" ", "shop")).is_err());
}

#[test]
fn bad_input_is_refused() {
    for url in [
        "",
        "-uhack",
        "ext::sh -c x",
        "https://user:secret@example.com/r.git",
        "has space",
    ] {
        assert!(check_repo_url(url).is_err(), "{url}");
    }
    for url in [
        "git@example.com:acme/deploy.git",
        "ssh://git@example.com/acme/deploy.git",
        "https://user@example.com/acme/deploy.git",
        "/srv/git/deploy.git",
    ] {
        check_repo_url(url).unwrap();
    }
    for b in [
        "-x", "a..b", "a b", "a:b", "a/", "/a", "a.lock", "a~1", "a^", "a@{1}", "a//b",
    ] {
        let mut l = link("svc", "");
        l.environments = Some(vec![preset("E", b, None)]);
        assert!(resolve(Some(&set()), &l).is_err(), "{b}");
    }
    let mut dup = set();
    dup.presets.push(preset("staging", "x/{name}", None));
    assert!(check_presets(&dup).is_err());
    let mut unnamed = set();
    unnamed.presets[0].name = " ".into();
    assert!(check_presets(&unnamed).is_err());
    let mut no_file = set();
    no_file.version_file = String::new();
    assert!(check_presets(&no_file).is_err());
    check_presets(&set()).unwrap();
}

#[test]
fn ls_remote_output_parses_with_peeled_tags() {
    let a = "a".repeat(40);
    let b = "b".repeat(40);
    let c = "c".repeat(40);
    let out = format!(
        "{a}\trefs/heads/release/1.0\n{b}\trefs/tags/v1.0\n{c}\trefs/tags/v1.0^{{}}\nwarning: junk\nshort\trefs/heads/x\n{a}\trefs/tags/light\n"
    );
    assert_eq!(
        git::parse_ls_remote(&out),
        vec![
            ("refs/heads/release/1.0".to_string(), a.clone()),
            ("refs/tags/v1.0".to_string(), c.clone()),
            ("refs/tags/light".to_string(), a.clone()),
        ]
    );
    let refs = git::remote_refs(&out);
    assert_eq!(refs[0].kind, RefKind::Branch);
    assert_eq!(refs[0].name, "release/1.0");
    assert_eq!(
        (refs[1].kind, refs[1].commit.as_str()),
        (RefKind::Tag, c.as_str())
    );
    assert!(git::parse_ls_remote("").is_empty());
}

#[test]
fn the_contains_filter_is_plain_words() {
    let m = git::name_matches;
    assert!(m("release/1.2.3", "release"));
    assert!(m("Release/1.2.3", "RELEASE"));
    assert!(m("hf/1.0-1", "release, hf"));
    assert!(m("1.0.0-abc1234-DEPLOYED", " deployed ,"));
    assert!(!m("feature/x", "release, hf"));
    assert!(m("anything", ""));
    assert!(m("anything", " , "));
    // Not a regex: the characters are matched as they are.
    assert!(!m("release1", "release.*"));
    assert!(m("v1.5.2-HF4", "hf4"));
}

#[test]
fn versions_come_from_the_file_then_the_subject() {
    let yml =
        "app:\n  service:\n    version: 1.0.1-12-abc1234\n    port: 8080\nserviceCommit: abc1234\n";
    assert_eq!(
        yaml_value(yml, "app.service.version").as_deref(),
        Some("1.0.1-12-abc1234")
    );
    assert_eq!(yaml_value(yml, "app.service.port").as_deref(), Some("8080"));
    assert_eq!(yaml_value(yml, "app.service"), None);
    assert_eq!(yaml_value(yml, "app.missing.version"), None);
    assert_eq!(yaml_value("{not yaml", "a"), None);
    let subj = "gateway ver: 1.0.0-11-def5678 commit: def5678";
    assert_eq!(
        version_from_subject(subj).as_deref(),
        Some("1.0.0-11-def5678")
    );
    assert_eq!(
        version_from_subject("Version: 2.0 rolled").as_deref(),
        Some("2.0")
    );
    assert_eq!(version_from_subject("bump chart"), None);
    // The key wins; a missing key, an empty key or no file use the subject.
    assert_eq!(
        version_of(Some(yml), "app.service.version", subj).as_deref(),
        Some("1.0.1-12-abc1234")
    );
    assert_eq!(
        version_of(Some(yml), "nope", subj).as_deref(),
        Some("1.0.0-11-def5678")
    );
    assert_eq!(
        version_of(Some(yml), "", subj).as_deref(),
        Some("1.0.0-11-def5678")
    );
    assert_eq!(
        version_of(None, "app.service.version", subj).as_deref(),
        Some("1.0.0-11-def5678")
    );
    assert_eq!(version_of(None, "", "bump"), None);
}

#[test]
fn build_and_source_commit_come_from_the_version() {
    assert_eq!(build_of("4.12.3-217-5e0c9ab"), Some(217));
    assert_eq!(build_of("26.12.08-7-0a1b2c3d"), Some(7));
    assert_eq!(build_of("1.2.3"), None);
    assert_eq!(build_of("217"), None);
    assert_eq!(build_of("1.2.3-rc1"), None);
    // A source commit that happens to be all digits is not the build.
    assert_eq!(build_of("6.00.06-368-35067432"), Some(368));
    assert_eq!(build_of("1.0.1-12-2572773"), Some(12));
    assert_eq!(build_of("2.0-5-1234567890abcdef"), Some(5));
    // Two parts: the last all-digit part, as before.
    assert_eq!(build_of("1.2-3340000"), Some(3_340_000));
    assert_eq!(build_of("1.2-334"), Some(334));
    assert_eq!(
        source_commit_of("4.12.3-217-5e0c9ab").as_deref(),
        Some("5e0c9ab")
    );
    assert_eq!(
        source_commit_of("1.0-1-ABCDEF0123").as_deref(),
        Some("abcdef0123")
    );
    assert_eq!(source_commit_of("1.2.3-217"), None);
    assert_eq!(source_commit_of("1.2.3-xyz1234"), None);
    assert_eq!(source_commit_of("nodash"), None);
}

/// A source repository (main → c1 tagged v1.0.0; release/1.0.1 → c2, c3;
/// feature/x) and a deploy repository whose two environment branches carry
/// the versions built from c1 and c3.
struct Fixture {
    _tmp: tempfile::TempDir,
    data: std::path::PathBuf,
    deploy: String,
    source: String,
    c: [String; 3],
}

/// Let a local "server" answer partial-clone fetches, as hosted git does.
fn serve_filters(bare: &Path) {
    for k in ["uploadpack.allowFilter", "uploadpack.allowAnySHA1InWant"] {
        g(bare, &["config", k, "true"]);
    }
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let src_work = root.join("src-work");
    std::fs::create_dir_all(&src_work).unwrap();
    g(&src_work, &["init", "-q", "-b", "main"]);
    let c1 = commit(&src_work, "a.txt", "1", "first");
    g(&src_work, &["tag", "-a", "v1.0.0", "-m", "v1.0.0"]);
    g(&src_work, &["checkout", "-q", "-b", "release/1.0.1"]);
    let c2 = commit(&src_work, "svc/a.txt", "2", "fix the cart");
    let c3 = commit(&src_work, "other/b.txt", "3", "faster checkout");
    g(&src_work, &["checkout", "-q", "-b", "feature/x", &c1]);
    commit(&src_work, "b.txt", "x", "wip");
    let src_bare = root.join("source.git");
    g(
        root,
        &[
            "clone",
            "-q",
            "--bare",
            src_work.to_str().unwrap(),
            src_bare.to_str().unwrap(),
        ],
    );
    serve_filters(&src_bare);

    let short = |c: &str| c[..7].to_string();
    let dep_work = root.join("deploy-work");
    std::fs::create_dir_all(&dep_work).unwrap();
    g(&dep_work, &["init", "-q", "-b", "main"]);
    let dep_bare = root.join("deploy.git");
    g(root, &["init", "-q", "--bare", dep_bare.to_str().unwrap()]);
    serve_filters(&dep_bare);
    for (branch, build, c) in [
        ("eu/staging/shop/gateway", 12, &c3),
        ("eu/production/shop/gateway", 11, &c1),
    ] {
        g(&dep_work, &["checkout", "-q", "--orphan", branch]);
        let v = format!("1.0.1-{build}-{}", short(c));
        let yml = format!(
            "app:\n  service:\n    name: gateway\n    version: {v}\nserviceCommit: {}\n",
            short(c)
        );
        commit(
            &dep_work,
            "values.yml",
            &yml,
            &format!("gateway ver: {v} commit: {}", short(c)),
        );
        g(
            &dep_work,
            &["push", "-q", dep_bare.to_str().unwrap(), branch],
        );
    }
    // Folders per environment on one branch.
    g(&dep_work, &["checkout", "-q", "--orphan", "main"]);
    g(&dep_work, &["rm", "-rq", "--cached", "."]);
    for (env, build, c) in [("staging", 12, &c3), ("production", 11, &c1)] {
        let v = format!("1.0.1-{build}-{}", short(c));
        std::fs::create_dir_all(dep_work.join(format!("envs/{env}/gateway"))).unwrap();
        std::fs::write(
            dep_work.join(format!("envs/{env}/gateway/values.yml")),
            format!("app:\n  service:\n    version: {v}\n"),
        )
        .unwrap();
    }
    g(&dep_work, &["add", "envs"]);
    g(&dep_work, &["commit", "-q", "-m", "envs"]);
    g(
        &dep_work,
        &["push", "-q", dep_bare.to_str().unwrap(), "main"],
    );
    Fixture {
        data: root.join("data"),
        deploy: format!("file://{}", dep_bare.display()),
        source: format!("file://{}", src_bare.display()),
        c: [c1, c2, c3],
        _tmp: tmp,
    }
}

fn fixture_link(f: &Fixture) -> ResolvedLink {
    let mut s = set();
    s.deploy_repo = f.deploy.clone();
    s.presets
        .push(preset("Missing", "eu/nowhere/{project}/{name}", None));
    let mut l = link("gateway", "shop");
    l.source_repo = Some(f.source.clone());
    l.releases_filter = "release, v1".into();
    resolve(Some(&s), &l).unwrap()
}

#[tokio::test]
async fn environments_read_heads_versions_and_commits() {
    let f = fixture();
    let reader = Reader::new(&f.data);
    let rows = read_environments(&reader, &fixture_link(&f)).await.unwrap();
    // No source card read yet: whose change it is stays unknown, never fetched.
    let rows = with_sources(&reader, &fixture_link(&f), rows).await;
    assert!(rows.iter().all(|r| r.source.is_none()), "{rows:?}");
    assert!(!reader.repo_dir(&f.source).exists());
    assert_eq!(rows.len(), 3);
    let (stg, prod, missing) = (&rows[0], &rows[1], &rows[2]);
    assert_eq!(stg.env.name, "Staging");
    assert_eq!(
        stg.version.as_deref(),
        Some(format!("1.0.1-12-{}", &f.c[2][..7]).as_str())
    );
    assert_eq!(stg.build, Some(12));
    assert_eq!(stg.source_commit.as_deref(), Some(&f.c[2][..7]));
    assert_eq!(stg.env.argocd_app.as_deref(), Some("gateway-stg-shop"));
    let head = stg.commit.as_ref().unwrap();
    assert!(
        head.subject.starts_with("gateway ver: 1.0.1-12-"),
        "{}",
        head.subject
    );
    assert_eq!(head.sha.len(), 40);
    assert!(
        chrono::DateTime::parse_from_rfc3339(&head.date).is_ok(),
        "{}",
        head.date
    );
    assert_eq!(prod.build, Some(11));
    assert!(missing.commit.is_none() && missing.version.is_none());
    assert!(missing.error.as_deref().unwrap().contains("No such branch"));
    // The cache holds what was read: a second fetch of the same heads needs
    // no remote at all.
    assert!(git::cache_usage(&f.data) > 0);
    let heads: BTreeMap<String, String> = [(
        "refs/heads/eu/staging/shop/gateway".to_string(),
        head.sha.clone(),
    )]
    .into();
    reader
        .fetch(&f.deploy, &heads, Some(1), None)
        .await
        .unwrap();
    std::fs::remove_dir_all(f.deploy.trim_start_matches("file://")).unwrap();
    reader
        .fetch(&f.deploy, &heads, Some(1), None)
        .await
        .unwrap();
    // A new head would need it, and says what failed.
    let moved: BTreeMap<String, String> = [("refs/heads/x".to_string(), "1".repeat(40))].into();
    assert!(reader
        .fetch(&f.deploy, &moved, Some(1), None)
        .await
        .is_err());
}

#[tokio::test]
async fn a_version_file_without_the_key_falls_back_to_the_subject() {
    let f = fixture();
    let mut link = fixture_link(&f);
    link.version_key = "no.such.key".into();
    let rows = read_environments(&Reader::new(&f.data), &link)
        .await
        .unwrap();
    assert_eq!(
        rows[0].version.as_deref(),
        Some(format!("1.0.1-12-{}", &f.c[2][..7]).as_str())
    );
    assert_eq!(
        rows[0].version_note.as_deref(),
        Some("Cannot resolve “no” in no.such.key")
    );
    assert_eq!(rows[0].introduced, rows[0].commit);
    assert_eq!(rows[0].error, None);
    link.version_file = "missing.yml".into();
    link.version_key = "app.service.version".into();
    // The resolved row, not the link template, is what the reader uses.
    for env in &mut link.environments {
        env.version_path = link.version_file.clone();
    }
    let rows = read_environments(&Reader::new(&f.data), &link)
        .await
        .unwrap();
    assert_eq!(rows[1].build, Some(11));
    assert_eq!(
        rows[1].version_note.as_deref(),
        Some("Version file missing or unreadable")
    );
    assert_eq!(rows[1].introduced, rows[1].commit);
    assert_eq!(rows[1].error, None);
}

#[tokio::test]
async fn a_head_without_a_version_says_why() {
    let f = fixture();
    let mut link = fixture_link(&f);
    // The file is there without the key, and the subject names no version.
    link.environments[1].branch = "main".into();
    link.environments[1].version_path = "envs/staging/gateway/values.yml".into();
    link.version_key = "app.nope".into();
    let rows = read_environments(&Reader::new(&f.data), &link)
        .await
        .unwrap();
    assert_eq!(rows[1].version, None);
    assert_eq!(rows[1].introduced, None);
    assert_eq!(
        rows[1].version_note.as_deref(),
        Some("Cannot resolve “nope” in app.nope")
    );
    let why = rows[1].error.as_deref().unwrap();
    assert!(
        why.contains("has no app.nope") && why.contains("subject names none"),
        "{why}"
    );
    // No such file on the branch.
    link.environments[1].version_path = "nowhere/values.yml".into();
    let rows = read_environments(&Reader::new(&f.data), &link)
        .await
        .unwrap();
    assert!(
        rows[1]
            .error
            .as_deref()
            .unwrap()
            .contains("is not on this branch"),
        "{:?}",
        rows[1].error
    );
    // A row with a version has no error.
    assert_eq!(rows[0].error, None);
}

#[tokio::test]
async fn a_folder_per_environment_changes_when_its_folder_does() {
    let f = fixture();
    let work = f._tmp.path().join("deploy-work");
    let yml = "app:\n  service:\n    version: 1.0.2-13-abcdef0\n";
    let later = commit(
        &work,
        "envs/staging/gateway/values.yml",
        yml,
        "staging only",
    );
    let bare = f.deploy.trim_start_matches("file://");
    g(&work, &["push", "-q", bare, "main"]);
    let mut link = fixture_link(&f);
    for (e, env) in link.environments.iter_mut().zip(["staging", "production"]) {
        e.branch = "main".into();
        e.path = format!("envs/{env}/gateway");
        e.version_path = format!("envs/{env}/gateway/values.yml");
    }
    let rows = read_environments(&Reader::new(&f.data), &link)
        .await
        .unwrap();
    // Both read the one branch's head; each changed when its own folder did.
    for row in &rows[..2] {
        assert_eq!(row.commit.as_ref().unwrap().sha, later);
    }
    assert_eq!(rows[0].changed.as_ref().unwrap().sha, later);
    assert_eq!(rows[0].version.as_deref(), Some("1.0.2-13-abcdef0"));
    assert_eq!(rows[1].changed.as_ref().unwrap().subject, "envs");
    // A branch per environment (root path) has no separate change.
    assert_eq!(rows[2].changed, None);
}

#[tokio::test]
async fn compare_diffs_the_version_file_and_lists_source_commits() {
    let f = fixture();
    let reader = Reader::new(&f.data);
    let link = fixture_link(&f);
    let cmp = compare(&reader, &link, "staging", "Production")
        .await
        .unwrap();
    assert_eq!(
        (cmp.from.env.name.as_str(), cmp.to.env.name.as_str()),
        ("Staging", "Production")
    );
    let (old, new) = (&f.c[0][..7], &f.c[2][..7]);
    assert!(
        cmp.diff.contains(&format!("-    version: 1.0.1-11-{old}")),
        "{}",
        cmp.diff
    );
    assert!(
        cmp.diff.contains(&format!("+    version: 1.0.1-12-{new}")),
        "{}",
        cmp.diff
    );
    assert!(
        cmp.diff.contains(&format!("+serviceCommit: {new}")),
        "{}",
        cmp.diff
    );
    let src = cmp.source.unwrap();
    assert_eq!(src.note, None);
    let ahead: Vec<&str> = src.ahead.iter().map(|c| c.subject.as_str()).collect();
    assert_eq!(ahead, ["faster checkout", "fix the cart"]);
    assert_eq!(src.ahead[0].sha, f.c[2]);
    assert!(src.behind.is_empty());
    // The other way round: what is behind.
    let back = compare(&reader, &link, "Production", "Staging")
        .await
        .unwrap();
    assert!(back.source.unwrap().ahead.is_empty());
    // Same environment: nothing changes.
    let same = compare(&reader, &link, "Staging", "Staging").await.unwrap();
    assert!(same.diff.is_empty());
    // An environment without a head, or an unknown one, is an error.
    assert!(compare(&reader, &link, "Staging", "Missing").await.is_err());
    assert!(matches!(
        compare(&reader, &link, "Staging", "Nope").await,
        Err(Error::NotFound(_))
    ));
}

#[test]
fn an_empty_filter_bounds_the_branches_a_compare_fetches() {
    let r = |name: String, kind| RemoteRef {
        name,
        kind,
        commit: "c".repeat(40),
        date: None,
    };
    let mut refs: Vec<RemoteRef> = (0..45)
        .map(|i| r(format!("release/1.{i:02}"), RefKind::Branch))
        .collect();
    refs.push(r("v1.0.0".into(), RefKind::Tag));
    let (picked, limited) = compare_refs(&refs, "");
    assert_eq!(picked.len(), MAX_COMPARE_BRANCHES);
    assert_eq!(picked[0].name, "release/1.44");
    assert!(picked.iter().all(|p| p.kind == RefKind::Branch));
    assert!(limited.unwrap().contains("last 30 of 45 branches"));
    // Few branches: all of them, no line. A filter: what it matches, tags too.
    let (picked, limited) = compare_refs(&refs[40..], "");
    assert_eq!((picked.len(), limited), (5, None));
    let (picked, limited) = compare_refs(&refs, "1.0, v1");
    let names: Vec<&str> = picked.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "release/1.00",
            "release/1.01",
            "release/1.02",
            "release/1.03",
            "release/1.04",
            "release/1.05",
            "release/1.06",
            "release/1.07",
            "release/1.08",
            "release/1.09",
            "v1.0.0"
        ]
    );
    assert_eq!(limited, None);
}

#[tokio::test]
async fn source_commits_outside_the_filter_are_explained() {
    let f = fixture();
    let mut link = fixture_link(&f);
    link.releases_filter = "feature".into();
    // On no branch or tag at all (its branch was deleted, say).
    deploy_version(&f, "eu/staging/shop/gateway", "1.0.1-13-0badc0de", false);
    let cmp = compare(&Reader::new(&f.data), &link, "Staging", "Production")
        .await
        .unwrap();
    let src = cmp.source.unwrap();
    assert!(src.ahead.is_empty());
    let note = src.note.unwrap();
    assert!(note.contains("0badc0de"), "{note}");
    assert!(note.contains("no longer exists"), "{note}");
}

/// The shape of a releases filter that matches only marker tags on other
/// commits, while the versions name the tips of `release/6.0.9` and
/// `feature/release_6.0.9_login`. Returns (release tip, feature tip).
fn outside_the_filter(f: &Fixture) -> (String, String) {
    let work = f._tmp.path().join("src-work");
    g(&work, &["checkout", "-q", "-b", "release/6.0.9", &f.c[0]]);
    let rel = commit(&work, "r.txt", "r", "release fix");
    g(
        &work,
        &[
            "checkout",
            "-q",
            "-b",
            "feature/release_6.0.9_login",
            &f.c[0],
        ],
    );
    let feat = commit(&work, "l.txt", "l", "login");
    g(&work, &["tag", "6.0.8-DEPLOYED", &f.c[0]]);
    g(&work, &["tag", "hotfix-6.0.8", &f.c[1]]);
    let bare = f.source.trim_start_matches("ssh://localhost");
    let refs = [
        "release/6.0.9",
        "feature/release_6.0.9_login",
        "6.0.8-DEPLOYED",
        "hotfix-6.0.8",
    ];
    g(&work, &[&["push", "-q", bare][..], &refs[..]].concat());
    deploy_version(
        f,
        "eu/staging/shop/gateway",
        &format!("6.0.9-370-{}", &rel[..8]),
        false,
    );
    deploy_version(
        f,
        "eu/production/shop/gateway",
        &format!("6.0.9-369-{}", &feat[..8]),
        false,
    );
    (rel, feat)
}

fn deploy_filter_link(f: &Fixture) -> ResolvedLink {
    let mut link = fixture_link(f);
    link.releases_filter = "deployed, hotfix".into();
    link
}

#[tokio::test]
async fn source_commits_on_branches_outside_the_filter_are_found() {
    let mut f = fixture();
    over_ssh(&mut f);
    let (rel, feat) = outside_the_filter(&f);
    let link = deploy_filter_link(&f);
    let reader = Reader::new(&f.data);
    let rows = read_environments(&reader, &link).await.unwrap();
    let versions: Vec<&str> = rows.iter().filter_map(|r| r.version.as_deref()).collect();
    let (mut seen, mut steps) = (0, Vec::new());
    let s = sources(
        &reader,
        &f.source,
        "deployed, hotfix",
        None,
        &versions,
        true,
    )
    .await
    .unwrap();
    // The card lists the filter's refs only…
    let mut names: Vec<&str> = s.refs.iter().map(|r| r.name.as_str()).collect();
    names.sort();
    assert_eq!(names, ["6.0.8-DEPLOYED", "hotfix-6.0.8"]);
    // …and names both rows' source commits.
    let got: BTreeMap<&str, &str> = s
        .commits
        .iter()
        .map(|(k, c)| (k.as_str(), c.sha.as_str()))
        .collect();
    let want = BTreeMap::from([(&rel[..8], rel.as_str()), (&feat[..8], feat.as_str())]);
    assert_eq!(got, want);
    steps.push(("first card read", net(&f.source, &mut seen)));
    sources(
        &reader,
        &f.source,
        "deployed, hotfix",
        None,
        &versions,
        true,
    )
    .await
    .unwrap();
    steps.push(("card again", net(&f.source, &mut seen)));
    let rows = with_sources(&reader, &link, rows).await;
    let by: Vec<_> = rows[..2]
        .iter()
        .map(|r| {
            r.source
                .as_ref()
                .map(|s| (s.sha.as_str(), s.author.as_str()))
        })
        .collect();
    assert_eq!(
        by,
        [Some((rel.as_str(), "Test")), Some((feat.as_str(), "Test"))]
    );
    steps.push(("table after the card", net(&f.source, &mut seen)));
    let src = compare(&reader, &link, "Staging", "Production")
        .await
        .unwrap()
        .source
        .unwrap();
    assert_eq!(src.note, None);
    let subjects =
        |cs: &[git::CommitInfo]| cs.iter().map(|c| c.subject.clone()).collect::<Vec<_>>();
    assert_eq!(subjects(&src.ahead), ["release fix"]);
    assert_eq!(subjects(&src.behind), ["login"]);
    steps.push(("compare after the card", net(&f.source, &mut seen)));
    assert_eq!(
        steps,
        [
            ("first card read", 2),
            ("card again", 1),
            ("table after the card", 0),
            ("compare after the card", 0)
        ]
    );
}

#[tokio::test]
async fn a_release_branch_that_moved_on_is_found_by_its_release() {
    let f = fixture();
    let (rel, _) = outside_the_filter(&f);
    // One more commit on the release branch: no tip is the deployed commit.
    let work = f._tmp.path().join("src-work");
    g(&work, &["checkout", "-q", "release/6.0.9"]);
    commit(&work, "r.txt", "r2", "later fix");
    let bare = f.source.trim_start_matches("ssh://localhost");
    g(&work, &["push", "-q", bare, "release/6.0.9"]);
    let link = deploy_filter_link(&f);
    let reader = Reader::new(&f.data);
    read_environments(&reader, &link).await.unwrap();
    // Straight to a compare, no card read first.
    let src = compare(&reader, &link, "Staging", "Production")
        .await
        .unwrap()
        .source
        .unwrap();
    assert_eq!(src.note, None);
    assert_eq!(
        src.ahead.iter().map(|c| c.sha.as_str()).collect::<Vec<_>>(),
        [rel.as_str()]
    );
    assert_eq!(src.behind.len(), 1);
}

#[tokio::test]
async fn sources_list_matching_branches_and_tags() {
    let f = fixture();
    let reader = Reader::new(&f.data);
    let s = sources(&reader, &f.source, "release, V1", None, &[], true)
        .await
        .unwrap();
    // (Their order is by date: source_refs_are_newest_first_by_tag_or_commit_date.)
    let mut got: Vec<(&str, RefKind, &str)> = s
        .refs
        .iter()
        .map(|r| (r.name.as_str(), r.kind, r.commit.as_str()))
        .collect();
    got.sort_by_key(|g| g.0);
    // The annotated tag points at its commit, not the tag object.
    assert_eq!(
        got,
        [
            ("release/1.0.1", RefKind::Branch, f.c[2].as_str()),
            ("v1.0.0", RefKind::Tag, f.c[0].as_str())
        ]
    );
    assert!(s.refs.iter().all(|r| r.date.is_some()), "{:?}", s.refs);
    assert!(!s.truncated);
    let all = sources(&reader, &f.source, "", None, &[], true)
        .await
        .unwrap();
    assert_eq!(all.refs.len(), 4, "{:?}", all.refs);
}

#[tokio::test]
async fn a_remote_that_never_answers_times_out() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hold = tokio::spawn(async move {
        let mut open = Vec::new();
        while let Ok((s, _)) = listener.accept().await {
            open.push(s);
        }
    });
    let tmp = tempfile::tempdir().unwrap();
    let reader = Reader {
        root: tmp.path().join("cache"),
        net_timeout: Duration::from_millis(400),
    };
    let url = format!("git://127.0.0.1:{port}/deploy.git");
    let started = Instant::now();
    let e = reader
        .heads(&url, &["main".into()])
        .await
        .unwrap_err()
        .to_string();
    assert!(e.contains("timed out"), "{e}");
    let e = reader.refs(&url).await.unwrap_err().to_string();
    assert!(e.contains("timed out"), "{e}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    hold.abort();
}

#[tokio::test]
async fn an_unreachable_repository_is_an_upstream_error() {
    let tmp = tempfile::tempdir().unwrap();
    let reader = Reader::new(tmp.path());
    let url = format!("file://{}/nope.git", tmp.path().display());
    assert!(matches!(
        reader.heads(&url, &["main".into()]).await,
        Err(Error::Upstream(_))
    ));
}

#[tokio::test]
async fn the_cache_reports_its_size_and_clears() {
    let f = fixture();
    let reader = Reader::new(&f.data);
    assert_eq!(git::cache_usage(&f.data), 0);
    assert_eq!(git::clear_cache(&f.data).await.unwrap(), 0);
    read_environments(&reader, &fixture_link(&f)).await.unwrap();
    let used = git::cache_usage(&f.data);
    assert!(used > 0);
    assert_eq!(git::clear_cache(&f.data).await.unwrap(), used);
    assert_eq!(git::cache_usage(&f.data), 0);
    assert!(f.data.exists(), "only the cache folder goes");
    // It is rebuilt by the next read.
    let rows = read_environments(&reader, &fixture_link(&f)).await.unwrap();
    assert_eq!(rows[0].build, Some(12));
}

#[test]
fn paths_fill_and_locate_the_version_file() {
    let mut s = set();
    s.presets[0].path = "apps/{project}/{name}/".into();
    s.presets[1].path = "envs/production/{name}/values.yaml".into();
    s.presets.push(preset("Root", "root/{name}", None));
    let r = resolve(Some(&s), &link("gateway", "shop")).unwrap();
    let got: Vec<(&str, &str)> = r
        .environments
        .iter()
        .map(|e| (e.path.as_str(), e.version_path.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            ("apps/shop/gateway", "apps/shop/gateway/values.yml"),
            (
                "envs/production/gateway/values.yaml",
                "envs/production/gateway/values.yaml"
            ),
            ("", "values.yml"),
        ]
    );
    // A per-job list overrides the path like everything else.
    let mut l = link("gateway", "shop");
    l.version_file = Some("chart.yaml".into());
    l.environments = Some(vec![EnvPreset {
        name: "Prod".into(),
        branch: "main".into(),
        path: "deploy/{name}".into(),
        argocd_app: None,
    }]);
    let r = resolve(Some(&s), &l).unwrap();
    assert_eq!(r.environments[0].branch, "main");
    assert_eq!(r.environments[0].version_path, "deploy/gateway/chart.yaml");
    for bad in ["../x", "/abs", "a/../b", "{env}/x"] {
        let mut l = link("gateway", "shop");
        l.environments = Some(vec![EnvPreset {
            name: "E".into(),
            branch: "main".into(),
            path: bad.into(),
            argocd_app: None,
        }]);
        assert!(resolve(Some(&s), &l).is_err(), "{bad}");
    }
    // The source repository's monorepo folder fills too.
    let mut l = link("gateway", "shop");
    l.source_repo = Some("git@example.com:acme/mono.git".into());
    l.source_path = Some("services/{name}/".into());
    assert_eq!(
        resolve(Some(&s), &l).unwrap().source_path.as_deref(),
        Some("services/gateway")
    );
    l.source_path = Some("  ".into());
    assert_eq!(resolve(Some(&s), &l).unwrap().source_path, None);
}

#[test]
fn host_links_follow_the_remote_shape() {
    let cases = [
        ("git@github.com:acme/deploy.git", "eu/prod/shop/gw", "", Some("https://github.com/acme/deploy/tree/eu/prod/shop/gw")),
        ("https://github.com/acme/deploy", "main", "apps/gw", Some("https://github.com/acme/deploy/tree/main/apps/gw")),
        ("ssh://git@github.example.com/acme/deploy.git", "main", "apps/gw/values.yml", Some("https://github.example.com/acme/deploy/blob/main/apps/gw/values.yml")),
        ("git@gitlab.com:acme/platform/deploy.git", "main", "apps/gw", Some("https://gitlab.com/acme/platform/deploy/-/tree/main/apps/gw")),
        ("https://gitlab.example.com/acme/deploy.git", "main", "v.yaml", Some("https://gitlab.example.com/acme/deploy/-/blob/main/v.yaml")),
        ("git@bitbucket.org:acme/deploy.git", "main", "apps", Some("https://bitbucket.org/acme/deploy/src/main/apps")),
        ("ssh://git@bitbucket.example.com:7999/plat/deploy.git", "eu/prod/gw", "apps", Some("https://bitbucket.example.com/projects/PLAT/repos/deploy/browse/apps?at=refs%2Fheads%2Feu%2Fprod%2Fgw")),
        ("https://user@bitbucket.example.com/scm/plat/deploy.git", "main", "", Some("https://bitbucket.example.com/projects/PLAT/repos/deploy/browse/?at=refs%2Fheads%2Fmain")),
        ("git@git.example.com:acme/deploy.git", "main", "", None),
        ("/srv/git/deploy.git", "main", "", None),
        ("file:///srv/git/deploy.git", "main", "", None),
    ];
    for (repo, branch, path, want) in cases {
        assert_eq!(web_url(repo, branch, path).as_deref(), want, "{repo}");
    }
    // A resolved environment carries its link.
    let mut s = set();
    s.deploy_repo = "git@github.com:acme/deploy.git".into();
    s.presets[0].path = "apps/{name}".into();
    let r = resolve(Some(&s), &link("gateway", "shop")).unwrap();
    assert_eq!(
        r.environments[0].web_url.as_deref(),
        Some("https://github.com/acme/deploy/tree/eu/staging/shop/gateway/apps/gateway")
    );
}

fn folders_link(f: &Fixture) -> ResolvedLink {
    let mut s = set();
    s.deploy_repo = f.deploy.clone();
    s.presets = ["staging", "production"]
        .into_iter()
        .map(|e| EnvPreset {
            name: e.into(),
            branch: "main".into(),
            path: format!("envs/{e}/{{name}}"),
            argocd_app: None,
        })
        .collect();
    resolve(Some(&s), &link("gateway", "")).unwrap()
}

#[tokio::test]
async fn folders_per_environment_on_one_branch() {
    let f = fixture();
    let reader = Reader::new(&f.data);
    let link = folders_link(&f);
    let rows = read_environments(&reader, &link).await.unwrap();
    assert_eq!(rows[0].build, Some(12));
    assert_eq!(rows[1].build, Some(11));
    assert_eq!(rows[0].commit, rows[1].commit, "one branch, one head");
    let cmp = compare(&reader, &link, "staging", "production")
        .await
        .unwrap();
    let (old, new) = (&f.c[0][..7], &f.c[2][..7]);
    assert!(
        cmp.diff.contains(&format!("-    version: 1.0.1-11-{old}")),
        "{}",
        cmp.diff
    );
    assert!(
        cmp.diff.contains(&format!("+    version: 1.0.1-12-{new}")),
        "{}",
        cmp.diff
    );
}

/// Commit `text` as `file` on the fixture's deploy `main` and push it.
fn deploy_main(f: &Fixture, file: &str, text: &str) {
    let work = f._tmp.path().join("deploy-work");
    g(&work, &["checkout", "-q", "-f", "main"]);
    commit(&work, file, text, "main");
    let bare = f.deploy.trim_start_matches("ssh://localhost");
    let bare = bare.trim_start_matches("file://");
    g(&work, &["push", "-q", "-f", bare, "main"]);
}

#[tokio::test]
async fn the_cache_holds_no_file_over_the_limit_and_fetches_nothing_more() {
    let mut f = fixture();
    over_ssh(&mut f);
    // A rendered manifest beside the version files, over the 32 KB limit.
    deploy_main(&f, "envs/rendered/all.yaml", &"x: 1\n".repeat(16 * 1024));
    let reader = Reader::new(&f.data);
    let mut only_staging = folders_link(&f);
    only_staging.environments.truncate(1);
    let mut seen = 0;
    let rows = read_environments(&reader, &only_staging).await.unwrap();
    assert_eq!(rows[0].build, Some(12));
    assert_eq!(net(&f.deploy, &mut seen), 1, "no second fetch");
    let dir = reader.repo_dir(&f.deploy);
    let blob = |p: &str| {
        let spec = format!("refs/otto/heads/main:{p}");
        let out = otto_git_cmd::test_git()
            .env("GIT_NO_LAZY_FETCH", "1")
            .arg("--git-dir")
            .arg(&dir)
            .args(["cat-file", "-e", &spec])
            .output()
            .unwrap();
        out.status.success()
    };
    assert!(blob("envs/staging/gateway/values.yml"));
    assert!(
        !blob("envs/rendered/all.yaml"),
        "fetched a file over the limit"
    );
}

#[tokio::test]
async fn a_path_link_reads_in_one_network_git_and_a_big_file_in_two() {
    let mut f = fixture();
    over_ssh(&mut f);
    let reader = Reader::new(&f.data);
    let link = folders_link(&f);
    let mut seen = 0;
    let rows = read_environments(&reader, &link).await.unwrap();
    assert_eq!((rows[0].build, rows[1].build), (Some(12), Some(11)));
    assert_eq!(
        net(&f.deploy, &mut seen),
        1,
        "first read ever, 100 commits deep"
    );
    // Staging's version file grows over the limit: right, in two.
    let pad = format!("# {}\n", "x".repeat(40 * 1024));
    let yml = format!("{pad}app:\n  service:\n    version: 1.0.7-77-abcdef7\n");
    deploy_main(&f, "envs/staging/gateway/values.yml", &yml);
    let rows = read_environments(&reader, &link).await.unwrap();
    assert_eq!((rows[0].build, rows[1].build), (Some(77), Some(11)));
    assert_eq!(net(&f.deploy, &mut seen), 2, "the heads, then the big file");
}

#[tokio::test]
async fn a_source_path_narrows_the_commits_to_that_folder() {
    let f = fixture();
    let mut link = fixture_link(&f);
    link.source_path = Some("svc".into());
    let cmp = compare(&Reader::new(&f.data), &link, "Staging", "Production")
        .await
        .unwrap();
    let src = cmp.source.unwrap();
    let ahead: Vec<&str> = src.ahead.iter().map(|c| c.subject.as_str()).collect();
    assert_eq!(ahead, ["fix the cart"], "{:?}", src.note);
}

// ------------------------------------------------- network budget (counted)

/// A stand-in `ssh` for `ssh://localhost/<path>` addresses: it serves the
/// local repository at `<path>` and logs every connection — `ls-remote`,
/// `fetch`, a lazy blob fetch inside `cat-file` — to `<path>/net.log`,
/// after sleeping the seconds `<path>/net.delay` names, if any (a slow host).
pub(super) const FAKE_SSH: &str = r#"sh -c 'eval "set -- $2"; echo "$1" >> "$2/net.log"; if [ -f "$2/net.delay" ]; then sleep "$(cat "$2/net.delay")"; fi; unset GIT_DIR; exec "$@"' fake-ssh"#;

/// The fixture's repositories behind [`FAKE_SSH`].
fn over_ssh(f: &mut Fixture) {
    for url in [&mut f.deploy, &mut f.source] {
        *url = url.replace("file://", "ssh://localhost");
    }
}

/// Network gits against `url` since the last call.
fn net(url: &str, seen: &mut usize) -> usize {
    let log = format!("{}/net.log", url.trim_start_matches("ssh://localhost"));
    let all = std::fs::read_to_string(log).map_or(0, |s| s.lines().count());
    std::mem::replace(seen, all).abs_diff(all)
}

/// Commit `version` as the root values.yml of `branch` (new: an orphan) and push it.
fn deploy_version(f: &Fixture, branch: &str, version: &str, new: bool) {
    let work = f._tmp.path().join("deploy-work");
    if new {
        g(&work, &["checkout", "-q", "--orphan", branch]);
    } else {
        g(&work, &["checkout", "-q", "-f", branch]);
    }
    let yml = format!("app:\n  service:\n    version: {version}\n");
    commit(
        &work,
        "values.yml",
        &yml,
        &format!("gateway ver: {version}"),
    );
    let bare = f.deploy.trim_start_matches("ssh://localhost");
    g(&work, &["push", "-q", "-f", bare, branch]);
}

#[tokio::test]
async fn a_read_costs_one_network_git_whatever_the_environments() {
    let mut f = fixture();
    over_ssh(&mut f);
    let mut s = set();
    s.deploy_repo = f.deploy.clone();
    // uat's source commit is all digits: still build 22.
    for (i, env) in ["dev", "qa", "uat"].into_iter().enumerate() {
        let v = format!("1.0.{i}-2{i}-{}", ["abcdef0", "abcdef1", "2572773"][i]);
        deploy_version(&f, &format!("eu/{env}/shop/gateway"), &v, true);
        s.presets
            .push(preset(env, &format!("eu/{env}/{{project}}/{{name}}"), None));
    }
    let link = resolve(Some(&s), &link("gateway", "shop")).unwrap();
    let reader = Reader::new(&f.data);
    let (mut seen, mut steps) = (0, Vec::new());
    let rows = read_environments(&reader, &link).await.unwrap();
    let versions: std::collections::BTreeSet<_> = rows.iter().map(|r| r.version.clone()).collect();
    assert_eq!(versions.len(), 5, "{rows:?}");
    assert!(rows.iter().all(|r| r.version.is_some()), "{rows:?}");
    let builds: Vec<_> = rows[2..].iter().map(|r| r.build).collect();
    assert_eq!(builds, [Some(20), Some(21), Some(22)], "{rows:?}");
    steps.push(("first read", net(&f.deploy, &mut seen)));
    read_environments(&reader, &link).await.unwrap();
    steps.push(("nothing moved", net(&f.deploy, &mut seen)));
    deploy_version(&f, "eu/qa/shop/gateway", "1.0.9-29-abcdef9", false);
    let rows = read_environments(&reader, &link).await.unwrap();
    assert_eq!(rows[3].version.as_deref(), Some("1.0.9-29-abcdef9"));
    assert_eq!(rows[3].build, Some(29));
    steps.push(("one branch moved", net(&f.deploy, &mut seen)));
    let cmp = compare(&reader, &link, "qa", "dev").await.unwrap();
    assert!(
        cmp.diff.contains("+    version: 1.0.9-29-abcdef9"),
        "{}",
        cmp.diff
    );
    steps.push(("compare after a read", net(&f.deploy, &mut seen)));
    assert_eq!(
        steps,
        [
            ("first read", 1),
            ("nothing moved", 1),
            ("one branch moved", 1),
            ("compare after a read", 0)
        ]
    );
}

#[tokio::test]
async fn a_missing_or_deleted_branch_says_so_and_the_rest_still_read() {
    let mut f = fixture();
    over_ssh(&mut f);
    let link = fixture_link(&f);
    let reader = Reader::new(&f.data);
    let mut seen = 0;
    let rows = read_environments(&reader, &link).await.unwrap();
    eprintln!(
        "a read with a missing branch: {} network gits",
        net(&f.deploy, &mut seen)
    );
    assert!(rows[2].error.as_deref().unwrap().contains("No such branch"));
    assert_eq!((rows[0].build, rows[1].build), (Some(12), Some(11)));
    // Deleted on the remote: the row says so, not the cache's old head…
    let bare = f.deploy.trim_start_matches("ssh://localhost");
    g(
        Path::new(bare),
        &["update-ref", "-d", "refs/heads/eu/production/shop/gateway"],
    );
    let rows = read_environments(&reader, &link).await.unwrap();
    assert_eq!(rows[1].commit, None);
    assert!(rows[1].error.as_deref().unwrap().contains("No such branch"));
    assert_eq!(rows[0].build, Some(12));
    // …and a compare does not bring it back from the cache.
    assert!(compare(&reader, &link, "Staging", "Production")
        .await
        .is_err());
}

#[tokio::test]
async fn the_source_card_costs_two_network_gits_then_one() {
    let mut f = fixture();
    over_ssh(&mut f);
    let reader = Reader::new(&f.data);
    let (mut seen, mut steps) = (0, Vec::new());
    let s = sources(&reader, &f.source, "release, v1", None, &[], true)
        .await
        .unwrap();
    assert_eq!(s.refs.len(), 2);
    steps.push(("first read", net(&f.source, &mut seen)));
    sources(&reader, &f.source, "release, v1", None, &[], true)
        .await
        .unwrap();
    steps.push(("no new ref", net(&f.source, &mut seen)));
    let bare = f.source.trim_start_matches("ssh://localhost");
    g(Path::new(bare), &["tag", "v1.0.2", &f.c[1]]);
    let s = sources(&reader, &f.source, "release, v1", None, &[], true)
        .await
        .unwrap();
    assert_eq!(s.refs.len(), 3);
    steps.push(("a new tag", net(&f.source, &mut seen)));
    // A compare after the card read needs nothing from the source repository.
    let cmp = compare(&reader, &fixture_link(&f), "Staging", "Production")
        .await
        .unwrap();
    assert_eq!(cmp.source.unwrap().ahead.len(), 2);
    steps.push(("compare after the card", net(&f.source, &mut seen)));
    // The table names whose change each row deploys from that cache, locally.
    let link = fixture_link(&f);
    let rows = read_environments(&reader, &link).await.unwrap();
    let rows = with_sources(&reader, &link, rows).await;
    let src = rows[0].source.as_ref().unwrap();
    assert_eq!(
        (src.sha.as_str(), src.author.as_str()),
        (f.c[2].as_str(), "Test")
    );
    assert_eq!(src.subject, "faster checkout");
    assert!(rows[2].source.is_none());
    steps.push(("table after the card", net(&f.source, &mut seen)));
    assert_eq!(
        steps,
        [
            ("first read", 2),
            ("no new ref", 1),
            ("a new tag", 2),
            ("compare after the card", 0),
            ("table after the card", 0)
        ]
    );
}

/// `git` in `dir` with author, committer and tagger dates at `date`.
fn g_at(dir: &Path, date: &str, args: &[&str]) -> String {
    let out = otto_git_cmd::test_git()
        .current_dir(dir)
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[tokio::test]
async fn source_refs_are_newest_first_by_tag_or_commit_date() {
    let tmp = tempfile::tempdir().unwrap();
    let work = tmp.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    g(&work, &["init", "-q", "-b", "main"]);
    let at = |date: &str, msg: &str| {
        std::fs::write(work.join("a.txt"), msg).unwrap();
        g_at(&work, date, &["add", "a.txt"]);
        g_at(&work, date, &["commit", "-q", "-m", msg]);
        g(&work, &["rev-parse", "HEAD"])
    };
    let old = at("2026-01-01T10:00:00Z", "old");
    let mid = at("2026-04-01T10:00:00Z", "mid");
    let new = at("2026-06-01T10:00:00Z", "new");
    // An annotated tag made in March on January's commit: the tag's date.
    g_at(
        &work,
        "2026-03-01T10:00:00Z",
        &["tag", "-a", "v3.02.29-Deployed", "-m", "x", &old],
    );
    // A lightweight tag and a branch: their commits' dates.
    g(&work, &["tag", "6.00.06-41-abc1234-DEPLOYED", &new]);
    g(&work, &["branch", "release/5.0", &mid]);
    let bare = tmp.path().join("src.git");
    g(
        tmp.path(),
        &[
            "clone",
            "-q",
            "--bare",
            work.to_str().unwrap(),
            bare.to_str().unwrap(),
        ],
    );
    serve_filters(&bare);
    let url = format!("file://{}", bare.display());
    let reader = Reader::new(&tmp.path().join("data"));
    let s = sources(&reader, &url, "deployed, release", None, &[], true)
        .await
        .unwrap();
    let got: Vec<(&str, String)> = s
        .refs
        .iter()
        .map(|r| {
            (
                r.name.as_str(),
                r.date.map(|d| d.to_rfc3339()).unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            (
                "6.00.06-41-abc1234-DEPLOYED",
                "2026-06-01T10:00:00+00:00".into()
            ),
            ("release/5.0", "2026-04-01T10:00:00+00:00".into()),
            ("v3.02.29-Deployed", "2026-03-01T10:00:00+00:00".into()),
        ]
    );
    // The card's fetch is the compare's: those commits are now in the cache.
    let dir = reader.repo_dir(&url);
    assert_eq!(
        git::full_sha(&dir, &old[..7]).await.as_deref(),
        Some(old.as_str())
    );
    // A cache that cannot be written: the list still comes back, undated, by name.
    let blocked = tmp.path().join("blocked");
    std::fs::write(&blocked, "a file, not a folder").unwrap();
    let reader = Reader {
        root: blocked,
        net_timeout: Duration::from_secs(30),
    };
    let s = sources(&reader, &url, "deployed, release", None, &[], true)
        .await
        .unwrap();
    let got: Vec<(&str, bool)> = s
        .refs
        .iter()
        .map(|r| (r.name.as_str(), r.date.is_some()))
        .collect();
    assert_eq!(
        got,
        [
            ("v3.02.29-Deployed", false),
            ("release/5.0", false),
            ("6.00.06-41-abc1234-DEPLOYED", false),
        ]
    );
}

#[tokio::test]
async fn a_long_source_fetch_does_not_hold_up_the_deploy_read() {
    let f = fixture();
    let reader = Reader::new(&f.data);
    // The source repository's writer is busy (its first history fetch)…
    let _busy = git::REPOS.lock(&reader.repo_dir(&f.source)).await;
    // …and the deploy repository is read meanwhile.
    let rows = tokio::time::timeout(
        Duration::from_secs(20),
        read_environments(&reader, &fixture_link(&f)),
    )
    .await
    .expect("the deploy read waited for the source repository's writer")
    .unwrap();
    assert_eq!(rows[0].build, Some(12));
}

/// Each network git to `url` (behind [`FAKE_SSH`]) takes `secs` from now on.
fn slow(url: &str, secs: u32) {
    let dir = url.trim_start_matches("ssh://localhost");
    std::fs::write(format!("{dir}/net.delay"), secs.to_string()).unwrap();
}

#[tokio::test]
async fn a_held_table_answers_at_once_and_refreshes_behind() {
    let mut f = fixture();
    over_ssh(&mut f);
    let mut link = fixture_link(&f);
    link.environments.truncate(2);
    let reader = Reader::new(&f.data);
    let mut seen = 0;
    let first = environments(&reader, "job".into(), link.clone(), false)
        .await
        .unwrap();
    assert!(!first.refreshing);
    assert_eq!(net(&f.deploy, &mut seen), 1, "never read: the read itself");
    slow(&f.deploy, 2);
    // Held: the saved rows at once, a read behind them.
    let t = Instant::now();
    let held = environments(&reader, "job".into(), link.clone(), false)
        .await
        .unwrap();
    let took = t.elapsed();
    assert!(took < Duration::from_millis(200), "{took:?}");
    assert!(held.refreshing);
    assert_eq!(held.rows, first.rows);
    assert_eq!(held.read_at, first.read_at);
    // Two fresh asks join that read: one network git in all (nothing moved).
    let t = Instant::now();
    let (a, b) = tokio::join!(
        environments(&reader, "job".into(), link.clone(), true),
        environments(&reader, "job".into(), link.clone(), true)
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert!(t.elapsed() < Duration::from_secs(4), "{:?}", t.elapsed());
    assert!(!a.refreshing && !b.refreshing);
    assert_eq!((a.read_at, &a.rows), (b.read_at, &first.rows));
    assert!(a.read_at > first.read_at);
    assert_eq!(net(&f.deploy, &mut seen), 1);
    // A deploy moved staging: held answers the old version at once, fresh the new.
    deploy_version(&f, "eu/staging/shop/gateway", "1.0.9-29-abcdef9", false);
    let t = Instant::now();
    let held = environments(&reader, "job".into(), link.clone(), false)
        .await
        .unwrap();
    assert!(
        t.elapsed() < Duration::from_millis(200),
        "{:?}",
        t.elapsed()
    );
    assert_eq!(held.rows[0].build, Some(12));
    let fresh = environments(&reader, "job".into(), link.clone(), true)
        .await
        .unwrap();
    assert_eq!(fresh.rows[0].build, Some(29));
    assert_eq!(
        net(&f.deploy, &mut seen),
        1,
        "the heads with the moved file"
    );
    // A restart: nothing in memory, the saved answer on disk still answers at once.
    let flying = FLIGHTS
        .lock()
        .unwrap()
        .keys()
        .any(|k| k.starts_with(&reader.root));
    assert!(!flying);
    let t = Instant::now();
    let after = environments(&Reader::new(&f.data), "job".into(), link, false)
        .await
        .unwrap();
    assert!(
        t.elapsed() < Duration::from_millis(200),
        "{:?}",
        t.elapsed()
    );
    assert_eq!(after.rows, fresh.rows);
    assert!(after.refreshing);
}

#[tokio::test]
async fn the_first_source_card_answers_after_one_network_git() {
    let mut f = fixture();
    over_ssh(&mut f);
    slow(&f.source, 2);
    let reader = Reader::new(&f.data);
    let mut seen = 0;
    let t = Instant::now();
    let first = sources(&reader, &f.source, "release, v1", None, &[], false)
        .await
        .unwrap();
    let took = t.elapsed();
    // The list once ls-remote gives it; the history fetch runs behind.
    assert!(took < Duration::from_millis(3500), "{took:?}");
    assert_eq!(net(&f.source, &mut seen), 1);
    assert!(first.refreshing);
    assert_eq!(first.refs.len(), 2);
    assert!(
        first.refs.iter().all(|r| r.date.is_none()),
        "nothing held yet"
    );
    // The follow-up joins that fetch: dated, newest first.
    let dated = sources(&reader, &f.source, "release, v1", None, &[], true)
        .await
        .unwrap();
    assert!(!dated.refreshing);
    assert!(
        dated.refs.iter().all(|r| r.date.is_some()),
        "{:?}",
        dated.refs
    );
    assert_eq!(
        net(&f.source, &mut seen),
        1,
        "the fetch only: no second ls-remote"
    );
    // Held: at once, as dated, a read behind.
    let t = Instant::now();
    let held = sources(&reader, &f.source, "release, v1", None, &[], false)
        .await
        .unwrap();
    assert!(
        t.elapsed() < Duration::from_millis(200),
        "{:?}",
        t.elapsed()
    );
    assert!(held.refreshing);
    assert_eq!(held.refs, dated.refs);
}

/// The before/after table: each step's time and network gits with every
/// network git taking 2 s (the hosted remote's SSH handshake). Prints only.
/// `cargo test -p otto-jenkins --lib -- --ignored --nocapture measure_reads_on_a_slow_host`
#[tokio::test]
#[ignore]
async fn measure_reads_on_a_slow_host() {
    let mut f = fixture();
    over_ssh(&mut f);
    let mut link = fixture_link(&f);
    link.environments.truncate(2);
    slow(&f.deploy, 2);
    slow(&f.source, 2);
    let reader = Reader::new(&f.data);
    let (mut dseen, mut sseen) = (0, 0);
    let mut step = |what: &str, t: Instant, f: &Fixture| {
        let (d, s) = (net(&f.deploy, &mut dseen), net(&f.source, &mut sseen));
        eprintln!("| {what} | {} ms | {} |", t.elapsed().as_millis(), d + s);
    };
    let t = Instant::now();
    environments(&reader, "j".into(), link.clone(), false)
        .await
        .unwrap();
    step("environments first", t, &f);
    let t = Instant::now();
    environments(&reader, "j".into(), link.clone(), false)
        .await
        .unwrap();
    step("environments again", t, &f);
    let t = Instant::now();
    environments(&reader, "j".into(), link.clone(), true)
        .await
        .unwrap();
    step("environments fresh=1 (joins the read)", t, &f);
    let t = Instant::now();
    environments(&Reader::new(&f.data), "j".into(), link.clone(), false)
        .await
        .unwrap();
    step("environments after a restart", t, &f);
    let t = Instant::now();
    environments(&reader, "j".into(), link.clone(), true)
        .await
        .unwrap();
    step("(its refresh, fresh=1)", t, &f);
    let t = Instant::now();
    sources(&reader, &f.source, "release, v1", None, &[], false)
        .await
        .unwrap();
    step("sources first", t, &f);
    let t = Instant::now();
    sources(&reader, &f.source, "release, v1", None, &[], true)
        .await
        .unwrap();
    step("sources follow-up fresh=1", t, &f);
    let t = Instant::now();
    sources(&reader, &f.source, "release, v1", None, &[], false)
        .await
        .unwrap();
    step("sources again", t, &f);
    let t = Instant::now();
    compare(&reader, &link, "Staging", "Production")
        .await
        .unwrap();
    step("compare", t, &f);
}

/// The deploy repository's bare stand-in behind [`FAKE_SSH`].
fn deploy_bare(f: &Fixture) -> &Path {
    Path::new(f.deploy.trim_start_matches("ssh://localhost"))
}

#[tokio::test]
async fn a_version_file_over_the_size_limit_comes_in_a_second_fetch() {
    let mut f = fixture();
    over_ssh(&mut f);
    let work = f._tmp.path().join("deploy-work");
    let branch = "eu/staging/shop/gateway";
    g(&work, &["checkout", "-q", "-f", branch]);
    // 300 KB: over the 32k the head fetch brings along.
    let pad = format!("# {}\n", "x".repeat(300 * 1024));
    let yml = format!("{pad}app:\n  service:\n    version: 1.0.7-77-abcdef7\n");
    commit(&work, "values.yml", &yml, "big values");
    g(
        &work,
        &[
            "push",
            "-q",
            "-f",
            deploy_bare(&f).to_str().unwrap(),
            branch,
        ],
    );
    let mut link = fixture_link(&f);
    link.environments.truncate(2);
    let reader = Reader::new(&f.data);
    let mut seen = 0;
    let rows = read_environments(&reader, &link).await.unwrap();
    assert_eq!(rows[0].build, Some(77), "{rows:?}");
    assert_eq!(rows[1].build, Some(11), "{rows:?}");
    assert_eq!(net(&f.deploy, &mut seen), 2, "the heads, then the big file");
}

#[tokio::test]
async fn a_cache_made_the_old_way_still_reads() {
    let mut f = fixture();
    over_ssh(&mut f);
    let mut link = fixture_link(&f);
    link.environments.truncate(2);
    let reader = Reader::new(&f.data);
    // The old read: the heads with no file contents (blob:none), then the
    // version files in a fetch of their own.
    let heads: BTreeMap<String, String> = link
        .environments
        .iter()
        .map(|e| {
            let sha = g(deploy_bare(&f), &["rev-parse", &e.branch]);
            (format!("refs/heads/{}", e.branch), sha)
        })
        .collect();
    reader
        .fetch(&f.deploy, &heads, Some(1), None)
        .await
        .unwrap();
    let old = cached_environments(&reader, &link).await.unwrap();
    let mut seen = 0;
    assert_eq!(net(&f.deploy, &mut seen), 2);
    // A depth-one cache cannot prove which commit introduced the
    // version. A refresh brings the parents and fills just that field.
    let mut expected = old;
    for row in &mut expected {
        assert!(row.introduced.is_none());
        let head = row.commit.as_ref().unwrap();
        assert_eq!(head.sha, heads[&format!("refs/heads/{}", row.env.branch)]);
        row.introduced = Some(head.clone());
    }
    assert_eq!(read_environments(&reader, &link).await.unwrap(), expected);
    assert_eq!(expected[0].build, Some(12));
    assert_eq!(net(&f.deploy, &mut seen), 1);
    // A deploy moves staging: its new version file rides in that one fetch.
    deploy_version(&f, "eu/staging/shop/gateway", "1.0.9-29-abcdef9", false);
    let rows = read_environments(&reader, &link).await.unwrap();
    assert_eq!(rows[0].build, Some(29));
    assert_eq!(rows[1].build, Some(11));
    assert_eq!(net(&f.deploy, &mut seen), 1);
}

#[tokio::test]
async fn the_table_behind_a_saved_answer_refreshes_in_one_network_git() {
    let mut f = fixture();
    over_ssh(&mut f);
    let mut link = fixture_link(&f);
    link.environments.truncate(2);
    let reader = Reader::new(&f.data);
    let mut seen = 0;
    environments(&reader, "j".into(), link.clone(), false)
        .await
        .unwrap();
    assert_eq!(net(&f.deploy, &mut seen), 1, "first read ever");
    deploy_version(&f, "eu/production/shop/gateway", "1.0.8-58-abcdef8", false);
    let fresh = environments(&reader, "j".into(), link, true).await.unwrap();
    assert_eq!(fresh.rows[1].build, Some(58));
    assert_eq!(
        net(&f.deploy, &mut seen),
        1,
        "one environment's version moved"
    );
}

#[tokio::test]
async fn introduced_skips_non_version_edits_in_the_same_file() {
    let f = fixture();
    let work = f._tmp.path().join("deploy-work");
    let path = "envs/staging/gateway/values.yml";
    let key = "app.service.version";
    let version = "1.0.3-14-abcdef0";
    let text = format!("app:\n  service:\n    version: {version}\n");
    let original = commit(&work, path, &text, "deploy new version");
    let next = commit(&work, path, &format!("{text}replicas: 4\n"), "scale");
    let dir = work.join(".git");
    let origin = git::introduced(&dir, &next, path, key, version)
        .await
        .unwrap();
    assert_eq!(origin.sha, original);
}

#[test]
fn version_key_diagnostics_never_include_yaml_values() {
    let note = version_diagnostic(Some("image: [secret"), "image").unwrap();
    assert!(
        note.starts_with("Invalid YAML at line ")
            && note.contains(", column ")
            && !note.contains("secret"),
        "{note}"
    );
    assert_eq!(
        version_diagnostic(None, "image.tag").as_deref(),
        Some("Version file missing or unreadable")
    );
    assert_eq!(
        version_diagnostic(Some("image: {name: redacted}"), "image.tag").as_deref(),
        Some("Cannot resolve “tag” in image.tag")
    );
    assert_eq!(
        version_diagnostic(Some("image: {tag: 42}"), "image.tag"),
        None
    );
    for text in [
        "image: {tag: false}",
        "image: {tag: null}",
        "image: {tag: {name: v1}}",
    ] {
        assert_eq!(
            version_diagnostic(Some(text), "image.tag").as_deref(),
            Some("image.tag must be a string or number")
        );
    }
    assert_eq!(
        version_diagnostic(Some("image: {tag: []}"), "image.tag").as_deref(),
        Some("image.tag must be a string or number")
    );
    assert_eq!(
        version_diagnostic(Some("image: {tag: v1}"), "image.tag"),
        None
    );
}

#[tokio::test]
async fn introduced_distinguishes_root_creation_from_a_later_file_addition() {
    let root = tempfile::tempdir().unwrap();
    let work = root.path();
    g(work, &["init", "-q", "-b", "main"]);
    let text = "image: {tag: v1}\n";
    let initial = commit(work, "base.yml", text, "root");
    let added = commit(work, "prod/values.yml", text, "add production");
    let head = commit(work, "README.md", "unrelated", "documentation");
    for (path, expected) in [("base.yml", initial), ("prod/values.yml", added)] {
        let origin = git::introduced(&work.join(".git"), &head, path, "image.tag", "v1")
            .await
            .unwrap();
        assert_eq!(origin.sha, expected);
    }
}

#[tokio::test]
async fn introduced_never_credits_a_shallow_boundary_for_an_existing_key() {
    let root = tempfile::tempdir().unwrap();
    let work = root.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    g(&work, &["init", "-q", "-b", "main"]);
    let path = "values.yml";
    commit(&work, path, "tag: v1\n", "root");
    commit(&work, path, "tag: v1\ncount: 1\n", "boundary");
    let head = commit(&work, path, "tag: v1\ncount: 2\n", "scale");
    let local = format!("file://{}", work.display());
    g(
        root.path(),
        &["clone", "-q", "--bare", "--depth=2", &local, "shallow.git"],
    );
    let dir = root.path().join("shallow.git");
    assert_eq!(g(&dir, &["rev-parse", "--is-shallow-repository"]), "true");
    assert!(git::introduced(&dir, &head, path, "tag", "v1")
        .await
        .is_none());
    // Another key *did* change within the same retained history.
    let count = git::introduced(&dir, &head, path, "count", "2")
        .await
        .unwrap();
    assert_eq!(count.sha, head);
}

#[tokio::test]
async fn version_origin_survives_refresh_after_same_file_edits_and_yaml_fallback() {
    let f = fixture();
    let reader = Reader::new(&f.data);
    let work = f._tmp.path().join("deploy-work");
    let bare = f.deploy.trim_start_matches("file://");
    let file = "envs/staging/gateway/values.yml";
    let mut link = fixture_link(&f);
    link.environments.truncate(2);
    for (e, name) in link.environments.iter_mut().zip(["staging", "production"]) {
        e.path = format!("envs/{name}/gateway");
        e.version_path = format!("{}/values.yml", e.path);
        e.branch = "main".into();
    }
    let version = "app: {service: {version: v2}}\n";
    let intro = commit(&work, file, version, "deploy v2");
    g(&work, &["push", "-q", bare, "main"]);
    let first = read_environments(&reader, &link).await.unwrap();
    assert_eq!(first[0].introduced.as_ref().unwrap().sha, intro);
    assert_ne!(first[1].introduced.as_ref().unwrap().sha, intro);
    let scale = commit(&work, file, &format!("{version}replicas: 5\n"), "scale");
    g(&work, &["push", "-q", bare, "main"]);
    let refreshed = read_environments(&reader, &link).await.unwrap();
    assert_eq!(refreshed[0].changed.as_ref().unwrap().sha, scale);
    assert_eq!(refreshed[0].introduced.as_ref().unwrap().sha, intro);
    assert_eq!(refreshed[1].introduced, first[1].introduced);
    let fallback = commit(&work, file, "app: [private", "gateway ver: v3");
    g(&work, &["push", "-q", bare, "main"]);
    let rows = read_environments(&reader, &link).await.unwrap();
    assert_eq!(rows[0].introduced.as_ref().unwrap().sha, fallback);
    assert_eq!(rows[0].version.as_deref(), Some("v3"));
    assert_eq!(rows[0].error, None);
    assert!(rows[0]
        .version_note
        .as_deref()
        .unwrap()
        .starts_with("Invalid YAML"));
    assert_eq!(rows[1].introduced, first[1].introduced);
}
