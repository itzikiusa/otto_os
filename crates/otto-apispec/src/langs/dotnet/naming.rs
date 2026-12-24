//! How a .NET program writes the names of its JSON properties.

use crate::langs::oo::ir::*;
use crate::langs::oo::program::Program;
use crate::langs::oo::text::{camel, kebab, snake};

pub(crate) type Naming = fn(&str) -> String;

/// The policy the program sets for its answers, or that of its framework.
pub(crate) fn naming(prog: &Program) -> Naming {
    let mut stated = None;
    let mut look = |e: &Expr| {
        if let Ex::Assign(to, _, value) = &*e.ex {
            if is_policy(to) {
                stated = policy(value).or(stated);
            }
        }
    };
    for unit in &prog.units {
        visit(&unit.stmts, &mut look);
        for func in &unit.funcs {
            visit(func.body.as_deref().unwrap_or_default(), &mut look);
        }
        for class in &unit.classes {
            visit_class(class, &mut look);
        }
    }
    stated.unwrap_or_else(|| usual(prog))
}

/// `options.JsonSerializerOptions.PropertyNamingPolicy` and the
/// `ContractResolver` of Newtonsoft's settings. Options made for one call only
/// say nothing of the answers.
fn is_policy(to: &Expr) -> bool {
    let Some(name) = to.tail() else { return false };
    let Ex::Member(on, _) = &*to.ex else {
        return false;
    };
    match name {
        "PropertyNamingPolicy" => matches!(
            on.tail(),
            Some("JsonSerializerOptions" | "SerializerOptions" | "Options")
        ),
        "ContractResolver" => on
            .tail()
            .is_some_and(|n| n.to_lowercase().contains("settings")),
        _ => false,
    }
}

fn policy(value: &Expr) -> Option<Naming> {
    if matches!(&*value.ex, Ex::Null) {
        return Some(str::to_owned);
    }
    let mut names: Vec<String> = Vec::new();
    visit_expr(value, &mut |e| match &*e.ex {
        Ex::New(n) => names.push(n.ty.simple().to_owned()),
        Ex::Name(n) | Ex::Member(_, n) => names.push(n.clone()),
        _ => {}
    });
    let has = |word: &str| names.iter().any(|n| n.contains(word));
    if has("Snake") {
        Some(snake)
    } else if has("Kebab") {
        Some(kebab)
    } else if has("Camel") {
        Some(camel)
    } else if has("DefaultContractResolver") {
        Some(str::to_owned)
    } else {
        None
    }
}

/// ASP.NET Core and most others write camel case. Web API 2 and Falco leave the
/// names as they are declared.
fn usual(prog: &Program) -> Naming {
    let uses = |package: &str| prog.units.iter().any(|u| u.imports_from(package));
    let old = uses("System.Web.Http") && !uses("Microsoft.AspNetCore");
    if old || uses("Falco") {
        str::to_owned
    } else {
        camel
    }
}

#[cfg(test)]
mod tests {
    use crate::langs::oo::testing::*;

    const MODEL: &str = "namespace S;
public record Crate(int CrateNo, string OwnerName);
";

    fn names(files: &[(&str, &str)]) -> Vec<String> {
        let mut all = vec![("Crate.cs", MODEL)];
        all.extend(files);
        let api = dotnet(&all);
        let schema = api.schema("Crate");
        schema["properties"]
            .as_object()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default()
    }

    #[test]
    fn names_follow_the_policy_of_the_program() {
        let app = |set: &str| {
            format!(
                "using Microsoft.AspNetCore.Builder;
var builder = WebApplication.CreateBuilder(args);
{set}
var app = builder.Build();
app.MapGet(\"/crate\", () => new S.Crate(1, \"a\"));
app.Run();
"
            )
        };
        for (set, want) in [
            ("", ["crateNo", "ownerName"]),
            (
                "builder.Services.ConfigureHttpJsonOptions(o => { o.SerializerOptions.PropertyNamingPolicy = null; });",
                ["CrateNo", "OwnerName"],
            ),
            (
                "builder.Services.ConfigureHttpJsonOptions(o => o.SerializerOptions.PropertyNamingPolicy = JsonNamingPolicy.SnakeCaseLower);",
                ["crate_no", "owner_name"],
            ),
            (
                "var own = new JsonSerializerOptions { PropertyNamingPolicy = null };",
                ["crateNo", "ownerName"],
            ),
        ] {
            assert_eq!(names(&[("Program.cs", &app(set))]), want, "{set}");
        }
    }

    #[test]
    fn web_api_two_keeps_the_names() {
        let controller = "using System.Web.Http;
namespace S;
public class CratesController : ApiController {
    [HttpGet, Route(\"crates/first\")]
    public Crate First() => new Crate(1, \"a\");
}
";
        let files = [("CratesController.cs", controller)];
        assert_eq!(names(&files), ["CrateNo", "OwnerName"]);
    }
}
