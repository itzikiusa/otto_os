//! Route attributes a repository writes itself.
//!
//! ASP.NET Core takes routes from every attribute that is an
//! `IRouteTemplateProvider` and methods from every `IActionHttpMethodProvider`,
//! `[Route]` and `[HttpGet]` are only its own ones. Each use of another one gets
//! the usual attribute that says the same next to it, so that nothing after this
//! has to know about them.

use std::rc::Rc;

use crate::langs::oo::eval::{Args, CallIn, Frame, Host, Val, Vm};
use crate::langs::oo::ir::*;
use crate::langs::oo::program::{Program, Scope};

/// What a class says about itself through its parents.
const PROVIDERS: &[&str] = &[
    "IRouteTemplateProvider",
    "IActionHttpMethodProvider",
    "IApiBehaviorMetadata",
    "ApiControllerAttribute",
    "RouteAttribute",
    "HttpMethodAttribute",
    "HttpGetAttribute",
    "HttpPostAttribute",
    "HttpPutAttribute",
    "HttpDeleteAttribute",
    "HttpPatchAttribute",
    "HttpHeadAttribute",
    "HttpOptionsAttribute",
    "AcceptVerbsAttribute",
];

/// Hears what an attribute hands to its parent in the framework.
#[derive(Default)]
struct Parent {
    given: Vec<(String, Args)>,
}

impl Host for Parent {
    fn call(&mut self, _vm: &Vm<'_>, _frame: &Frame, _call: &CallIn<'_>) -> Option<Val> {
        None
    }

    fn based(&mut self, _vm: &Vm<'_>, _frame: &Frame, parent: &Type, args: &Args) {
        self.given.push((parent.simple().to_owned(), args.clone()));
    }
}

/// The program with the usual attributes added.
pub(super) fn spell_out(prog: Program) -> Program {
    let own = |c: &Rc<Class>| !provides(&prog, c).is_empty();
    let attributes: Vec<Rc<Class>> = prog.all_classes().into_iter().filter(own).collect();
    if attributes.is_empty() {
        return prog;
    }
    let units = {
        let vm = Vm::new(&prog);
        let known = |annos: &[Anno], scope: &Scope| -> Vec<Anno> {
            let uses = annos.iter().filter_map(|a| {
                let class = prog
                    .find_class(&format!("{}Attribute", a.name), scope)
                    .or_else(|| prog.find_class(&a.name, scope))?;
                let is = |c: &Rc<Class>| c.fq == class.fq;
                attributes
                    .iter()
                    .any(is)
                    .then(|| usual(&vm, a, &class, scope))
            });
            uses.flatten().collect()
        };
        prog.units
            .iter()
            .map(|unit| with_usual(&prog, unit, &known))
            .collect()
    };
    let string_enums = prog.string_enums;
    let mut out = Program::new(units, prog.config);
    out.string_enums = string_enums;
    out
}

/// The attributes and interfaces of the framework above a class.
fn provides(prog: &Program, class: &Rc<Class>) -> Vec<&'static str> {
    let above = prog.ancestors(class);
    let is = |name: &&&str| above.iter().any(|t| t.simple() == **name);
    PROVIDERS.iter().filter(is).copied().collect()
}

/// A file with the attributes `known` finds added to its classes and methods.
fn with_usual(
    prog: &Program,
    unit: &Rc<Unit>,
    known: &dyn Fn(&[Anno], &Scope) -> Vec<Anno>,
) -> Rc<Unit> {
    let mut classes = unit.classes.clone();
    let mut changed = false;
    for class in &mut classes {
        // A part of a partial class sees the names of its own file.
        let scope = Scope {
            unit: Rc::clone(unit),
            class: prog.class(&class.fq).cloned(),
        };
        let on_class = known(&class.annos, &scope);
        let on_methods: Vec<Vec<Anno>> = class
            .methods
            .iter()
            .map(|m| known(&m.annos, &scope))
            .collect();
        if on_class.is_empty() && on_methods.iter().all(Vec::is_empty) {
            continue;
        }
        changed = true;
        let mut own = Class::clone(class);
        own.annos.extend(on_class);
        for (func, more) in own.methods.iter_mut().zip(on_methods) {
            if !more.is_empty() {
                let mut new = Func::clone(func);
                new.annos.extend(more);
                *func = Rc::new(new);
            }
        }
        *class = Rc::new(own);
    }
    if !changed {
        return Rc::clone(unit);
    }
    Rc::new(Unit {
        classes,
        ..Unit::clone(unit)
    })
}

/// What one use of an attribute of the repository says, in usual attributes.
fn usual(vm: &Vm<'_>, a: &Anno, class: &Rc<Class>, scope: &Scope) -> Vec<Anno> {
    let above = provides(vm.prog, class);
    let mut out = Vec::new();
    let mut add = |name: &str, args: Vec<Arg>| {
        out.push(Anno {
            name: name.to_owned(),
            types: Vec::new(),
            args,
            line: a.line,
        });
    };
    if above.contains(&"IApiBehaviorMetadata") || above.contains(&"ApiControllerAttribute") {
        add("ApiController", Vec::new());
    }
    let mut parent = Parent::default();
    let frame = Frame::new(scope.clone(), Vec::new());
    let args: Args = a
        .args
        .iter()
        .map(|x| (x.name.clone(), vm.eval(&mut parent, &frame, &x.value)))
        .collect();
    let made = vm.construct(&mut parent, &frame, &Type::plain(&class.fq), &args, a.line);
    let has = |vm: &Vm<'_>, name: &str| vm.prog.find_field(&Type::plain(&class.fq), name).is_some();
    let verb = above
        .iter()
        .find_map(|n| n.strip_prefix("Http")?.strip_suffix("Attribute"))
        .filter(|v| *v != "Method");
    let framework = above
        .iter()
        .any(|n| n.ends_with("Attribute") && *n != "ApiControllerAttribute");
    let mut handed = parent
        .given
        .iter()
        .filter(|(name, _)| PROVIDERS.contains(&name.as_str()));
    let handed: Vec<Val> = handed
        .next()
        .map(|(_, args)| args.iter().map(|(_, v)| v.clone()).collect())
        .unwrap_or_default();

    // `: base("GET", template)` of `HttpMethod`, `: base("GET", "POST")` of
    // `AcceptVerbs`; the others have their method in the name.
    let named = above.contains(&"HttpMethodAttribute") && verb.is_none();
    let verbs = if let Some(verb) = verb {
        Some(vec![Val::str(verb)])
    } else if above.contains(&"AcceptVerbsAttribute") {
        Some(handed.iter().flat_map(Val::items).collect())
    } else if named {
        Some(handed.first().map(Val::items).unwrap_or_default())
    } else if above.contains(&"IActionHttpMethodProvider") {
        Some(vm.member(&mut parent, &made, "HttpMethods", a.line).items())
    } else {
        None
    };
    let template = if above.contains(&"IRouteTemplateProvider") || has(vm, "Template") {
        vm.member(&mut parent, &made, "Template", a.line)
    } else if above.contains(&"AcceptVerbsAttribute") {
        vm.member(&mut parent, &made, "Route", a.line)
    } else if framework {
        let at = usize::from(named);
        handed.get(at).cloned().unwrap_or(Val::Null)
    } else {
        Val::Null
    };
    let text = |v: &Val| match v {
        Val::Str(s) => Some(Expr::new(a.line, Ex::Str(vec![Piece::Text(s.clone())]))),
        Val::Null => None,
        _ => Some(Expr::unknown(a.line)),
    };
    let arg = |name: Option<&str>, value: Expr| Arg {
        name: name.map(str::to_owned),
        value,
    };
    let path = text(&template);
    match verbs {
        None => {
            if let Some(path) = path {
                add("Route", vec![arg(None, path)]);
            }
        }
        // Which methods it answers is worked out at run time.
        Some(list) if list.is_empty() || list.iter().any(|v| v.as_str().is_none()) => {
            add("Route", vec![arg(None, Expr::unknown(a.line))]);
        }
        Some(list) => {
            let words = list.iter().filter_map(text);
            let mut args: Vec<Arg> = words.map(|e| arg(None, e)).collect();
            args.extend(path.map(|p| arg(Some("Route"), p)));
            add("AcceptVerbs", args);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use crate::langs::oo::testing::*;

    #[test]
    fn attributes_of_the_repository_give_routes() {
        let api = dotnet(&[
            (
                "Web/Attributes.cs",
                r#"namespace Depot.Web;
public class DepotApiAttribute : Attribute, IRouteTemplateProvider, IApiBehaviorMetadata
{
    public DepotApiAttribute(int version, string part = "[controller]") { Template = $"depot/v{version}/{part}"; }
    public string Template { get; }
    public int? Order => 1;
    public string Name { get; set; }
}
public class FirstApiAttribute : DepotApiAttribute
{
    public FirstApiAttribute(string part = "[controller]") : base(1, part) { }
}
public class ByIdAttribute : ActionFilterAttribute, IActionHttpMethodProvider, IRouteTemplateProvider
{
    public IEnumerable<string> HttpMethods => new[] { "GET", "HEAD" };
    public string Template => "{id:int}";
    public int? Order => 0;
    public string Name { get; set; }
}
public class SendAttribute : HttpPostAttribute
{
    public SendAttribute(string to) : base("send/" + to) { }
}
public class PlaceAttribute : RouteAttribute
{
    public PlaceAttribute() : base("places/[controller]") { }
}
public class OpenAttribute : HttpGetAttribute { }
"#,
            ),
            (
                "Web/Controllers.cs",
                r#"namespace Depot.Web;
[FirstApi]
public class CratesController : ControllerBase
{
    [HttpGet] public string All() => "x";
    [ById] public string One(int id) => "x";
    [Send("home")] public string Send() => "x";
}
[FirstApi("lids")]
public class CoversController : ControllerBase
{
    [Open] public string All() => "x";
}
[Place]
public class ShelvesController : ControllerBase
{
    [HttpGet("{id}")] public string One(int id) => "x";
}
"#,
            ),
        ]);
        assert_eq!(
            api.lines(),
            [
                "GET /depot/v1/Crates",
                "GET /depot/v1/Crates/{id}",
                "GET /depot/v1/lids",
                "GET /places/Shelves/{id}",
                "HEAD /depot/v1/Crates/{id}",
                "POST /depot/v1/Crates/send/home",
            ]
        );
        assert_eq!(api.needs(), Vec::<String>::new());
    }

    #[test]
    fn a_route_attribute_worked_out_at_run_time() {
        let api = dotnet(&[(
            "Web.cs",
            r#"public class TenantRouteAttribute : Attribute, IRouteTemplateProvider
{
    public string Template => Environment.GetEnvironmentVariable("TENANT") + "/[controller]";
    public int? Order => 0;
    public string Name { get; set; }
}
[ApiController]
[TenantRoute]
public class CratesController : ControllerBase
{
    [HttpGet] public string All() => "x";
}
"#,
        )]);
        assert_eq!(api.lines(), Vec::<String>::new());
        assert_eq!(api.needs(), ["Web.cs:8"]);
    }
}
