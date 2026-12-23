//! C#: what a program finds out about its own types while it runs, so that every
//! class of a kind registers its routes without being named anywhere.

use std::rc::Rc;

use super::eval::{Args, CallIn, Code, Frame, Host, Sym, Val, Vm};
use super::ir::*;

/// Kind of a [`Val::Host`] that is the compiled program.
pub(crate) const ASSEMBLY: &str = "assembly";

fn plain(name: &str) -> &str {
    name.strip_suffix("Attribute").unwrap_or(name)
}

fn class_of<'v>(vm: &'v Vm<'_>, ty: &Type) -> Option<&'v Rc<Class>> {
    vm.prog
        .class(&ty.name)
        .filter(|c| c.tongue == Tongue::CSharp)
}

/// Every type of the program.
fn types(vm: &Vm<'_>) -> Val {
    let all = vm.prog.all_classes().into_iter();
    let written = all.filter(|c| c.tongue == Tongue::CSharp && !c.fq.contains('#'));
    Val::List(written.map(|c| Val::Type(Type::plain(&c.fq))).collect())
}

/// Whether a value of the first type can be used as one of the second.
fn fits(vm: &Vm<'_>, from: &Type, to: &Type) -> bool {
    from.name == to.name
        || matches!(to.simple(), "object" | "Object")
        || vm.prog.line(from).iter().any(|(c, _)| c.fq == to.name)
        || vm.prog.class(&from.name).is_some_and(|class| {
            let above = vm.prog.ancestors(class);
            above.iter().any(|t| t.name == to.name)
        })
}

/// Something about a type that is known from its declaration.
pub(super) fn of_type(vm: &Vm<'_>, ty: &Type, name: &str) -> Option<Val> {
    let class = class_of(vm, ty)?;
    let above = || vm.prog.ancestors(class);
    Some(match name {
        "Name" => Val::str(ty.simple()),
        "FullName" => Val::str(&ty.name),
        "Namespace" => Val::str(&class.pkg),
        "Assembly" | "Module" => Val::Host(ASSEMBLY, 0),
        "IsAbstract" => Val::Bool(class.is_abstract() || class.is("static")),
        "IsSealed" => Val::Bool(class.is("sealed") || class.is("static")),
        "IsInterface" => Val::Bool(class.kind == Kind::Interface),
        "IsEnum" => Val::Bool(class.kind == Kind::Enum),
        "IsClass" => {
            Val::Bool(matches!(class.kind, Kind::Class | Kind::Record) && !class.is("struct"))
        }
        "IsGenericType" | "IsGenericTypeDefinition" | "ContainsGenericParameters" => {
            Val::Bool(!class.generics.is_empty())
        }
        "IsNested" => Val::Bool(class.outer.is_some()),
        "BaseType" => above()
            .into_iter()
            .find(|t| !is_interface(vm, t))
            .map_or_else(|| Val::Type(Type::plain("object")), Val::Type),
        "ImplementedInterfaces" => interfaces(vm, class),
        _ => return None,
    })
}

/// Whether flags such as `BindingFlags.Public | BindingFlags.Static` have one.
fn names(flags: &Val, name: &str) -> bool {
    match flags {
        Val::Sym(s) => {
            s.name == name
                || s.recv.as_ref().is_some_and(|v| names(v, name))
                || s.args.iter().any(|(_, v)| names(v, name))
        }
        _ => false,
    }
}

fn is_interface(vm: &Vm<'_>, ty: &Type) -> bool {
    match vm.prog.class(&ty.name) {
        Some(class) => class.kind == Kind::Interface,
        // A library's are known by their names only.
        None => {
            let mut letters = ty.simple().chars();
            letters.next() == Some('I') && letters.next().is_some_and(char::is_uppercase)
        }
    }
}

fn interfaces(vm: &Vm<'_>, class: &Rc<Class>) -> Val {
    let above = vm.prog.ancestors(class).into_iter();
    Val::List(
        above
            .filter(|t| is_interface(vm, t))
            .map(Val::Type)
            .collect(),
    )
}

/// Something about the program or one of its methods.
pub(super) fn member(vm: &Vm<'_>, recv: &Val, name: &str) -> Option<Val> {
    match (recv, name) {
        (Val::Host(ASSEMBLY, _), "DefinedTypes" | "ExportedTypes") => Some(types(vm)),
        (Val::Fn(f), _) => {
            let func = f.func()?;
            Some(match name {
                "Name" => Val::str(&func.name),
                "Method" | "MethodInfo" => recv.clone(),
                "IsStatic" => Val::Bool(func.is("static")),
                "IsPublic" => Val::Bool(func.is("public")),
                "IsAbstract" => Val::Bool(func.body.is_none()),
                "DeclaringType" => Val::Type(Type::plain(func.owner.as_deref()?)),
                _ => return None,
            })
        }
        _ => None,
    }
}

fn symbol(c: &CallIn<'_>) -> Val {
    Val::Sym(Rc::new(Sym {
        name: c.name.to_owned(),
        recv: c.recv.cloned(),
        args: c.args.clone(),
        types: c.types.to_vec(),
        is_call: true,
        line: c.line,
    }))
}

/// A call that asks for types, or uses what was found.
pub(super) fn call(vm: &Vm<'_>, host: &mut dyn Host, c: &CallIn<'_>) -> Option<Val> {
    match c.name {
        "GetExecutingAssembly" | "GetEntryAssembly" | "GetCallingAssembly" => {
            return Some(Val::Host(ASSEMBLY, 0));
        }
        "GetAssemblies" => return Some(Val::List(vec![Val::Host(ASSEMBLY, 0)])),
        "CreateInstance" | "GetServiceOrCreateInstance" => {
            let ty = c.types.first().or_else(|| {
                let mut types = c.args.iter().filter_map(|(_, v)| match v {
                    Val::Type(t) => Some(t),
                    _ => None,
                });
                types.next()
            })?;
            return made(vm, host, ty);
        }
        "GetRequiredService" | "GetService" | "GetRequiredKeyedService" | "GetKeyedService" => {
            if let Some(ty) = c.types.first() {
                // What a library makes stays what it is called.
                let known = |t: &Type| vm.prog.class(&t.name).is_some();
                return (known(ty) || ty.args.iter().any(known)).then(|| vm.instance(host, ty));
            }
            return match c.args.first() {
                Some((_, Val::Type(ty))) => made(vm, host, ty),
                _ => None,
            };
        }
        "GetServices" => {
            let ty = c.types.first().cloned().or_else(|| match c.arg(0) {
                Some(Val::Type(ty)) => Some(ty.clone()),
                _ => None,
            })?;
            return Some(Val::List(vm.instance(host, &ty).each()));
        }
        _ => {}
    }
    match c.recv? {
        Val::Host(ASSEMBLY, _) => match c.name {
            "GetTypes" | "GetExportedTypes" | "GetLoadableTypes" => Some(types(vm)),
            _ => None,
        },
        Val::Sym(s) if !s.is_call && s.name == "Assembly" => {
            matches!(c.name, "Load" | "LoadFrom" | "GetAssembly").then_some(Val::Host(ASSEMBLY, 0))
        }
        Val::Type(ty) => on_type(vm, host, ty, c),
        Val::Fn(f) => on_method(vm, host, (f.func()?, &f.frame.this), c),
        Val::Sym(s) if s.is_call => used(vm, host, s, c),
        Val::Obj(o) if c.name == "GetType" => Some(Val::Type(o.ty.clone())),
        _ => None,
    }
}

/// Java and Kotlin: `Post.class.getAnnotation(Kind.class).group()`.
pub(super) fn annotated(vm: &Vm<'_>, host: &mut dyn Host, c: &CallIn<'_>) -> Option<Val> {
    let type_in = |k: usize| match c.arg(k) {
        Some(Val::Type(t)) => Some(t),
        _ => None,
    };
    let (on, wanted, parents) = match (c.recv?, c.name) {
        (Val::Obj(o), "getClass") if c.args.is_empty() => return Some(Val::Type(o.ty.clone())),
        (Val::Map(map), name) if c.args.is_empty() => {
            let value = map.iter().find(|(k, _)| k == name);
            return value.map(|(_, v)| v.clone());
        }
        (Val::Type(t), "getAnnotation" | "getDeclaredAnnotation" | "isAnnotationPresent") => {
            (t, type_in(0)?, false)
        }
        // Spring looks at the parents as well.
        (
            Val::Sym(s),
            "findAnnotation" | "getAnnotation" | "findMergedAnnotation" | "getMergedAnnotation",
        ) if matches!(s.name.as_str(), "AnnotationUtils" | "AnnotatedElementUtils") => {
            (type_in(0)?, type_in(1)?, c.name.starts_with("find"))
        }
        _ => return None,
    };
    let made_of = vm.prog.class(&wanted.name).cloned();
    let inherited = made_of
        .as_ref()
        .is_some_and(|a| anno(&a.annos, "Inherited").is_some());
    let line = vm.prog.line(on);
    let mut line = line
        .iter()
        .take(if parents || inherited { usize::MAX } else { 1 });
    let written = line.find_map(|(at, _)| Some((at, anno(&at.annos, wanted.simple())?)));
    if c.name == "isAnnotationPresent" {
        return Some(Val::Bool(written.is_some()));
    }
    let Some((at, written)) = written else {
        return Some(Val::Null);
    };
    let frame = Frame::new(vm.prog.scope_of(at)?, Vec::new());
    let mut out: Vec<(String, Val)> = Vec::new();
    for a in &written.args {
        let name = a.name.clone().unwrap_or_else(|| "value".to_owned());
        out.push((name, vm.eval(host, &frame, &a.value)));
    }
    // What is left out has the value the annotation gives it.
    for m in made_of.iter().flat_map(|a| &a.methods) {
        if out.iter().any(|(k, _)| *k == m.name) {
            continue;
        }
        let default = m.body.as_deref().and_then(<[Stmt]>::first);
        let Some(Stmt::Expr(e)) = default else {
            continue;
        };
        let Ex::Ret(Some(value)) = &*e.ex else {
            continue;
        };
        let around = Frame::new(vm.prog.func_scope(m)?, Vec::new());
        out.push((m.name.clone(), vm.eval(host, &around, value)));
    }
    Some(Val::Map(out))
}

/// An object of a class that is only known while the program runs.
fn made(vm: &Vm<'_>, host: &mut dyn Host, ty: &Type) -> Option<Val> {
    let class = class_of(vm, ty)?;
    Some(if class.is_abstract() {
        vm.instance(host, ty)
    } else {
        vm.make(host, &Rc::clone(class))
    })
}

fn on_type(vm: &Vm<'_>, host: &mut dyn Host, ty: &Type, c: &CallIn<'_>) -> Option<Val> {
    let other = || match c.arg(0) {
        Some(Val::Type(t)) => Some(t),
        _ => None,
    };
    match c.name {
        "IsAssignableTo" | "IsSubclassOf" => return Some(Val::Bool(fits(vm, ty, other()?))),
        "IsAssignableFrom" => return Some(Val::Bool(fits(vm, other()?, ty))),
        "GetTypeInfo" | "AsType" | "MakeGenericType" => return Some(Val::Type(ty.clone())),
        "GetGenericTypeDefinition" => return Some(Val::Type(Type::plain(&ty.name))),
        "GetGenericArguments" => {
            return Some(Val::List(ty.args.iter().cloned().map(Val::Type).collect()));
        }
        _ => {}
    }
    let class = Rc::clone(class_of(vm, ty)?);
    Some(match c.name {
        "GetInterfaces" => interfaces(vm, &class),
        "GetInterface" => match interfaces(vm, &class) {
            Val::List(all) => {
                let name = c.str(0)?;
                let found = |v: &Val| matches!(v, Val::Type(t) if t.simple() == name);
                all.into_iter().find(found).unwrap_or(Val::Null)
            }
            other => other,
        },
        "GetMethods" | "GetRuntimeMethods" => {
            let hidden = c.args.iter().any(|(_, v)| names(v, "NonPublic"));
            let mut out = Vec::new();
            for (at, _) in vm.prog.line(ty).iter() {
                let seen = |m: &&Rc<Func>| hidden || m.is("public") || at.kind == Kind::Interface;
                let all = at.methods.iter().filter(seen);
                out.extend(all.map(|m| vm.method_value(&Val::Type(ty.clone()), m)));
            }
            Val::List(out)
        }
        "GetMethod" | "GetRuntimeMethod" => {
            let name = c.str(0)?;
            let line = vm.prog.line(ty);
            let mut all = line.iter().flat_map(|(at, _)| &at.methods);
            match all.find(|m| m.name == name) {
                Some(m) => vm.method_value(&Val::Type(ty.clone()), m),
                None => Val::Null,
            }
        }
        "GetProperty" | "GetField" | "GetRuntimeProperty" => {
            match vm.prog.find_field(ty, c.str(0)?) {
                // An interface's own property is not one of the class.
                Some((at, ..)) if at.fq == class.fq || at.kind != Kind::Interface => symbol(c),
                _ => Val::Null,
            }
        }
        "GetCustomAttribute" | "IsDefined" | "GetCustomAttributes" => {
            let wanted = c.types.first().or_else(other)?;
            let line = vm.prog.line(ty);
            let own = line
                .iter()
                .find_map(|(at, _)| Some((at, anno(&at.annos, plain(wanted.simple()))?)));
            let val = own.map(|(at, a)| attribute(vm, host, at, wanted, a));
            match c.name {
                "IsDefined" => Val::Bool(val.is_some()),
                "GetCustomAttributes" => Val::List(val.into_iter().collect()),
                _ => val.unwrap_or(Val::Null),
            }
        }
        _ => return None,
    })
}

/// The object an attribute makes.
fn attribute(vm: &Vm<'_>, host: &mut dyn Host, on: &Rc<Class>, ty: &Type, written: &Anno) -> Val {
    let Some(scope) = vm.prog.scope_of(on) else {
        return Val::Unknown;
    };
    let frame = Frame::new(scope, Vec::new());
    let args: Args = written
        .args
        .iter()
        .map(|a| (a.name.clone(), vm.eval(host, &frame, &a.value)))
        .collect();
    if vm.prog.class(&ty.name).is_some() {
        return vm.construct(host, &frame, ty, &args, written.line);
    }
    // `[Route("x")]` of the framework keeps its text as the template.
    let named = |(name, v): (Option<String>, Val)| {
        let name = name.unwrap_or_else(|| "Template".to_owned());
        (name, v)
    };
    Val::Map(args.into_iter().map(named).collect())
}

fn on_method(
    vm: &Vm<'_>,
    host: &mut dyn Host,
    (func, this): (&Rc<Func>, &[Val]),
    c: &CallIn<'_>,
) -> Option<Val> {
    let around = Frame::new(vm.prog.func_scope(func)?, Vec::new());
    match c.name {
        "GetMethodInfo" | "CreateDelegate" => c.recv.cloned(),
        "MakeGenericMethod" => Some(symbol(c)),
        "GetParameters" => {
            let of = |p: &Param| {
                let ty = p.ty.as_ref().map(|t| Val::Type(vm.resolve(t, &around)));
                Val::Map(vec![
                    ("Name".to_owned(), Val::str(&p.name)),
                    ("ParameterType".to_owned(), ty.unwrap_or(Val::Unknown)),
                ])
            };
            Some(Val::List(func.params.iter().map(of).collect()))
        }
        "IsDefined" => {
            let ty = c.types.first().or_else(|| match c.arg(0) {
                Some(Val::Type(t)) => Some(t),
                _ => None,
            })?;
            Some(Val::Bool(anno(&func.annos, plain(ty.simple())).is_some()))
        }
        "Invoke" => invoke(vm, host, (func, this), c, &[]),
        _ => None,
    }
}

/// `method.Invoke(null, new object[] { app })`. A delegate has the same word for
/// being called with its own arguments.
fn invoke(
    vm: &Vm<'_>,
    host: &mut dyn Host,
    (func, this): (&Rc<Func>, &[Val]),
    c: &CallIn<'_>,
    types: &[Type],
) -> Option<Val> {
    let [(_, on), (_, Val::List(list))] = c.args.as_slice() else {
        return None;
    };
    let args: Args = list.iter().map(|v| (None, v.clone())).collect();
    let on = match on {
        Val::Null | Val::Unknown => this.first()?.clone(),
        on => on.clone(),
    };
    let at = vm.type_of(&on).or_else(|| match &on {
        Val::Type(t) => Some(t.clone()),
        _ => None,
    })?;
    Some(vm.call_method(host, func, &on, &at, args, types))
}

/// What was found by its name is read or called.
fn used(vm: &Vm<'_>, host: &mut dyn Host, found: &Sym, c: &CallIn<'_>) -> Option<Val> {
    match (found.name.as_str(), found.recv.as_ref()?, c.name) {
        ("GetProperty" | "GetField" | "GetRuntimeProperty", Val::Type(ty), "GetValue") => {
            let (_, name) = found.args.first()?;
            let on = match c.arg(0) {
                Some(v @ Val::Obj(_)) => v.clone(),
                _ => Val::Type(ty.clone()),
            };
            Some(vm.member(host, &on, name.as_str()?, c.line))
        }
        ("MakeGenericMethod", Val::Fn(f), "Invoke") => {
            let Code::Func(func) = &f.code else {
                return None;
            };
            let types: Vec<Type> = found
                .args
                .iter()
                .flat_map(|(_, v)| v.items())
                .filter_map(|v| match v {
                    Val::Type(t) => Some(t),
                    _ => None,
                })
                .collect();
            invoke(vm, host, (func, &f.frame.this), c, &types)
        }
        _ => None,
    }
}

/// What a comparison or a logical operator gives where both sides are sure
/// enough. Only used while routes are set up: the values of a request are examples.
pub(super) fn decided(left: &Val, op: &str, right: &Val) -> Option<bool> {
    let some = |v: &Val| {
        matches!(
            v,
            Val::Bool(_)
                | Val::Int(_)
                | Val::Str(_)
                | Val::List(_)
                | Val::Map(_)
                | Val::Type(_)
                | Val::Obj(_)
                | Val::Fn(_)
        ) || matches!(v, Val::Host(..)) && v.has_host()
    };
    let same = |same: bool| match op {
        "==" => Some(same),
        "!=" => Some(!same),
        _ => None,
    };
    match (op, left, right) {
        ("&&", Val::Bool(false), _) | ("&&", _, Val::Bool(false)) => Some(false),
        ("&&", Val::Bool(true), Val::Bool(true)) => Some(true),
        ("||", Val::Bool(true), _) | ("||", _, Val::Bool(true)) => Some(true),
        ("||", Val::Bool(false), Val::Bool(false)) => Some(false),
        (_, Val::Bool(a), Val::Bool(b)) => same(a == b),
        (_, Val::Int(a), Val::Int(b)) => same(a == b),
        (_, Val::Type(a), Val::Type(b)) => same(a.name == b.name),
        (_, Val::Null, Val::Null) => same(true),
        (_, Val::Null, v) | (_, v, Val::Null) if some(v) => same(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use crate::langs::oo::testing::*;

    #[test]
    fn endpoints_registered_as_services() {
        let api = dotnet(&[
            (
                "Program.cs",
                r#"
var builder = WebApplication.CreateBuilder(args);
builder.Services.AddRouteSets(typeof(Program).Assembly);
var app = builder.Build();
var v1 = app.MapGroup("/v1");
app.MapRouteSets(v1);
app.Run();
"#,
            ),
            (
                "Routing.cs",
                r#"
namespace Kiln.Routing;
public interface IRouteSet { void Add(IEndpointRouteBuilder routes); }
public static class Routing
{
    public static IServiceCollection AddRouteSets(this IServiceCollection services, Assembly assembly)
    {
        ServiceDescriptor[] found = assembly.DefinedTypes
            .Where(type => type is { IsAbstract: false, IsInterface: false } && type.IsAssignableTo(typeof(IRouteSet)))
            .Select(type => ServiceDescriptor.Transient(typeof(IRouteSet), type)).ToArray();
        services.TryAddEnumerable(found);
        return services;
    }
    public static IApplicationBuilder MapRouteSets(this WebApplication app, RouteGroupBuilder? group = null)
    {
        IEnumerable<IRouteSet> sets = app.Services.GetRequiredService<IEnumerable<IRouteSet>>();
        IEndpointRouteBuilder routes = group is null ? app : group;
        foreach (IRouteSet set in sets) { set.Add(routes); }
        return app;
    }
}
"#,
            ),
            (
                "Pots.cs",
                r#"
namespace Kiln.Pots;
using Kiln.Routing;
internal sealed class ListPots : IRouteSet
{
    public void Add(IEndpointRouteBuilder routes) => routes.MapGet("pots", () => Results.Ok("x"));
}
internal sealed class FirePot : IRouteSet
{
    public void Add(IEndpointRouteBuilder routes) => routes.MapPost("pots/{id}/fire", (int id) => Results.NoContent());
}
"#,
            ),
        ]);
        assert_eq!(api.lines(), ["GET /v1/pots", "POST /v1/pots/{id}/fire"]);
        assert!(api.needs().is_empty(), "{:?}", api.needs());
    }

    #[test]
    fn groups_found_by_their_type() {
        let api = dotnet(&[
            (
                "Program.cs",
                r#"
var app = WebApplication.CreateBuilder(args).Build();
app.MapSets();
app.Run();
"#,
            ),
            (
                "Sets.cs",
                r#"
namespace Loom;
public interface ISet
{
    static virtual string? Prefix => null;
    static abstract void Map(RouteGroupBuilder group);
}
public static class Sets
{
    public static WebApplication MapSets(this WebApplication app)
    {
        var types = Assembly.GetExecutingAssembly().GetExportedTypes()
            .Where(t => t.IsClass && !t.IsAbstract && t.GetInterfaces().Contains(typeof(ISet)));
        foreach (var type in types)
        {
            var name = type.Name;
            var prefix = type.GetProperty(nameof(ISet.Prefix))?.GetValue(null) as string ?? $"/api/{name}";
            var group = app.MapGroup(prefix).WithTags(name);
            type.GetMethod(nameof(ISet.Map))!.Invoke(null, [group]);
        }
        return app;
    }
    public static RouteHandlerBuilder MapGet(this IEndpointRouteBuilder routes, Delegate handler, string pattern = "")
        => routes.MapGet(pattern, handler).WithName(handler.Method.Name);
    public static RouteHandlerBuilder MapDelete(this IEndpointRouteBuilder routes, Delegate handler, string pattern)
        => routes.MapDelete(pattern, handler).WithName(handler.Method.Name);
}
public class Yarns : ISet
{
    public static void Map(RouteGroupBuilder group)
    {
        group.MapGet(List);
        group.MapDelete(Drop, "{id}");
    }
    public static Ok<string> List() => TypedResults.Ok("x");
    public static NoContent Drop(int id) => TypedResults.NoContent();
}
public class Looms : ISet
{
    public static string? Prefix => "/looms";
    public static void Map(RouteGroupBuilder group) => group.MapGet(One, "{id}");
    public static Ok<string> One(int id) => TypedResults.Ok("x");
}
public abstract class Broken : ISet
{
    public static void Map(RouteGroupBuilder group) => group.MapGet("/broken", () => "x");
}
"#,
            ),
        ]);
        assert_eq!(
            api.lines(),
            [
                "DELETE /api/Yarns/{id}",
                "GET /api/Yarns",
                "GET /looms/{id}"
            ]
        );
    }

    #[test]
    fn objects_made_from_types_and_methods_with_type_parameters() {
        let api = dotnet(&[(
            "Program.cs",
            r#"
var app = WebApplication.CreateBuilder(args).Build();
var modules = typeof(Program).Assembly.GetTypes()
    .Where(t => typeof(Module).IsAssignableFrom(t) && t != typeof(Module))
    .Select(Activator.CreateInstance)
    .Cast<Module>();
foreach (var module in modules) module.Map(app.MapGroup("/" + module.GetType().Name));
foreach (var type in typeof(Program).Assembly.GetTypes().Where(t => t.IsDefined(typeof(ToolAttribute))))
{
    typeof(Tools).GetMethod("MapTool")!.MakeGenericMethod(type).Invoke(null, new object[] { app });
}
app.Run();

public abstract class Module { public abstract void Map(IEndpointRouteBuilder routes); }
public class Shears : Module
{
    public override void Map(IEndpointRouteBuilder routes) => routes.MapPut("/sharpen", () => "x");
}
[AttributeUsage(AttributeTargets.Class)]
public class ToolAttribute : Attribute { }
[Tool] public class Awl { public static string Path => "/awl"; }
public class Rag { public static string Path => "/rag"; }
public static class Tools
{
    public static void MapTool<T>(IEndpointRouteBuilder routes) => routes.MapGet("/tools/" + typeof(T).Name, () => "x");
}
"#,
        )]);
        assert_eq!(api.lines(), ["GET /tools/Awl", "PUT /Shears/sharpen"]);
    }
}
