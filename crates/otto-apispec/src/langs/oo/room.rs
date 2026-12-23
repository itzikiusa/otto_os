//! Room on the stack.

#[cfg(test)]
mod tests {
    use crate::langs::oo::testing::*;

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
            ["GET /crates/apples", "GET /crates/closed", "GET /crates/plain"]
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
        assert_eq!(fields("Crate_Apple_string"), ["id", "lid", "load"]);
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
        assert_eq!(keys("Page_int"), ["first", "last", "total"]);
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
    const DEEP: usize = 60_000;

    fn nested(open: &str, inner: &str, close: &str) -> String {
        format!("{}{inner}{}", open.repeat(DEEP), close.repeat(DEEP))
    }

    #[test]
    fn deep_code_in_csharp() {
        for value in [
            nested("(", "1", ")"),
            nested("Wrap(", "1", ")"),
            format!("\"a\"{}", " + \"a\"".repeat(DEEP)),
            format!("start{}", ".Next()".repeat(DEEP)),
            format!("(List<{}>)null", nested("List<", "int", ">")),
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
        assert_eq!((api.lines(), api.needs()), (vec!["GET /a".to_owned()], vec!["A.cs:4".to_owned()]));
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
            assert_eq!((api.lines(), api.needs()), (vec!["GET /a".to_owned()], vec!["A.java:5".to_owned()]));
            let text = format!(
                "import org.springframework.web.bind.annotation.*\n@RestController\nclass A {{\n@GetMapping(\"/a\") fun one(): Any {{\nval x = {value}\nreturn x }} }}\n"
            );
            let api = java(&[("A.kt", &text)]);
            assert_eq!((api.lines(), api.needs()), (vec!["GET /a".to_owned()], vec!["A.kt:5".to_owned()]));
        }
        let text = format!(
            "import org.springframework.web.bind.annotation.*\n@RestController\nclass A {{\n@GetMapping(\"/a\") fun one() = 1 }}\nval x = {}\n",
            nested("\"${", "1", "}\"")
        );
        assert!(!java(&[("A.kt", &text)]).needs().is_empty());
    }

    #[test]
    fn deep_code_in_fsharp() {
        for value in [
            nested("(", "1", ")"),
            nested("[", "1", "]"),
            nested("fun a -> ", "1", ""),
            format!("1{}", " + 1".repeat(DEEP)),
            format!("start{}", ".Next()".repeat(DEEP)),
            format!("start{}", " |> next".repeat(DEEP)),
        ] {
            let text = format!(
                "module A\nopen Giraffe\nlet app = route \"/a\" >=> text \"x\"\nlet deep = {value}\n"
            );
            let api = dotnet(&[("A.fs", &text)]);
            assert_eq!((api.lines(), api.needs()), (vec!["GET /a".to_owned()], vec!["A.fs:4".to_owned()]));
        }
        let text = format!("module A\nlet deep : {} = 1\n", format!("int{}", " list".repeat(DEEP)));
        assert_eq!(dotnet(&[("A.fs", &text)]).needs(), ["A.fs:2"]);
    }

    /// A value that grows with every line that runs.
    #[test]
    fn long_chains_of_values() {
        for step in ["x = x.Next();", "x = new List<object> { x };", "if (y) x = 1;", "f = () => g(f);"] {
            let text = format!(
                "var app = WebApplication.Create();\napp.MapGet(\"/a\", () => \"x\");\nvar x = Vendor.Start();\nFunc<object> f = null;\n{}\napp.Run();\n",
                step.repeat(20_000)
            );
            let api = dotnet(&[("Program.cs", &text)]);
            assert_eq!(api.lines(), ["GET /a"], "{step}");
        }
    }
}
