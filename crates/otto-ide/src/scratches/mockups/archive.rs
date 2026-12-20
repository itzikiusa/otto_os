//! Read a bounded member by its exact name. Names are never joined to a host path.
//! A manifest reads only the central directory. Import also verifies actual
//! decompressed sizes and CRCs, before a single file becomes visible.
use std::collections::HashSet;
use std::io::{Read, Seek};

use otto_core::{Error, Result};
use serde::Serialize;
use zip::ZipArchive;

use super::{limited, MAX_FILE_BYTES};

pub(super) const MAX_MEMBERS: usize = 1000;
pub(super) const MAX_TOTAL: usize = 64 * 1024 * 1024;
const MAX_ASSET: usize = 12 * 1024 * 1024;

#[derive(Serialize, Debug)]
pub(super) struct Manifest {
    pub path: String,
    pub entry: String,
    pub pages: Vec<String>,
    pub assets: Vec<String>,
    pub skipped: usize,
}

fn ext(s: &str) -> String {
    s.rsplit_once('.')
        .map_or_else(String::new, |(_, e)| e.to_ascii_lowercase())
}

pub(super) fn is_page(path: &str) -> bool {
    matches!(ext(path).as_str(), "htm" | "html")
}

pub(super) fn is_mockup(path: &str) -> bool {
    is_page(path) || ext(path) == "zip"
}

pub(super) fn web_asset(path: &str) -> bool {
    matches!(
        ext(path).as_str(),
        "js" | "mjs"
            | "css"
            | "json"
            | "txt"
            | "md"
            | "csv"
            | "woff"
            | "woff2"
            | "ttf"
            | "otf"
            | "png"
            | "jpg"
            | "jpeg"
            | "webp"
            | "avif"
            | "gif"
            | "bmp"
            | "svg"
            | "ico"
    )
}

pub(super) fn hidden(path: &str) -> bool {
    path.split('/')
        .any(|s| s.starts_with('.') || s == "__MACOSX")
}

pub(super) fn safe_path(path: &str) -> bool {
    path.len() <= 1024
        && path.split('/').count() <= 32
        && !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|s| !s.is_empty() && s.len() <= 255 && s.trim() == s && !matches!(s, "." | ".."))
}

fn invalid_zip(_: zip::result::ZipError) -> Error {
    Error::Invalid(
        "Cannot read this ZIP. Use an intact, unencrypted ZIP with standard compression.".into(),
    )
}

fn open<R: Read + Seek>(reader: R) -> Result<ZipArchive<R>> {
    let zip = ZipArchive::new(reader).map_err(invalid_zip)?;
    if zip.len() > MAX_MEMBERS {
        return Err(Error::PayloadTooLarge(
            "A ZIP can contain up to 1,000 entries".into(),
        ));
    }
    if zip.has_duplicate_names() {
        return Err(Error::Invalid("Duplicate ZIP entry names".into()));
    }
    Ok(zip)
}

fn validate_page(data: &[u8]) -> Result<()> {
    if data.contains(&0)
        || std::str::from_utf8(data).is_err()
        || data.iter().all(u8::is_ascii_whitespace)
    {
        return Err(Error::Invalid("Choose a nonempty UTF-8 HTML page".into()));
    }
    Ok(())
}

pub(super) fn budget(page: bool) -> usize {
    if page {
        MAX_FILE_BYTES
    } else {
        MAX_ASSET
    }
}

fn check_entry(entry: &str, link: bool, encrypted: bool) -> Result<()> {
    if !safe_path(entry) || link || encrypted {
        return Err(Error::Invalid(
            "The ZIP contains an unsafe path, a link or an encrypted file".into(),
        ));
    }
    Ok(())
}

pub(super) fn describe<R: Read + Seek>(reader: R, path: String, verify: bool) -> Result<Manifest> {
    if is_page(&path) {
        if verify {
            validate_page(&limited(reader, MAX_FILE_BYTES)?)?;
        }
        return Ok(Manifest {
            path,
            pages: vec![String::new()],
            entry: String::new(),
            assets: vec![],
            skipped: 0,
        });
    }
    let mut zip = open(reader)?;
    if verify && zip.has_overlapping_files().map_err(invalid_zip)? {
        return Err(Error::Invalid("Overlapping ZIP entries".into()));
    }
    let mut pages = Vec::new();
    let mut assets = Vec::new();
    let mut seen = HashSet::new();
    let mut total = 0;
    let mut skipped = 0;
    for i in 0..zip.len() {
        let item = zip.by_index_data(i).map_err(invalid_zip)?;
        let name = item.name().map_err(invalid_zip)?.into_owned();
        let name = name.strip_suffix('/').unwrap_or(&name);
        check_entry(name, item.is_symlink(), item.encrypted())?;
        if !seen.insert(name.to_lowercase()) {
            return Err(Error::Invalid(format!("Ambiguous ZIP entry: {name}")));
        }
        if item.is_dir() {
            continue;
        }
        let page = is_page(name);
        let max = budget(page).min(MAX_TOTAL - total);
        let size = item.size();
        if size > max as u64 {
            return Err(Error::PayloadTooLarge(
                "ZIP exceeds the page, asset or total size limit".into(),
            ));
        }
        let visible = !hidden(name);
        if verify {
            let data = limited(zip.by_index(i).map_err(invalid_zip)?, max)?;
            if data.len() as u64 != size {
                return Err(Error::Invalid("Incorrect ZIP member size".into()));
            }
            if page && visible {
                validate_page(&data)?;
            }
        }
        total += size as usize;
        if visible && page {
            pages.push(name.to_owned());
        } else if visible && web_asset(name) {
            assets.push(name.to_owned());
        } else {
            skipped += 1;
        }
    }
    if pages.is_empty() {
        return Err(Error::Invalid(
            "No HTML page found in the ZIP. Include an .html or .htm file.".into(),
        ));
    }
    pages.sort_by_cached_key(|name| {
        let leaf = name.rsplit('/').next().unwrap_or(name).to_ascii_lowercase();
        (
            !matches!(leaf.as_str(), "index.html" | "index.htm"),
            name.matches('/').count(),
            name.to_lowercase(),
        )
    });
    assets.sort();
    Ok(Manifest {
        path,
        entry: pages[0].clone(),
        pages,
        assets,
        skipped,
    })
}

pub(super) fn member<R: Read + Seek>(reader: R, path: &str, entry: &str) -> Result<Vec<u8>> {
    let missing = || Error::NotFound("No such preview entry in this mockup".into());
    let bytes = if is_page(path) {
        if !entry.is_empty() {
            return Err(missing());
        }
        limited(reader, MAX_FILE_BYTES)?
    } else {
        if !safe_path(entry) || hidden(entry) || !(is_page(entry) || web_asset(entry)) {
            return Err(missing());
        }
        let mut zip = open(reader)?;
        let item = zip.by_name(entry).map_err(|_| missing())?;
        check_entry(entry, item.is_symlink(), item.encrypted())?;
        if !item.is_file() || item.name().map_err(invalid_zip)? != entry {
            return Err(missing());
        }
        limited(item, budget(is_page(entry)))?
    };
    if is_page(path) || is_page(entry) {
        validate_page(&bytes)?;
    }
    Ok(bytes)
}
