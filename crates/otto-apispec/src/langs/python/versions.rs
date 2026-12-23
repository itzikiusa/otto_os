//! Versions of packages, as the files of a Python repository pin them.

use super::interp::Py;

/// Files that name the packages of a repository.
pub(super) const NAMING: &[&str] = &[
    "requirements.txt",
    "requirements.in",
    "pyproject.toml",
    "Pipfile",
    "Pipfile.lock",
    "poetry.lock",
    "uv.lock",
    "pdm.lock",
    "setup.py",
    "setup.cfg",
    "constraints.txt",
];

impl Py {
    /// The version a package is held at. None when it is free, which means a
    /// recent one.
    pub fn held_version(&self, package: &str) -> Option<Vec<u32>> {
        if let Some(known) = self.versions.borrow().get(package) {
            return known.clone();
        }
        let found = self.find_version(package);
        self.versions
            .borrow_mut()
            .insert(package.to_owned(), found.clone());
        found
    }

    fn find_version(&self, package: &str) -> Option<Vec<u32>> {
        let texts = &self.project.sources.texts;
        let naming = |rel: &str| {
            let name = rel.rsplit('/').next().unwrap_or(rel);
            NAMING.contains(&name) || rel.contains("requirements") && rel.ends_with(".txt")
        };
        let locks = |rel: &str| rel.ends_with(".lock");
        let mut files: Vec<(&String, &String)> =
            texts.iter().filter(|(rel, _)| naming(rel)).collect();
        // A lock file knows best.
        files.sort_by_key(|(rel, _)| !locks(rel));
        files.into_iter().find_map(|(rel, text)| {
            if locks(rel) {
                locked(text, package)
            } else {
                text.lines().find_map(|line| held_in(line, package))
            }
        })
    }

    /// Whether a package is held below a version.
    pub fn is_before(&self, package: &str, version: &[u32]) -> bool {
        self.held_version(package)
            .is_some_and(|held| held.as_slice() < version)
    }
}

fn same_package(a: &str, b: &str) -> bool {
    let plain = |s: &str| s.trim().replace(['_', '.'], "-").to_ascii_lowercase();
    plain(a) == plain(b)
}

fn numbers(text: &str) -> Option<Vec<u32>> {
    let text = text.trim_start_matches(|c: char| !c.is_ascii_digit());
    let out: Vec<u32> = text
        .split('.')
        .map_while(|part| {
            let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
            digits.parse().ok()
        })
        .collect();
    (!out.is_empty()).then_some(out)
}

/// name = "fastapi" and version = "0.110.0" below it.
fn locked(text: &str, package: &str) -> Option<Vec<u32>> {
    let mut near = false;
    for line in text.lines() {
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let val = val.trim().trim_matches('"');
        match key.trim() {
            "name" => near = same_package(val, package),
            "version" if near => return numbers(val),
            _ => {}
        }
    }
    None
}

/// fastapi==0.110.0, "fastapi[all]~=0.110", fastapi = "^0.110", fastapi<1
fn held_in(line: &str, package: &str) -> Option<Vec<u32>> {
    let line = line.trim().trim_start_matches(['"', '\'', '-', ' ']);
    let end = line
        .find(|c: char| !(c.is_alphanumeric() || matches!(c, '-' | '_' | '.')))
        .unwrap_or(line.len());
    if !same_package(&line[..end], package) {
        return None;
    }
    let rest = &line[end..];
    let rest = match rest.trim_start().strip_prefix('[') {
        Some(extras) => extras.split_once(']')?.1,
        None => rest,
    };
    let held = ["==", "~=", "^", "= \"~"]
        .iter()
        .find_map(|sign| rest.split_once(sign));
    if let Some((_, version)) = held {
        return numbers(version.split([',', '"', '\'', ';']).next()?);
    }
    // fastapi = "0.110.0" of poetry
    if let Some(version) = rest.trim_start().strip_prefix("= \"") {
        if version.starts_with(|c: char| c.is_ascii_digit()) {
            return numbers(version);
        }
    }
    // Below a version: the last one before it.
    let (_, below) = rest.split_once('<').filter(|(_, b)| !b.starts_with('='))?;
    let mut version = numbers(below.split([',', '"', '\'', ';']).next()?)?;
    let last = version.iter().rposition(|n| *n > 0)?;
    version[last] -= 1;
    version.truncate(last + 1);
    version.push(999);
    Some(version)
}

#[cfg(test)]
mod tests {
    use super::{held_in, locked};

    #[test]
    fn versions_in_the_files_that_name_packages() {
        assert_eq!(
            held_in("fastapi==0.110.2", "fastapi"),
            Some(vec![0, 110, 2])
        );
        assert_eq!(
            held_in("  \"fastapi[standard]~=0.115\",", "fastapi"),
            Some(vec![0, 115])
        );
        assert_eq!(
            held_in("fastapi = \"^0.99.1\"", "fastapi"),
            Some(vec![0, 99, 1])
        );
        assert_eq!(held_in("pydantic>=1.8,<2", "pydantic"), Some(vec![1, 999]));
        assert_eq!(held_in("fastapi>=0.100", "fastapi"), None);
        assert_eq!(held_in("fastapi-users==9.0", "fastapi"), None);
        let lock = "[[package]]\nname = \"FastAPI\"\nversion = \"0.95.0\"\n";
        assert_eq!(locked(lock, "fastapi"), Some(vec![0, 95, 0]));
    }
}
