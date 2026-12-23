//! Room on the stack.
//!
//! Syntax trees, types and calls are followed by functions that call themselves.
//! Running out of stack cannot be caught: it ends the whole process. So every way
//! through the reader that leads back to itself asks here whether to go on. What
//! lies deeper stays unknown and is listed as something to look at.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use super::eval::let_all_go;
use super::ir::Class;
use crate::langs::script::{on_large_stack, out_of_stack};
use crate::langs::Found;
use crate::NeedsLook;

/// Levels of source code, and of the expressions made from it, that are read.
pub(super) const MAX_LEVELS: u32 = 2000;
/// Lists of lists a type is written as without brackets around them.
pub(super) const MAX_WRAPS: usize = 32;
const TOO_DEEP: &str = "The code is nested too deep here to be followed any further.";
const TOO_LONG: &str = "What this code does takes too many steps to be followed to its end.";
const NO_END: &str = "This class leads back to itself, so what it stands for has no end.";

thread_local! {
    /// The file whose syntax tree is being read, or whose code is being run.
    static FILE: RefCell<String> = const { RefCell::new(String::new()) };
    static LINE: Cell<u32> = const { Cell::new(1) };
    /// The classes that are being taken apart, the outermost first.
    static INSIDE: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static LEVEL: Cell<u32> = const { Cell::new(0) };
    /// The first line in each file where the reading went no deeper, with why.
    static CUT: RefCell<BTreeMap<(String, &'static str), u32>> = const { RefCell::new(BTreeMap::new()) };
}

/// Run a reader on a thread with room for deep recursion, and list where even
/// that was not enough.
pub(crate) fn with_room(work: impl FnOnce() -> Found + Send) -> Found {
    on_large_stack(|| {
        let mut found = work();
        let_all_go();
        for ((file, reason), line) in CUT.take() {
            found.truncated = true;
            found.needs_look.push(NeedsLook {
                file,
                line,
                text: String::new(),
                reason: reason.to_owned(),
            });
        }
        found
    })
}

/// The syntax tree of this file is read next.
pub(super) fn reading(file: &str) {
    at(file, 1);
}

/// The code at this place is run or read next.
pub(crate) fn at(file: &str, line: u32) {
    FILE.with_borrow_mut(|now| {
        if now != file {
            file.clone_into(now);
        }
    });
    LINE.set(line);
}

/// Something at this place was left out because it is nested too deep.
pub(crate) fn cut_in(file: &str, line: u32) {
    note(file, line, TOO_DEEP);
}

/// The code that starts at this place runs on for too long.
pub(super) fn too_long(file: &str, line: u32) {
    note(file, line, TOO_LONG);
}

fn note(file: &str, line: u32, reason: &'static str) {
    CUT.with_borrow_mut(|cut| {
        let first = cut.entry((file.to_owned(), reason)).or_insert(line);
        *first = line.min(*first);
    });
}

/// The same, in the file that is being read.
pub(super) fn cut(line: u32) {
    let file = FILE.with_borrow(Clone::clone);
    cut_in(&file, line);
}

/// Whether to go no deeper, said once for a file.
pub(crate) fn too_deep(file: &str, line: u32) -> bool {
    let low = out_of_stack();
    if low {
        cut_in(file, line);
    }
    low
}

/// The same for functions that know no place: said for the code that is run.
pub(crate) fn spent() -> bool {
    let low = out_of_stack();
    if low {
        cut(LINE.get());
    }
    low
}

/// A class whose fields are followed into the classes they hold. It ends when
/// this is dropped.
pub(crate) struct Inside(());

impl Inside {
    /// None when this class is already being followed further out.
    pub fn enter(class: &Class) -> Option<Self> {
        if INSIDE.with_borrow(|all| all.contains(&class.fq)) {
            note(&class.file, class.line, NO_END);
            return None;
        }
        if too_deep(&class.file, class.line) {
            return None;
        }
        INSIDE.with_borrow_mut(|all| all.push(class.fq.clone()));
        Some(Self(()))
    }
}

impl Drop for Inside {
    fn drop(&mut self) {
        INSIDE.with_borrow_mut(Vec::pop);
    }
}

/// One level further into the code. It ends when this is dropped.
pub(super) struct Level(());

impl Level {
    /// None when the code is nested too deep to be read any further.
    pub fn enter(line: u32) -> Option<Self> {
        if LEVEL.get() >= MAX_LEVELS || out_of_stack() {
            cut(line);
            return None;
        }
        LEVEL.set(LEVEL.get() + 1);
        Some(Self(()))
    }
}

impl Drop for Level {
    fn drop(&mut self) {
        LEVEL.set(LEVEL.get().saturating_sub(1));
    }
}

#[cfg(test)]
mod tests {
    use crate::langs::oo::testing::*;

    /// Whether something was listed because it leads back to itself.
    fn endless(api: &Api) -> bool {
        let all = &api.found.needs_look;
        all.iter().any(|n| n.reason == super::NO_END)
    }

    #[test]
    fn parameters_of_classes_that_hold_themselves() {
        let api = java(&[(
            "src/main/java/a/Nests.java",
            r#"
package a;
import jakarta.ws.rs.*;
class Twig { @QueryParam("leaf") String leaf; @BeanParam Branch branch; }
class Branch { @QueryParam("bark") String bark; @BeanParam Twig twig; }
@Path("/nests")
public class Nests {
    @GET public String all(@BeanParam Twig twig) { return "x"; }
}
"#,
        )]);
        assert_eq!(params(api.op("GET /nests")).len(), 2);
        assert!(endless(&api), "{:?}", api.needs());

        let api = java(&[(
            "src/main/java/a/Nests.java",
            r#"
package a;
import io.micronaut.http.annotation.*;
@io.micronaut.core.annotation.Introspected
class Twig { @QueryValue String leaf; @RequestBean Twig twig; }
@Controller("/nests")
public class Nests {
    @Get String all(@RequestBean Twig twig) { return "x"; }
}
"#,
        )]);
        assert_eq!(params(api.op("GET /nests")).len(), 1);
        assert!(endless(&api), "{:?}", api.needs());

        let api = dotnet(&[(
            "Program.cs",
            r#"
var app = WebApplication.CreateBuilder(args).Build();
app.MapGet("/nests", ([AsParameters] Twig twig) => "x");
app.Run();
public class Twig { public string Leaf { get; set; } [AsParameters] public Twig Inner { get; set; } }
"#,
        )]);
        assert_eq!(params(api.op("GET /nests")).len(), 1);
        assert!(endless(&api), "{:?}", api.needs());
    }

    #[test]
    fn a_resource_inside_itself_has_no_path() {
        let api = java(&[(
            "src/main/kotlin/a/Main.kt",
            r#"
package a
import io.ktor.resources.*
import io.ktor.server.application.*
import io.ktor.server.engine.*
import io.ktor.server.netty.*
import io.ktor.server.resources.*
import io.ktor.server.response.*
import io.ktor.server.routing.*

@Resource("/nests") class Nests(val parent: Nests)

fun main() {
    embeddedServer(Netty, port = 8080) {
        install(Resources)
        routing { get<Nests> { call.respondText("x") } }
    }.start(wait = true)
}
"#,
        )]);
        assert!(api.lines().is_empty(), "{:?}", api.lines());
        assert!(endless(&api), "{:?}", api.needs());
    }

    #[test]
    fn a_function_of_routes_that_uses_itself_comes_to_an_end() {
        let api = dotnet(&[(
            "src/Program.fs",
            r#"open Microsoft.AspNetCore.Builder
open Giraffe
let rec webApp : HttpHandler =
    fun next ctx -> choose [ route "/nests" >=> text "x"; subRoute "/more" webApp ] next ctx
let builder = WebApplication.CreateBuilder()
let app = builder.Build()
app.UseGiraffe webApp
app.Run()
"#,
        )]);
        assert!(
            api.lines().contains(&"ANY /nests".to_owned()),
            "{:?}",
            api.lines()
        );
        assert!(api.found.truncated, "{:?}", api.needs());
    }

    #[test]
    fn a_router_at_very_many_places() {
        // Each function hands two groups on to the next one: 2048 paths.
        let mut code = String::from("var app = WebApplication.CreateBuilder(args).Build();\n");
        code.push_str("static void L0(RouteGroupBuilder g) { g.MapGet(\"/end\", () => \"x\"); }\n");
        for i in 1..12 {
            let below = i - 1;
            code.push_str(&format!(
                "static void L{i}(RouteGroupBuilder g) {{ L{below}(g.MapGroup(\"/a\")); L{below}(g.MapGroup(\"/b\")); }}\n"
            ));
        }
        code.push_str("L11(app.MapGroup(\"/top\"));\napp.Run();\n");
        let api = dotnet(&[("Program.cs", &code)]);
        assert!(!api.lines().is_empty());
        assert!(
            api.lines().len() == 2048 || !api.needs().is_empty(),
            "{} {:?}",
            api.lines().len(),
            api.needs()
        );
    }

    /// Two classes that differ only in their number of type parameters.
    const CRATES: &str = r#"namespace Depot.Model;
public class Crate { public int Id { get; set; } public Crate() {} }
public class Crate<T> : Crate { public T Load { get; set; } public Crate(T load) { Load = load; } }
public class Crate<T, U> : Crate<T> { public U Lid { get; set; } public Crate(T load, U lid) : base(load) { Lid = lid; } }
public class Apple { public string Sort { get; set; } }
"#;

    #[test]
    fn classes_that_differ_in_their_type_parameters() {
        let api = dotnet(&[
            ("Model/Crate.cs", CRATES),
            (
                "Web/CratesController.cs",
                r#"using Depot.Model;
namespace Depot.Web;
[ApiController]
[Route("crates")]
public class CratesController : ControllerBase
{
    [HttpGet("plain")]
    public Crate Plain() => new Crate();
    [HttpGet("apples")]
    public Crate<Apple> Apples() => new Crate<Apple>(new Apple());
    [HttpGet("closed")]
    public Crate<Apple, string> Closed() => new Crate<Apple, string>(new Apple(), "lid");
}
"#,
            ),
        ]);
        assert_eq!(
            api.lines(),
            [
                "GET /crates/apples",
                "GET /crates/closed",
                "GET /crates/plain"
            ]
        );
        let fields = |name: &str| -> Vec<String> {
            let schema = &api.found.components.schemas[name];
            schema["properties"]
                .as_object()
                .map(|p| p.keys().cloned().collect())
                .unwrap_or_default()
        };
        assert_eq!(fields("Crate"), ["id"]);
        assert_eq!(fields("Crate_Apple"), ["id", "load"]);
        assert_eq!(fields("Crate_Apple_string"), ["id", "load", "lid"]);
        assert!(api.needs().is_empty(), "{:?}", api.needs());
    }

    #[test]
    fn partial_classes_with_type_parameters_stay_apart() {
        let api = dotnet(&[
            (
                "A.cs",
                "namespace N;\npublic partial class Page { public int Total { get; set; } }\npublic partial class Page<T> : Page { public T First { get; set; } }\n",
            ),
            (
                "B.cs",
                "namespace N;\npublic partial class Page<T> { public T Last { get; set; } }\n",
            ),
            (
                "C.cs",
                r#"namespace N;
[ApiController]
[Route("pages")]
public class PagesController : ControllerBase
{
    [HttpGet] public Page<int> One() => new Page<int>();
    [HttpGet("bare")] public Page Bare() => new Page();
}
"#,
            ),
        ]);
        let keys = |name: &str| -> Vec<String> {
            let schema = &api.found.components.schemas[name];
            let map = schema["properties"].as_object().expect("properties");
            map.keys().cloned().collect()
        };
        assert_eq!(keys("Page"), ["total"]);
        assert_eq!(keys("Page_int"), ["total", "first", "last"]);
    }

    #[test]
    fn a_class_named_like_its_parent_from_a_library() {
        let api = dotnet(&[(
            "Hub.cs",
            r#"namespace Depot;
public class Courier : Vendor.Post.Courier { public Courier() : base("x") {} }
[ApiController]
[Route("hub")]
public class HubController : ControllerBase
{
    private readonly Courier _courier = new Courier();
    [HttpGet] public string Name() => _courier.ToString();
}
"#,
        )]);
        assert_eq!(api.lines(), ["GET /hub"]);
        let api = java(&[(
            "src/Courier.java",
            r#"package depot;
import org.springframework.web.bind.annotation.*;
class Courier extends vendor.post.Courier { Courier() { super("x"); } }
@RestController
class HubController {
    private final Courier courier = new Courier();
    @GetMapping("/hub") public String name() { return courier.toString(); }
}
"#,
        )]);
        assert_eq!(api.lines(), ["GET /hub"]);
    }

    #[test]
    fn classes_that_are_their_own_ancestors() {
        let api = dotnet(&[(
            "Loop.cs",
            r#"namespace N;
public class Egg : Hen { public Egg() {} }
public class Hen : Egg { public Hen() {} }
[ApiController]
[Route("eggs")]
public class EggsController : ControllerBase
{
    private readonly Egg _egg = new Egg();
    [HttpGet] public Egg One() => new Hen();
}
"#,
        )]);
        assert_eq!(api.lines(), ["GET /eggs"]);
    }

    #[test]
    fn a_type_that_grows_inside_itself() {
        let api = java(&[(
            "src/Nest.java",
            r#"package n;
import java.util.List;
import org.springframework.web.bind.annotation.*;
class Nest<T> { public T item; public Nest<List<T>> inner; }
@RestController
class NestController {
    @GetMapping("/nest") public Nest<String> one() { return null; }
}
"#,
        )]);
        assert_eq!(api.lines(), ["GET /nest"]);
        assert_eq!(api.needs(), ["src/Nest.java:4"]);
        let api = java(&[(
            "src/Id.kt",
            r#"package n
import org.springframework.web.bind.annotation.*
@JvmInline value class Left(val of: Right)
@JvmInline value class Right(val of: Left)
@RestController
class IdController {
    @GetMapping("/id") fun one(): Left? = null
}
"#,
        )]);
        assert_eq!(api.lines(), ["GET /id"]);
        assert_eq!(api.needs().len(), 1);
    }

    /// Code nested so deep that following it would need more stack than there is.
    const DEEP: usize = 8_000;

    fn nested(open: &str, inner: &str, close: &str) -> String {
        format!("{}{inner}{}", open.repeat(DEEP), close.repeat(DEEP))
    }

    #[test]
    fn deep_code_in_csharp() {
        for value in [
            nested("(", "1", ")"),
            nested("Wrap(", "1", ")"),
            format!("\"a\"{}", " + \"a\"".repeat(DEEP)),
            // The grammar itself looks ahead from every one of these to the end.
            format!("start{}", ".Next()".repeat(DEEP / 4)),
            format!(
                "(List<{0}int{1}>)null",
                "List<".repeat(DEEP / 4),
                ">".repeat(DEEP / 4)
            ),
        ] {
            let text = format!(
                "[ApiController]\n[Route(\"a\")]\npublic class AController : ControllerBase {{\n[HttpGet] public string One() => \"x\";\n[HttpPost]\npublic object Two() {{ var x = {value}; return x; }} }}\n"
            );
            let api = dotnet(&[("A.cs", &text)]);
            assert_eq!(api.lines(), ["GET /a", "POST /a"]);
            assert_eq!(api.needs(), ["A.cs:6"]);
        }
        let blocks = nested("{", "", "}");
        let text = format!(
            "[ApiController]\n[Route(\"a\")]\npublic class AController : ControllerBase {{\n[HttpGet] public void One() {blocks}\n}}\n"
        );
        let api = dotnet(&[("A.cs", &text)]);
        assert_eq!(
            (api.lines(), api.needs()),
            (vec!["GET /a".to_owned()], vec!["A.cs:4".to_owned()])
        );
    }

    #[test]
    fn deep_code_in_java_and_kotlin() {
        for value in [
            nested("(", "1", ")"),
            nested("wrap(", "1", ")"),
            format!("\"a\"{}", " + \"a\"".repeat(DEEP)),
            format!("start{}", ".next()".repeat(DEEP)),
        ] {
            let text = format!(
                "import org.springframework.web.bind.annotation.*;\n@RestController\nclass A {{\n@GetMapping(\"/a\") public Object one() {{\nvar x = {value}; return x; }} }}\n"
            );
            let api = java(&[("A.java", &text)]);
            assert_eq!(
                (api.lines(), api.needs()),
                (vec!["GET /a".to_owned()], vec!["A.java:5".to_owned()])
            );
            let text = format!(
                "import org.springframework.web.bind.annotation.*\n@RestController\nclass A {{\n@GetMapping(\"/a\") fun one(): Any {{\nval x = {value}\nreturn x }} }}\n"
            );
            let api = java(&[("A.kt", &text)]);
            assert_eq!(
                (api.lines(), api.needs()),
                (vec!["GET /a".to_owned()], vec!["A.kt:5".to_owned()])
            );
        }
        let text = format!(
            "import org.springframework.web.bind.annotation.*\n@RestController\nclass A {{\n@GetMapping(\"/a\") fun one() = 1 }}\nval x = {}\n",
            nested("\"${", "1", "}\"")
        );
        assert!(!java(&[("A.kt", &text)]).needs().is_empty());
    }

    #[test]
    fn deep_code_in_fsharp() {
        let program = "module Program\nopen Giraffe\nlet routes = GET >=> route \"/a\" >=> text \"x\"\n[<EntryPoint>]\nlet main args =\n    let app = WebApplication.CreateBuilder(args).Build()\n    app.UseGiraffe(routes)\n    app.Run()\n    0\n";
        for value in [
            nested("(", "1", ")"),
            nested("[", "1", "]"),
            nested("fun a -> ", "1", ""),
            format!("1{}", " + 1".repeat(DEEP)),
            format!("start{}", ".Next()".repeat(DEEP)),
            format!("start{}", " |> next".repeat(DEEP)),
        ] {
            let deep = format!("module A\nlet deep = {value}\n");
            let api = dotnet(&[("A.fs", &deep), ("Program.fs", program)]);
            assert_eq!(
                (api.lines(), api.needs()),
                (vec!["GET /a".to_owned()], vec!["A.fs:2".to_owned()])
            );
        }
        let lists = " list".repeat(DEEP);
        let text = format!("module A\nlet deep : int{lists} = 1\n");
        assert_eq!(dotnet(&[("A.fs", &text)]).needs(), ["A.fs:2"]);
    }

    /// A value that grows with every line that runs.
    #[test]
    fn long_chains_of_values() {
        for step in [
            "x = x.Next();",
            "x = new List<object> { x };",
            "if (y) x = 1;",
            "f = () => g(f);",
        ] {
            let text = format!(
                "var app = WebApplication.Create();\napp.MapGet(\"/a\", () => \"x\");\nvar x = Vendor.Start();\nFunc<object> f = null;\n{}\napp.Run();\n",
                step.repeat(20_000)
            );
            let api = dotnet(&[("Program.cs", &text)]);
            assert_eq!(api.lines(), ["GET /a"], "{step}");
        }
    }
}
