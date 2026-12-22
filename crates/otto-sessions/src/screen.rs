//! A session's CURRENT terminal screen as plain text — the body of
//! `GET /sessions/{id}/screen` ([`crate::http`]), for the Home "Otto School"
//! 3D view that paints each agent's live screen onto a PC monitor (it polls
//! ~every 2 s for ≤ 12 visible sessions). Rows come from the emulator mirror
//! ([`otto_pty::PtyHandle::screen_rows`]: plain text, trailing blanks
//! trimmed, no scrollback), with trailing empty rows dropped, each row
//! clipped to [`MAX_COLS`] chars (char-boundary safe) and only the LAST
//! [`MAX_ROWS`] kept. A session without a live PTY reads as
//! [`SessionScreen::offline`] — the read never spawns or resumes anything.

use otto_pty::PtyHandle;
use serde::Serialize;

/// Per-row char cap — a monitor texture never needs more.
pub const MAX_COLS: usize = 240;
/// Rows kept, counted from the bottom (where the prompt / latest output is).
pub const MAX_ROWS: usize = 60;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SessionScreen {
    /// The session has a live PTY right now.
    pub live: bool,
    /// Emulator size; `0` when not live.
    pub cols: u16,
    pub rows: u16,
    /// Plain screen rows, top to bottom (see the module doc for the clipping).
    pub lines: Vec<String>,
}

impl SessionScreen {
    pub fn offline() -> Self {
        Self {
            live: false,
            cols: 0,
            rows: 0,
            lines: Vec::new(),
        }
    }

    /// Read `handle`'s screen. Takes the emulator mutex once (shared with the
    /// PTY reader), so async callers run it on the blocking pool.
    pub fn capture(handle: &PtyHandle) -> Self {
        let ((rows, cols), screen_rows) = handle.screen_size_and_rows();
        Self {
            live: true,
            cols,
            rows,
            lines: clip_lines(screen_rows),
        }
    }
}

/// Drop trailing empty rows, keep the last [`MAX_ROWS`], clip each row to
/// [`MAX_COLS`] chars (never slicing inside a multibyte char).
fn clip_lines(mut rows: Vec<String>) -> Vec<String> {
    while rows.last().is_some_and(|r| r.is_empty()) {
        rows.pop();
    }
    let skip = rows.len().saturating_sub(MAX_ROWS);
    rows.into_iter()
        .skip(skip)
        .map(|mut r| {
            if let Some((cut, _)) = r.char_indices().nth(MAX_COLS) {
                r.truncate(cut);
            }
            r
        })
        .collect()
}

/// Zero-allocation ASCII case-insensitive substring match (`needle` must be
/// lowercase ASCII).
#[inline]
fn contains_ascii_icase(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if haystack.len() < needle.len() {
        return false;
    }
    let first = needle[0];
    let first_upper = first.to_ascii_uppercase();
    let limit = haystack.len() - needle.len();
    let mut i = 0;
    while i <= limit {
        let b = haystack[i];
        if (b == first || b == first_upper)
            && haystack[i..i + needle.len()].eq_ignore_ascii_case(needle)
        {
            return true;
        }
        i += 1;
    }
    false
}

/// agy: an agent it started waits for an approval. The last row counts those
/// (`⚑ 1 needs you`), but 80 columns can cut it off. The agent's row below the
/// composer says `Blocked`, and the request is a box right above the composer.
fn agy_agent_waits(rows: &[String]) -> bool {
    let up = rows.iter().rev().map(|r| r.trim());
    let mut up = up.filter(|r| !r.is_empty()).take(24).peekable();
    let counted = |r: &&str| {
        let count = r.split_once("⚑ ").and_then(|(_, n)| n.chars().next());
        count.is_some_and(|c| c.is_ascii_digit())
    };
    if up.peek().is_some_and(counted) {
        return true;
    }
    while let Some(row) = up.next() {
        if row.starts_with("● Agent(") && row.contains(" Blocked ·") {
            return true;
        }
        if row.starts_with('>') && up.next_if(|r| is_rule(r)).is_some() {
            let asks = |r: &str| r.starts_with('┃') && r.contains(" approve · ");
            return up.next().is_some_and(asks);
        }
    }
    false
}

/// What the last row of an agy screen says about its own turn. `None` for a row
/// that is neither of the two footers (a menu, a dialog).
pub fn agy_turn_runs(rows: &[String]) -> Option<bool> {
    let footer = rows.iter().map(|r| r.trim()).rfind(|r| !r.is_empty())?;
    if footer.starts_with("esc to cancel") {
        return Some(true);
    }
    footer.starts_with("? for shortcuts").then_some(false)
}

/// Whether an agy screen shows a command of its own that still runs: the last row
/// counts them (`1 task(s)`), and a list below the composer names them. A narrow
/// terminal cuts the count off.
pub fn agy_shows_command(rows: &[String]) -> bool {
    let up = rows.iter().rev().map(|r| r.trim());
    let mut up = up.filter(|r| !r.is_empty());
    if up.next().is_some_and(|footer| footer.contains(" task(s)")) {
        return true;
    }
    // The composer has no such rows, and nothing above it is looked at.
    up.skip_while(|r| is_rule(r))
        .take_while(|r| !is_rule(r))
        .any(|r| r.starts_with("● ["))
}

/// True when the bottom of an agent PTY screen holds an interactive
/// permission / approval / question prompt (as opposed to an idle composer).
/// Shared by the status task (an agent blocked on approval is not working,
/// whatever its turn record says) and the needs-you monitor.
pub fn awaits_approval(rows: &[String]) -> bool {
    // A question in prose, or a running tool's "Esc to cancel", is common.
    // Look for interactive *controls* together. Stop at the newer composer /
    // busy footer so a resolved dialog left in the scrollback cannot win.
    let (mut confirm, mut cancel, mut selected, mut choices) = (false, false, false, 0);
    // Choices listed above a submit footer (the scan runs bottom-up).
    let (mut radio_footer, mut radios) = (false, 0);
    let (mut list_footer, mut listed) = (false, 0);
    if agy_agent_waits(rows) {
        return true;
    }
    // The yes / no answers on the three rows below the current one.
    let mut below: [Option<Answer>; 3] = [None; 3];
    // A rule below the current row: the lower edge of a composer, perhaps.
    let mut rule_below = false;
    for (i, line) in rows
        .iter()
        .enumerate()
        .rev()
        .map(|(i, r)| (i, strip_border(r)))
        .filter(|(_, r)| !r.is_empty())
        .take(16)
    {
        let has = |needle| contains_ascii_icase(line.as_bytes(), needle);
        let in_rules = rule_below && i > 0 && is_rule(&rows[i - 1]);
        if has(b"? for shortcuts") || has(b"esc to interrupt") || is_composer(line, in_rules) {
            break;
        }
        rule_below |= is_rule(line);
        confirm |= has(b"enter to confirm") || has(b"enter to select");
        cancel |= has(b"esc to cancel") || has(b"esc to go back");
        let option = line.trim_start_matches(['❯', '›', '>', '▶']).trim_start();
        if is_numbered(option) {
            choices += 1;
            selected |= option != line;
        } else if option != line
            && (has(b"allow once") || has(b"allow for this session") || has(b"approve and run"))
        {
            selected = true;
        }
        if (confirm && cancel) || (selected && (choices >= 2 || cancel || confirm)) {
            return true;
        }

        // Grok's question and approval: `1 (○) Red` rows above `Enter:submit`
        // or `2/4:select │ Tab:next option │ …`.
        radio_footer |= has(b"enter:submit") || has(b"tab:next option");
        radios += usize::from(radio_footer && is_numbered_radio(option));
        // OpenCode's question: numbered rows above `enter submit  esc dismiss`;
        // the selected one differs only in colour, so no row has a marker.
        list_footer |= has(b"enter submit") && has(b"esc dismiss");
        listed += usize::from(list_footer && is_numbered(option));
        // OpenCode's permission dialog: a row of buttons, not a sentence
        // that names them.
        let buttons = starts_with_ascii_icase(option, "allow once") && has(b"reject");
        if radios >= 2 || listed >= 2 || buttons {
            return true;
        }

        // agy's and Grok's unnumbered yes / no lists.
        let answer = Answer::read(option, option != line);
        if let Some(answer) = answer {
            if below.iter().flatten().any(|b| answer.is_dialog_with(b)) {
                return true;
            }
        }
        below = [answer, below[0], below[1]];
    }
    false
}

/// Rows that are not reply text: the user's own prompt, tool calls, thinking
/// and answered questions.
const NOT_REPLY: [&str; 12] = [
    ">", "❯", "┃", "●", "▸", "◆", "▣", "→", "⎿", "$ ", "+ ", "? ",
];

/// The question an idle agent's reply ends with, for the CLIs whose replies are
/// only read from the screen (`agy`, `grok`, `opencode`): the last paragraph
/// above the composer, when it asks something. Its rows are joined, since the
/// CLI wraps a long line. `None` when the paragraph's first row is off screen,
/// since it may be the user's own prompt.
pub fn closing_question(family: &str, rows: &[String]) -> Option<String> {
    let rows: Vec<&str> = rows.iter().map(|r| r.trim()).collect();
    let composer = composer_top(family, &rows)?;
    let last = rows[..composer].iter().rposition(|r| {
        let status = match family {
            // The turn's duration, and hints above the composer.
            "grok" => ["Worked for ", "[Click here", "Tip:"]
                .iter()
                .any(|s| r.starts_with(s)),
            // The agent, model and duration of the turn.
            "opencode" => r.starts_with('▣'),
            _ => false,
        };
        !(r.is_empty() || is_bare_rule(r) || status)
    })?;
    let above = rows[..last]
        .iter()
        .rposition(|r| r.is_empty() || is_bare_rule(r))?;
    let paragraph = &rows[above + 1..=last];
    if paragraph
        .iter()
        .any(|r| NOT_REPLY.iter().any(|mark| r.starts_with(mark)))
    {
        return None;
    }
    let text: Vec<&str> = paragraph
        .iter()
        .map(|r| match family {
            "grok" => strip_clock(r),
            _ => r,
        })
        .collect();
    otto_transcript::turn::question_line(&text.join(" "))
}

/// The first row of `family`'s composer in `rows` (trimmed), typed text or not.
fn composer_top(family: &str, rows: &[&str]) -> Option<usize> {
    match family {
        // `>` between two rules of one width (the rule above a prompt in the
        // conversation is shorter).
        "agy" => {
            let bottom = rows.iter().rposition(|r| is_bare_rule(r))?;
            let top = rows[..bottom].iter().rposition(|r| is_bare_rule(r))?;
            (rows[top] == rows[bottom] && rows[top + 1].starts_with('>')).then_some(top)
        }
        // `│ ❯ … │` in a box.
        "grok" => {
            let top = rows.iter().rposition(|r| r.starts_with('╭'))?;
            let input = rows.get(top + 1)?.trim_start_matches('│').trim_start();
            input.starts_with('❯').then_some(top)
        }
        // Rows behind a `┃` border that ends in `╹▀▀▀`.
        "opencode" => {
            let bottom = rows.iter().rposition(|r| r.starts_with('╹'))?;
            rows[..bottom]
                .iter()
                .rposition(|r| !r.starts_with('┃'))
                .map(|above| above + 1)
        }
        _ => None,
    }
}

/// A horizontal line across the screen and nothing else (see [`is_rule`]).
fn is_bare_rule(row: &str) -> bool {
    row.starts_with("────────") && row.chars().all(|c| c == '─')
}

/// `row` without the clock Grok prints at its right edge (`…   8:01 AM`).
fn strip_clock(row: &str) -> &str {
    let is_clock = |s: &str| {
        let time = s.trim_end_matches(" AM").trim_end_matches(" PM");
        time.contains(':') && time.chars().all(|c| c.is_ascii_digit() || c == ':')
    };
    match row.rsplit_once("  ") {
        Some((text, end)) if is_clock(end.trim()) => text.trim_end(),
        _ => row,
    }
}

/// `row` without the left border Grok and OpenCode draw along their dialogs.
fn strip_border(row: &str) -> &str {
    let row = row.trim();
    row.strip_prefix('┃').unwrap_or(row).trim()
}

/// The first row of the live composer, whether or not it holds a draft: a bare
/// prompt, any prompt between two rules (agy, Claude, Codex; `in_rules`), or
/// Grok's box (`│ ❯ …   │`). The prompt is `!` in shell mode. A dialog's
/// selected row has its question above it, not a rule.
fn is_composer(line: &str, in_rules: bool) -> bool {
    matches!(line, "›" | "❯" | ">")
        || (in_rules && line.starts_with(['›', '❯', '>', '!']))
        || line
            .strip_prefix('│')
            .is_some_and(|inner| inner.trim_start().starts_with(['❯', '!']))
}

/// A horizontal rule; one with a label in it still starts as a line.
fn is_rule(row: &str) -> bool {
    row.trim_start().starts_with("───")
}

/// `1. Red` / `1) Red`.
fn is_numbered(option: &str) -> bool {
    matches!(option.as_bytes(), [b'1'..=b'9', b'.' | b')', b' ', ..])
}

/// `1 (○) Red`, whatever glyph marks the button's state.
fn is_numbered_radio(option: &str) -> bool {
    let mut chars = option.chars();
    matches!(chars.next(), Some('1'..='9'))
        && chars.next() == Some(' ')
        && chars.next() == Some('(')
        && chars.next().is_some()
        && chars.next() == Some(')')
}

fn starts_with_ascii_icase(text: &str, prefix: &str) -> bool {
    text.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

/// One row of an unnumbered yes / no list.
#[derive(Clone, Copy)]
struct Answer {
    yes: bool,
    /// The row carries the selection marker.
    marked: bool,
    /// The row ends in a one-letter hotkey column (`Yes, proceed      y`).
    hotkey: bool,
}

impl Answer {
    /// Reads `option` (a row without its marker) by its first word.
    fn read(option: &str, marked: bool) -> Option<Self> {
        let word = option
            .split(|c: char| !c.is_alphanumeric())
            .next()
            .unwrap_or_default();
        let is = |w: &str| word.eq_ignore_ascii_case(w);
        let yes = is("yes") || is("allow") || starts_with_ascii_icase(option, "always allow");
        if !yes && !(is("no") || is("reject") || is("deny")) {
            return None;
        }
        // Two blanks set a column apart from a sentence ending in one letter.
        let hotkey = option
            .strip_suffix(|c: char| c.is_ascii_alphabetic())
            .is_some_and(|rest| rest.ends_with("  "));
        Some(Self {
            yes,
            marked,
            hotkey,
        })
    }

    /// A yes and a no make a dialog when one is selected or both have a hotkey.
    fn is_dialog_with(&self, other: &Self) -> bool {
        self.yes != other.yes && (self.marked || other.marked || (self.hotkey && other.hotkey))
    }
}

/// One hash per screen row of its text with what an IDLE TUI animates masked
/// out (see [`mask_volatile`]) — the session status task compares two ticks'
/// prints to tell real output from a repaint. Text only: cursor position and
/// blink, colours and other attributes never reach it.
pub fn row_prints(rows: &[String]) -> Vec<u64> {
    rows.iter().map(|r| hash_row_pair(r).0).collect()
}

/// [`row_prints`] with only wall-clock times masked: spinner glyphs and
/// elapsed-time counters stay in. Where these change and [`row_prints`] does
/// not, a BUSY animation ticked (a spinner, a "thinking (12s)" counter) — as
/// opposed to idle decoration (a clock), which changes neither.
pub fn busy_prints(rows: &[String]) -> Vec<u64> {
    rows.iter().map(|r| hash_row_pair(r).1).collect()
}

/// Compute `(`[`row_prints`]`, `[`busy_prints`]`)` in a single zero-allocation
/// pass over `&str` slices (no per-row `Vec<char>` or `String` buffers).
pub fn screen_prints(rows: &[String]) -> (Vec<u64>, Vec<u64>) {
    let mut row_out = Vec::with_capacity(rows.len());
    let mut busy_out = Vec::with_capacity(rows.len());
    for r in rows {
        let (rp, bp) = hash_row_pair(r);
        row_out.push(rp);
        busy_out.push(bp);
    }
    (row_out, busy_out)
}

/// Cached hash of an empty row (matches `row_prints(&[String::new()])[0]`
/// without allocating).
pub fn blank_row_print() -> u64 {
    hash_row_pair("").0
}

/// Stream `row` through two `DefaultHasher`s in one pass: `.0` masks all
/// volatile cells (spinners, clocks, elapsed counters), `.1` masks only clocks.
fn hash_row_pair(row: &str) -> (u64, u64) {
    use std::hash::Hasher;
    let mut h_row = std::collections::hash_map::DefaultHasher::new();
    let mut h_busy = std::collections::hash_map::DefaultHasher::new();
    let bytes = row.as_bytes();
    let mut i = 0;
    let mut seen_visible = false;
    let mut prev_alnum = false;
    while i < bytes.len() {
        let Some(c) = row[i..].chars().next() else {
            break;
        };
        let next_i = i + c.len_utf8();
        let is_first_visible = if !seen_visible && !c.is_whitespace() {
            seen_visible = true;
            true
        } else {
            false
        };
        let ascii_lead = is_first_visible
            && is_ascii_spinner(c)
            && row[next_i..].chars().next().is_none_or(char::is_whitespace);
        if is_spinner_glyph(c) || ascii_lead {
            h_row.write(b"#");
            h_busy.write(&bytes[i..next_i]);
            prev_alnum = c.is_alphanumeric();
            i = next_i;
            continue;
        }
        if c.is_ascii_digit() && !prev_alnum {
            if let Some((end, clock)) = time_token_end_str(row, i) {
                h_row.write(b"#");
                if clock {
                    h_busy.write(b"#");
                } else {
                    h_busy.write(&bytes[i..end]);
                }
                prev_alnum = true;
                i = end;
                continue;
            }
        }
        h_row.write(&bytes[i..next_i]);
        h_busy.write(&bytes[i..next_i]);
        prev_alnum = c.is_alphanumeric();
        i = next_i;
    }
    h_row.write_u8(0xff);
    h_busy.write_u8(0xff);
    (h_row.finish(), h_busy.finish())
}

/// Spinner frames TUIs cycle through while they wait (braille dots, Claude's
/// stars, quarter circles). Masked wherever they appear on a row.
fn is_spinner_glyph(c: char) -> bool {
    matches!(c, '\u{2800}'..='\u{28FF}')
        || matches!(
            c,
            '✻' | '✶'
                | '✳'
                | '✢'
                | '✽'
                | '✺'
                | '◐'
                | '◓'
                | '◑'
                | '◒'
                | '◴'
                | '◵'
                | '◶'
                | '◷'
        )
}

/// ASCII spinner frames: only masked as a row's first visible cell followed
/// by a blank (`| working`), never inside text or a path.
fn is_ascii_spinner(c: char) -> bool {
    matches!(c, '|' | '/' | '-' | '\\' | '*' | '·')
}

/// `row` with the cells an idle TUI keeps redrawing replaced by `#`:
/// spinner glyphs, clock times (`12:34`, `12:34:56`) and elapsed-time counters
/// (`12s`, `1.5s`, `250ms`, `3m`, `2h`). Everything else — streaming text, a
/// scrolling build, a progress fraction like `12/300` — is kept, so a real
/// change still changes the print.
pub fn mask_volatile(row: &str) -> String {
    let mut out = String::with_capacity(row.len());
    let bytes = row.as_bytes();
    let mut i = 0;
    let mut seen_visible = false;
    let mut prev_alnum = false;
    while i < bytes.len() {
        let Some(c) = row[i..].chars().next() else {
            break;
        };
        let next_i = i + c.len_utf8();
        let is_first_visible = if !seen_visible && !c.is_whitespace() {
            seen_visible = true;
            true
        } else {
            false
        };
        let ascii_lead = is_first_visible
            && is_ascii_spinner(c)
            && row[next_i..].chars().next().is_none_or(char::is_whitespace);
        if is_spinner_glyph(c) || ascii_lead {
            out.push('#');
            prev_alnum = c.is_alphanumeric();
            i = next_i;
            continue;
        }
        if c.is_ascii_digit() && !prev_alnum {
            if let Some((end, _clock)) = time_token_end_str(row, i) {
                out.push('#');
                prev_alnum = true;
                i = end;
                continue;
            }
        }
        out.push(c);
        prev_alnum = c.is_alphanumeric();
        i = next_i;
    }
    out
}

/// End byte offset (exclusive) of a clock or elapsed-time token starting at
/// `start` (an ASCII digit) and whether it is a clock, or `None` when the
/// digits there are something else.
fn time_token_end_str(row: &str, start: usize) -> Option<(usize, bool)> {
    let bytes = row.as_bytes();
    let digits = |mut j: usize| {
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        j
    };
    let boundary = |j: usize| row[j..].chars().next().is_none_or(|c| !c.is_alphanumeric());
    let mut j = digits(start);
    // Clock: d{1,2}:dd(:dd)?
    if j - start <= 2 && bytes.get(j) == Some(&b':') {
        let m = digits(j + 1);
        if m - (j + 1) == 2 {
            let mut end = m;
            if bytes.get(m) == Some(&b':') {
                let s = digits(m + 1);
                if s - (m + 1) == 2 {
                    end = s;
                }
            }
            return boundary(end).then_some((end, true));
        }
        return None;
    }
    // Elapsed: d+(.d+)?(ms|s|m|h)
    if bytes.get(j) == Some(&b'.') && bytes.get(j + 1).is_some_and(u8::is_ascii_digit) {
        j = digits(j + 1);
    }
    for unit in ["ms", "s", "m", "h"] {
        if row[j..].starts_with(unit) && boundary(j + unit.len()) {
            return Some((j + unit.len(), false));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_awaits_approval_distinguishes_prompts_from_idle_composer() {
        let idle_codex = vec![
            "› and in israel".to_string(),
            "• Israel's first president was Chaim Weizmann.".to_string(),
            "› ".to_string(),
            "  GPT-6.1 Terra medium · ~/claude_ade".to_string(),
            "  ? for shortcuts              ⚠ 4 warnings · f2 to view".to_string(),
        ];
        assert!(!awaits_approval(&idle_codex));

        let codex_approval = vec![
            "Would you like to run the following command?".to_string(),
            "  $ rm -rf dist".to_string(),
            "Press enter to confirm or esc to cancel".to_string(),
        ];
        assert!(awaits_approval(&codex_approval));

        let claude_permission = vec![
            "Do you want to proceed?".to_string(),
            " ❯ 1. Yes".to_string(),
            "   2. No".to_string(),
        ];
        assert!(awaits_approval(&claude_permission));
    }

    /// Codex asks at its start when a hook is new or changed.
    #[test]
    fn a_codex_hooks_review_is_an_approval() {
        let mut rows: Vec<String> = [
            "",
            "  Hooks need review",
            "  2 hooks are new or changed.",
            "  Hooks can run outside the sandbox after you trust them.",
            "",
            "",
            "› 1. Review hooks",
            "  2. Trust all and continue",
            "  3. Continue without trusting (hooks won't run)",
            "",
            "  enter confirm · esc skip",
        ]
        .map(String::from)
        .to_vec();
        assert!(awaits_approval(&rows));
        // Answered: the dialog is above the composer.
        rows.extend(["", "› ", "  ? for shortcuts"].map(String::from));
        assert!(!awaits_approval(&rows));
    }

    /// agy shows the approval of an agent it started above the composer, and
    /// counts it in the last row.
    #[test]
    fn an_agy_agent_that_waits_for_approval_is_an_approval() {
        let rows = |footer: &str| -> Vec<String> {
            let screen = [
                "  STARTED",
                "────────────────────",
                ">",
                "────────────────────",
                footer,
                "",
            ];
            screen.map(String::from).to_vec()
        };
        let waits = "? for shortcuts · 1 subagent · /agents · ⚑ 1 needs you · alt+[ agents";
        assert!(awaits_approval(&rows(waits)));
        let works = "? for shortcuts · 1 subagent · /agents · alt+[ agents";
        assert!(!awaits_approval(&rows(works)));
        // The words alone, in a reply.
        let mut reply = rows(works);
        reply.insert(0, "⚑ 1 needs you".into());
        assert!(!awaits_approval(&reply));
    }

    #[test]
    fn agys_footer_says_whether_its_turn_runs() {
        let says =
            |rows: &[&str]| agy_turn_runs(&rows.iter().map(|r| r.to_string()).collect::<Vec<_>>());
        let runs = "esc to cancel                                 auto · Gemini Neon · high";
        let rests = "? for shortcuts        auto · Gemini Neon · high · 1 task(s) · /tasks";
        assert_eq!(says(&[rests, ">", runs, ""]), Some(true));
        assert_eq!(says(&[runs, ">", rests]), Some(false));
        assert_eq!(says(&[runs, "↑/↓ navigate · enter select"]), None);
        assert_eq!(says(&[]), None);
    }

    /// Recorded: a command agy waits for or that outlived an Esc, and no command.
    #[test]
    fn agys_screen_shows_its_commands() {
        let rule = "─".repeat(80);
        let shows = |list: &[&str], footer: &str| {
            let mut rows = vec!["● [10:00:00] text".to_string(), rule.clone()];
            rows.extend([">".to_string(), rule.clone()]);
            rows.extend(list.iter().map(|r| r.to_string()));
            rows.push(footer.to_string());
            agy_shows_command(&rows)
        };
        let row = "  ● [23:40:54] sleep 60 running";
        let counted =
            "? for shortcuts                   auto · Gemini Neon · high · 1 task(s) · /tasks";
        let cut = "? for shortcuts                   auto · Gemini Neon · high";
        let agent = "  ● Agent(self: Sleep Runner) · Gemini Neon  Sleep for 45 seconds · 8s";
        assert!(shows(&[row, &rule], counted));
        assert!(shows(&[row, &rule], cut));
        assert!(!shows(&[], cut));
        assert!(!shows(&[agent, &rule], cut));
        assert!(!agy_shows_command(&[]));
        // Esc: agy's own words ask nothing.
        let mut rows = vec![
            "○ Running (sleep 60) (ctrl+o to expand)".to_string(),
            "".into(),
        ];
        rows.push("  ⎿  Interrupted · What should Antigravity CLI do instead?".into());
        rows.extend([rule.clone(), ">".into(), rule.clone(), row.into(), rule]);
        rows.push(counted.into());
        assert!(agy_shows_command(&rows));
        assert_eq!(closing_question("agy", &rows), None);
        assert!(!awaits_approval(&rows));
    }

    /// 80 columns cut the footer before its count.
    #[test]
    fn an_agy_approval_shows_in_a_narrow_terminal() {
        let rule = "─".repeat(80);
        let screen = |box_: &[&str], panel: &str, footer: &str| -> Vec<String> {
            let mut rows: Vec<String> = box_.iter().map(|r| r.to_string()).collect();
            rows.extend([rule.clone(), ">".into(), rule.clone()]);
            rows.extend([panel.to_string(), rule.clone(), footer.to_string()]);
            rows
        };
        let asks = [
            "  STARTED",
            " ┃ self: run the tests needs approval for Bash",
            " ┃ ──────────────────────────────",
            " ┃ sleep 45",
            " ┃",
            " ┃ ctrl+k approve · alt+j manage",
        ];
        let blocked = "  ● Agent(self: run the tests) · Gemini Neon  Blocked · Bash · 7s";
        let runs = "  ● Agent(self: run the tests) · Gemini Neon  Running command · 9s";
        let cut = "? for shortcuts        accept-edits · Gemini Neon · high · 1 subagent · /agents";
        let waits = |b: &[&str], p: &str, f: &str| awaits_approval(&screen(b, p, f));
        assert!(waits(&asks, blocked, cut));
        assert!(waits(&asks, "", cut), "the box alone");
        assert!(waits(&["  STARTED"], blocked, cut), "the panel alone");
        assert!(waits(&["  STARTED"], runs, "accept-edits · high · ⚑ 1 ne"));
        // Approved: agy takes the box away and the agent runs.
        assert!(!waits(&["  STARTED"], runs, cut));
        // The same words in a reply above the composer.
        let mut reply = asks.to_vec();
        reply.extend([blocked, "  That was the dialog."]);
        assert!(!waits(&reply, runs, cut));
        // A draft that quotes them.
        let mut draft = screen(&["  STARTED"], runs, cut);
        draft[2] = "> ctrl+k approve · alt+j manage".into();
        assert!(!awaits_approval(&draft));
    }

    #[test]
    fn approval_requires_live_controls_not_prose_or_busy_footer() {
        let waiting = |lines: &[&str]| {
            awaits_approval(&lines.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        };
        assert!(!waiting(&[
            "Do you want to continue?",
            "• Working (2s · Esc to cancel)"
        ]));
        assert!(!waiting(&[
            "Would you like to run more tests?",
            "1. Allow once",
            "2. No"
        ]));
        assert!(!waiting(&[
            "Press enter to confirm or esc to cancel",
            "›",
            "? for shortcuts"
        ]));
        assert!(waiting(&["❯ 1. Yes", "  2. No"]));
        assert!(waiting(&["1. Let it run", "› 2. Cancel"]));
        assert!(waiting(&["❯ Allow once", "Esc to cancel"]));
        assert!(waiting(&["Press Enter to confirm", "Esc to cancel"]));
    }

    #[test]
    fn masks_spinners_clocks_and_elapsed_counters() {
        assert_eq!(mask_volatile("⠋ Thinking… (12s)"), "# Thinking… (#)");
        assert_eq!(mask_volatile("⠙ Thinking… (13s)"), "# Thinking… (#)");
        assert_eq!(
            mask_volatile("✻ Working (1m 2s · esc)"),
            "# Working (# # · esc)"
        );
        assert_eq!(mask_volatile("  | waiting 1.5s"), "  # waiting #");
        assert_eq!(mask_volatile("took 250ms at 09:41:07"), "took # at #");
        assert_eq!(mask_volatile("12:05 ready"), "# ready");
    }

    #[test]
    fn busy_prints_see_spinners_and_counters_but_not_clocks() {
        let p = |r: &str| busy_prints(&[r.to_string()])[0];
        assert_ne!(
            p("⠋ Thinking… (12s)"),
            p("⠙ Thinking… (12s)"),
            "spinner frame"
        );
        assert_ne!(
            p("Thinking… (12s)"),
            p("Thinking… (13s)"),
            "elapsed counter"
        );
        assert_eq!(p("ready · 09:41:07"), p("ready · 09:41:08"), "wall clock");
        assert_eq!(p("ready · 09:41"), p("ready · 09:42"), "wall clock");
    }

    #[test]
    fn keeps_real_content_and_lookalikes() {
        for row in [
            "Compiling otto-sessions v0.3.0 (12/300)",
            "src/a-b/c.rs | 3 +-",
            "build 45% done",
            "v2s release",
            "x = a - b * c",
            "port 8080:80",
        ] {
            assert_eq!(mask_volatile(row), row, "{row}");
        }
    }

    #[test]
    fn prints_ignore_a_repaint_but_see_new_text() {
        let a = row_prints(&["⠋ Thinking… (12s)".into(), "> ".into()]);
        let b = row_prints(&["⠼ Thinking… (14s)".into(), "> ".into()]);
        assert_eq!(a, b, "spinner frame + elapsed tick is a repaint");
        let c = row_prints(&["⠋ Thinking… (12s)".into(), "> hello".into()]);
        assert_ne!(a[1], c[1], "typed / streamed text changes the print");
    }

    #[test]
    fn drops_trailing_blank_rows_and_keeps_the_last_rows() {
        let mut rows: Vec<String> = (0..80).map(|i| format!("row {i}")).collect();
        rows.extend([String::new(), String::new()]);
        let out = clip_lines(rows);
        assert_eq!(out.len(), MAX_ROWS);
        assert_eq!(out.first().unwrap(), "row 20");
        assert_eq!(out.last().unwrap(), "row 79");
        assert!(clip_lines(vec![String::new(); 5]).is_empty());
    }

    #[test]
    fn clips_rows_on_char_boundaries() {
        // 3-byte chars: a byte slice at 240 would land mid-char and panic.
        let wide = "界".repeat(MAX_COLS + 10);
        let out = clip_lines(vec![wide, "short".into()]);
        assert_eq!(out[0].chars().count(), MAX_COLS);
        assert_eq!(out[1], "short");
    }
}
