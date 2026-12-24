//! Settings files that can move every route of an application.

use std::collections::BTreeMap;

use crate::langs::RepoFiles;

/// Settings of one file as dotted keys.
struct Source {
    /// Folder of the module the file belongs to.
    module: String,
    file: String,
    text: String,
    values: BTreeMap<String, String>,
}

#[derive(Default)]
pub(crate) struct Config {
    sources: Vec<Source>,
}

/// The folder that holds a module: everything before `/src/`, or the file's folder.
pub(crate) fn module_of(rel: &str) -> String {
    if rel.starts_with("src/") {
        return String::new();
    }
    if let Some((module, _)) = rel.split_once("/src/") {
        return module.to_owned();
    }
    for dir in ["conf", "config"] {
        if rel.starts_with(&format!("{dir}/")) {
            return String::new();
        }
        if let Some((module, _)) = rel.split_once(&format!("/{dir}/")) {
            return module.to_owned();
        }
    }
    rel.rsplit_once('/')
        .map_or(String::new(), |(dir, _)| dir.to_owned())
}

impl Config {
    pub fn read(repo: &RepoFiles) -> Self {
        let mut out = Self::default();
        for rel in repo.sources(&["properties", "yml", "yaml", "conf", "json"]) {
            let name = rel.rsplit('/').next().unwrap_or(rel);
            let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
            let wanted = match name.rsplit('.').next().unwrap_or("") {
                "properties" => matches!(
                    stem,
                    "application" | "bootstrap" | "microprofile-config" | "jooby" | "koin"
                ),
                "conf" => matches!(stem, "application" | "reference"),
                "json" => matches!(stem, "appsettings" | "host"),
                _ => {
                    matches!(stem, "application" | "bootstrap")
                        || stem.contains("config")
                        || stem.contains("server")
                }
            };
            if !wanted || rel.contains(".github/") {
                continue;
            }
            let Some(text) = repo.text(rel) else { continue };
            let values = match name.rsplit('.').next().unwrap_or("") {
                "properties" => properties(&text),
                "conf" => hocon(&text),
                _ => yaml(&text),
            };
            if !values.is_empty() {
                out.sources.push(Source {
                    module: module_of(rel),
                    file: rel.to_owned(),
                    text: text.to_string(),
                    values,
                });
            }
        }
        out
    }

    /// A setting as seen from a source file: the nearest module that has it.
    pub fn get(&self, from: &str, key: &str) -> Option<String> {
        let mut best: Option<(&Source, &String)> = None;
        for source in &self.sources {
            if !(source.module.is_empty() || from.starts_with(&format!("{}/", source.module))) {
                continue;
            }
            let Some(value) = source.values.get(key) else {
                continue;
            };
            if best.is_none_or(|(b, _)| source.module.len() > b.module.len()) {
                best = Some((source, value));
            }
        }
        best.map(|(_, v)| resolve_default(v))
    }

    /// The first of several keys that is set.
    pub fn first(&self, from: &str, keys: &[&str]) -> Option<String> {
        keys.iter().find_map(|k| self.get(from, k))
    }

    /// Every value of the keys `fits` chooses, with its file and line.
    pub fn places(&self, fits: &dyn Fn(&str) -> bool) -> Vec<(String, u32, String)> {
        let mut out = Vec::new();
        for source in &self.sources {
            for (key, value) in source.values.iter().filter(|(k, _)| fits(k)) {
                let last = key.rsplit('.').next().unwrap_or(key);
                let here = |line: &&str| line.contains(last) && line.contains(value.as_str());
                let at = source.text.lines().position(|l| here(&l));
                let line = at.and_then(|i| u32::try_from(i + 1).ok()).unwrap_or(1);
                out.push((source.file.clone(), line, resolve_default(value)));
            }
        }
        out
    }

    /// Every setting below a prefix, the prefix removed, with the module that has it.
    pub fn below(&self, prefix: &str) -> Vec<(&str, &str, String)> {
        let mut out = Vec::new();
        for source in &self.sources {
            for (key, value) in &source.values {
                if let Some(rest) = key.strip_prefix(prefix) {
                    out.push((source.module.as_str(), rest, resolve_default(value)));
                }
            }
        }
        out
    }
}

/// `${NAME:default}` settings carry their default with them.
fn resolve_default(value: &str) -> String {
    let inner = value.strip_prefix("${").and_then(|v| v.strip_suffix('}'));
    match inner.and_then(|i| i.split_once(':')) {
        Some((_, default)) => default.trim_matches('"').to_owned(),
        None => value.to_owned(),
    }
}

fn properties(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with(['#', '!']) {
            continue;
        }
        let at = line.find(['=', ':']);
        if let Some(at) = at {
            let (key, value) = line.split_at(at);
            out.insert(key.trim().to_owned(), value[1..].trim().to_owned());
        }
    }
    out
}

fn yaml(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    // Only the first document: later ones belong to profiles.
    let first = text
        .split("\n---")
        .find(|part| !part.trim().is_empty())
        .unwrap_or("");
    if let Ok(value) = serde_yaml::from_str::<serde_yaml::Value>(first) {
        flatten(&value, String::new(), &mut out);
    }
    out
}

fn flatten(value: &serde_yaml::Value, key: String, out: &mut BTreeMap<String, String>) {
    match value {
        serde_yaml::Value::Mapping(map) => {
            for (k, v) in map {
                let Some(k) = k.as_str() else { continue };
                let next = if key.is_empty() {
                    k.to_owned()
                } else {
                    format!("{key}.{k}")
                };
                flatten(v, next, out);
            }
        }
        serde_yaml::Value::String(s) => {
            out.insert(key, s.clone());
        }
        serde_yaml::Value::Number(n) => {
            out.insert(key, n.to_string());
        }
        serde_yaml::Value::Bool(b) => {
            out.insert(key, b.to_string());
        }
        serde_yaml::Value::Sequence(list) => {
            for (i, item) in list.iter().enumerate() {
                flatten(item, format!("{key}[{i}]"), out);
            }
        }
        _ => {}
    }
}

/// The part of HOCON that plain settings use: nested blocks and `key = value`.
fn hocon(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut path: Vec<String> = Vec::new();
    for raw in text.lines() {
        let mut line = raw.trim();
        if line.starts_with('#') || line.starts_with("//") {
            continue;
        }
        while let Some(rest) = line.strip_prefix('}') {
            path.pop();
            line = rest.trim_start();
        }
        if line.is_empty() {
            continue;
        }
        if let Some(head) = line.strip_suffix('{') {
            path.push(
                head.trim()
                    .trim_end_matches(['=', ':'])
                    .trim()
                    .trim_matches('"')
                    .to_owned(),
            );
            continue;
        }
        let mut line = line.trim_end_matches(',');
        let mut closes = 0;
        // `a { b = 1 }` on one line.
        let mut opened = 0;
        while let Some((head, rest)) = line.split_once('{') {
            if head.contains(['=', '"']) {
                break;
            }
            path.push(head.trim().to_owned());
            opened += 1;
            line = rest.trim();
        }
        while opened > closes && line.ends_with('}') {
            line = line.strip_suffix('}').unwrap_or(line).trim_end();
            closes += 1;
        }
        if let Some(at) = line.find(['=', ':']) {
            let (key, value) = line.split_at(at);
            let value = value[1..].trim().trim_matches('"');
            // `x = ${?NAME}` only overrides when the variable is set.
            if !value.starts_with("${?") {
                let mut full = path.clone();
                full.push(key.trim().trim_matches('"').to_owned());
                out.insert(full.join("."), value.to_owned());
            }
        }
        for _ in 0..closes {
            path.pop();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_become_dotted_keys() {
        let conf = hocon("ktor {\n  deployment {\n    port = 8080\n    rootPath = \"/v1\"\n    rootPath = ${?ROOT}\n  }\n}\nplay.http.context = \"/shop\"\n");
        assert_eq!(
            conf.get("ktor.deployment.rootPath").map(String::as_str),
            Some("/v1")
        );
        assert_eq!(
            conf.get("play.http.context").map(String::as_str),
            Some("/shop")
        );
        let yml = yaml("server:\n  servlet:\n    context-path: /api\n---\nserver:\n  servlet:\n    context-path: /other\n");
        assert_eq!(
            yml.get("server.servlet.context-path").map(String::as_str),
            Some("/api")
        );
        assert_eq!(resolve_default("${BASE:/x}"), "/x");
    }

    #[test]
    fn modules_are_found_from_paths() {
        assert_eq!(module_of("shop/src/main/java/A.java"), "shop");
        assert_eq!(module_of("src/main/resources/application.yml"), "");
        assert_eq!(module_of("web/conf/routes"), "web");
    }
}
