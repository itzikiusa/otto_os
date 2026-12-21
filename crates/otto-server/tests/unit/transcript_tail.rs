use super::*;

fn step(
    opts: &dyn Fn() -> otto_transcript::FoldOpts<'static>,
    sid: &Id,
    live: &Live,
    st: &mut TailState,
    known_artifacts: &mut HashSet<String>,
) -> Option<Step> {
    step_at(opts, sid, live, st, known_artifacts, Instant::now())
}

fn cut_str(s: &mut String, max: usize) -> bool {
    if s.len() <= max {
        return false;
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
    true
}

fn json_size(turns: &[serde_json::Value]) -> usize {
    serde_json::to_vec(turns)
        .map(|v| v.len())
        .unwrap_or(usize::MAX)
}

fn trim_oversized(turns: &mut [serde_json::Value]) -> usize {
    let mut size = json_size(turns);
    for keep in [TRIM_TEXT, 1024, 256, 0] {
        for key in ["text", "patch"] {
            if size <= EVENT_CAP {
                return size;
            }
            for turn in turns.iter_mut() {
                let Some(blocks) = turn.get_mut("blocks").and_then(|b| b.as_array_mut()) else {
                    continue;
                };
                for block in blocks {
                    if block.get("kind").and_then(|k| k.as_str()) != Some("tool_call") {
                        continue;
                    }
                    let Some(result) = block.get_mut("result").and_then(|r| r.as_object_mut())
                    else {
                        continue;
                    };
                    if let Some(serde_json::Value::String(s)) = result.get_mut(key) {
                        if cut_str(s, keep) {
                            result.insert("elided".into(), serde_json::Value::Bool(true));
                        }
                    }
                }
            }
            size = json_size(turns);
        }
    }
    size
}

fn rows(s: &str) -> Vec<String> {
    s.lines().map(str::to_string).collect()
}

#[test]
fn live_draft_takes_the_region_between_echo_and_input_box() {
    let screen = rows(
        "⏺ earlier answer\n\n> option 2, other services still read GSS_games\n\n⏺ Still exploring. Reading the DAO.\n\n⏺ Bash(cd x && grep -n foo)\n  ⎿  3 lines\n\n✻ Cooking… (esc to interrupt)\n\n────────────────────────────\n❯ \n────────────────────────────\n  -- INSERT --",
    );
    let d = live_draft(&screen);
    assert_eq!(
        d,
        "⏺ Still exploring. Reading the DAO.\n\n⏺ Bash(cd x && grep -n foo)\n  ⎿  3 lines"
    );
}

#[test]
fn live_draft_drops_timer_hint_and_tip_rows() {
    let screen = rows(
        "> go\n\n⏺ Bash(cargo test)\n  ⎿  Running… (7m 34s · timeout 10m)\n     (ctrl+b to run in background)\n\n  Tip: Use /clear to start fresh\n\n────────────────\n❯ ",
    );
    assert_eq!(live_draft(&screen), "⏺ Bash(cargo test)");
}

#[test]
fn live_draft_is_empty_right_after_a_prompt_and_tolerates_no_box() {
    assert_eq!(live_draft(&rows("> hi\n\n❯ ")), "");
    assert_eq!(
        live_draft(&rows("plain output\nmore")),
        "plain output\nmore"
    );
    assert_eq!(live_draft(&[]), "");
}

#[test]
fn screen_parts_splits_input_and_status_rows() {
    let screen = rows(
        "> hi\n\n⏺ working\n\n────────────────────────────\n❯ option 2, other services   \n────────────────────────────\n  ~ | Fable 5.1 | ▓▓░░ 11%\n  -- INSERT --  ▶▶ bypass permissions on",
    );
    let p = screen_parts(&screen);
    assert_eq!(p.draft, "⏺ working");
    assert_eq!(p.input, "option 2, other services");
    assert_eq!(
        p.status,
        "~ | Fable 5.1 | ▓▓░░ 11% · -- INSERT -- ▶▶ bypass permissions on"
    );
    // No input box → draft only.
    let p = screen_parts(&rows("just text"));
    assert_eq!(p.input, "");
    assert_eq!(p.status, "");
}

#[test]
fn codex_screen_strips_composer_footer_and_worked_for_banner() {
    let screen = rows(
        "› who was the first president of usa\n\n• George Washington.\n\n› and in israel\n\n• Worked for 1s ────────────────────────────\n\n• Israel's first president was Chaim Weizmann.\n\n\n› \n\n  GPT-6.1 Terra medium · ~/claude_ade\n  ? for shortcuts              ⚠ 4 warnings · f2 to view",
    );
    let p = screen_parts(&screen);
    assert_eq!(
        p.draft, "• Israel's first president was Chaim Weizmann.",
        "Codex footer and Worked-for divider never leak into draft"
    );
    assert_eq!(p.input, "");
    assert_eq!(
        p.status,
        "GPT-6.1 Terra medium · ~/claude_ade · ? for shortcuts ⚠ 4 warnings · f2 to view"
    );

    // Claude post-turn summary ("✻ Cogitated for 4s") is stripped too.
    let claude_done = rows("> explain\n\n⏺ Done.\n\n✻ Cogitated for 4s\n\n────────────────\n❯ ");
    assert_eq!(live_draft(&claude_done), "⏺ Done.");
}

#[test]
fn git_branch_reads_head_and_follows_worktree_gitdir() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/feat/x\n").unwrap();
    let sub = repo.join("crates/a");
    std::fs::create_dir_all(&sub).unwrap();
    assert_eq!(git_branch(&sub).as_deref(), Some("feat/x"));
    // Worktree: `.git` is a file pointing at the gitdir.
    let wt = tmp.path().join("wt");
    let gd = tmp.path().join("gitdir");
    std::fs::create_dir_all(&wt).unwrap();
    std::fs::create_dir_all(&gd).unwrap();
    std::fs::write(wt.join(".git"), format!("gitdir: {}\n", gd.display())).unwrap();
    std::fs::write(gd.join("HEAD"), "0123456789abcdef\n").unwrap();
    assert_eq!(git_branch(&wt).as_deref(), Some("01234567"));
    assert_eq!(git_branch(tmp.path()), None);
}

#[test]
fn live_draft_caps_to_the_tail() {
    let big: Vec<String> = (0..2000)
        .map(|i| format!("line {i} {}", "x".repeat(20)))
        .collect();
    let d = live_draft(&big);
    assert!(d.len() <= LIVE_CAP + 4);
    assert!(d.starts_with('…'));
    assert!(d.ends_with("line 1999 xxxxxxxxxxxxxxxxxxxx"));
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            copy_dir(&p, &to.join(e.file_name()));
        } else {
            std::fs::copy(&p, to.join(e.file_name())).unwrap();
        }
    }
}

/// The tail folds a file that grows in odd-sized appends (lines split
/// anywhere, the initial fold landing mid-line) and must end exactly where
/// a one-shot fold of the finished file does — every record once, the
/// partial line carried, the delta cursor contiguous, sub-agent sidecars
/// attached — without re-reading the file.
/// A transcript past the live budget is tailed from its newest window (it
/// used to be refused, leaving a long session without a live chat), with
/// absolute record numbers, and keeps following appends.
#[test]
fn a_long_transcript_tails_its_newest_window_and_follows_appends() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("long.jsonl");
    let prompt = |i: usize| {
        format!(
            "{{\"type\":\"user\",\"uuid\":\"u{i}\",\"message\":{{\"content\":\"{i} {}\"}}}}\n",
            "x".repeat(1000)
        )
    };
    let n = (TAIL_INPUT_CAP + (2 << 20)) / prompt(0).len();
    let mut f = std::fs::File::create(&path).unwrap();
    for i in 0..n {
        f.write_all(prompt(i).as_bytes()).unwrap();
    }
    let mut st = refold_with(Provider::Claude, &path, Default::default()).unwrap();
    let len = Tailer::current_len(&path);
    assert!(st.first > 0 && st.base > st.first, "a window, not the file");
    assert!(len - st.start <= otto_transcript::window::WINDOW_BYTES);
    let page0 = st.folder.page(None, 60, vec![]);
    assert!(
        page0.cursor.starts_with("b:") && page0.has_earlier,
        "long live tail emits O(1) b:<offset> cursor, got {}",
        page0.cursor
    );
    let before_count = st.folder.record_count();
    assert_eq!(st.first, st.start as usize, "byte-windowed record base");
    f.write_all(prompt(n).as_bytes()).unwrap();
    let live = Live {
        provider: Provider::Claude,
        path: path.clone(),
        state: Mutex::new(None),
        settled: tokio::sync::watch::Sender::new(true),
    };
    let out = step(
        &|| Default::default(),
        &"t".into(),
        &live,
        &mut st,
        &mut HashSet::new(),
    )
    .unwrap();
    assert_eq!(out.cursor, before_count.to_string());
    assert_eq!(out.turns.len(), 1);
    assert_eq!(out.turns[0]["id"], format!("u{n}"));
    let page1 = st.folder.page(None, 1, vec![]);
    assert_eq!(
        page1.cursor,
        format!("b:{len}"),
        "push_raw_line_at must record exact byte offset of live-appended turns"
    );
}

#[test]
fn oversized_fallback_coalesces_changes_and_ignores_unchanged_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fallback.jsonl");
    std::fs::write(&path, b"{}\n").unwrap();
    let mut previous = None;
    let start = Instant::now();
    let mut last = start;
    assert!(fallback_step(
        &path,
        &mut previous,
        &mut last,
        start + FALLBACK_REFRESH / 2
    )
    .is_none());
    assert!(
        fallback_step(&path, &mut previous, &mut last, start + FALLBACK_REFRESH)
            .unwrap()
            .oversize
    );
    std::fs::write(&path, b"{}\n{}\n").unwrap();
    assert!(fallback_step(
        &path,
        &mut previous,
        &mut last,
        start + FALLBACK_REFRESH + Duration::from_secs(1)
    )
    .is_none());
    assert_eq!(
        fallback_step(
            &path,
            &mut previous,
            &mut last,
            start + FALLBACK_REFRESH * 2
        )
        .unwrap()
        .cursor,
        "6"
    );
    assert!(fallback_step(
        &path,
        &mut previous,
        &mut last,
        start + FALLBACK_REFRESH * 3
    )
    .is_none());
}

#[test]
fn aggregate_admission_rejects_without_leaking_charge() {
    let total = AtomicUsize::new(0);
    for _ in 0..4 {
        reserve_total(&total, TAIL_BYTES_CAP).unwrap();
    }
    assert_eq!(total.load(Ordering::Acquire), TOTAL_TAIL_BYTES);
    assert!(reserve_total(&total, 1).is_err());
    assert!(reserve_total(&total, usize::MAX).is_err());
    assert_eq!(total.load(Ordering::Acquire), TOTAL_TAIL_BYTES);
    total.fetch_sub(TAIL_BYTES_CAP, Ordering::AcqRel);
    reserve_total(&total, TAIL_BYTES_CAP).unwrap();
}

#[test]
fn growing_past_live_budget_retires_to_an_explicit_refetch() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("growing.jsonl");
    std::fs::write(
        &path,
        b"{\"type\":\"user\",\"message\":{\"content\":\"hello\"}}\n",
    )
    .unwrap();
    let mut st = refold_with(Provider::Claude, &path, Default::default()).unwrap();
    let live = Live {
        provider: Provider::Claude,
        path: path.clone(),
        state: Mutex::new(None),
        settled: tokio::sync::watch::Sender::new(true),
    };
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(TAIL_INPUT_CAP as u64 + 1)
        .unwrap();
    let out = step(
        &|| Default::default(),
        &"budget-test".into(),
        &live,
        &mut st,
        &mut HashSet::new(),
    )
    .unwrap();
    assert!(st.retired);
    assert!(out.oversize && out.turns.is_empty());
    assert_eq!(
        st.folder.record_count(),
        1,
        "oversized bytes were never folded"
    );
}

#[test]
fn per_tail_charge_limit_is_checked_before_global_reservation() {
    let mut budget = TailBudget::default();
    assert!(budget.reserve(TAIL_BYTES_CAP + 1).is_err());
    assert_eq!(budget.bytes, 0);
    budget.reserve(1024).unwrap();
    assert_eq!(budget.bytes, 1024);
}

#[test]
fn stepping_a_growing_file_matches_a_whole_file_fold() {
    use std::io::Write;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../otto-transcript/fixtures");
    for (provider, sub) in [(Provider::Claude, "claude"), (Provider::Codex, "codex-new")] {
        let mut files: Vec<PathBuf> = std::fs::read_dir(root.join(sub))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
            .collect();
        files.sort();
        for src in files {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(src.file_name().unwrap());
            let side = src.with_extension("");
            if side.is_dir() {
                copy_dir(&side, &path.with_extension(""));
            }
            let bytes = std::fs::read(&src).unwrap();
            let head = bytes.len() / 3;
            std::fs::write(&path, &bytes[..head]).unwrap();
            let live = Live {
                provider,
                path: path.clone(),
                state: Mutex::new(None),
                settled: tokio::sync::watch::Sender::new(false),
            };
            let mut st = refold_with(provider, &path, Default::default()).unwrap();
            let mut known: HashSet<String> =
                st.folder.artifacts().iter().map(|a| a.id.clone()).collect();
            let opts = || otto_transcript::FoldOpts::default();
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap();
            let mut at = head;
            for n in [1usize, 97, 4096, 13, 20_000, 7].iter().cycle() {
                if at >= bytes.len() {
                    break;
                }
                let end = (at + n).min(bytes.len());
                f.write_all(&bytes[at..end]).unwrap();
                f.flush().unwrap();
                at = end;
                let before = st.folder.record_count();
                if let Some(out) = step(&opts, &"t".into(), &live, &mut st, &mut known) {
                    assert_eq!(
                        out.cursor,
                        st.folder.record_count().saturating_sub(1).to_string()
                    );
                    assert!(st.folder.record_count() > before || out.turns.is_empty());
                }
            }
            let want = otto_transcript::fold_file(provider, &path, {
                let mut o = otto_transcript::FoldOpts::default();
                if provider == Provider::Claude {
                    o.subagents = otto_transcript::read_subagents(&path);
                }
                o
            })
            .unwrap();
            let got = st.folder.snapshot();
            assert_eq!(got.record_count, want.record_count, "{}", src.display());
            assert_eq!(
                serde_json::to_value(got.turns_since(0)).unwrap(),
                serde_json::to_value(want.turns_since(0)).unwrap(),
                "{}",
                src.display()
            );
            let ids = |f: &Folded| f.artifacts.iter().map(|a| a.id.clone()).collect::<Vec<_>>();
            assert_eq!(ids(&got), ids(&want));
            assert_eq!(known.len(), want.artifacts.len());
        }
    }
}

/// A fold of fixture 01 whose every tool result is blown up to `n`
/// bytes of text (+ a patch of the same size) — the shape of a delta
/// carrying several near-cap Read/Bash results.
fn fat_fold(n: usize) -> Folded {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../otto-transcript/fixtures/claude/01-basic-tools.jsonl");
    let mut f = otto_transcript::fold_file(Provider::Claude, &path, Default::default()).unwrap();
    let mut i = 0usize;
    for t in &mut f.turns {
        for b in &mut t.turn.blocks {
            if let otto_transcript::Block::ToolCall { result, .. } = b {
                i += 1;
                let r = result.get_or_insert_with(Default::default);
                // Multi-byte chars so the cut has to find a boundary.
                r.text = Some(format!("{i}é{}", "λx\n".repeat(n / 4)));
                r.patch = Some(format!("@@ -1 +1 @@\n-{}", "y".repeat(n)));
            }
        }
    }
    assert!(i >= 2, "fixture must carry several tool calls");
    f
}

fn tool_results(turns: &[serde_json::Value]) -> Vec<(String, serde_json::Value)> {
    turns
        .iter()
        .flat_map(|t| t["blocks"].as_array().cloned().unwrap_or_default())
        .filter(|b| b["kind"] == "tool_call" && b["result"].is_object())
        .map(|b| (b["id"].as_str().unwrap().to_string(), b["result"].clone()))
        .collect()
}

/// SA-04: an over-cap delta is shrunk (tool-result bodies elided to
/// 4 KB and flagged) instead of being dropped to `turns: []`; the lazy
/// tool endpoint's lookup returns the whole stored result.
#[test]
fn oversized_delta_is_trimmed_under_the_cap_and_the_tool_lookup_is_full() {
    let folded = fat_fold(30 * 1024);
    let mut turns: Vec<serde_json::Value> = folded
        .turns_since(0)
        .iter()
        .map(|t| serde_json::to_value(t).unwrap())
        .collect();
    let before = tool_results(&turns);
    assert!(
        json_size(&turns) > EVENT_CAP,
        "fixture must start over the cap"
    );
    let size = trim_oversized(&mut turns);
    assert!(size <= EVENT_CAP, "trimmed delta must fit: {size}");
    assert_eq!(size, json_size(&turns));
    let after = tool_results(&turns);
    assert_eq!(after.len(), before.len());
    for ((id, full), (_, cut)) in before.iter().zip(&after) {
        assert_eq!(cut["elided"], true, "{id} elided");
        let (ft, ct) = (
            full["text"].as_str().unwrap(),
            cut["text"].as_str().unwrap(),
        );
        assert!(
            ct.len() <= TRIM_TEXT && ft.starts_with(ct),
            "{id} text is a prefix"
        );
        // The stored-result facts are untouched.
        assert_eq!(cut["bytes"], full["bytes"]);
        assert_eq!(cut["truncated"], full["truncated"]);
        // The lazy load gets it all back, never elided.
        let block = find_tool_block(&folded, id).expect("tool block");
        let v = serde_json::to_value(&block).unwrap();
        assert_eq!(v["result"]["text"].as_str().unwrap(), ft);
        assert_eq!(v["result"]["patch"], full["patch"]);
        assert!(v["result"].get("elided").is_none());
    }
    assert!(find_tool_block(&folded, "no-such-tool").is_none());
}

/// Text elision alone is tried first: a patch survives whole when the
/// cut texts already fit, and a delta under the cap is never touched.
#[test]
fn trim_prefers_text_and_leaves_small_deltas_alone() {
    let folded = fat_fold(20 * 1024);
    let mut turns: Vec<serde_json::Value> = folded
        .turns_since(0)
        .iter()
        .map(|t| serde_json::to_value(t).unwrap())
        .collect();
    // Shrink the patches so only the texts overflow.
    for t in &mut turns {
        for b in t["blocks"].as_array_mut().unwrap() {
            if b["kind"] == "tool_call" && b["result"].is_object() {
                b["result"]["patch"] = serde_json::json!("@@ -1 +1 @@\n-a\n+b");
            }
        }
    }
    assert!(json_size(&turns) > EVENT_CAP);
    trim_oversized(&mut turns);
    for (_, r) in tool_results(&turns) {
        assert_eq!(r["patch"], "@@ -1 +1 @@\n-a\n+b");
        assert_eq!(r["elided"], true);
    }
    let small = fat_fold(512);
    let mut turns: Vec<serde_json::Value> = small
        .turns_since(0)
        .iter()
        .map(|t| serde_json::to_value(t).unwrap())
        .collect();
    let untouched = turns.clone();
    assert!(trim_oversized(&mut turns) <= EVENT_CAP);
    assert_eq!(turns, untouched);
}

#[test]
fn slot_guard_frees_the_registry_entry_on_drop() {
    let id: Id = "tail-test-slot".into();
    lock().insert(
        id.clone(),
        Entry {
            last_touch: Instant::now(),
            stop: Arc::new(AtomicBool::new(false)),
            live: Arc::new(Live {
                provider: Provider::Claude,
                path: PathBuf::from("/nonexistent.jsonl"),
                state: Mutex::new(None),
                settled: tokio::sync::watch::Sender::new(false),
            }),
        },
    );
    let live = lock().get(&id).unwrap().live.clone();
    assert!(should_continue(&id, &live));
    {
        let _slot = Slot {
            id: id.clone(),
            live: live.clone(),
        };
    }
    assert!(lock().get(&id).is_none());
    // A missing entry (removed by `stop`) ends the loop under the same lock.
    assert!(!should_continue(&id, &live));
    assert_eq!(EVENT_CAP, 65536);
    assert_eq!(POLL, Duration::from_millis(700));
    assert_eq!(MAX_TAILS, 64);
}

/// Register a tail for `path` whose initial fold has not landed yet.
fn pending_tail(id: &Id, path: &Path) -> Arc<Live> {
    let live = Arc::new(Live {
        provider: Provider::Claude,
        path: path.to_path_buf(),
        state: Mutex::new(None),
        settled: tokio::sync::watch::Sender::new(false),
    });
    lock().insert(
        id.clone(),
        Entry {
            last_touch: Instant::now(),
            stop: Arc::new(AtomicBool::new(false)),
            live: live.clone(),
        },
    );
    live
}

#[tokio::test]
async fn r02_touch_replaces_a_changed_transcript_identity() {
    let dir = tempfile::tempdir().unwrap();
    let pool = crate::test_support::mem_pool().await;
    let ctx = ServerCtx::for_tests(&pool, dir.path()).await;
    let session = Session {
        id: "r02-tail-recapture".into(),
        workspace_id: "r02-workspace".into(),
        kind: otto_core::domain::SessionKind::Agent,
        provider: "shell".into(),
        title: "nested agent".into(),
        status: otto_core::domain::SessionStatus::Running,
        cwd: dir.path().to_string_lossy().into_owned(),
        provider_session_id: Some("new-conversation".into()),
        connection_id: None,
        created_by: "r02-owner".into(),
        created_at: chrono::Utc::now(),
        last_active_at: chrono::Utc::now(),
        archived: false,
        meta: serde_json::json!({"nested_provider": "codex"}),
    };
    let old_path = dir.path().join("old-claude.jsonl");
    let new_path = dir.path().join("new-codex.jsonl");
    std::fs::write(&old_path, "{}\n").unwrap();
    std::fs::write(&new_path, "{}\n").unwrap();
    touch(&ctx, &session, Provider::Claude, &old_path);
    assert!(live_of(&session.id, Provider::Claude, &old_path).is_some());
    // A second nested CLI in the same shell changes the provider/path;
    // the normal GET and keep-alive routes call touch with that new pair.
    touch(&ctx, &session, Provider::Codex, &new_path);
    let follows_new = live_of(&session.id, Provider::Codex, &new_path).is_some();
    let follows_old = live_of(&session.id, Provider::Claude, &old_path).is_some();
    stop(&session.id);
    assert!(
        follows_new,
        "touch must switch the live tail to the newly captured transcript"
    );
    assert!(
        !follows_old,
        "the prior nested conversation must stop owning this session's live events"
    );
}

#[tokio::test]
async fn a_read_waits_for_the_tails_initial_fold_instead_of_folding_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s.jsonl");
    std::fs::write(
        &path,
        "{\"type\":\"user\",\"message\":{\"content\":\"hello\"}}\n",
    )
    .unwrap();
    let id: Id = "tail-test-settle".into();
    let live = pending_tail(&id, &path);
    // Before the fold lands, a plain `live_page` has nothing to serve.
    assert!(live_page(&id, Provider::Claude, &path, None, 60)
        .await
        .is_none());
    let (lv, p) = (live.clone(), path.clone());
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let st = refold_with(Provider::Claude, &p, Default::default()).unwrap();
        *lv.lock() = Some(st);
        lv.settled.send_replace(true);
    });
    let folded = live_page_settled(&id, Provider::Claude, &path, None, 60)
        .await
        .expect("served from the tail once its fold settled");
    assert_eq!(folded.turns.len(), 1);
    // Another file of the same session is not this tail's to serve.
    let other = dir.path().join("other.jsonl");
    assert!(live_page_settled(&id, Provider::Claude, &other, None, 60)
        .await
        .is_none());
    lock().remove(&id);
}

#[tokio::test]
async fn a_failed_initial_fold_releases_the_waiting_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gone.jsonl");
    let id: Id = "tail-test-settle-fail".into();
    let live = pending_tail(&id, &path);
    live.settled.send_replace(true);
    let started = Instant::now();
    assert!(live_page_settled(&id, Provider::Claude, &path, None, 60)
        .await
        .is_none());
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "no wait once settled"
    );
    lock().remove(&id);
}

#[test]
fn retired_tail_cannot_remove_its_replacement() {
    let id: Id = "tail-generation-replacement".into();
    let old = pending_tail(&id, Path::new("old.jsonl"));
    let retired_slot = Slot {
        id: id.clone(),
        live: old.clone(),
    };
    let new = pending_tail(&id, Path::new("new.jsonl"));
    assert!(!should_continue(&id, &old));
    assert!(should_continue(&id, &new));
    let mut published = Vec::new();
    assert!(!while_current(&id, &old, || published.push("old")));
    assert!(while_current(&id, &new, || published.push("new")));
    assert_eq!(published, ["new"]);
    drop(retired_slot);
    assert!(should_continue(&id, &new));
    // Reopening the same filename still creates a distinct generation.
    let reopened = pending_tail(&id, Path::new("old.jsonl"));
    assert!(!should_continue(&id, &old));
    assert!(!while_current(&id, &new, || published.push("retired")));
    assert!(while_current(&id, &reopened, || published.push("reopened")));
    assert_eq!(published, ["new", "reopened"]);
    stop(&id);
    assert!(!should_continue(&id, &new));
}

/// Re-windowing swaps the outgrown window for a fresh one: it must not need
/// room for both charges at once (a nearly full global budget retired the
/// live chat of a long session that still fits).
#[test]
fn rewindow_reuses_the_charge_of_the_window_it_replaces() {
    use std::io::Write;
    // It fills the process-wide budget, so it runs alone in a child process:
    // a tail in a test beside it never sees the budget full (review R2-014).
    const CHILD: &str = "OTTO_REWINDOW_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "transcript_tail::tests::rewindow_reuses_the_charge_of_the_window_it_replaces",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rewindow.jsonl");
    let mut f = std::fs::File::create(&path).unwrap();
    for i in 0..(TAIL_INPUT_CAP + (2 << 20)) / 1050 {
        let line = format!(
            "{{\"type\":\"user\",\"uuid\":\"u{i}\",\"message\":{{\"content\":\"{}\"}}}}\n",
            "x".repeat(1000)
        );
        f.write_all(line.as_bytes()).unwrap();
    }
    let mut st = refold_with(Provider::Claude, &path, Default::default()).unwrap();
    let live = Live {
        provider: Provider::Claude,
        path: path.clone(),
        state: Mutex::new(None),
        settled: tokio::sync::watch::Sender::new(true),
    };
    // Fill the global budget to the brim: only this tail's own charge is left.
    let fill = TOTAL_TAIL_BYTES - RETAINED_CHARGE.load(Ordering::Acquire);
    RETAINED_CHARGE.fetch_add(fill, Ordering::AcqRel);
    let out = rewindow(&|| Default::default(), &live, &mut st);
    RETAINED_CHARGE.fetch_sub(fill, Ordering::AcqRel);
    assert!(out.unwrap().oversize);
    assert!(
        !st.retired,
        "the fresh window fits in the charge it replaced"
    );
}

/// An open chat on a growing transcript costs one delta per append, never a
/// page re-read (RS-1): a sidecar record that touches no turn sends no frame
/// (an empty delta reads as "did not fit"), and a turn whose prose alone is
/// over 64 KB still ships whole instead of `turns: []`.
#[test]
fn appends_to_a_live_chat_never_force_a_page_reread() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("growing.jsonl");
    std::fs::write(
        &path,
        "{\"type\":\"user\",\"uuid\":\"u0\",\"message\":{\"content\":\"hi\"}}\n",
    )
    .unwrap();
    let mut st = refold_with(Provider::Claude, &path, Default::default()).unwrap();
    let live = Live {
        provider: Provider::Claude,
        path: path.clone(),
        state: Mutex::new(None),
        settled: tokio::sync::watch::Sender::new(true),
    };
    let mut known = HashSet::new();
    let mut append = |line: String| {
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        f.write_all(format!("{line}\n").as_bytes()).unwrap();
        step(
            &|| Default::default(),
            &"t".into(),
            &live,
            &mut st,
            &mut known,
        )
    };
    let sidecar = append(r#"{"type":"last-prompt","lastPrompt":"hi","sessionId":"s"}"#.into());
    assert!(
        sidecar.is_none(),
        "no frame for a record that touches no turn"
    );
    let prose = "p".repeat(EVENT_CAP + 1024);
    let out = append(format!(r#"{{"type":"assistant","uuid":"a1","requestId":"r1","message":{{"id":"m1","role":"assistant","content":[{{"type":"text","text":"{prose}"}}]}}}}"#)).unwrap();
    assert!(
        !out.oversize && out.turns.len() == 1,
        "a 65 KB turn ships, no re-read"
    );
}

#[test]
fn oversize_invalidations_respect_cooldown_and_flush_when_idle() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("oversize.jsonl");
    std::fs::write(
        &path,
        "{\"type\":\"user\",\"uuid\":\"u0\",\"message\":{\"content\":\"hi\"}}\n",
    )
    .unwrap();
    let mut st = refold_with(Provider::Claude, &path, Default::default()).unwrap();
    let live = Live {
        provider: Provider::Claude,
        path: path.clone(),
        state: Mutex::new(None),
        settled: tokio::sync::watch::Sender::new(true),
    };
    let mut known = HashSet::new();
    let chunk = "x".repeat(60 * 1024);
    let append_line = |seq: usize, body: &str| {
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        let line = format!(
            r#"{{"type":"assistant","uuid":"a{seq}","requestId":"r_big","message":{{"id":"m{seq}","role":"assistant","content":[{{"type":"text","text":"{body}"}}]}}}}"#
        );
        writeln!(f, "{line}").unwrap();
    };
    let t0 = Instant::now();
    // Each text block is capped at 64 KiB; 10 blocks in one turn exceed DELTA_MAX (512 KiB).
    for i in 1..=10 {
        append_line(i, &chunk);
    }
    let first = step_at(
        &|| Default::default(),
        &"t".into(),
        &live,
        &mut st,
        &mut known,
        t0,
    )
    .expect("first oversize invalidation emits immediately");
    assert!(first.oversize && first.turns.is_empty());

    // Subsequent appends within the 4 s cooldown fold into memory but do NOT
    // spam `turns: []` page refetches every 700 ms.
    append_line(11, "more prose");
    assert!(
        step_at(
            &|| Default::default(),
            &"t".into(),
            &live,
            &mut st,
            &mut known,
            t0 + Duration::from_secs(1),
        )
        .is_none(),
        "suppressed during cooldown"
    );
    append_line(12, "final prose");
    assert!(
        step_at(
            &|| Default::default(),
            &"t".into(),
            &live,
            &mut st,
            &mut known,
            t0 + Duration::from_secs(2),
        )
        .is_none(),
        "still suppressed during cooldown"
    );
    // File is now unchanged; once cooldown elapses, the deferred invalidation flushes.
    let flushed = step_at(
        &|| Default::default(),
        &"t".into(),
        &live,
        &mut st,
        &mut known,
        t0 + OVERSIZE_COOLDOWN,
    )
    .expect("deferred oversize update flushes after cooldown even when file stops growing");
    assert!(flushed.oversize && flushed.turns.is_empty());
    // Further idle polls emit nothing.
    assert!(step_at(
        &|| Default::default(),
        &"t".into(),
        &live,
        &mut st,
        &mut known,
        t0 + OVERSIZE_COOLDOWN * 2,
    )
    .is_none());
}
