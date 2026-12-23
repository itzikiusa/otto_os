//! Protections switched off, and passwords in connection strings: each with a safe twin.

use super::{analyze_poly_source, PolyLang};

fn cs(src: &str, cwe: &str) -> Vec<u64> {
    let mut lines: Vec<u64> = analyze_poly_source(PolyLang::CSharp, src, None, true)
        .unwrap_or_default()
        .iter()
        .flat_map(|(_, a)| &a.detected_sinks)
        .filter(|s| s.cwe == cwe)
        .map(|s| s.line)
        .collect();
    lines.sort_unstable();
    lines.dedup();
    lines
}

#[test]
fn actions_without_the_antiforgery_check() {
    let src = |class: &str, attributes: &str, body: &str| {
        format!("using Microsoft.AspNetCore.Mvc;\n{class} {{\n  {attributes}\n  public async Task<IActionResult> Save(int id) {{ {body} return Ok(); }}\n}}")
    };
    let admin = "public class ProductController : BaseAdminController";
    let shop = "public class CheckoutController : Controller";
    let off = "[HttpPost, IgnoreAntiforgeryToken]";
    for (class, attributes, body) in [
        (admin, off, "await _store.Save(id);"),
        ("[Authorize] public class ItemsController : Controller", off, "await _store.Save(id);"),
        (shop, off, "var customer = await _context.GetCurrentCustomerAsync(); await _store.Save(customer, id);"),
        (shop, "[Authorize] [HttpDelete] [IgnoreAntiforgeryToken]", "await _store.Delete(id);"),
    ] {
        assert_eq!(cs(&src(class, attributes, body), "CWE-352"), [3], "{class} {body}");
    }
    for (class, attributes, body) in [
        (admin, "[HttpPost]", "await _store.Save(id);"),
        (admin, "[HttpGet, IgnoreAntiforgeryToken]", "return View();"),
        (
            admin,
            "[AllowAnonymous] [HttpPost, IgnoreAntiforgeryToken]",
            "await _store.Save(id);",
        ),
        (shop, off, "await _store.Count(id);"),
        (
            admin,
            off,
            "if (!Verify(Request.Headers[\"X-Signature\"])) return Unauthorized();",
        ),
        (
            "[ApiController] [Authorize] public class ItemsController : ControllerBase",
            off,
            "await _store.Save(id);",
        ),
    ] {
        assert!(
            cs(&src(class, attributes, body), "CWE-352").is_empty(),
            "{class} {attributes} {body}"
        );
    }
}

#[test]
fn passwords_in_connection_strings() {
    let setup = |text: &str| {
        format!("class ShopContext {{ void Configure(Options options) {{ options.UseSqlServer({text}); }} }}")
    };
    for text in [
        r#""Server=localhost;Database=Shop;User Id=sa;Password=Str0ngOne""#,
        r#"@"Host=db;Database=shop;Username=shop;Password=tr0ub4dor;""#,
    ] {
        assert_eq!(cs(&setup(text), "CWE-798"), [1], "{text}");
    }
    for text in [
        r#""Server=localhost;Database=Shop;Trusted_Connection=True""#,
        r#""Server=localhost;Database=Shop;User Id=sa;Password=""#,
        r#""Server=localhost;Database=Shop;User Id=sa;Password={0}""#,
        r#""Server=localhost;Database=Shop;User Id=sa;Password=<your password>""#,
        r#"$"Server=localhost;Database=Shop;User Id=sa;Password={password}""#,
        r#""Use --dsn=Server=localhost;Database=Shop;User Id=sa;Password=Str0ngOne to connect""#,
        r#"Configuration["Shop"]"#,
    ] {
        assert!(cs(&setup(text), "CWE-798").is_empty(), "{text}");
    }
    let constant = |text: &str| {
        format!("class ShopContext {{\n  const string Dsn = {text};\n  void Configure(Options options) {{ options.UseSqlServer(Dsn); }}\n}}")
    };
    let secret = r#""Server=localhost;Database=Shop;User Id=sa;Password=Str0ngOne""#;
    assert_eq!(cs(&constant(secret), "CWE-798"), [2]);
    let local = r#""Server=localhost;Database=Shop;Trusted_Connection=True""#;
    assert!(cs(&constant(local), "CWE-798").is_empty());
}

#[test]
fn certificate_checks_that_always_agree() {
    let method =
        |body: &str| format!("class Mailer {{ void Connect(Options options) {{ {body} }} }}");
    for body in [
        "client.ServerCertificateValidationCallback = (s, c, h, e) => true;",
        "client.ServerCertificateValidationCallback = (s, c, h, e) => { return true; };",
        "ServicePointManager.ServerCertificateValidationCallback = delegate { return true; };",
        "var handler = new HttpClientHandler { ServerCertificateCustomValidationCallback = (m, c, h, e) => true };",
        "handler.ServerCertificateCustomValidationCallback = HttpClientHandler.DangerousAcceptAnyServerCertificateValidator;",
        "if (options.UseTls) { client.ServerCertificateValidationCallback = (s, c, h, e) => true; }",
    ] {
        assert_eq!(cs(&method(body), "CWE-295"), [1], "{body}");
    }
    for body in [
        "client.ServerCertificateValidationCallback = (s, c, h, e) => e == SslPolicyErrors.None;",
        "client.ServerCertificateValidationCallback = (s, c, h, e) => { if (e != 0) { return false; } return true; };",
        "client.ServerCertificateValidationCallback = null;",
        "if (options.IgnoreCertificateErrors) { client.ServerCertificateValidationCallback = (s, c, h, e) => true; }",
        "if (!options.SkipVerify) { return; } client.ServerCertificateValidationCallback = (s, c, h, e) => true;",
        "if (_env.IsDevelopment()) client.ServerCertificateValidationCallback = (s, c, h, e) => true;",
    ] {
        assert!(cs(&method(body), "CWE-295").is_empty(), "{body}");
    }
    // Outside a method.
    let constructor = |test: &str| {
        format!("class Mailer {{ public Mailer(Options options) {{ if ({test}) {{ _client.ServerCertificateValidationCallback = (s, c, h, e) => true; }} }} }}")
    };
    assert_eq!(cs(&constructor("options.UseTls"), "CWE-295"), [1]);
    assert!(cs(&constructor("options.AcceptAnyCertificate"), "CWE-295").is_empty());
}

#[test]
fn every_origin_with_cookies() {
    let setup = |rule: &str| {
        format!("class Startup {{ void Configure(IApplicationBuilder app) {{ app.UseCors(p => p{rule}); }} }}")
    };
    for rule in [
        ".SetIsOriginAllowed(origin => true).AllowAnyMethod().AllowCredentials()",
        ".AllowCredentials().SetIsOriginAllowed(_ => true)",
    ] {
        assert_eq!(cs(&setup(rule), "CWE-942"), [1], "{rule}");
    }
    for rule in [
        ".SetIsOriginAllowed(origin => true).AllowAnyMethod()",
        ".SetIsOriginAllowed(origin => IsKnown(origin)).AllowCredentials()",
        ".WithOrigins(\"https://shop.example\").AllowCredentials()",
    ] {
        assert!(cs(&setup(rule), "CWE-942").is_empty(), "{rule}");
    }
}
