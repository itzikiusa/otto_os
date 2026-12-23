//! Files a program looks for itself: `glob(__DIR__ . '/v1/*.php')`,
//! `File::allFiles(base_path('routes'))`.

use crate::langs::tokens::eval::Interp;
use crate::langs::tokens::syn::{Program, E, X};
use crate::langs::tokens::value::{Call, FINDER, V};

/// The path without `.` and `..`.
fn straight(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out.join("/")
}

fn folder(rel: &str) -> &str {
    rel.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// The file or folder an expression names, from the top of the program. Only
/// what stands first may be unknown: that is taken for the top.
pub(super) fn named(it: &mut Interp<'_>, x: &X, c: &Call<'_>) -> Option<String> {
    let whole = match &x.e {
        E::Cat(parts) => {
            let mut whole = String::new();
            for (i, part) in parts.iter().enumerate() {
                match piece(it, part, c) {
                    Some(text) => whole.push_str(&text),
                    None if i == 0 => {}
                    None => return None,
                }
            }
            whole
        }
        _ => piece(it, x, c)?,
    };
    Some(straight(&whole)).filter(|s| !s.is_empty())
}

fn piece(it: &mut Interp<'_>, x: &X, c: &Call<'_>) -> Option<String> {
    match &x.e {
        E::Name(parts, _) if parts.last().is_some_and(|n| &**n == "__DIR__") => {
            Some(folder(it.p.rel(c.file())).to_owned())
        }
        E::Name(parts, _) if parts.last().is_some_and(|n| &**n == "__FILE__") => {
            Some(it.p.rel(c.file()).to_owned())
        }
        E::Call(f, args) if f.path().as_deref() == Some("dirname") => {
            let mut dir = named(it, &args.first()?.v, c)?;
            let up = match args.get(1).map(|a| &a.v.e) {
                Some(E::Num(n)) => *n,
                _ => 1,
            };
            for _ in 0..up.clamp(1, 20) {
                dir = folder(&dir).to_owned();
            }
            Some(dir)
        }
        _ => it.eval(x, &c.env).text(),
    }
}

/// Whether a name is of the form `*.routes.php`.
fn fits(form: &str, name: &str) -> bool {
    let mut parts = form.split('*');
    let Some(mut rest) = parts.next().and_then(|first| name.strip_prefix(first)) else {
        return false;
    };
    let mut last = None;
    for part in parts {
        if let Some(before) = last.replace(part) {
            let before: &str = before;
            let Some(at) = rest.find(before) else {
                return false;
            };
            rest = &rest[at + before.len()..];
        }
    }
    last.map_or(rest.is_empty(), |end| rest.ends_with(end))
}

/// The files a form with `*` stands for. When the top is not known, those
/// where only the end fits.
fn formed(p: &Program, form: &str) -> Vec<String> {
    let form: Vec<&str> = form.split('/').collect();
    let find = |whole: bool| -> Vec<String> {
        let rels = p.files.iter().map(|f| f.rel.as_str());
        let fit = rels.filter(|rel| {
            let parts: Vec<&str> = rel.split('/').collect();
            let from = parts.len().checked_sub(form.len());
            from.is_some_and(|from| {
                (from == 0 || !whole) && form.iter().zip(&parts[from..]).all(|(f, n)| fits(f, n))
            })
        });
        fit.map(str::to_owned).collect()
    };
    let mut out = find(true);
    if out.is_empty() {
        out = find(false);
    }
    out.sort();
    out
}

/// The PHP files in a folder, with `deep` also those further below.
fn inside(p: &Program, dir: &str, deep: bool) -> Vec<String> {
    let below = |rest: &str| deep || !rest.contains('/');
    let rels = || p.files.iter().map(|f| f.rel.as_str());
    let start = format!("{dir}/");
    let mut out: Vec<String> = rels()
        .filter(|rel| rel.strip_prefix(&start).is_some_and(below))
        .map(str::to_owned)
        .collect();
    if out.is_empty() {
        let mid = format!("/{dir}/");
        let fit = rels().filter(|rel| rel.split_once(&mid).is_some_and(|(_, r)| below(r)));
        out.extend(fit.map(str::to_owned));
    }
    out.sort();
    out
}

fn texts(all: Vec<String>) -> V {
    V::list(all.iter().map(|s| V::str(s)).collect())
}

/// What a function that looks for files gives.
pub(super) fn found(it: &mut Interp<'_>, name: &str, c: &Call<'_>) -> Option<V> {
    let short = name.rsplit('.').next().unwrap_or(name);
    let on_files = !name.contains('.') || name.ends_with(&format!("File.{short}"));
    let deep = match short {
        "RecursiveIteratorIterator" | "IteratorIterator" | "RegexIterator" => {
            return Some(c.arg(0));
        }
        "Finder" => return Some(it.rec(FINDER, c, Vec::new())),
        "create" if name.ends_with("Finder.create") => {
            return Some(it.rec(FINDER, c, Vec::new()));
        }
        "DirectoryIterator" | "FilesystemIterator" => false,
        "RecursiveDirectoryIterator" => true,
        "glob" | "files" | "scandir" if on_files => false,
        "allFiles" if on_files => true,
        _ => return None,
    };
    let at = named(it, &c.xs.first()?.v, c)?;
    let mut all = if short == "glob" {
        formed(it.p, &at)
    } else {
        inside(it.p, &at, deep)
    };
    if short == "scandir" {
        for one in &mut all {
            *one = one.rsplit('/').next().unwrap_or("").to_owned();
        }
    }
    Some(texts(all))
}

/// Methods of the values that stand for files.
pub(super) fn asked(it: &mut Interp<'_>, on: &V, name: &str, c: &Call<'_>) -> Option<V> {
    match on {
        V::Rec(r) if r.tag == FINDER => match name {
            "in" => {
                let at = named(it, &c.xs.first()?.v, c)?;
                r.set("items", texts(inside(it.p, &at, true)));
                Some(on.clone())
            }
            _ => Some(on.clone()),
        },
        V::Str(s) if s.ends_with(".php") => {
            let own = s.rsplit('/').next().unwrap_or(s);
            match name {
                "getPathname" | "getRealPath" | "path" => Some(on.clone()),
                "getFilename" | "getRelativePathname" => Some(V::str(own)),
                "getBasename" | "getFilenameWithoutExtension" => {
                    let end = c.arg(0).text().unwrap_or_default();
                    let end = if name == "getBasename" { &end } else { ".php" };
                    Some(V::str(own.strip_suffix(end).unwrap_or(own)))
                }
                "getExtension" => Some(V::str("php")),
                "isFile" => Some(V::Bool(true)),
                "isDot" | "isDir" => Some(V::Bool(false)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// The last word of a path without its ending: `basename($file, '.php')`.
pub(super) fn stem(path: &str, end: Option<&str>) -> String {
    let own = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let bare = end.and_then(|end| own.strip_suffix(end));
    bare.unwrap_or(own).to_owned()
}
