//! Log forging and passwords in the source: each unsafe case has a safe twin beside it.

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

/// Lines with log forging in the body of a controller action. The body starts at line 1.
fn action(params: &str, body: &str) -> Vec<u64> {
    let src = format!(
        "public class ItemsController : ControllerBase {{ private readonly ILogger<ItemsController> _logger; private readonly HttpClient _http; private readonly ICatalogApi _catalog; private readonly ICatalogStore _store; [HttpPost] public async Task<IActionResult> Save({params}) {{ {body} return Ok(); }} }}"
    );
    cs(&src, "CWE-117")
}

/// Lines with a written password in the body of a method.
fn setup(body: &str) -> Vec<u64> {
    let src = format!(
        "public class Setup {{ private readonly UserManager<User> _userManager; private const string Initial = \"Welcome#2024\"; public async Task Run(User user, string given) {{ {body} }} }}"
    );
    cs(&src, "CWE-798")
}

/// Lines with a written password in the seed data of a user table.
fn seeded(fields: &str) -> Vec<u64> {
    let src = format!(
        "public class Db : DbContext {{ protected override void OnModelCreating(ModelBuilder builder) {{ builder.Entity<User>().HasData(new User {{ Id = 1, {fields} }}); }} }}"
    );
    cs(&src, "CWE-798")
}

#[test]
fn request_text_in_a_log() {
    for (params, body) in [
        (
            "string name",
            r#"_logger.LogInformation("Saved {Name}", name);"#,
        ),
        ("string name", r#"_logger.LogWarning($"Saved {name}");"#),
        ("string name", r#"_logger.LogError("Saved " + name);"#),
        (
            "string name",
            r#"_logger?.LogDebug("Saved {Name}", name.Trim());"#,
        ),
        (
            "string name",
            r#"_logger.Log(LogLevel.Information, "Saved {Name}", name);"#,
        ),
        (
            "string name",
            r#"var text = string.Format("Saved {0}", name); _logger.LogInformation(text);"#,
        ),
        (
            "",
            r#"_logger.LogInformation("Page {P}", Request.Query["page"]);"#,
        ),
        (
            "[FromBody] ItemDto dto",
            r#"_logger.LogInformation("Saved {Title}", dto.Title);"#,
        ),
        (
            "[FromBody] ItemDto dto",
            r#"_logger.LogInformation("Saved {Title}", dto?.Title);"#,
        ),
        (
            "IFormFile file",
            r#"_logger.LogInformation("Got {File}", file.FileName);"#,
        ),
    ] {
        assert_eq!(action(params, body), [1], "{params}: {body}");
    }
}

#[test]
fn values_without_line_breaks_in_a_log() {
    for (params, body) in [
        ("int id", r#"_logger.LogInformation("Saved {Id}", id);"#),
        ("Guid id", r#"_logger.LogInformation($"Saved {id}");"#),
        ("bool all", r#"_logger.LogInformation("All {All}", all);"#),
        (
            "DateTime day",
            r#"_logger.LogInformation("Day {Day}", day);"#,
        ),
        (
            "Uri address",
            r#"_logger.LogInformation("At {Uri}", address);"#,
        ),
        ("string name", r#"_logger.LogInformation("Saved");"#),
        (
            "string name",
            r#"_logger.LogInformation("Saved {Length}", name.Length);"#,
        ),
        (
            "[FromBody] ItemDto dto",
            r#"_logger.LogInformation("Saved {Item}", dto);"#,
        ),
        (
            "[FromBody] ItemDto dto",
            r#"_logger.LogInformation("Saved {Id}", dto.Id);"#,
        ),
        (
            "[FromBody] ItemDto dto",
            r#"_logger.LogInformation("At {Uri}", dto.HomeUri);"#,
        ),
        ("", r#"_logger.LogInformation("At {Path}", Request.Path);"#),
        (
            "",
            r#"_logger.LogInformation("Agent {A}", Request.Headers["User-Agent"].ToString());"#,
        ),
        (
            "[FromHeader] string agent",
            r#"_logger.LogInformation("Agent {A}", agent);"#,
        ),
        (
            "string name",
            r#"if (int.TryParse(name, out var n)) _logger.LogInformation("Saved {Id}", name);"#,
        ),
        (
            "string name",
            r#"try { Load(name); } catch (Exception e) { _logger.LogError(e, "Failed"); }"#,
        ),
    ] {
        assert!(action(params, body).is_empty(), "{params}: {body}");
    }
}

#[test]
fn cleaned_text_in_a_log() {
    for body in [
        r#"_logger.LogInformation("Saved {Name}", name.Replace("\n", "").Replace("\r", ""));"#,
        r#"var clean = name.Replace(Environment.NewLine, " "); _logger.LogInformation("Saved {Name}", clean);"#,
        r#"_logger.LogInformation("Saved {Name}", Regex.Replace(name, @"[\r\n]", ""));"#,
        r#"_logger.LogInformation("Saved {Name}", name.Sanitize());"#,
        r#"_logger.LogInformation("Saved {Name}", LogText.Clean(name));"#,
        r#"_logger.LogInformation("Saved {Name}", HttpUtility.HtmlEncode(name));"#,
        r#"_logger.LogInformation("Saved {Name}", WebUtility.UrlEncode(name));"#,
        r#"_logger.LogInformation("Saved {Name}", JsonSerializer.Serialize(name));"#,
        r#"name = "fixed"; _logger.LogInformation("Saved {Name}", name);"#,
    ] {
        assert!(action("string name", body).is_empty(), "{body}");
    }
    // Another replacement keeps the line breaks.
    let body = r#"_logger.LogInformation("Saved {Name}", name.Replace("a", "b"));"#;
    assert_eq!(action("string name", body), [1]);
}

#[test]
fn one_finding_for_a_log_call() {
    let body = "_logger.LogInformation(\"Saved {A} {B}\",\n name,\n title);";
    assert_eq!(action("string name, string title", body), [1]);
}

#[test]
fn answers_of_another_server_in_a_log() {
    for body in [
        r#"var text = await _http.GetStringAsync(_url); _logger.LogInformation(text);"#,
        r#"var answer = await _http.GetAsync(_url); var text = await answer.Content.ReadAsStringAsync(); _logger.LogError("Got {Text}", text);"#,
        r#"var item = await _http.GetFromJsonAsync<Item>(_url); _logger.LogInformation($"Got {item.Title}");"#,
        r#"var text = await _http.GetStringAsync(_url); var item = JsonSerializer.Deserialize<Item>(text); _logger.LogInformation($"Got {item.Title}");"#,
        r#"var list = await _catalog.GetItems(); foreach (var item in list.Items) { _logger.LogInformation($"Got {item.Title}"); }"#,
        r#"var item = await _catalog.GetItem(3).ConfigureAwait(false); _logger.LogInformation("Got {T}", item?.Title);"#,
    ] {
        assert_eq!(action("", body), [1], "{body}");
    }
    for body in [
        r#"var answer = await _http.GetAsync(_url); _logger.LogError("Got {Code} {Text}", answer.StatusCode, answer.ReasonPhrase);"#,
        r#"var item = await _http.GetFromJsonAsync<Item>(_url); _logger.LogInformation($"Got {item.Id}");"#,
        r#"var item = await _http.GetFromJsonAsync<Item>(_url); _logger.LogInformation($"Got {item}");"#,
        r#"var item = await _store.GetItem(3); _logger.LogInformation($"Got {item.Title}");"#,
        r#"var list = await _store.GetItems(); foreach (var item in list.Items) { _logger.LogInformation($"Got {item.Title}"); }"#,
    ] {
        assert!(action("", body).is_empty(), "{body}");
    }
}

#[test]
fn the_server_an_answer_comes_from() {
    let ask = |address: &str| {
        format!(
            r#"var text = await _http.GetStringAsync({address}); _logger.LogInformation(text);"#
        )
    };
    for address in [
        r#""https://api.shop.example/v1""#,
        r#"$"https://api.shop.example/v1/{id}""#,
        r#"$"v1/items/{id}""#,
        r#"$"{settings.AccountId}/messages.json""#,
    ] {
        assert!(action("int id", &ask(address)).is_empty(), "{address}");
    }
    for address in [
        "_url",
        r#"$"https://{host}/v1""#,
        r#"$"{settings.Url}/v1""#,
        r#"$"{_settings.BaseUrl}/v1""#,
        r#"_settings.BaseUrl + "/v1""#,
    ] {
        assert_eq!(action("int id", &ask(address)), [1], "{address}");
    }
}

#[test]
fn fields_copied_from_a_request() {
    let unsafe_copy =
        r#"var user = new User { Name = dto.Name }; _logger.LogInformation("New {N}", user.Name);"#;
    assert_eq!(action("[FromBody] UserDto dto", unsafe_copy), [1]);
    let own_value =
        r#"var user = new User { Name = "guest" }; _logger.LogInformation("New {N}", user.Name);"#;
    assert!(action("[FromBody] UserDto dto", own_value).is_empty());
    let replaced = r#"var user = new User { Name = dto.Name }; user.Name = "guest"; _logger.LogInformation("New {N}", user.Name);"#;
    assert!(action("[FromBody] UserDto dto", replaced).is_empty());
}

#[test]
fn declared_type_of_a_field_decides() {
    let src = |ty: &str| {
        format!(
            "public class Dto {{ public {ty} Label {{ get; set; }} }}\npublic class ItemsController : ControllerBase {{ private readonly ILogger _logger; [HttpPost] public IActionResult Save([FromBody] Dto dto) {{ _logger.LogInformation(\"Saved {{L}}\", dto.Label); return Ok(); }} }}"
        )
    };
    assert_eq!(cs(&src("string"), "CWE-117"), [2]);
    for ty in ["int", "Guid", "LabelKind", "string[]"] {
        assert!(cs(&src(ty), "CWE-117").is_empty(), "{ty}");
    }
}

#[test]
fn other_log_libraries() {
    let src = |field: &str, call: &str| {
        format!(
            "public class ItemsController : ControllerBase {{ {field} [HttpPost] public IActionResult Save(string name) {{ {call} return Ok(); }} }}"
        )
    };
    for (field, call) in [
        ("", r#"Log.Information("Saved {Name}", name);"#),
        (
            "",
            r#"Log.ForContext<ItemsController>().Warning("Saved {Name}", name);"#,
        ),
        (
            "private static readonly Logger logger = LogManager.GetCurrentClassLogger();",
            r#"logger.Info("Saved " + name);"#,
        ),
        (
            "private static readonly ILog _log = LogManager.GetLogger(typeof(ItemsController));",
            r#"_log.ErrorFormat("Saved {0}", name);"#,
        ),
    ] {
        assert_eq!(cs(&src(field, call), "CWE-117"), [1], "{call}");
    }
    // Same method names on something that is no logger.
    for (field, call) in [
        (
            "private readonly IDialogs _dialogs;",
            r#"_dialogs.Error("Saved " + name);"#,
        ),
        (
            "private readonly ICatalog _catalog;",
            r#"_catalog.Log(name);"#,
        ),
    ] {
        assert!(cs(&src(field, call), "CWE-117").is_empty(), "{call}");
    }
}

#[test]
fn log_call_in_a_method_of_the_class() {
    let src = |arg: &str| {
        format!(
            "public class ItemsController : ControllerBase {{\nprivate readonly ILogger _logger;\n[HttpPost] public IActionResult Save(string name) {{ Note({arg}); return Ok(); }}\nprivate void Note(string text) {{ _logger.LogInformation(\"Saved {{T}}\", text); }}\n}}"
        )
    };
    assert_eq!(cs(&src("name"), "CWE-117"), [4]);
    assert!(cs(&src("\"fixed\""), "CWE-117").is_empty());
    assert!(cs(&src("name.Replace(\"\\n\", \"\")"), "CWE-117").is_empty());
}

#[test]
fn a_field_of_a_value_given_to_a_method_of_the_class() {
    let src = |name: &str| {
        format!(
            "public class ItemsController : ControllerBase {{\nprivate readonly ILogger _logger;\n[HttpPost] public IActionResult Save([FromBody] UserDto dto) {{ var user = new User {{ Name = {name} }}; Note(user); return Ok(); }}\nprivate void Note(User given) {{ _logger.LogInformation(\"Saved {{N}}\", given.Name); }}\n}}"
        )
    };
    assert_eq!(cs(&src("dto.Name"), "CWE-117"), [4]);
    assert!(cs(&src("\"guest\""), "CWE-117").is_empty());
}

#[test]
fn parameters_outside_a_controller() {
    let src = r#"public class Report { private readonly ILogger _logger; public void Send(HttpRequestMessage request, string name) { _logger.LogInformation("Sent {N} {H}", name, request.Headers.UserAgent); } }"#;
    assert!(cs(src, "CWE-117").is_empty());
}

#[test]
fn password_given_to_an_account_call() {
    for body in [
        r#"await _userManager.CreateAsync(user, "Admin#2024");"#,
        r#"await _userManager.CreateAsync(user, Initial);"#,
        r#"var password = "Admin#2024"; await _userManager.AddPasswordAsync(user, password);"#,
        r#"user.PasswordHash = new PasswordHasher<User>().HashPassword(user, "Admin#2024");"#,
        r#"client.Credentials = new NetworkCredential("mailer", "Admin#2024");"#,
        r#"var cert = new X509Certificate2("server.pfx", "Admin#2024");"#,
    ] {
        assert_eq!(setup(body), [1], "{body}");
    }
    for body in [
        r#"await _userManager.CreateAsync(user, given);"#,
        r#"await _userManager.CreateAsync(user);"#,
        r#"await _roleStore.CreateAsync(user, "Admin");"#,
        r#"await _userManager.AddPasswordAsync(user, _config["Seed:Password"]);"#,
        r#"await _userManager.CreateAsync(user, "");"#,
        r#"await _userManager.CreateAsync(user, "<password>");"#,
        r#"await _userManager.CreateAsync(user, "***");"#,
        r#"if (env.IsDevelopment()) { await _userManager.CreateAsync(user, "Admin#2024"); }"#,
        r#"client.Credentials = new NetworkCredential("mailer", given);"#,
        r#"client.Credentials = new NetworkCredential("anonymous", "me@example.org");"#,
        r#"var cert = new X509Certificate2("server.pfx", given);"#,
        r#"var cert = new X509Certificate2("server.pfx", "");"#,
    ] {
        assert!(setup(body).is_empty(), "{body}");
    }
}

#[test]
fn password_in_test_code() {
    let class = r#"public class Setup { public async Task Run(UserManager<User> users, User user) { await users.CreateAsync(user, "Admin#2024"); } }"#;
    assert_eq!(cs(class, "CWE-798"), [1]);
    for head in [
        "using Xunit;",
        "namespace Shop.Tests;",
        "namespace Shop.Samples;",
    ] {
        assert!(
            cs(&format!("{head}\n{class}"), "CWE-798").is_empty(),
            "{head}"
        );
    }
}

#[test]
fn account_in_seed_data() {
    let hash =
        r#"PasswordHash = "AQAAAAEAACcQAAAAEJ3k9sQ2yVbH7mXw0pLrT5uZ8aFgK1cN4dE6iOqRsBtUvWxYz==""#;
    assert_eq!(seeded(hash), [1]);
    assert_eq!(seeded(&format!("IsDeleted = false, {hash}")), [1]);
    assert_eq!(seeded(r#"Password = "Admin#2024""#), [1]);
    for fields in [
        format!("IsDeleted = true, {hash}"),
        format!("IsActive = false, {hash}"),
        format!("{hash}, LockoutEnd = DateTimeOffset.MaxValue"),
        r#"PasswordHash = """#.to_owned(),
        r#"PasswordHash = "not set""#.to_owned(),
        r#"PasswordHash = Settings.AdminHash"#.to_owned(),
        r#"Name = "admin""#.to_owned(),
    ] {
        assert!(seeded(&fields).is_empty(), "{fields}");
    }
}
