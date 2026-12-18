//! Block body detectors (design §4.3): a block's lines in, typed [`Part`]s
//! out, covering the lines exactly, in order. Each detector looks at the line
//! where a part could start (a cheap prefix test first), claims a bounded run
//! of lines, and gives up — leaving plain text — on any doubt. A shared
//! deadline bounds the whole body; past it the rest is plain.

use std::collections::{BTreeMap, HashSet};
use std::time::Instant;

use serde::Serialize;
use serde_json::{json, Value};

use super::parse::{is_buildkit, kv_pairs, layer_state, strip_ansi};
use super::{Kind, Range};

/// Longest run one detector claims.
const MAX_RUN: usize = 20_000;
/// Largest JSON document parsed into a value.
pub const JSON_MAX_BYTES: usize = 256 * 1024;
/// Test rows kept per part (failures first).
const MAX_TEST_ROWS: usize = 500;
/// Rows kept per fields / application-log / k8s part.
const MAX_ROWS: usize = 5_000;

/// One part of a block's body.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Part {
    pub kind: Kind,
    pub lines: Range,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// Split lines (timestamps already removed; ANSI kept) starting at line
/// index `first` into parts, giving up at `deadline`.
pub fn parts(lines: &[String], first: u32, deadline: Instant) -> Vec<Part> {
    let clean: Vec<String> = lines
        .iter()
        .map(|l| strip_ansi(l).trim_end().to_string())
        .collect();
    let mut d = Detect {
        l: &clean,
        first,
        json_skip: 0,
    };
    let mut out: Vec<Part> = Vec::new();
    let mut plain: Option<usize> = None;
    let mut i = 0;
    let n = clean.len();
    while i < n {
        if i % 64 == 0 && Instant::now() > deadline {
            break;
        }
        match d.at(i) {
            Some((len, mut part)) if len > 0 => {
                if let Some(p) = plain.take() {
                    out.push(d.plain(p, i));
                }
                part.lines = [first + i as u32, first + (i + len) as u32];
                out.push(part);
                i += len;
            }
            _ => {
                plain.get_or_insert(i);
                i += 1;
            }
        }
    }
    if i < n {
        plain.get_or_insert(i);
    }
    if let Some(p) = plain {
        out.push(d.plain(p, n));
    }
    out
}

/// Whether a line closes the open group.
type Close<'a> = Box<dyn Fn(&str) -> bool + 'a>;

struct Detect<'a> {
    l: &'a [String],
    first: u32,
    /// A JSON attempt that failed scanned to here: no new attempt before it.
    json_skip: usize,
}

fn part(kind: Kind, title: Option<String>, data: Option<Value>) -> Part {
    Part {
        kind,
        lines: [0, 0],
        title,
        data,
    }
}

impl Detect<'_> {
    fn plain(&self, a: usize, b: usize) -> Part {
        Part {
            kind: Kind::Plain,
            lines: [self.first + a as u32, self.first + b as u32],
            title: None,
            data: None,
        }
    }

    fn line_no(&self, i: usize) -> u32 {
        self.first + i as u32
    }

    /// The detectors, roughly in the order of how often they hit.
    fn at(&mut self, i: usize) -> Option<(usize, Part)> {
        let t = self.l[i].as_str();
        if t.is_empty() {
            return None;
        }
        self.group(i)
            .or_else(|| command(t))
            .or_else(|| self.http(i))
            .or_else(|| self.docker_build(i))
            .or_else(|| self.docker_push(i))
            .or_else(|| self.json(i))
            .or_else(|| self.tests(i))
            .or_else(|| self.stack(i))
            .or_else(|| self.frontend(i))
            .or_else(|| self.table(i))
            .or_else(|| self.file(i))
            .or_else(|| self.yaml(i))
            .or_else(|| self.fields(i))
            .or_else(|| self.app_log(i))
            .or_else(|| self.git(i))
            .or_else(|| self.input(i))
            .or_else(|| self.k8s(i))
    }

    /// The run of lines from `i` while `f` holds (at most [`MAX_RUN`]).
    fn run(&self, i: usize, f: impl Fn(&str) -> bool) -> usize {
        self.l[i..]
            .iter()
            .take(MAX_RUN)
            .take_while(|l| f(l))
            .count()
    }

    // --- Other tools' fold markers -------------------------------------

    fn group(&self, i: usize) -> Option<(usize, Part)> {
        let t = self.l[i].trim_start();
        let (tool, title, close): (&str, &str, Close) = if let Some(r) = t.strip_prefix("::group::")
        {
            (
                "github",
                r,
                Box::new(|s: &str| s.trim_start().starts_with("::endgroup::")),
            )
        } else if let Some(r) = t.strip_prefix("##[group]") {
            (
                "azure",
                r,
                Box::new(|s: &str| s.trim_start().starts_with("##[endgroup]")),
            )
        } else if let Some(r) = t.strip_prefix("section_start:") {
            // section_start:<ts>:<name>[collapsed=true]\r\e[0KTitle
            let name = r
                .split(':')
                .nth(1)
                .unwrap_or("")
                .split('[')
                .next()
                .unwrap_or("");
            let title = r.rsplit("[0K").next().unwrap_or(name);
            let end = format!(":{name}");
            (
                "gitlab",
                title,
                Box::new(move |s: &str| {
                    s.trim_start().starts_with("section_end:") && s.contains(&end)
                }),
            )
        } else if let Some(r) = t.strip_prefix("##teamcity[blockOpened name='") {
            let name = r.split('\'').next().unwrap_or("").to_string();
            let close = format!("##teamcity[blockClosed name='{name}'");
            (
                "teamcity",
                r.split('\'').next().unwrap_or(""),
                Box::new(move |s: &str| s.contains(&close)),
            )
        } else {
            let r = t.strip_prefix("travis_fold:start:")?;
            let close = format!("travis_fold:end:{r}");
            ("travis", r, Box::new(move |s: &str| s.contains(&close)))
        };
        // Unbalanced: the group closes at the block's end.
        let end = self.l[i + 1..]
            .iter()
            .take(MAX_RUN)
            .position(|s| close(s))
            .map_or(self.l.len().min(i + 1 + MAX_RUN), |j| i + 1 + j + 1);
        let title = title.trim().to_string();
        Some((
            end - i,
            part(
                Kind::Group,
                Some(title.clone()),
                Some(json!({ "title": title, "tool": tool })),
            ),
        ))
    }

    // --- HTTP -------------------------------------------------------------

    fn http(&self, i: usize) -> Option<(usize, Part)> {
        let t = self.l[i].trim_start();
        if let Some(method) = t.strip_prefix("HttpMethod: ") {
            // The HTTP Request plugin: method, URL, request headers, then the answer.
            let mut url = String::new();
            let mut req: Vec<(String, String)> = Vec::new();
            let mut status: Option<u32> = None;
            let mut reason = String::new();
            let mut j = i + 1;
            while j < self.l.len() && j - i < 200 {
                let s = self.l[j].trim_start();
                if let Some(u) = s.strip_prefix("URL: ") {
                    url = u.trim().to_string();
                } else if s.starts_with("Sending request to url:") {
                } else if let Some(r) = s.strip_prefix("Response Code: ") {
                    let mut it = r.split_whitespace().skip(1);
                    status = it.next().and_then(|c| c.parse().ok());
                    reason = it.collect::<Vec<_>>().join(" ");
                } else if s.starts_with("Success: ") || s.starts_with("Response: ") {
                } else if let Some((k, v)) = header(s) {
                    if status.is_some() {
                        break;
                    }
                    req.push((k.into(), v.into()));
                } else {
                    break;
                }
                j += 1;
            }
            let title = format!("{} {}", method.trim(), url);
            let mut data = json!({ "method": method.trim(), "url": url, "request_headers": req, "response_headers": [] });
            if let Some(code) = status {
                data["status"] = code.into();
                data["reason"] = reason.into();
            }
            return Some((j - i, part(Kind::Http, Some(title), Some(data))));
        }
        // curl -v: "> GET /path HTTP/1.1", "< HTTP/1.1 200 OK", "* …".
        let req_line = t.strip_prefix("> ")?;
        let mut it = req_line.split_whitespace();
        let method = it.next()?;
        if !matches!(
            method,
            "GET" | "POST" | "PUT" | "DELETE" | "PATCH" | "HEAD" | "OPTIONS"
        ) {
            return None;
        }
        let path = it.next().unwrap_or("").to_string();
        let len = self.run(i, |s| {
            let s = s.trim_start();
            s.starts_with("> ")
                || s.starts_with("< ")
                || s.starts_with("* ")
                || s == ">"
                || s == "<"
                || s.starts_with("{ [")
                || s.starts_with("} [")
        });
        let (mut req, mut resp) = (Vec::new(), Vec::new());
        let mut host = String::new();
        let mut status: Option<u32> = None;
        let mut reason = String::new();
        for s in &self.l[i + 1..i + len] {
            let s = s.trim_start();
            if let Some(h) = s.strip_prefix("> ").and_then(header) {
                if h.0.eq_ignore_ascii_case("host") {
                    host = h.1.to_string();
                }
                req.push((h.0.to_string(), h.1.to_string()));
            } else if let Some(r) = s.strip_prefix("< ") {
                if r.starts_with("HTTP/") {
                    let mut it = r.split_whitespace().skip(1);
                    status = it.next().and_then(|c| c.parse().ok());
                    reason = it.collect::<Vec<_>>().join(" ");
                } else if let Some(h) = header(r) {
                    resp.push((h.0.to_string(), h.1.to_string()));
                }
            }
        }
        let url = if host.is_empty() {
            path
        } else {
            format!("{host}{path}")
        };
        let mut data = json!({ "method": method, "url": url, "request_headers": req, "response_headers": resp });
        if let Some(code) = status {
            data["status"] = code.into();
            data["reason"] = reason.into();
        }
        Some((
            len,
            part(Kind::Http, Some(format!("{method} {url}")), Some(data)),
        ))
    }

    // --- Docker -----------------------------------------------------------

    fn docker_build(&self, i: usize) -> Option<(usize, Part)> {
        let t = self.l[i].trim_start();
        if is_buildkit(t) {
            let len = self.run(i, |s| is_buildkit(s.trim_start()));
            if len < 2 {
                return None;
            }
            let mut order: Vec<String> = Vec::new();
            let mut steps: BTreeMap<String, Value> = BTreeMap::new();
            let mut image: Option<String> = None;
            for (k, s) in self.l[i..i + len].iter().enumerate() {
                let s = s.trim_start();
                let (id, rest) = s.split_once(' ').unwrap_or((s, ""));
                let n = self.line_no(i + k);
                let st = steps.entry(id.to_string()).or_insert_with(|| {
                    order.push(id.to_string());
                    json!({ "id": id.trim_start_matches('#'), "name": "", "instruction": "", "cached": false, "done": false, "error": false, "lines": [n, n + 1] })
                });
                st["lines"][1] = (n + 1).into();
                if let Some(r) = rest.strip_prefix('[') {
                    if let Some((name, instr)) = r.split_once("] ") {
                        if st["name"] == "" {
                            st["name"] = name.into();
                            st["instruction"] = instr.into();
                        }
                    }
                } else if rest == "CACHED" {
                    st["cached"] = true.into();
                } else if let Some(sec) = rest.strip_prefix("DONE ") {
                    st["done"] = true.into();
                    if let Ok(v) = sec.trim_end_matches('s').parse::<f64>() {
                        if v.is_finite() && v >= 0.0 {
                            st["seconds"] = v.into();
                        }
                    }
                } else if rest.starts_with("ERROR") {
                    st["error"] = true.into();
                } else if let Some(r) = rest.strip_prefix("naming to ") {
                    image = Some(r.trim_end_matches(" done").to_string());
                } else if st["instruction"] == ""
                    && !rest.is_empty()
                    && !rest.starts_with(char::is_numeric)
                {
                    st["instruction"] = rest.into();
                }
            }
            let steps: Vec<Value> = order
                .into_iter()
                .filter_map(|id| steps.remove(&id))
                .collect();
            let mut data = json!({ "steps": steps });
            if let Some(img) = image {
                data["image"] = img.into();
            }
            return Some((
                len,
                part(Kind::DockerBuild, Some("docker build".into()), Some(data)),
            ));
        }
        // Classic builder: "Step 1/9 : FROM …", " ---> abc", " ---> Using cache".
        let (pos, instr) = t.strip_prefix("Step ")?.split_once(" : ")?;
        if !pos.contains('/') {
            return None;
        }
        let _ = instr;
        let mut last = i;
        let mut quiet = 0;
        let mut j = i + 1;
        while j < self.l.len() && j - i < MAX_RUN && quiet < 2000 {
            let s = self.l[j].trim_start();
            if s.starts_with("Step ")
                || s.starts_with("---> ")
                || s.starts_with("Successfully built")
                || s.starts_with("Successfully tagged")
                || s.starts_with("Removing intermediate container")
            {
                last = j;
                quiet = 0;
            } else {
                quiet += 1;
            }
            j += 1;
        }
        let mut steps: Vec<Value> = Vec::new();
        let mut image = None;
        for k in i..=last {
            let s = self.l[k].trim_start();
            let n = self.line_no(k);
            if let Some((p, ins)) = s.strip_prefix("Step ").and_then(|r| r.split_once(" : ")) {
                steps.push(json!({ "id": p, "name": p, "instruction": ins, "cached": false, "done": true, "error": false, "lines": [n, n + 1] }));
            } else if let Some(st) = steps.last_mut() {
                st["lines"][1] = (n + 1).into();
                if s == "---> Using cache" {
                    st["cached"] = true.into();
                }
            }
            if let Some(img) = s.strip_prefix("Successfully tagged ") {
                image = Some(img.to_string());
            }
        }
        let mut data = json!({ "steps": steps });
        if let Some(img) = image {
            data["image"] = img.into();
        }
        Some((
            last + 1 - i,
            part(Kind::DockerBuild, Some("docker build".into()), Some(data)),
        ))
    }

    fn docker_push(&self, i: usize) -> Option<(usize, Part)> {
        let is = |s: &str| {
            let s = s.trim_start();
            layer_state(s).is_some()
                || s.starts_with("The push refers to repository")
                || s.contains(": digest: sha256:")
                || s.starts_with("Digest: sha256:")
                || s.starts_with("Status: ")
                || (s.contains(": Pulling from ")
                    && !s.contains(' '.to_string().repeat(2).as_str()))
        };
        let t = self.l[i].trim_start();
        if layer_state(t).is_none()
            && !t.starts_with("The push refers to repository")
            && !t.contains(": Pulling from ")
        {
            return None;
        }
        let len = self.run(i, is);
        if len < 2 {
            return None;
        }
        let mut ids: HashSet<&str> = HashSet::new();
        let (mut pushed, mut pulled, mut existed) = (0u32, 0u32, 0u32);
        let mut digest = None;
        let mut tag = None;
        let mut pulling = false;
        for s in &self.l[i..i + len] {
            let s = s.trim_start();
            if let Some(st) = layer_state(s) {
                if let Some(id) = s.get(..12) {
                    ids.insert(id);
                }
                match st {
                    "Pushed" => pushed += 1,
                    "Pull complete" => pulled += 1,
                    "Layer already exists" | "Already exists" => existed += 1,
                    _ => {}
                }
            } else if let Some((t, r)) = s.split_once(": digest: ") {
                tag = Some(t.to_string());
                digest = r.split_whitespace().next().map(str::to_string);
            } else if let Some(d) = s.strip_prefix("Digest: ") {
                digest = Some(d.trim().to_string());
            } else if s.contains(": Pulling from ") {
                pulling = true;
            }
        }
        let mut data =
            json!({ "layers": ids.len(), "pushed": pushed, "pulled": pulled, "existed": existed });
        if let Some(d) = digest {
            data["digest"] = d.into();
        }
        if let Some(t) = tag {
            data["tag"] = t.into();
        }
        let title = if pulling {
            "docker pull"
        } else {
            "docker push"
        };
        Some((len, part(Kind::DockerPush, Some(title.into()), Some(data))))
    }

    // --- JSON -------------------------------------------------------------

    fn json(&mut self, i: usize) -> Option<(usize, Part)> {
        if i < self.json_skip {
            return None;
        }
        let t = self.l[i].trim_start();
        let open = t.as_bytes().first().copied()?;
        if open != b'{' && open != b'[' {
            return None;
        }
        // Balance brackets outside strings, line by line, within the caps.
        let (mut depth, mut in_str, mut esc) = (0i64, false, false);
        let mut bytes = 0usize;
        let mut end: Option<usize> = None;
        'scan: for (k, line) in self.l[i..].iter().enumerate().take(5_000) {
            bytes += line.len() + 1;
            if bytes > JSON_MAX_BYTES {
                break;
            }
            let s = if k == 0 { t } else { line.as_str() };
            for (pos, c) in s.bytes().enumerate() {
                if in_str {
                    match (esc, c) {
                        (true, _) => esc = false,
                        (false, b'\\') => esc = true,
                        (false, b'"') => in_str = false,
                        _ => {}
                    }
                    continue;
                }
                match c {
                    b'"' => in_str = true,
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            // Only whitespace may follow the document on its line.
                            if !s[pos + 1..].trim().is_empty() {
                                break 'scan;
                            }
                            end = Some(i + k);
                            break 'scan;
                        }
                    }
                    _ => {}
                }
            }
        }
        let Some(end) = end else {
            self.json_skip = i + 1;
            return None;
        };
        let text = std::iter::once(t)
            .chain(self.l[i + 1..=end].iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join("\n");
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            self.json_skip = end + 1;
            return None;
        };
        // One-line JSON log records are application log lines.
        if end == i && json_log(&value).is_some() {
            return None;
        }
        Some((
            end + 1 - i,
            part(Kind::Json, None, Some(json!({ "value": value }))),
        ))
    }

    // --- Tests ------------------------------------------------------------

    fn tests(&self, i: usize) -> Option<(usize, Part)> {
        test_row(&self.l[i])?;
        // The run: test lines with at most 50 other lines between them.
        let mut last = i;
        let mut j = i + 1;
        let mut hits = 1;
        while j < self.l.len() && j - last <= 50 && j - i < MAX_RUN {
            if test_row(&self.l[j]).is_some() {
                last = j;
                hits += 1;
            }
            j += 1;
        }
        if hits < 2 {
            return None;
        }
        let mut rows: Vec<Value> = Vec::new();
        let (mut passed, mut failed, mut skipped) = (0u64, 0u64, 0u64);
        let mut summary: Option<(u64, u64, u64)> = None;
        let mut framework = "";
        let mut coverage: Option<String> = None;
        for k in i..=last {
            let Some(r) = test_row(&self.l[k]) else {
                continue;
            };
            if framework.is_empty() {
                framework = r.framework;
            }
            if let Some(s) = r.summary {
                summary = Some(s);
                continue;
            }
            match r.result {
                "pass" => passed += 1,
                "fail" => failed += 1,
                _ => skipped += 1,
            }
            if let Some(c) = &r.coverage {
                coverage = Some(c.clone());
            }
            let mut row = json!({ "name": r.name, "result": r.result, "line": self.line_no(k) });
            if let Some(s) = r.seconds {
                row["seconds"] = s.into();
            }
            if let Some(c) = r.coverage {
                row["coverage"] = c.into();
            }
            rows.push(row);
        }
        if let Some((p, f, s)) = summary.filter(|(p, f, s)| p + f + s > passed + failed + skipped) {
            (passed, failed, skipped) = (p, f, s);
        }
        rows.sort_by_key(|r| r["result"] != "fail");
        rows.truncate(MAX_TEST_ROWS);
        let mut data = json!({ "framework": framework, "passed": passed, "failed": failed, "skipped": skipped, "rows": rows });
        if let Some(c) = coverage {
            data["coverage"] = c.into();
        }
        let title = format!("{passed} passed · {failed} failed · {skipped} skipped");
        Some((last + 1 - i, part(Kind::Tests, Some(title), Some(data))))
    }

    // --- Stack traces -----------------------------------------------------

    /// Line `i` heads a Java / Node stack: the lines of its message before the
    /// first frame (0, or up to 3 for an exception whose message runs on).
    fn java_lead(&self, i: usize) -> Option<usize> {
        let t = self.l[i].as_str();
        if is_frame(t) {
            return None;
        }
        let head = t.split_once(':').map_or(t, |(h, _)| h);
        let exception = t.starts_with("Exception in thread ")
            || (!head.contains(' ') && (head.ends_with("Exception") || head.ends_with("Error")));
        let max = if exception { 3 } else { 0 };
        (0..=max).find(|&k| {
            self.l.get(i + 1 + k).is_some_and(|s| is_frame(s))
                && self.l[i + 1..i + 1 + k]
                    .iter()
                    .all(|s| !s.is_empty() && !is_frame(s))
        })
    }

    fn stack(&self, i: usize) -> Option<(usize, Part)> {
        let t = self.l[i].as_str();
        let (lang, len) = if t.starts_with("Traceback (most recent call last)") {
            // Python: indented frames, then the exception line.
            let frames = self.run(i + 1, |s| s.starts_with(' ') || s.starts_with('\t'));
            let len = 1 + frames + usize::from(i + 1 + frames < self.l.len());
            ("python", len)
        } else if t.starts_with("panic: ") || t.starts_with("fatal error: ") {
            let len = 1 + self.run(i + 1, |s| {
                s.is_empty()
                    || s.starts_with('\t')
                    || s.starts_with("goroutine ")
                    || s.ends_with(')')
                    || s.starts_with("[recovered]")
                    || s.starts_with("exit status ")
            });
            ("go", len)
        } else {
            let lead = self.java_lead(i)?;
            let len = 1
                + lead
                + self.run(i + 1 + lead, |s| {
                    is_frame(s)
                        || s.starts_with("Caused by:")
                        || s.starts_with("Caused:")
                        || s.starts_with("Also:")
                        || s.trim_start().starts_with("Suppressed:")
                        || s.trim_start().starts_with("... ")
                });
            let node = self
                .l
                .get(i + 1 + lead)
                .is_some_and(|s| s.contains(".js:") || s.contains(".ts:") || s.contains("node:"));
            (if node { "node" } else { "java" }, len)
        };
        if len < 2 {
            return None;
        }
        let message = if lang == "python" {
            self.l[i + len - 1].trim().to_string()
        } else {
            t.trim().to_string()
        };
        let mut frames = 0;
        let mut app = Vec::new();
        for k in i + 1..i + len {
            let s = self.l[k].trim_start();
            let frame = match lang {
                "python" => s.starts_with("File \""),
                "go" => s.contains(".go:"),
                _ => s.starts_with("at "),
            };
            if !frame {
                continue;
            }
            frames += 1;
            if app.len() < 100 && !library_frame(s) {
                app.push(self.line_no(k));
            }
        }
        let data =
            json!({ "language": lang, "message": message, "frames": frames, "app_frames": app });
        Some((len, part(Kind::Stack, Some(message), Some(data))))
    }

    // --- Frontend builds --------------------------------------------------

    fn frontend(&self, i: usize) -> Option<(usize, Part)> {
        let is = |s: &str| frontend_line(s).is_some();
        frontend_line(&self.l[i])?;
        let len = self.run(i, |s| is(s) || s.trim().is_empty() && false);
        let mut chunks = Vec::new();
        let mut diags = Vec::new();
        for k in i..i + len {
            match frontend_line(&self.l[k]) {
                Some(Front::Chunk(name, size, raw)) => {
                    chunks.push(json!({ "name": name, "size": size, "raw": raw }))
                }
                Some(Front::Diag(level, file, line, message)) => {
                    let mut d =
                        json!({ "level": level, "message": message, "at": self.line_no(k) });
                    if let Some(f) = file {
                        d["file"] = f.into();
                    }
                    if let Some(l) = line {
                        d["line"] = l.into();
                    }
                    diags.push(d);
                }
                _ => {}
            }
        }
        if chunks.is_empty() && diags.is_empty() {
            return None;
        }
        let title = if chunks.is_empty() {
            format!("{} diagnostics", diags.len())
        } else {
            format!("{} chunks", chunks.len())
        };
        Some((
            len,
            part(
                Kind::Frontend,
                Some(title),
                Some(json!({ "chunks": chunks, "diagnostics": diags })),
            ),
        ))
    }

    // --- Tables -----------------------------------------------------------

    fn table(&self, i: usize) -> Option<(usize, Part)> {
        let h = self.l[i].as_str();
        let starts = header_columns(h)?;
        let last_start = starts.last().copied().unwrap_or(0);
        let fits = |s: &str| {
            !s.trim().is_empty()
                && s.len() >= last_start
                && starts[1..].iter().all(|&c| {
                    c > 0
                        && s.is_char_boundary(c)
                        && s.is_char_boundary(c - 1)
                        && &s[c - 1..c] == " "
                })
        };
        let rows = self.run(i + 1, fits);
        if rows == 0 {
            return None;
        }
        let cut = |s: &str| -> Vec<String> {
            (0..starts.len())
                .map(|k| {
                    let a = starts[k].min(s.len());
                    let b = starts.get(k + 1).copied().unwrap_or(s.len()).min(s.len());
                    s.get(a..b).unwrap_or("").trim().to_string()
                })
                .collect()
        };
        let header = cut(h);
        let body: Vec<Vec<String>> = self.l[i + 1..i + 1 + rows].iter().map(|s| cut(s)).collect();
        Some((
            rows + 1,
            part(
                Kind::Table,
                None,
                Some(json!({ "header": header, "rows": body })),
            ),
        ))
    }

    // --- Files ------------------------------------------------------------

    fn file(&self, i: usize) -> Option<(usize, Part)> {
        let t = self.l[i].as_str();
        let (lang, len) = if t.starts_with("FROM ") {
            let len = self.run(i, |s| {
                let s = s.trim_start();
                s.is_empty()
                    || s.starts_with('#')
                    || DOCKERFILE.iter().any(|k| s.starts_with(k))
                    || s.starts_with("&&")
                    || s.starts_with('-')
            });
            ("dockerfile", trim_blank_end(&self.l[i..i + len]))
        } else if t.starts_with("<?xml")
            || (t.starts_with('<') && t[1..].starts_with(|c: char| c.is_ascii_alphabetic()))
        {
            let tag: String = t[1..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == ':' || *c == '?')
                .collect();
            let close = format!("</{tag}>");
            let end = if t.starts_with("<?xml") {
                self.l[i..]
                    .iter()
                    .take(MAX_RUN)
                    .rposition(|s| s.trim_start().starts_with("</"))
                    .map(|k| k + 1)
            } else {
                self.l[i..]
                    .iter()
                    .take(MAX_RUN)
                    .position(|s| s.contains(&close))
                    .map(|k| k + 1)
            }?;
            if end < 2 {
                return None;
            }
            ("xml", end)
        } else if t.starts_with("#!/") {
            ("shell", self.run(i, |s| !s.trim().is_empty()))
        } else if env_line(t).is_some() {
            let len = self.run(i, |s| {
                env_line(s).is_some() || s.trim_start().starts_with('#')
            });
            if len < 3 {
                return None;
            }
            let upper = env_line(t).is_some_and(|k| {
                k.bytes()
                    .all(|c| c.is_ascii_uppercase() || c == b'_' || c.is_ascii_digit())
            });
            (if upper { "env" } else { "properties" }, len)
        } else if [
            "SELECT ",
            "INSERT ",
            "UPDATE ",
            "DELETE FROM ",
            "CREATE ",
            "ALTER ",
            "WITH ",
        ]
        .iter()
        .any(|k| t.starts_with(k))
        {
            let end = self.l[i..]
                .iter()
                .take(200)
                .position(|s| s.trim_end().ends_with(';'))?;
            ("sql", end + 1)
        } else {
            return None;
        };
        if len < 2 {
            return None;
        }
        Some((
            len,
            part(
                Kind::File,
                Some(lang.into()),
                Some(json!({ "language": lang })),
            ),
        ))
    }

    fn yaml(&self, i: usize) -> Option<(usize, Part)> {
        let t = self.l[i].as_str();
        let doc = t == "---";
        if !doc && !yaml_key(t) {
            return None;
        }
        let mut len = 1 + self.run(i + 1, |s| yaml_line(s) || s.trim().is_empty());
        len = trim_blank_end(&self.l[i..i + len]);
        if len < if doc { 2 } else { 3 } {
            return None;
        }
        Some((
            len,
            part(Kind::Yaml, None, Some(json!({ "language": "yaml" }))),
        ))
    }

    // --- key=value, application logs ---------------------------------------

    fn fields(&self, i: usize) -> Option<(usize, Part)> {
        if !self.l[i].contains('=') || kv_pairs(&self.l[i]) < 3 {
            return None;
        }
        let len = self.run(i, |s| s.contains('=') && kv_pairs(s) >= 3);
        let mut prev: BTreeMap<Vec<String>, Vec<(String, String)>> = BTreeMap::new();
        let mut rows = Vec::new();
        for k in i..(i + len).min(i + MAX_ROWS) {
            let fields = logfmt(&self.l[k]);
            let keys: Vec<String> = fields.iter().map(|(k, _)| k.clone()).collect();
            let changed: Vec<&String> = match prev.get(&keys) {
                Some(p) => fields
                    .iter()
                    .zip(p)
                    .filter(|(a, b)| a.1 != b.1)
                    .map(|(a, _)| &a.0)
                    .collect(),
                None => Vec::new(),
            };
            rows.push(json!({ "line": self.line_no(k), "fields": fields, "changed": changed }));
            prev.insert(keys, fields);
        }
        Some((len, part(Kind::Fields, None, Some(json!({ "rows": rows })))))
    }

    fn app_log(&self, i: usize) -> Option<(usize, Part)> {
        app_row(&self.l[i])?;
        let len = self.run(i, |s| app_row(s).is_some());
        if len < 2 {
            return None;
        }
        let rows: Vec<Value> = (i..(i + len).min(i + MAX_ROWS))
            .filter_map(|k| {
                let r = app_row(&self.l[k])?;
                let mut v =
                    json!({ "line": self.line_no(k), "level": r.level, "message": r.message });
                if let Some(t) = r.time {
                    v["time"] = t.into();
                }
                if let Some(l) = r.logger {
                    v["logger"] = l.into();
                }
                Some(v)
            })
            .collect();
        Some((len, part(Kind::AppLog, None, Some(json!({ "rows": rows })))))
    }

    // --- git, input, Kubernetes -------------------------------------------

    fn git(&self, i: usize) -> Option<(usize, Part)> {
        if !git_line(&self.l[i]) {
            return None;
        }
        let len = self.run(i, git_line);
        if len < 2 {
            return None;
        }
        let mut data = json!({});
        for s in &self.l[i..i + len] {
            let s = s.trim_start();
            if let Some(r) = s.strip_prefix("Checking out Revision ") {
                let mut it = r.splitn(2, ' ');
                data["commit"] = it.next().unwrap_or("").into();
                if let Some(b) = it.next() {
                    data["branch"] = b
                        .trim_matches(|c| c == '(' || c == ')')
                        .trim_start_matches("refs/remotes/origin/")
                        .into();
                }
            } else if let Some(m) = s.strip_prefix("Commit message: ") {
                data["subject"] = m.trim_matches('"').into();
            } else if let Some(u) = super::parse::git_remote(s) {
                data["remote"] = u.into();
            }
        }
        Some((len, part(Kind::Git, Some("git".into()), Some(data))))
    }

    fn input(&self, i: usize) -> Option<(usize, Part)> {
        let t = self.l[i].trim();
        let starts = t == "Input requested"
            || self
                .l
                .get(i + 1)
                .is_some_and(|s| s.trim() == "Proceed or Abort");
        if !starts {
            return None;
        }
        let message = if t == "Input requested" { "" } else { t };
        let mut end = i + 1;
        let mut outcome = "waiting";
        let mut by = None;
        for (k, s) in self.l[i + 1..].iter().enumerate().take(1000) {
            let s = s.trim();
            if s == "Proceed or Abort" {
                end = i + 2 + k;
            }
            let o = if let Some(b) = s.strip_prefix("Approved by ") {
                Some(("approved", b))
            } else {
                s.strip_prefix("Aborted by ")
                    .or_else(|| s.strip_prefix("Rejected by "))
                    .map(|b| ("aborted", b))
            };
            if let Some((what, who)) = o {
                outcome = what;
                by = Some(who.to_string());
                end = i + 2 + k;
                break;
            }
        }
        let mut data = json!({ "message": message, "outcome": outcome });
        if let Some(b) = by {
            data["by"] = b.into();
        }
        Some((
            end - i,
            part(Kind::Input, Some(message.to_string()), Some(data)),
        ))
    }

    fn k8s(&self, i: usize) -> Option<(usize, Part)> {
        k8s_row(&self.l[i])?;
        let len = self.run(i, |s| k8s_row(s).is_some());
        let rows: Vec<Value> = (i..(i + len).min(i + MAX_ROWS))
            .filter_map(|k| {
                let (resource, outcome) = k8s_row(&self.l[k])?;
                (!resource.is_empty()).then(
                    || json!({ "line": self.line_no(k), "resource": resource, "outcome": outcome }),
                )
            })
            .collect();
        Some((len, part(Kind::K8s, None, Some(json!({ "rows": rows })))))
    }
}

/// A `+ cmd` xtrace line.
fn command(t: &str) -> Option<(usize, Part)> {
    let cmd = t.strip_prefix("+ ")?;
    Some((
        1,
        part(
            Kind::Command,
            Some(cmd.to_string()),
            Some(json!({ "command": cmd })),
        ),
    ))
}

/// `Name: value` with a header-like name.
fn header(s: &str) -> Option<(&str, &str)> {
    let (k, v) = s.split_once(": ")?;
    (!k.is_empty() && k.len() <= 64 && k.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'))
        .then_some((k, v))
}

struct TestRow {
    framework: &'static str,
    name: String,
    result: &'static str,
    seconds: Option<f64>,
    coverage: Option<String>,
    summary: Option<(u64, u64, u64)>,
}

fn row(framework: &'static str, name: &str, result: &'static str, seconds: Option<f64>) -> TestRow {
    TestRow {
        framework,
        name: name.trim().to_string(),
        result,
        seconds,
        coverage: None,
        summary: None,
    }
}

fn secs(s: &str) -> Option<f64> {
    let s = s.trim().trim_start_matches('(').trim_end_matches(')');
    if let Some(ms) = s.strip_suffix("ms") {
        return ms
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|v| v / 1000.0);
    }
    s.trim_end_matches(" s")
        .trim_end_matches('s')
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
}

/// A line one of the common test runners prints for a test or a summary.
fn test_row(line: &str) -> Option<TestRow> {
    let t = line.trim_start();
    // go test
    for (p, r) in [
        ("--- PASS: ", "pass"),
        ("--- FAIL: ", "fail"),
        ("--- SKIP: ", "skip"),
    ] {
        if let Some(rest) = t.strip_prefix(p) {
            let (name, time) = rest.rsplit_once(" (").unwrap_or((rest, ""));
            return Some(row("go", name, r, secs(time)));
        }
    }
    if let Some(rest) = t.strip_prefix("ok ").or_else(|| t.strip_prefix("FAIL\t")) {
        let parts: Vec<&str> = rest
            .split('\t')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        let name = parts.first()?;
        if name.contains(' ') {
            return None;
        }
        let mut r = row(
            "go",
            name,
            if t.starts_with("ok") { "pass" } else { "fail" },
            parts.get(1).and_then(|s| secs(s)),
        );
        r.coverage = parts
            .iter()
            .find_map(|p| p.strip_prefix("coverage: "))
            .map(|c| c.split_whitespace().next().unwrap_or("").to_string());
        return Some(r);
    }
    // Maven Surefire / Failsafe
    let m = t
        .strip_prefix("[INFO] ")
        .or_else(|| t.strip_prefix("[ERROR] "))
        .or_else(|| t.strip_prefix("[WARNING] "))
        .unwrap_or(t);
    if let Some(rest) = m.strip_prefix("Tests run: ") {
        let num = |key: &str| -> u64 {
            rest.split(", ")
                .find_map(|p| p.strip_prefix(key))
                .and_then(|v| v.split(|c: char| !c.is_ascii_digit()).next())
                .and_then(|v| v.parse().ok())
                .unwrap_or(0)
        };
        let run: u64 = rest
            .split(',')
            .next()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0);
        let failed = num("Failures: ") + num("Errors: ");
        let skipped = num("Skipped: ");
        if let Some((_, class)) = rest.split_once(" - in ") {
            let time = rest
                .split("Time elapsed: ")
                .nth(1)
                .and_then(|s| s.split_whitespace().next())
                .and_then(|s| s.parse().ok());
            return Some(row(
                "maven",
                class,
                if failed > 0 { "fail" } else { "pass" },
                time,
            ));
        }
        let mut r = row("maven", "", "pass", None);
        r.summary = Some((run.saturating_sub(failed + skipped), failed, skipped));
        return Some(r);
    }
    if m.ends_with("<<< FAILURE!") || m.ends_with("<<< ERROR!") {
        let name = m
            .split("  Time elapsed")
            .next()
            .unwrap_or(m)
            .split(" -- Time elapsed")
            .next()
            .unwrap_or(m);
        return Some(row("maven", name, "fail", None));
    }
    // Gradle: "com.acme.FooTest > bar() PASSED"
    for (p, r) in [
        (" PASSED", "pass"),
        (" FAILED", "fail"),
        (" SKIPPED", "skip"),
    ] {
        if let Some(name) = t.strip_suffix(p).filter(|n| n.contains(" > ")) {
            return Some(row("gradle", name, r, None));
        }
    }
    // Jest / Vitest
    for (p, r) in [
        ("✓ ", "pass"),
        ("√ ", "pass"),
        ("✕ ", "fail"),
        ("✘ ", "fail"),
        ("× ", "fail"),
        ("○ skipped ", "skip"),
    ] {
        if let Some(rest) = t.strip_prefix(p) {
            if rest.contains(" › ") || rest.starts_with(|c: char| c.is_ascii_digit()) {
                // Playwright: "✓  1 [chromium] › a.spec.ts:3:5 › title (1.2s)"
                let (name, time) = rest.rsplit_once(" (").unwrap_or((rest, ""));
                return Some(row(
                    "playwright",
                    name.trim_start_matches(|c: char| c.is_ascii_digit() || c == ' '),
                    r,
                    secs(time),
                ));
            }
            let (name, time) = rest.rsplit_once(" (").unwrap_or((rest, ""));
            return Some(row("jest", name, r, secs(time)));
        }
    }
    if let Some(rest) = t.strip_prefix("Tests:") {
        let n = |key: &str| -> u64 {
            rest.split(',')
                .find(|p| p.trim().ends_with(key))
                .and_then(|p| p.split_whitespace().next())
                .and_then(|v| v.parse().ok())
                .unwrap_or(0)
        };
        let mut r = row("jest", "", "pass", None);
        r.summary = Some((n("passed"), n("failed"), n("skipped") + n("todo")));
        return Some(r);
    }
    // Karma: "Executed 12 of 14 (2 FAILED) (skipped 1) (0.4 secs / 0.3 secs)"
    if t.contains("Executed ")
        && t.contains(" of ")
        && (t.contains("SUCCESS") || t.contains("FAILED") || t.contains("secs"))
    {
        let after = t.split("Executed ").nth(1)?;
        let run: u64 = after.split_whitespace().next()?.parse().ok()?;
        let failed: u64 = after
            .split(" FAILED")
            .next()
            .and_then(|s| s.rsplit('(').next())
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        let skipped: u64 = after
            .split("(skipped ")
            .nth(1)
            .and_then(|s| s.split(')').next())
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let mut r = row("karma", "", "pass", None);
        r.summary = Some((run.saturating_sub(failed), failed, skipped));
        return Some(r);
    }
    None
}

fn is_frame(s: &str) -> bool {
    let t = s.trim_start();
    s.len() > t.len() && t.starts_with("at ") && (t.contains('(') || t.contains(':'))
}

/// Frames from the JDK, Jenkins, Groovy, Go's runtime, node_modules, site-packages.
fn library_frame(s: &str) -> bool {
    const LIB: &[&str] = &[
        "at java.",
        "at javax.",
        "at jdk.",
        "at sun.",
        "at org.codehaus.groovy",
        "at org.jenkinsci.",
        "at hudson.",
        "at jenkins.",
        "at com.cloudbees.",
        "at org.springframework.",
        "at kotlin.",
        "at scala.",
        "at groovy.",
        "at PluginClassLoader",
        "at org.junit.",
        "at org.apache.maven.",
        "at ___cps",
        "node_modules",
        "node:internal",
        "site-packages",
        "/lib/python",
        "/go/pkg/mod/",
        "/usr/local/go/",
        "runtime/",
        "at Object.<anonymous>",
        "at Module.",
    ];
    LIB.iter().any(|l| s.contains(l))
}

enum Front {
    Chunk(String, String, String),
    Diag(&'static str, Option<String>, Option<u64>, String),
    Header,
}

/// Angular / Vite / webpack / esbuild output lines.
fn frontend_line(line: &str) -> Option<Front> {
    let t = line.trim();
    if (crate::reads::contains_ascii_ci(t, "chunk files") && t.contains('|'))
        || crate::reads::starts_with_ascii_ci(t, "initial total")
        || crate::reads::starts_with_ascii_ci(t, "lazy chunk files")
    {
        return Some(Front::Header);
    }
    // Angular table rows: "main.js | main | 1.2 MB | 300 kB"
    if t.matches(" | ").count() >= 2
        && (t.contains(".js") || t.contains(".css") || t.contains(".mjs"))
    {
        let cols: Vec<&str> = t.split('|').map(str::trim).collect();
        return Some(Front::Chunk(
            cols[0].to_string(),
            cols.get(2).unwrap_or(&"").to_string(),
            cols.get(2).unwrap_or(&"").to_string(),
        ));
    }
    // Vite: "dist/assets/index-abc.js   12.34 kB │ gzip: 4.10 kB"
    if (t.starts_with("dist/") || t.starts_with("build/"))
        && (t.ends_with(" kB") || t.contains(" kB │") || t.contains(" kB |") || t.ends_with(" MB"))
    {
        let mut it = t.split_whitespace();
        let name = it.next()?.to_string();
        let size = it.take(2).collect::<Vec<_>>().join(" ");
        return Some(Front::Chunk(name, size.clone(), size));
    }
    // "Error: src/app/x.ts:12:5 - error TS2322: …", "src/x.ts:3:1 - warning …"
    let body = t.strip_prefix("Error: ").unwrap_or(t);
    if let Some((loc, msg)) = body.split_once(" - ") {
        let mut lp = loc.rsplitn(3, ':');
        let (_col, l, file) = (lp.next(), lp.next(), lp.next());
        if let (Some(l), Some(file)) = (l.and_then(|l| l.parse::<u64>().ok()), file) {
            if msg.starts_with("error") || msg.starts_with("warning") {
                let level = if msg.starts_with("error") {
                    "error"
                } else {
                    "warning"
                };
                return Some(Front::Diag(
                    level,
                    Some(file.to_string()),
                    Some(l),
                    msg.to_string(),
                ));
            }
        }
    }
    for (p, level) in [
        ("✘ [ERROR] ", "error"),
        ("▲ [WARNING] ", "warning"),
        ("ERROR in ", "error"),
        ("WARNING in ", "warning"),
    ] {
        if let Some(msg) = t.strip_prefix(p) {
            return Some(Front::Diag(level, None, None, msg.to_string()));
        }
    }
    None
}

/// Column starts of an aligned table header: at least three upper-case
/// columns separated by two or more spaces (`NAME  READY  STATUS`).
fn header_columns(h: &str) -> Option<Vec<usize>> {
    if h.starts_with(' ') || !h.is_ascii() {
        return None;
    }
    let mut starts = vec![0usize];
    let b = h.as_bytes();
    let mut k = 0;
    while k < b.len() {
        if b[k] == b' ' && b.get(k + 1) == Some(&b' ') {
            let mut e = k;
            while e < b.len() && b[e] == b' ' {
                e += 1;
            }
            if e < b.len() {
                starts.push(e);
            }
            k = e;
        } else {
            k += 1;
        }
    }
    let upper = h
        .split("  ")
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .all(|c| {
            c.bytes().any(|x| x.is_ascii_uppercase()) && !c.bytes().any(|x| x.is_ascii_lowercase())
        });
    (starts.len() >= 3 && upper).then_some(starts)
}

const DOCKERFILE: &[&str] = &[
    "FROM ",
    "RUN ",
    "COPY ",
    "ADD ",
    "WORKDIR ",
    "ENV ",
    "ARG ",
    "CMD ",
    "ENTRYPOINT ",
    "EXPOSE ",
    "USER ",
    "LABEL ",
    "VOLUME ",
    "HEALTHCHECK ",
    "SHELL ",
    "ONBUILD ",
    "STOPSIGNAL ",
];

fn trim_blank_end(lines: &[String]) -> usize {
    lines
        .iter()
        .rposition(|s| !s.trim().is_empty())
        .map_or(0, |k| k + 1)
}

/// `KEY=value` (one pair, no spaces in the key): .env / .properties lines.
fn env_line(s: &str) -> Option<&str> {
    let (k, _) = s.split_once('=')?;
    (!k.is_empty()
        && !s.starts_with(' ')
        && k.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'))
        && kv_pairs(s) <= 1)
        .then_some(k)
}

/// `key:` / `key: value` at the start of a line, key without spaces.
fn yaml_key(s: &str) -> bool {
    let t = s.trim_start();
    let Some((k, v)) = t.split_once(':') else {
        return false;
    };
    !k.is_empty()
        && k.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-' | b'"' | b'\''))
        && (v.is_empty() || v.starts_with(' '))
        && !v.starts_with(" //")
}

fn yaml_line(s: &str) -> bool {
    let t = s.trim_start();
    yaml_key(s) || t.starts_with("- ") || t == "-" || t.starts_with("# ")
}

/// logfmt pairs, values unquoted.
pub fn logfmt(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(eq) = rest.find('=') {
        let key_start = rest[..eq].rfind(' ').map_or(0, |p| p + 1);
        let key = &rest[key_start..eq];
        let after = &rest[eq + 1..];
        let (val, next) = if let Some(q) = after.strip_prefix('"') {
            match q.find('"') {
                Some(e) => (&q[..e], &q[e + 1..]),
                None => (q, ""),
            }
        } else {
            match after.find(' ') {
                Some(e) => (&after[..e], &after[e..]),
                None => (after, ""),
            }
        };
        if !key.is_empty()
            && key
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'))
        {
            out.push((key.to_string(), val.to_string()));
        }
        rest = next;
        if out.len() >= 64 {
            break;
        }
    }
    out
}

struct AppRow {
    time: Option<String>,
    level: String,
    logger: Option<String>,
    message: String,
}

const LEVELS: &[&str] = &[
    "TRACE", "DEBUG", "INFO", "WARN", "WARNING", "ERROR", "FATAL",
];

fn json_log(v: &Value) -> Option<AppRow> {
    let o = v.as_object()?;
    let level = o
        .get("level")
        .or_else(|| o.get("severity"))
        .and_then(Value::as_str)?;
    let msg = o
        .get("msg")
        .or_else(|| o.get("message"))
        .and_then(Value::as_str)?;
    Some(AppRow {
        time: o
            .get("time")
            .or_else(|| o.get("ts"))
            .or_else(|| o.get("@timestamp"))
            .and_then(Value::as_str)
            .map(str::to_string),
        level: level.to_ascii_uppercase(),
        logger: o
            .get("logger")
            .or_else(|| o.get("caller"))
            .and_then(Value::as_str)
            .map(str::to_string),
        message: msg.chars().take(500).collect(),
    })
}

/// An application log line: `12:00:01.123 [main] INFO c.a.App -- msg`,
/// `2026-01-02 12:00:01,123 WARN …`, `[INFO] msg`, or a JSON record.
fn app_row(s: &str) -> Option<AppRow> {
    let t = s.trim_start();
    if t.starts_with('{') && t.ends_with('}') {
        return serde_json::from_str::<Value>(t)
            .ok()
            .as_ref()
            .and_then(json_log);
    }
    if let Some(rest) = t.strip_prefix('[') {
        let (lvl, msg) = rest.split_once("] ")?;
        if LEVELS.contains(&lvl) {
            return Some(AppRow {
                time: None,
                level: lvl.into(),
                logger: None,
                message: msg.chars().take(500).collect(),
            });
        }
        return None;
    }
    // Time first: "12:00:01.123" or "2026-01-02 12:00:01.123" / "2026-01-02T12:00:01Z".
    let b = t.as_bytes();
    let time_len = if b.len() > 12 && b[2] == b':' && b[5] == b':' {
        t.find(' ')?
    } else if b.len() > 19 && b[4] == b'-' && b[7] == b'-' && (b[10] == b' ' || b[10] == b'T') {
        if b[10] == b' ' {
            11 + t[11..].find(' ')?
        } else {
            t.find(' ')?
        }
    } else {
        return None;
    };
    let time = t[..time_len].to_string();
    let mut rest = t[time_len..].trim_start();
    if rest.starts_with('[') {
        rest = rest.split_once("] ")?.1.trim_start();
    }
    let (lvl, after) = rest.split_once(' ')?;
    if !LEVELS.contains(&lvl) {
        return None;
    }
    let after = after.trim_start();
    let (logger, message) = match after.split_once(" -- ").or_else(|| after.split_once(" - ")) {
        Some((l, m)) if !l.contains(' ') => (Some(l.to_string()), m),
        _ => (None, after),
    };
    Some(AppRow {
        time: Some(time),
        level: lvl.into(),
        logger,
        message: message.chars().take(500).collect(),
    })
}

fn git_line(s: &str) -> bool {
    const P: &[&str] = &[
        "> git ",
        "Checking out Revision ",
        "Fetching changes from",
        "Fetching upstream changes",
        "Cloning repository",
        "Cloning the remote Git repository",
        "Avoid second fetch",
        "Commit message:",
        "First time build",
        "using credential",
        "Obtained Jenkinsfile from",
        "Selected Git installation",
        "The recommended git tool is",
        "Attempting to resolve",
        "Found match:",
        "Verifying host key",
        "using GIT_SSH",
        "Lightweight checkout",
        "Fetching without tags",
        "Previous HEAD position was",
        "HEAD is now at",
    ];
    let t = s.trim_start();
    P.iter().any(|p| t.starts_with(p))
}

/// A Kubernetes / Helm / Argo CD result line: (resource, outcome).
fn k8s_row(s: &str) -> Option<(String, String)> {
    let t = s.trim();
    const OUTCOMES: &[&str] = &[
        "configured",
        "created",
        "unchanged",
        "deleted",
        "patched",
        "restarted",
        "rolled back",
        "serverside-applied",
        "labeled",
        "annotated",
        "scaled",
        "image updated",
        "condition met",
    ];
    if let Some((res, outcome)) = t.split_once(' ') {
        if res.contains('/')
            && !res.contains("://")
            && res
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'/' | b'.' | b'-' | b'_'))
            && OUTCOMES.iter().any(|o| outcome.starts_with(o))
        {
            return Some((res.to_string(), outcome.to_string()));
        }
    }
    if let Some(r) = t.strip_prefix("deployment \"") {
        let (name, rest) = r.split_once('"')?;
        if rest.contains("successfully rolled out") {
            return Some((format!("deployment/{name}"), "rolled out".into()));
        }
        return None;
    }
    if t.starts_with("Waiting for deployment \"") || t.starts_with("Waiting for rollout") {
        let name = t.split('"').nth(1).unwrap_or("");
        return Some((format!("deployment/{name}"), "waiting".into()));
    }
    if let Some(r) = t.strip_prefix("Release \"") {
        let (name, rest) = r.split_once('"')?;
        return Some((
            format!("release/{name}"),
            rest.trim()
                .trim_end_matches(". Happy Helming!")
                .trim_start_matches("has been ")
                .to_string(),
        ));
    }
    for p in [
        "NAME: ",
        "LAST DEPLOYED: ",
        "NAMESPACE: ",
        "STATUS: ",
        "REVISION: ",
        "TEST SUITE: ",
    ] {
        if t.starts_with(p) {
            return Some((String::new(), t.to_string()));
        }
    }
    None
}

#[cfg(test)]
mod non_finite_tests {
    use super::secs;

    #[test]
    fn secs_rejects_non_finite_and_negative_durations() {
        assert_eq!(secs("(1.25s)"), Some(1.25));
        assert_eq!(secs("(250ms)"), Some(0.25));
        assert_eq!(secs("(NaNs)"), None);
        assert_eq!(secs("(infs)"), None);
        assert_eq!(secs("(-5s)"), None);
        assert_eq!(secs("(NaNms)"), None);
        assert_eq!(secs("(infms)"), None);
        assert_eq!(secs("(-10ms)"), None);
    }
}
