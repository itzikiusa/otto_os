//! Exhaustive over this caller's visible catalog. Rank before slicing, with
//! a stable tie-breaker. No top-k candidate pruning or minimum result score.
mod keywords;
mod language;
mod route;
use crate::profiles::{canonical, group_of};
use keywords::keywords;
use language::{concept, Query, Vocabulary};
use serde::Deserialize;
use serde_json::{json, Value};
use std::cmp::Reverse;

#[derive(Default, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Match {
    #[default]
    Auto,
    All,
    Any,
    Exact,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Filter {
    query: String,
    queries: Vec<String>,
    names: Vec<String>,
    groups: Vec<String>,
    r#match: Match,
    schemas: bool,
    offset: usize,
    limit: Option<usize>,
}

fn words(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
}

fn aliases(group: &str) -> &'static str {
    match group {
        "issues" => "jira ticket tickets",
        "git" => "pull request pr merge request mr branch",
        "database" => "sql mysql postgres postgresql mongo mongodb redis clickhouse db",
        "kubernetes" | "k8s" => "k8s kubernetes kubectl",
        "brokers" => "kafka topic messages",
        "sessions" => "agent threads chat",
        "vault" => "notes obsidian documentation",
        "automation" => "workflow workflows schedule automation tasks",
        "code_review" => "reviews feedback findings",
        "jenkins" => "ci cd deployment build pipeline",
        "channels" => "slack telegram messaging",
        "api" | "api_client" => "rest http postman",
        _ => "",
    }
}

fn subsequence(term: &str, s: &str) -> bool {
    let mut chars = s.chars();
    term.chars().all(|c| chars.any(|x| x == c))
}

fn close(term: &str, word: &str) -> bool {
    let edits = match term.len() {
        0..=2 => return false,
        3..=6 => 1,
        _ => 2,
    };
    term.len().abs_diff(word.len()) <= edits
        && word != term
        && strsim::osa_distance(term, word) <= edits
}

struct Document<'a> {
    name: String,
    group: String,
    schema: &'a Value,
    fields: std::cell::OnceCell<String>,
    text: String,
}

struct RequestMeta<'d> {
    key: &'d str,
    parts: Vec<&'d str>,
    route: bool,
    ui: bool,
    name: Vec<&'d str>,
    hint_concepts: Vec<&'static str>,
    group_concepts: Vec<&'d str>,
}

impl<'a> Document<'a> {
    fn fields_str(&self) -> &str {
        self.fields
            .get_or_init(|| self.schema.to_string().to_lowercase())
            .as_str()
    }

    fn prepare_request(&self) -> RequestMeta<'_> {
        let key = canonical(&self.name);
        let parts: Vec<&str> = words(key).collect();
        let route = key.starts_with("rest_");
        let ui = key.starts_with("ui_");
        let mut name: Vec<&str> = parts.iter().map(|p| concept(p)).collect();
        if key.starts_with("ui_pa_") {
            name.extend(["personal", "agent"]);
        }
        if route {
            // Route parameter names such as "id" are implementation details.
            // Compare supplied values to wildcard positions, never their text.
            if let Some(path) = self.text.split_whitespace().nth(1) {
                name.truncate(2);
                for segment in path.split('/') {
                    if segment.starts_with('{') {
                        name.push("*");
                    } else {
                        name.extend(words(segment).map(concept));
                    }
                }
            }
        }
        let hints = if route {
            route::service_aliases(&name)
        } else {
            keywords(key)
        };
        let hint_concepts = words(hints).map(concept).collect();
        let group_concepts = words(&self.group).map(concept).collect();
        RequestMeta {
            key,
            parts,
            route,
            ui,
            name,
            hint_concepts,
            group_concepts,
        }
    }

    fn weight(&self, term: &str) -> usize {
        if words(&self.name).any(|w| w == term) {
            return 100;
        }
        if self.name.contains(term) {
            return 85;
        }
        if words(&self.name).any(|w| close(term, w)) {
            return 75;
        }
        if words(&self.group).any(|w| w == term) {
            return 55;
        }
        if self.fields_str().contains(term) {
            return 42;
        }
        if self.text.contains(term) || self.group.contains(term) {
            return 35;
        }
        if term.len() >= 3 && subsequence(term, &self.name) {
            return 25;
        }
        if words(&self.group)
            .chain(words(self.fields_str()))
            .chain(words(&self.text))
            .any(|w| close(term, w))
        {
            return 12;
        }
        0
    }

    fn request_score(&self, meta: &RequestMeta<'_>, q: &Query<'_>) -> usize {
        let key = meta.key;
        let parts = &meta.parts;
        // Keep adjacent words and repetitions for a spelled-out identifier.
        if !parts.is_empty() && q.words == *parts && !(key == "query_db" && q.db_read) {
            return 50_000;
        }
        if parts.len() == q.words.len()
            && !parts.is_empty()
            && !(key == "query_db" && q.db_read)
            && parts
                .iter()
                .zip(&q.words)
                .all(|(p, w)| p == w || close(w, p))
        {
            // Retain the structure of an identifier with a spelling mistake.
            return 20_000;
        }
        let route = meta.route;
        let ui = meta.ui;
        // This stub only exists while the session lacks the owner's grant.
        // Never substitute a background write for an explicit UI request.
        if key == "ui_request_control" && (q.screen || q.control) {
            return 10_000;
        }
        let name = &meta.name;
        let terms = q.terms.as_slice();
        let mut score = 0;
        let mut hits = 0;
        let mut strong = false;
        let mut exact = 0;
        let mut direct = 0;
        for &term in terms {
            let weight = if route && name.get(1) == Some(&term) {
                // Every route with this verb already gets a method boost.
                // Repeating it for every GET crowds out the resource itself.
                50
            } else if name.contains(&term) {
                exact += 1;
                100 + 12
                    * usize::from(
                        parts
                            .iter()
                            .any(|p| concept(p) == term && q.words.contains(p)),
                    )
            } else if meta.hint_concepts.contains(&term) {
                95
            } else if route && name.iter().skip(2).any(|w| route::related(w, term)) {
                90
            } else if meta.group_concepts.contains(&term) {
                60
            } else if term.len() > 2 && name.iter().any(|w| w.contains(term)) {
                65
            } else if term.len() > 2 && name.iter().any(|w| close(term, w)) {
                70
            } else if term.len() > 2 && self.text.contains(term) {
                if route {
                    25
                } else {
                    40
                }
            } else if !route && term.len() > 2 && self.fields_str().contains(term) {
                32
            } else if term.len() >= 3 && subsequence(term, key) {
                22
            } else if q.terms.len() == 1 {
                self.weight(term)
            } else {
                0
            };
            score += weight;
            hits += usize::from(weight > 0);
            strong |= weight >= 60;
            direct += usize::from(weight >= 90);
        }
        if q.raw.contains('_') && self.fields_str().contains(q.raw) {
            score += 180;
        } else if hits == 0 || (!strong && hits < 2 && terms.len() > 1) {
            return 0;
        }
        // Prefer the narrowest action that accounts for the request. A
        // partial match remains eligible even with a project key or branch.
        score += 70 * exact / name.len().max(1);
        // Multiple precise cues (e.g. action plus object) are much stronger
        // than several incidental mentions in a long description.
        if direct >= 2 {
            score += 80;
        }
        if route {
            score += route::bonus(name, q);
            if direct >= 2 && !q.screen {
                score += 20;
            }
        } else if ui == q.screen {
            // When a dedicated tool and its low-level API both match,
            // prefer the dedicated schema for a request in ordinary language.
            score += if ui { 250 } else { 175 };
        }
        if q.listing && name.contains(&"list") {
            score += 35;
        }
        if q.screen {
            if key == "ui_git_tab" && terms.contains(&"pr") {
                // The PR screen is the "prs" sub-tab of the Git module.
                score += 200;
            }
            if key == "ui_state"
                && (q.control
                    || terms.iter().all(|w| {
                        matches!(
                            *w,
                            "show" | "ui" | "active" | "current" | "visible" | "looking"
                        )
                    }))
            {
                score += 140;
            }
        }
        if q.lookup
            && (key == "get_issue" && terms.contains(&"issue")
                || key == "get_pr" && terms.contains(&"pr"))
        {
            score += 150;
        }
        if key == "list_connections"
            && q.listing
            && terms.contains(&"db")
            && terms
                .iter()
                .any(|t| matches!(*t, "configured" | "saved" | "available"))
        {
            score += 100;
        }
        // "PR" can be used as a verb, as in "PR my current branch".
        if key == "create_pr"
            && terms.contains(&"pr")
            && (terms.contains(&"propose")
                || terms.first() == Some(&"pr") && terms.contains(&"branch"))
        {
            score += 100;
        }
        if key == "open_pr_draft" {
            // This writes a title and description. Only create_pr publishes.
            if terms.iter().any(|t| {
                matches!(
                    *t,
                    "draft" | "title" | "description" | "compose" | "body" | "prepare"
                )
            }) {
                score += 80;
            } else {
                score = score.saturating_sub(95);
            }
        }
        if q.db_read {
            // Generic database reads shouldn't steer the caller to the
            // write-capable tool or assume that "AWS" implies Athena.
            score += match key {
                "db_query" | "query_db_readonly" => 140,
                "list_connections" => 100,
                _ => 0,
            };
        }
        score
    }
    fn score(&self, q: &Query<'_>, mode: &Match, meta: Option<&RequestMeta<'_>>) -> usize {
        if q.raw == self.name || q.raw == canonical(&self.name) {
            return 100_000;
        }
        if *mode == Match::Exact {
            return 0;
        }
        if *mode == Match::Auto {
            if let Some(m) = meta {
                return self.request_score(m, q);
            }
            let owned = self.prepare_request();
            return self.request_score(&owned, q);
        }
        let mut total = 0;
        for term in &q.words {
            let w = self.weight(term);
            if w == 0 && *mode != Match::Any {
                total = 0;
                break;
            }
            total += w;
        }
        total
    }
}

#[cfg(test)]
pub(super) fn run(tools: Vec<Value>, args: &Value) -> Result<Value, String> {
    Ok(rank(tools, parse(args)?))
}

pub(super) fn parse(args: &Value) -> Result<Filter, String> {
    let mut f: Filter = serde_json::from_value(args.clone()).map_err(|e| e.to_string())?;
    if !f.query.trim().is_empty() {
        f.queries.push(std::mem::take(&mut f.query));
    }
    let limit = f.limit.unwrap_or(10);
    if !(1..=50).contains(&limit)
        || f.queries.len() > 16
        || f.names.len() > 16
        || f.groups.len() > 16
        || f.queries.iter().map(String::len).sum::<usize>() > 512
        || f.queries.iter().flat_map(|q| words(q)).count() > 32
        || f.names.iter().chain(&f.groups).any(|s| s.len() > 512)
    {
        return Err(
            "Use limit 1–50, up to 16 names/groups/queries and 32 words (512 query bytes)".into(),
        );
    }
    Ok(f)
}

pub(super) fn rank(tools: Vec<Value>, f: Filter) -> Value {
    let limit = f.limit.unwrap_or(if f.schemas { 3 } else { 10 });
    let qs: Vec<_> = f.queries.iter().map(|q| q.trim().to_lowercase()).collect();
    let vocab = (!qs.is_empty() && f.r#match == Match::Auto).then(|| {
        Vocabulary::new(
            tools
                .iter()
                .filter_map(|t| t["name"].as_str().map(canonical)),
        )
    });
    let qs: Vec<_> = qs.iter().map(|q| Query::new(q, vocab.as_ref())).collect();
    // Reserve one best result per alternative before filling by score.
    // Compute across the entire visible set before paging so later pages
    // cannot repeat a promoted tool. Ties use the same name ordering.
    let mut best = vec![None; qs.len()];
    let mut ranked = Vec::new();
    for tool in &tools {
        let Some(name) = tool["name"].as_str() else {
            continue;
        };
        let g = group_of(name);
        let group = g.map(|g| g.id).unwrap_or(if name.starts_with("mcp__") {
            "gateway"
        } else {
            "other"
        });
        if !f.names.is_empty() && !f.names.iter().any(|n| n == name) {
            continue;
        }
        if !f.groups.is_empty() && !f.groups.iter().any(|s| group.eq_ignore_ascii_case(s)) {
            continue;
        }
        let score = if qs.is_empty() {
            1
        } else if f.r#match == Match::Exact {
            let name_lower = name.to_lowercase();
            let canon = canonical(&name_lower);
            let mut high = 0;
            for (q, top) in qs.iter().zip(&mut best) {
                let score = if q.raw == name_lower || q.raw == canon {
                    100_000
                } else {
                    0
                };
                high = high.max(score);
                let candidate = (Reverse(score), name);
                if score > 0 && top.is_none_or(|prev| candidate < prev) {
                    *top = Some(candidate);
                }
            }
            high
        } else {
            let doc = Document {
                name: name.to_lowercase(),
                group: format!(
                    "{group} {} {}",
                    g.map(|g| g.label).unwrap_or(""),
                    aliases(group)
                )
                .to_lowercase(),
                schema: &tool["inputSchema"],
                fields: std::cell::OnceCell::new(),
                text: tool["description"]
                    .as_str()
                    .unwrap_or_default()
                    .to_lowercase(),
            };
            let meta = (f.r#match == Match::Auto).then(|| doc.prepare_request());
            let mut high = 0;
            for (q, top) in qs.iter().zip(&mut best) {
                let score = doc.score(q, &f.r#match, meta.as_ref());
                high = high.max(score);
                let candidate = (Reverse(score), name);
                if score > 0 && top.is_none_or(|prev| candidate < prev) {
                    *top = Some(candidate);
                }
            }
            high
        };
        if score == 0 {
            continue;
        }
        ranked.push((Reverse(score), name, group, tool));
    }
    let priority = |name: &str| {
        best.iter()
            .position(|r| r.is_some_and(|(_, n)| n == name))
            .unwrap_or(best.len())
    };
    // A common service prefix can yield dozens of near-duplicate routes
    // above a more useful built-in, and vice versa. Give the first few
    // matches on each surface a decreasing bonus. Preserve each alternative's
    // winner. Assign the bonus in sorted order, never in catalog order.
    if f.r#match == Match::Auto && !qs.is_empty() {
        ranked.sort_unstable_by_key(|&(score, name, _, _)| (score, name));
        let mut seen = [0usize; 2];
        for (Reverse(score), _, group, _) in &mut ranked {
            let index = usize::from(*group == "rest");
            if let Some(boost) = [180, 145, 110, 75, 40].get(seen[index]) {
                *score += boost;
            }
            seen[index] += 1;
        }
    }
    ranked.sort_by_cached_key(|&(score, name, _, _)| (priority(name), score, name));
    let total = ranked.len();
    let mut page = Vec::with_capacity(limit.min(total));
    let mut bytes = 0;
    for (_, _, group, tool) in ranked.into_iter().skip(f.offset).take(limit) {
        let mut tool = tool.clone();
        if !f.schemas {
            if let Some(obj) = tool.as_object_mut() {
                obj.remove("inputSchema");
            }
            if let Some(s) = tool["description"]
                .as_str()
                .filter(|s| s.chars().count() > 175)
            {
                tool["description"] =
                    json!(format!("{}…", s.chars().take(175).collect::<String>()));
            }
        }
        tool["group"] = json!(group);
        bytes += tool.to_string().len();
        if bytes > 65536 && !page.is_empty() {
            break;
        }
        page.push(tool);
    }
    let next = f.offset.saturating_add(page.len());
    json!({"total":total,"next_offset":(next<total).then_some(next),"tools":page})
}
