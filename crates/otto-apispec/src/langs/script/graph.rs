//! Routers, what is registered on them and how they are mounted.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::value::{put, Val};
use crate::model::Op;

/// A path that was read, or the code of one that was not.
pub(crate) type PathText = Result<String, String>;

/// An application or a group of routes.
pub(crate) struct Router {
    pub id: usize,
    /// The framework, as shown with its operations.
    pub framework: &'static str,
    /// An application answers requests by itself; anything else has to be mounted.
    pub is_app: bool,
    pub file: String,
    pub line: u32,
    /// The node that made it; two can stand on one line.
    pub place: u32,
    pub data: RefCell<RouterData>,
}

pub(crate) struct RouterData {
    pub prefix: PathText,
    pub entries: Vec<Entry>,
    pub mounted: bool,
    /// Options or keyword arguments it was made with.
    pub options: Option<Val>,
    /// Values set on it afterwards.
    pub props: Vec<(String, Val)>,
    /// Handlers and routers inside it do not see middleware from outside.
    pub detached: bool,
}

/// The applications that answer requests by themselves. Code that runs twice
/// makes each application twice; the one that is mounted counts, unless the
/// other one holds something else.
pub(crate) fn roots(routers: &[Rc<Router>]) -> Vec<Rc<Router>> {
    let lines = |router: &Router| -> HashSet<(String, u32)> {
        let data = router.data.borrow();
        let each = data.entries.iter().filter_map(|entry| match entry {
            // A path that was not read may have been read the other time.
            Entry::Route(route) if route.path.is_err() => None,
            Entry::Route(route) => Some((route.file.clone(), route.line)),
            Entry::Mount(mount) => Some((mount.child.file.clone(), mount.child.line)),
            Entry::Use(_) => None,
        });
        each.collect()
    };
    let mut mounted: HashMap<(&str, u32), HashSet<(String, u32)>> = HashMap::new();
    for router in routers
        .iter()
        .filter(|r| r.data.borrow().mounted && r.line > 0)
    {
        mounted
            .entry((&router.file, router.place))
            .or_default()
            .extend(lines(router));
    }
    let is_copy = |router: &Router| {
        let own = lines(router);
        !own.is_empty()
            && mounted
                .get(&(router.file.as_str(), router.place))
                .is_some_and(|known| own.is_subset(known))
    };
    routers
        .iter()
        .filter(|r| r.is_app && !r.data.borrow().mounted && !is_copy(r))
        .cloned()
        .collect()
}

/// Whether another operation is the same one, maybe with more in front: the
/// route was first noted by code of the repository and then registered.
pub(crate) fn told_again(op: &Op, others: &[Op]) -> bool {
    let end = op.path.trim_end_matches('/');
    others
        .iter()
        .any(|o| o.method == op.method && o.path.trim_end_matches('/').ends_with(end))
}

#[derive(Clone)]
pub(crate) enum Entry {
    Route(Rc<Route>),
    Mount(Rc<Mount>),
    Use(Rc<Use>),
}

pub(crate) struct Route {
    /// Upper case; ANY for every method.
    pub methods: Vec<String>,
    pub path: PathText,
    /// Middleware and, last, the handler.
    pub handlers: Vec<Val>,
    pub options: Option<Val>,
    pub file: String,
    pub line: u32,
    /// Registered only under a condition that is decided at run time.
    pub conditional: bool,
    /// Only the shape of a route was recognised, not the framework.
    pub generic: bool,
}

pub(crate) struct Mount {
    pub path: PathText,
    pub child: Rc<Router>,
    pub handlers: Vec<Val>,
    pub options: Option<Val>,
    /// Only the first entries of the child take part: some frameworks copy the
    /// routes that are there at the moment of mounting.
    pub limit: Option<usize>,
}

pub(crate) struct Use {
    pub path: Option<PathText>,
    pub handlers: Vec<Val>,
}

/// A route with everything on the way to it.
pub(crate) struct Flat {
    pub root: Rc<Router>,
    pub route: Rc<Route>,
    pub path: PathText,
    /// Middleware that runs before the handlers of the route, outermost first.
    pub before: Vec<Val>,
    /// Routers from the root down to the one that holds the route.
    pub chain: Vec<Rc<Router>>,
    /// Mounts between them.
    pub mounts: Vec<Rc<Mount>>,
}

// Routers can be mounted into each other in a long row. What is let go waits in
// a list, so that the row is not walked down on the stack.
thread_local! {
    static LEAVING: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
    static BUSY: Cell<bool> = const { Cell::new(false) };
}

impl Drop for RouterData {
    fn drop(&mut self) {
        let entries = std::mem::take(&mut self.entries);
        // While the thread ends there is no list any more.
        let kept = LEAVING.try_with(|list| list.borrow_mut().extend(entries));
        if kept.is_err() || BUSY.try_with(|busy| busy.replace(true)).unwrap_or(true) {
            return;
        }
        while let Ok(Some(entry)) = LEAVING.try_with(|list| list.borrow_mut().pop()) {
            drop(entry);
        }
        let _ = BUSY.try_with(|busy| busy.set(false));
    }
}

impl Router {
    pub fn push(&self, entry: Entry) {
        self.data.borrow_mut().entries.push(entry);
    }

    pub fn option(&self, key: &str) -> Option<Val> {
        self.data.borrow().options.as_ref()?.entry(key)
    }

    pub fn prop(&self, key: &str) -> Option<Val> {
        super::value::find(&self.data.borrow().props, key)
    }

    pub fn set_prop(&self, key: &str, val: Val) {
        put(&mut self.data.borrow_mut().props, key, val);
    }

    pub fn len(&self) -> usize {
        self.data.borrow().entries.len()
    }
}

/// How a framework treats middleware and joins paths.
pub(crate) struct Rules {
    /// Middleware applies only to what is registered after it.
    pub ordered: bool,
    pub join: fn(&str, &str) -> String,
}

/// Routers inside each other that are followed.
const MOST_LEVELS: usize = 60;
/// Mounts that are followed for one application: a router may be mounted twice
/// on another, that one twice on the next, and so on.
const MOST_MOUNTS: u32 = 20_000;

/// List every route that can be reached from an application.
pub(crate) fn flatten(root: &Rc<Router>, rules: &Rules) -> Vec<Flat> {
    flatten_cut(root, rules).0
}

/// [`flatten`], with the routers that were not followed, because they are inside
/// themselves or behind too many others.
pub(crate) fn flatten_cut(root: &Rc<Router>, rules: &Rules) -> (Vec<Flat>, Vec<Rc<Router>>) {
    let mut out = Vec::new();
    let walk = Walk {
        root: Rc::clone(root),
        rules,
        left: Cell::new(MOST_MOUNTS),
        cut: RefCell::new(Vec::new()),
    };
    let start = root.data.borrow().prefix.clone();
    walk.router(
        root,
        start,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        None,
        &mut out,
    );
    (out, walk.cut.into_inner())
}

struct Walk<'a> {
    root: Rc<Router>,
    rules: &'a Rules,
    left: Cell<u32>,
    cut: RefCell<Vec<Rc<Router>>>,
}

impl Walk<'_> {
    #[allow(clippy::too_many_arguments)]
    fn router(
        &self,
        router: &Rc<Router>,
        base: PathText,
        mut before: Vec<Val>,
        mut chain: Vec<Rc<Router>>,
        mounts: Vec<Rc<Mount>>,
        limit: Option<usize>,
        out: &mut Vec<Flat>,
    ) {
        // A router inside itself would never end.
        let again = chain.iter().any(|r| Rc::ptr_eq(r, router));
        if again || out.len() > 50_000 || chain.len() > MOST_LEVELS || self.left.get() == 0 {
            let mut cut = self.cut.borrow_mut();
            if !cut.iter().any(|r| Rc::ptr_eq(r, router)) {
                cut.push(Rc::clone(router));
            }
            return;
        }
        self.left.set(self.left.get() - 1);
        chain.push(Rc::clone(router));
        let entries: Vec<Entry> = {
            let data = router.data.borrow();
            let end = limit.unwrap_or(data.entries.len()).min(data.entries.len());
            data.entries[..end].to_vec()
        };
        if !self.rules.ordered {
            for entry in &entries {
                if let Entry::Use(used) = entry {
                    if used.path.is_none() {
                        before.extend(used.handlers.iter().cloned());
                    }
                }
            }
        }
        let mut scoped: Vec<(String, Vec<Val>)> = Vec::new();
        for entry in &entries {
            match entry {
                Entry::Use(used) => {
                    match &used.path {
                        None if self.rules.ordered => {
                            before.extend(used.handlers.iter().cloned());
                        }
                        None => {}
                        Some(Ok(path)) => {
                            scoped.push((path.clone(), used.handlers.clone()));
                        }
                        Some(Err(_)) => {}
                    };
                }
                Entry::Route(route) => {
                    let mut all = before.clone();
                    all.extend(self.covering(&scoped, &route.path));
                    out.push(Flat {
                        root: Rc::clone(&self.root),
                        route: Rc::clone(route),
                        path: self.joined(&base, &route.path),
                        before: all,
                        chain: chain.clone(),
                        mounts: mounts.clone(),
                    });
                }
                Entry::Mount(mount) => {
                    let child = &mount.child;
                    let mut all = if child.data.borrow().detached {
                        Vec::new()
                    } else {
                        before.clone()
                    };
                    all.extend(self.covering(&scoped, &mount.path));
                    all.extend(mount.handlers.iter().cloned());
                    let mut way = mounts.clone();
                    way.push(Rc::clone(mount));
                    let own = child.data.borrow().prefix.clone();
                    let below = self.joined(&self.joined(&base, &mount.path), &own);
                    self.router(child, below, all, chain.clone(), way, mount.limit, out);
                }
            }
        }
    }

    fn joined(&self, base: &PathText, path: &PathText) -> PathText {
        match (base, path) {
            (Ok(a), Ok(b)) => Ok((self.rules.join)(a, b)),
            (Err(a), Err(b)) => Err(format!("{a} + {b}")),
            (Err(a), Ok(b)) if b.is_empty() => Err(a.clone()),
            (Err(a), Ok(b)) => Err(format!("{a} + {b}")),
            (Ok(a), Err(b)) if a.is_empty() => Err(b.clone()),
            (Ok(a), Err(b)) => Err(format!("{a} + {b}")),
        }
    }

    /// Middleware bound to a path that covers this one.
    fn covering(&self, scoped: &[(String, Vec<Val>)], path: &PathText) -> Vec<Val> {
        let Ok(path) = path else { return Vec::new() };
        let mut out = Vec::new();
        for (over, handlers) in scoped {
            if covers(over, path) {
                out.extend(handlers.iter().cloned());
            }
        }
        out
    }
}

/// Whether middleware bound to one path runs for another.
pub(crate) fn covers(over: &str, path: &str) -> bool {
    let over = over
        .trim_end_matches("(.*)")
        .trim_end_matches("*splat")
        .trim_end_matches('*');
    let want: Vec<&str> = over.split('/').filter(|s| !s.is_empty()).collect();
    let have: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if want.len() > have.len() {
        return false;
    }
    want.iter().zip(&have).all(|(w, h)| {
        w == h || w.starts_with(':') || *w == "*" || (w.starts_with('{') && w.ends_with('}'))
    })
}

/// Join with exactly one slash in between; an empty side adds nothing.
pub(crate) fn join_slash(base: &str, path: &str) -> String {
    let left = base.trim_end_matches('/');
    let right = path.trim_start_matches('/');
    if right.is_empty() {
        return if path.is_empty() {
            base.to_owned()
        } else if left.is_empty() {
            "/".to_owned()
        } else {
            format!("{left}/")
        };
    }
    format!("{left}/{right}")
}

/// Join as [`join_slash`] does, without a slash at the end.
pub(crate) fn join_trim(base: &str, path: &str) -> String {
    let joined = join_slash(base, path);
    let trimmed = joined.trim_end_matches('/');
    if trimmed.is_empty() {
        "/".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Plain concatenation, as Flask, FastAPI and most Python frameworks do it.
pub(crate) fn join_plain(base: &str, path: &str) -> String {
    format!("{base}{path}")
}
