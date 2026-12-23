//! Pyramid's other way to find a view: the segments of the address lead
//! through a tree of objects, and the view belongs to the class it ends at.

use std::rc::Rc;

use super::interp::{Given, Py};
use super::pyramid::ROUTES;
use super::routers::method_list;
use super::types::{called, last};
use crate::langs::script::graph::Router;
use crate::langs::script::value::{put, Class, Http, Slot, Val};

/// The name of the segment that is being looked up while a tree is walked.
const SEGMENT: &str = "tree:segment";
/// Set when a lookup went to a table that is known completely.
const CLOSED: &str = "tree:closed";
const MAX_NODES: usize = 300;

/// One place of the tree: the object there and those above it.
#[derive(Clone)]
struct Place {
    path: String,
    line: Vec<Val>,
}

/// A view that is found by the class of the object, not by a route.
#[derive(Clone)]
pub(super) struct LooseView {
    pub options: Val,
    pub handler: Val,
    pub place: (String, u32),
}

/// A loose view at one address.
struct Seat {
    path: String,
    methods: Vec<String>,
    /// How far the class of the object is from the one the view names.
    rank: usize,
    plain: bool,
    view: usize,
    line: Vec<Val>,
}

fn joined(base: &str, more: &str) -> String {
    format!("{}/{more}", base.trim_end_matches('/'))
}

impl Py {
    /// Whether a value is the segment that is looked up now.
    fn is_segment(&self, val: &Val) -> bool {
        let Some(Http::Field(Slot::Path, name)) = val.as_http() else {
            return false;
        };
        let now = self.shared.borrow().get(SEGMENT).and_then(Val::as_str);
        now.as_deref() == Some(name.as_str())
    }

    /// Comparing the segment with a fixed name: those are looked up one by one,
    /// so here it is another one.
    pub fn segment_is(&self, a: &Val, b: &Val) -> Option<bool> {
        let fixed = |v: &Val| match v {
            Val::Str(_) => true,
            Val::List(items) => {
                !items.borrow().is_empty() && items.borrow().iter().all(|i| i.as_str().is_some())
            }
            Val::Map(map) => !map.open.get() && !map.items.borrow().is_empty(),
            _ => false,
        };
        (self.is_segment(a) && fixed(b) || self.is_segment(b) && fixed(a)).then_some(false)
    }

    /// Looking the segment up in a table that is written in the code.
    pub fn segment_in(&self, table: &Val, key: &Val) -> bool {
        let Val::Map(map) = table else {
            return false;
        };
        let known = !map.open.get() && !map.items.borrow().is_empty() && self.is_segment(key);
        if known {
            self.shared
                .borrow_mut()
                .insert(CLOSED.to_owned(), Val::Bool(true));
        }
        known
    }

    /// The object a factory makes for a request.
    fn tree_root(&self, factory: Option<&Val>) -> Val {
        let factory = factory
            .cloned()
            .or_else(|| self.shared.borrow().get("pyramid:root").cloned());
        let factory = match &factory {
            Some(Val::Str(text)) => self.dotted(text),
            _ => factory,
        };
        let Some(factory) = factory.filter(Val::is_callable) else {
            return Val::Nothing;
        };
        let mut root = Val::Nothing;
        self.recorded(|| {
            root = self.call_val(
                &factory,
                Given::of(vec![Val::http(Http::Request("pyramid"))]),
                None,
            );
        });
        root
    }

    /// The fixed names an object answers to.
    fn fixed_names(&self, owner: &Val, class: &Rc<Class>) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut add = |name: String| {
            if !name.is_empty() && !name.starts_with('%') && !out.contains(&name) {
                out.push(name);
            }
        };
        let Some(func) = class.find_method("__getitem__") else {
            for (name, _) in owner
                .entry("%items")
                .map(|i| i.entries())
                .unwrap_or_default()
            {
                add(name);
            }
            return out;
        };
        for test in func
            .nd
            .all("comparison_operator")
            .into_iter()
            .chain(func.nd.all("case_pattern"))
        {
            for text in test.all("string") {
                if let Some(name) = self.apart(|| self.eval(&text, &func.scope)).as_str() {
                    add(name);
                }
            }
        }
        for pair in func.nd.all("pair") {
            let key = pair.field("key").filter(|k| k.is("string"));
            if let Some(name) = key.and_then(|k| self.apart(|| self.eval(&k, &func.scope)).as_str())
            {
                add(name);
            }
        }
        // The tables it can look into.
        let mut tables: Vec<Val> = owner.entries().into_iter().map(|(_, v)| v).collect();
        for near in class.line_up() {
            tables.extend(near.statics.borrow().iter().map(|(_, v)| v.clone()));
        }
        for name in func.nd.all("identifier") {
            tables.extend(func.scope.get(name.text()));
        }
        for table in tables.iter().filter(|t| matches!(t, Val::Map(_))) {
            for (name, _) in table.entries() {
                add(name);
            }
        }
        out
    }

    /// The objects below another one, each with its segment. True when some of
    /// them are only known at run time.
    /// A name for the segment is given or taken from the code.
    fn below(&self, place: &Place, wanted: Option<&str>) -> (Vec<(String, Val)>, bool) {
        let Some(owner) = place.line.first() else {
            return (Vec::new(), false);
        };
        let Some(class) = self.class_of(owner) else {
            return (Vec::new(), owner.is_opaque());
        };
        let look = |key: Val| {
            let mut found = Val::Nothing;
            self.recorded(|| {
                found = match class.find_method("__getitem__") {
                    Some(_) => {
                        self.call_method(owner, "__getitem__", Given::of(vec![key.clone()]), None)
                    }
                    None => key
                        .as_str()
                        .and_then(|k| owner.entry("%items")?.entry(&k))
                        .unwrap_or(Val::Nothing),
                };
            });
            match found {
                Val::OneOf(all) => all.iter().cloned().collect(),
                one => vec![one],
            }
        };
        let mut out: Vec<(String, Val)> = Vec::new();
        let mut unknown = false;
        // Any other name.
        if let Some(func) = class.find_method("__getitem__") {
            let own = self
                .params_of(&func.nd)
                .get(1)
                .map_or_else(|| "name".to_owned(), |p| p.name.clone());
            let own = wanted.map_or(own, str::to_owned);
            let mut name = own.clone();
            let mut count = 2;
            while place.path.contains(&format!("{{{name}}}")) {
                name = format!("{own}{count}");
                count += 1;
            }
            self.shared
                .borrow_mut()
                .insert(SEGMENT.to_owned(), Val::str(&name));
            self.shared.borrow_mut().remove(CLOSED);
            for val in look(Val::http(Http::Field(Slot::Path, name.clone()))) {
                if self.class_of(&val).is_some() {
                    out.push((format!("{{{name}}}"), val));
                } else {
                    let nobody = val.is_nothing() || matches!(val, Val::Null);
                    unknown |= !nobody && !self.shared.borrow().contains_key(CLOSED);
                }
            }
            self.shared.borrow_mut().remove(SEGMENT);
        }
        let others: Vec<usize> = out.iter().filter_map(|(_, v)| self.class_id(v)).collect();
        for name in self.fixed_names(owner, &class) {
            for val in look(Val::str(&name)) {
                match self.class_id(&val) {
                    // The same as for every name.
                    Some(id) if others.contains(&id) => {}
                    Some(_) => out.push((name.clone(), val)),
                    None => {}
                }
            }
        }
        (out, unknown)
    }

    fn class_id(&self, val: &Val) -> Option<usize> {
        self.class_of(val).map(|c| Rc::as_ptr(&c) as usize)
    }

    /// Every place below a root.
    fn tree(&self, root: Val, base: &str) -> Vec<Place> {
        let mut out = vec![Place {
            path: base.to_owned(),
            line: vec![root],
        }];
        let mut at = 0;
        while at < out.len() && out.len() < MAX_NODES {
            let place = out[at].clone();
            at += 1;
            let here = place.line.first().and_then(|v| self.class_of(v));
            let above: Vec<usize> = place
                .line
                .iter()
                .skip(1)
                .filter_map(|v| self.class_id(v))
                .collect();
            let again = here
                .as_ref()
                .is_some_and(|c| above.contains(&(Rc::as_ptr(c) as usize)));
            let (found, unknown) = if again {
                (Vec::new(), true)
            } else {
                self.below(&place, None)
            };
            if let (Some(class), true) = (&here, unknown) {
                let nd = class
                    .find_method("__getitem__")
                    .map_or_else(|| class.nd.clone(), |f| f.nd.clone());
                self.look_at(
                    &nd.f.rel,
                    nd.line(),
                    &format!("{}/...", place.path.trim_end_matches('/')),
                    "What is found below this object is only known at run time.",
                );
            }
            for (name, val) in found {
                let mut line = place.line.clone();
                line.insert(0, val);
                out.push(Place {
                    path: joined(&place.path, &name),
                    line,
                });
            }
        }
        out
    }

    /// How well an object fits the context a view asks for; 0 is best.
    fn context_rank(&self, wanted: Option<&Val>, object: Option<&Val>) -> Option<usize> {
        let Some(wanted) = wanted else {
            return Some(usize::MAX);
        };
        let class = object.and_then(|o| self.class_of(o))?;
        let line = class.line_up();
        if let Val::Class(wanted) = wanted {
            if let Some(at) = line.iter().position(|c| Rc::ptr_eq(c, wanted)) {
                return Some(at);
            }
        }
        // @implementer(IFolder)
        line.iter()
            .flat_map(|c| c.decorators.iter())
            .filter(|(d, _)| called(d).is_some_and(|(_, n)| n == "implementer"))
            .filter_map(|(d, _)| d.as_call().map(|(_, args, _)| args.to_vec()))
            .flatten()
            .any(|a| match (&a, wanted) {
                (Val::Class(a), Val::Class(b)) => Rc::ptr_eq(a, b),
                _ => a.ext_name().is_some() && a.ext_name() == wanted.ext_name(),
            })
            .then_some(line.len())
    }

    /// Put views where the tree leads to them. The answer says for each one
    /// whether it has a place.
    fn seat_views(
        &self,
        router: &Rc<Router>,
        views: &[LooseView],
        tree: &[Place],
        unsure: bool,
    ) -> Vec<bool> {
        let mut seats: Vec<Seat> = Vec::new();
        let mut hidden_ones = Vec::new();
        for (view, one) in views.iter().enumerate() {
            let text = |key: &str| {
                one.options
                    .entry(key)
                    .and_then(|n| n.as_str())
                    .unwrap_or_default()
            };
            let name = text("name");
            let wanted = one
                .options
                .entry("context")
                .filter(|c| !c.is_nothing() && !matches!(c, Val::Null));
            let wanted = match &wanted {
                Some(Val::Str(path)) => self.dotted(path).or(wanted),
                _ => wanted,
            };
            let methods = one
                .options
                .entry("request_method")
                .filter(|m| !m.is_nothing())
                .map(|m| method_list(&m))
                .filter(|l| !l.is_empty())
                .unwrap_or_else(|| vec!["ANY".to_owned()]);
            let plain = !one.options.entries().iter().any(|(k, _)| {
                matches!(
                    k.as_str(),
                    "request_param"
                        | "match_param"
                        | "header"
                        | "accept"
                        | "xhr"
                        | "path_info"
                        | "containment"
                        | "custom_predicates"
                        | "effective_principals"
                        | "physical_path"
                )
            });
            for place in tree {
                let Some(rank) = self.context_rank(wanted.as_ref(), place.line.first()) else {
                    continue;
                };
                // The tree is asked first: an object of this name hides the view.
                let hidden = !name.is_empty()
                    && place
                        .line
                        .first()
                        .is_some_and(|owner| self.has_child(owner, &name));
                if hidden {
                    hidden_ones.push(view);
                    self.known_place(&one.place);
                    continue;
                }
                let path = match (name.is_empty(), place.path.is_empty()) {
                    (true, true) => "/".to_owned(),
                    (true, false) => place.path.clone(),
                    (false, _) => joined(&place.path, &name),
                };
                seats.push(Seat {
                    path,
                    methods: methods.clone(),
                    rank,
                    plain,
                    view,
                    line: place.line.clone(),
                });
            }
        }
        let mut found = vec![false; views.len()];
        for view in hidden_ones {
            found[view] = true;
        }
        let before = self.unsure.replace(u32::from(unsure));
        for seat in &seats {
            found[seat.view] = true;
            // The view for the nearest class answers.
            let free: Vec<String> = seat
                .methods
                .iter()
                .filter(|m| {
                    !seats.iter().any(|o| {
                        o.path == seat.path
                            && o.plain
                            && o.rank < seat.rank
                            && o.methods.iter().any(|x| x == *m || x == "ANY")
                    })
                })
                .cloned()
                .collect();
            let view = &views[seat.view];
            if free.is_empty() {
                self.known_place(&view.place);
                continue;
            }
            let mut options = view.options.entries();
            put(&mut options, "%line", Val::list(seat.line.clone()));
            self.put_route(
                router,
                free,
                Ok(seat.path.clone()),
                view.handler.clone(),
                Some(Val::map(options)),
                view.place.clone(),
                false,
            );
        }
        self.unsure.set(before);
        found
    }

    fn has_child(&self, owner: &Val, name: &str) -> bool {
        let Val::Inst(inst) = owner else {
            return false;
        };
        let mut found = Val::Nothing;
        if inst.class.find_method("__getitem__").is_some() {
            self.recorded(|| {
                found =
                    self.call_method(owner, "__getitem__", Given::of(vec![Val::str(name)]), None);
            });
        } else if let Some(items) = owner.entry("%items") {
            found = items.entry(name).unwrap_or(Val::Nothing);
        }
        matches!(found, Val::Inst(_))
    }

    /// Views without a route, at the places of the application's own tree.
    pub(super) fn loose_views(&self, router: &Rc<Router>, views: &[LooseView]) {
        if views.is_empty() {
            return;
        }
        let tree = self.tree(self.tree_root(None), "");
        let found = self.seat_views(router, views, &tree, false);
        self.unseated(views, &found);
    }

    fn unseated(&self, views: &[LooseView], found: &[bool]) {
        for (view, _) in views.iter().zip(found).filter(|(_, found)| !**found) {
            let label = view
                .options
                .entry("name")
                .and_then(|n| n.as_str())
                .unwrap_or_default();
            self.look_at(
                &view.place.0,
                view.place.1,
                &format!("view {label}"),
                "This view is found by walking a tree of resources, and no place for it was found there.",
            );
        }
    }

    /// Where the rest of a route's address is looked up in a tree.
    pub(super) fn traverse_front(route: &Val) -> Option<String> {
        let path = route.entry("path")?.as_str()?;
        let front = path.strip_suffix("*traverse").or_else(|| {
            let at = path.rfind("{traverse:")?;
            path.ends_with('}').then(|| &path[..at])
        })?;
        Some(if front.starts_with('/') {
            front.to_owned()
        } else {
            format!("/{front}")
        })
    }

    /// The views of a route that goes on in a tree.
    pub(super) fn traverse_views(&self, router: &Rc<Router>, route: &Val, views: &[LooseView]) {
        let Some(front) = Self::traverse_front(route) else {
            return;
        };
        let factory = route.entry("options").and_then(|o| o.entry("factory"));
        let tree = self.tree(self.tree_root(factory.as_ref()), &front);
        let unsure = route.entry("unsure").and_then(|u| u.as_bool()) == Some(true);
        let found = self.seat_views(router, views, &tree, unsure);
        self.unseated(views, &found);
    }

    /// The objects a route leads to with traverse='/boxes/{box_id}'.
    pub(super) fn traversed(&self, options: &Val) -> Option<Vec<Val>> {
        let wanted = options.entry("traverse")?.as_str()?;
        let factory = options.entry("factory");
        let mut place = Place {
            path: String::new(),
            line: vec![self.tree_root(factory.as_ref())],
        };
        for part in wanted.split('/').filter(|p| !p.is_empty()) {
            // The names are those of the route.
            let name = part.strip_prefix('{').and_then(|p| p.strip_suffix('}'));
            let (found, _) = self.below(&place, name);
            let (step, val) = match name {
                Some(_) => found.into_iter().find(|(n, _)| n.starts_with('{')),
                None => {
                    let fixed = found.iter().find(|(n, _)| n == part).cloned();
                    fixed.or_else(|| found.into_iter().find(|(n, _)| n.starts_with('{')))
                }
            }?;
            place.path = joined(&place.path, &step);
            place.line.insert(0, val);
        }
        Some(place.line)
    }

    /// The routes that were collected, by the name a view gives.
    pub(super) fn traversing(&self, name: Option<&Val>) -> Vec<(usize, Val)> {
        let Some(name) = name.and_then(Val::as_str) else {
            return Vec::new();
        };
        let routes = self
            .shared
            .borrow()
            .get(ROUTES)
            .map(Val::items)
            .unwrap_or_default();
        routes
            .into_iter()
            .enumerate()
            .filter(|(_, r)| {
                r.entry("name").and_then(|n| n.as_str()).as_deref() == Some(name.as_str())
            })
            .filter(|(_, r)| Self::traverse_front(r).is_some())
            .collect()
    }

    /// Classes that keep their children like a dictionary.
    pub fn keeps_items(&self, class: &Rc<Class>) -> bool {
        class.outside_bases().iter().any(|(_, n)| {
            matches!(
                last(n),
                "dict"
                    | "OrderedDict"
                    | "UserDict"
                    | "PersistentMapping"
                    | "Folder"
                    | "defaultdict"
            )
        })
    }
}
