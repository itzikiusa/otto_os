//! Web addresses: each address that stays on the site has a twin that can leave it.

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

/// Whether an action with these parameters and this body has a finding.
fn action(cwe: &str, params: &str, body: &str) -> bool {
    let src = format!(
        "using System.Web.Mvc;\npublic class HomeController : Controller {{ private readonly HttpClient _http; private readonly string _root; private readonly string _loginUrl; public ActionResult Go({params}) {{ {body} return View(); }} }}"
    );
    !cs(&src, cwe).is_empty()
}

#[track_caller]
fn compare(cwe: &str, params: &str, safe: &[&str], reported: &[&str]) {
    for body in safe {
        assert!(!action(cwe, params, body), "safe: {body}");
    }
    for body in reported {
        assert!(action(cwe, params, body), "reported: {body}");
    }
}

#[test]
fn the_address_of_this_request() {
    compare(
        "CWE-601",
        "",
        &[
            "return Redirect(Request.RawUrl);",
            "return Redirect(Request.Url.ToString());",
            "Response.Redirect(Request.Url.AbsoluteUri);",
            r#"return Redirect("~/login" + Request.Url.Query);"#,
            r#"var here = Request.RawUrl; return Redirect(here.Replace("&a=1", ""));"#,
        ],
        &[
            r#"return Redirect(Request.QueryString["to"]);"#,
            r#"return Redirect(Request.Headers["Referer"]);"#,
            r#"var url = Request.RawUrl; return Redirect(url.Substring(url.IndexOf("to=") + 3));"#,
            r#"var q = HttpUtility.ParseQueryString(Request.Url.Query); return Redirect(q["to"]);"#,
        ],
    );
    // It can still hold markup.
    compare(
        "CWE-79",
        "",
        &["Response.Write(Request.Url.Host);"],
        &["Response.Write(Request.RawUrl);"],
    );
}

#[test]
fn input_in_the_query_of_an_address() {
    compare(
        "CWE-601",
        "string returnUrl",
        &[
            r#"return Redirect(_loginUrl + "?ReturnUrl=" + returnUrl);"#,
            r#"return Redirect($"{_loginUrl}?ReturnUrl={returnUrl}");"#,
            r#"return Redirect(_loginUrl + (_loginUrl.Contains("?") ? "&" : "?") + "u=" + returnUrl);"#,
        ],
        &[
            r#"return Redirect(returnUrl + "?from=" + returnUrl);"#,
            r#"return Redirect($"{returnUrl}?from={_loginUrl}");"#,
            r#"return Redirect(_loginUrl + returnUrl);"#,
        ],
    );
}

#[test]
fn addresses_that_passed_a_check() {
    compare(
        "CWE-601",
        "string returnUrl, string other",
        &[
            r#"return Redirect(Url.IsLocalUrl(returnUrl) ? returnUrl : "/");"#,
            "if (returnUrl.IsLocalUrl()) { return Redirect(returnUrl); }",
            "if (_login.IsValidReturnUrl(returnUrl) || Url.IsLocalUrl(returnUrl)) { return Redirect(returnUrl); }",
            "var context = await _login.GetAuthorizationContextAsync(returnUrl); if (context != null) { return Redirect(returnUrl); }",
        ],
        &[
            r#"return Redirect(Url.IsLocalUrl(returnUrl) ? "/" : returnUrl);"#,
            "if (returnUrl.IsLocalUrl()) { return Redirect(other); }",
            "if (_login.IsValidReturnUrl(returnUrl) || on) { return Redirect(returnUrl); }",
            "var context = await _login.GetAuthorizationContextAsync(returnUrl); if (context == null) { return Redirect(returnUrl); }",
            "var context = await _login.GetClientAsync(returnUrl); if (context != null) { return Redirect(returnUrl); }",
        ],
    );
    compare(
        "CWE-601",
        "[FromForm] LoginModel model",
        &["if (Url.IsLocalUrl(model.ReturnUrl!)) { return Redirect(model.ReturnUrl!); }"],
        &["if (Url.IsLocalUrl(model.HomeUrl!)) { return Redirect(model.ReturnUrl!); }"],
    );
}

#[test]
fn methods_named_after_what_they_return() {
    compare(
        "CWE-601",
        "string tab",
        &[
            "return Redirect(NavigateURL(tab));",
            "return Redirect(GetLoginUrl(tab));",
        ],
        &[
            "return Redirect(GetReturnUrl(tab));",
            "return Redirect(CleanUrl(tab));",
        ],
    );
    compare(
        "CWE-22",
        "string name",
        &["System.IO.File.Delete(Path.Combine(_root, MakeValidFileName(name)));"],
        &["System.IO.File.Delete(Path.Combine(_root, ShortenFileName(name)));"],
    );
    compare(
        "CWE-643",
        "string name",
        &[r#"_doc.SelectNodes(MakeXPath("//user[@id=$id]", name));"#],
        &[r#"_doc.SelectNodes(MakeXPath("//user[@id='" + name + "']"));"#],
    );
}

#[test]
fn requests_to_a_server_set_elsewhere() {
    compare(
        "CWE-918",
        "string name",
        &[
            r#"await _http.GetAsync($"api/items/{name}");"#,
            r#"await _http.GetAsync("/v1/items/" + name);"#,
            r#"await _http.GetAsync(_root + "/find?q=" + name);"#,
        ],
        &[
            "await _http.GetAsync(name);",
            "await _http.GetAsync(_root + name);",
            r#"await _http.GetAsync($"http://{name}/items/");"#,
        ],
    );
}

#[test]
fn a_hidden_name_is_not_the_parent_folder() {
    compare(
        "CWE-22",
        "string path",
        &[
            r#"var name = Path.GetFileName(path); if (name.StartsWith(".")) { return null; } Directory.Delete(Path.Combine(_root, name));"#,
        ],
        &[
            r#"var name = Path.GetFileName(path); if (name.StartsWith("_")) { return null; } Directory.Delete(Path.Combine(_root, name));"#,
        ],
    );
}

#[test]
fn answers_that_are_no_page() {
    compare(
        "CWE-79",
        "string name",
        &[r#"Response.ContentType = "application/json"; Response.Write(name);"#],
        &[
            "Response.Write(name);",
            r#"Response.ContentType = "text/html"; Response.Write(name);"#,
            r#"Response.ContentType = plain ? "text/plain" : "text/html"; Response.Write(name);"#,
        ],
    );
}

#[test]
fn a_service_named_after_its_interface() {
    let src = |bases: &str| {
        format!(
            "using System.Web;\npublic class ThemesController : {bases} {{ public string Read(string name) {{ return File.ReadAllText(name); }} }}"
        )
    };
    let service = src("ServiceLocator<IThemesController, ThemesController>, IThemesController");
    assert!(cs(&service, "CWE-22").is_empty());
    assert_eq!(cs(&src("Controller, IThemesController"), "CWE-22"), [2]);
}

#[test]
fn a_request_this_program_makes() {
    let src = |ty: &str| {
        format!(
            "class Api {{ void Send({ty} request) {{ var m = new HttpRequestMessage(HttpMethod.Get, request.Path); }} }}"
        )
    };
    assert!(cs(&src("BackendRequest"), "CWE-918").is_empty());
    assert_eq!(cs(&src("HttpRequest"), "CWE-918"), [1]);
}

#[test]
fn the_same_page_under_another_scheme_or_name() {
    compare(
        "CWE-601",
        "string to",
        &[
            r#"return Redirect(Request.Url.ToString().Replace("://", "://www."));"#,
            r#"return Redirect("https://" + Request.Host + Request.Path);"#,
            r#"return Redirect("https://" + (Request.Host.HasValue ? Request.Host.Host : _root) + (_port == 443 ? "" : ":" + _port) + Request.Path + (Request.QueryString.HasValue ? Request.QueryString.Value : ""));"#,
            r#"return Redirect($"https://{Request.Host}{Request.Path}{Request.QueryString}");"#,
            r#"return Redirect(QueryHelpers.AddQueryString(Request.RawUrl, "page", _root));"#,
            r#"return Redirect(_loginUrl + "&page=" + to);"#,
        ],
        &[
            r#"return Redirect(Request.Url.ToString().Replace("://", to));"#,
            r#"return Redirect("https://" + to + Request.Path);"#,
            r#"return Redirect("https://" + Request.Path);"#,
            r#"return Redirect("https://" + _root + to);"#,
            r#"return Redirect($"https://{to}{Request.Path}");"#,
            r#"return Redirect(QueryHelpers.ParseQuery(Request.RawUrl)["to"]);"#,
            r#"return Redirect(to + "&page=" + _root);"#,
        ],
    );
}

#[test]
fn the_page_that_is_open() {
    let src = |to: &str| {
        format!(
            "class Page : ComponentBase {{ void Go() {{ NavigationManager.NavigateTo({to}, true); }} }}"
        )
    };
    for own in [
        "NavigationManager.Uri",
        "NavigationManager.ToAbsoluteUri(NavigationManager.Uri).GetLeftPart(UriPartial.Path)",
    ] {
        assert!(cs(&src(own), "CWE-601").is_empty(), "{own}");
    }
    let asked = r#"QueryHelpers.ParseQuery(NavigationManager.Uri)["returnUrl"]"#;
    assert_eq!(cs(&src(asked), "CWE-601"), [1]);
}

#[test]
fn helpers_that_keep_an_address_on_the_site() {
    compare(
        "CWE-601",
        "string to",
        &[
            "return Redirect(LocalReturnPath.Normalize(to));",
            "return Redirect(ToLocalUrl(to));",
            "return Redirect(SanitizeReturnUrl(to));",
        ],
        &[
            "return Redirect(ReturnPath.Normalize(to));",
            "return Redirect(ToLocaleReturnUrl(to));",
            "return Redirect(UnsafeReturnUrl(to));",
        ],
    );
    // They say nothing about markup.
    assert!(action(
        "CWE-79",
        "string to",
        "Response.Write(ToLocalUrl(to));"
    ));
}

#[test]
fn a_helper_with_an_optional_parameter() {
    let src = |made: &str| {
        format!(
            r#"using System.Web.Mvc;
public class LoginController : Controller {{
  public ActionResult Go(string to) {{ return Redirect(Page(to)); }}
  private static string Page(string to, string error = null) {{ return {made}; }}
}}"#
        )
    };
    assert!(cs(&src(r#""/login?to=" + to"#), "CWE-601").is_empty());
    assert_eq!(cs(&src("to + error"), "CWE-601"), [3]);
}

#[test]
fn parts_of_a_file_name() {
    compare(
        "CWE-22",
        "string name, string folder",
        &[
            "System.IO.File.Delete(Path.Combine(_root, Guid.NewGuid() + Path.GetExtension(name)));",
            r#"System.IO.File.Delete(Path.Combine(_root, Path.GetFileNameWithoutExtension(name) + ".zip"));"#,
            r#"System.IO.File.Delete(Path.Combine(_root, Path.GetFileName(name).ToLower().Replace(" ", "_")));"#,
            "System.IO.File.Delete(Path.Combine(_root, new FileInfo(name).Name));",
            r#"var dot = name.LastIndexOf("."); System.IO.File.Delete(_root + name.Substring(dot));"#,
            r#"System.IO.File.Delete(Path.Combine(_root, Regex.Replace(name, @"[^0-9]", string.Empty)));"#,
            "System.IO.File.Delete(Path.Combine(_root, folder.SanitizePath()));",
        ],
        &[
            "System.IO.File.Delete(Path.Combine(_root, name + Path.GetExtension(name)));",
            r#"System.IO.File.Delete(Path.Combine(_root, name.Replace(" ", "_")));"#,
            r#"System.IO.File.Delete(Path.Combine(_root, Path.GetFileName(name).Replace("_", "/")));"#,
            "System.IO.File.Delete(new FileInfo(name).FullName);",
            r#"var dot = name.IndexOf("."); System.IO.File.Delete(_root + name.Substring(dot));"#,
            r#"System.IO.File.Delete(Path.Combine(_root, Regex.Replace(name, @"[^0-9./]", string.Empty)));"#,
            "System.IO.File.Delete(Path.Combine(_root, folder.ShortenPath()));",
        ],
    );
}

#[test]
fn a_name_without_separators_when_it_is_given() {
    let body = |test: &str| {
        format!(
            r#"if (!string.IsNullOrEmpty(name) && ({test})) {{ return null; }} System.IO.File.Delete(Path.Combine(_root, name));"#
        )
    };
    let both = r#"name.Replace(@"\", "/").Contains("/") || name.StartsWith(".")"#;
    assert!(!action("CWE-22", "string name", &body(both)));
    for less in [
        r#"name.Replace(@"\", "/").Contains("?") || name.StartsWith(".")"#,
        r#"name.Contains("_") || on"#,
    ] {
        assert!(action("CWE-22", "string name", &body(less)), "{less}");
    }
}

#[test]
fn things_found_by_a_text_are_not_that_text() {
    compare(
        "CWE-79",
        "string text",
        &[
            "List<IPost> posts = Search.Hits(text, false); foreach (IPost post in posts) { link.InnerHtml = post.Title; }",
            r#"link.InnerHtml = Localization.GetString("Title", _root, text);"#,
        ],
        &[
            "List<string> words = Search.Words(text); foreach (string word in words) { link.InnerHtml = word; }",
            "List<Post> posts = JsonConvert.DeserializeObject<List<Post>>(text); foreach (Post post in posts) { link.InnerHtml = post.Title; }",
            "link.InnerHtml = Localization.GetString(text, _root, _root);",
            "link.InnerHtml = text;",
        ],
    );
}

#[test]
fn what_another_object_makes_of_a_text() {
    compare(
        "CWE-601",
        "string to",
        &["return Redirect(Portals.Instance.GetAddress(to));"],
        &["return Redirect(Portals.GetAddress(to));"],
    );
    compare(
        "CWE-22",
        "string name",
        &["System.IO.File.Delete(_files.MakeTemp(Path.GetExtension(name)));"],
        &["System.IO.File.Delete(_files.MakeTemp(Path.GetFileName(name)));"],
    );
}

#[test]
fn variables_the_web_server_sets() {
    compare(
        "CWE-90",
        "",
        &[
            r#"var id = Request.ServerVariables["APP_POOL_ID"]; new DirectoryEntry("IIS://host/" + id);"#,
        ],
        &[
            r#"var id = Request.ServerVariables["HTTP_USER_AGENT"]; new DirectoryEntry("IIS://host/" + id);"#,
        ],
    );
}

#[test]
fn an_object_copied_through_memory() {
    let src = |stream: &str, more: &str| {
        format!(
            "class A {{ object Copy(object o, byte[] sent) {{ using (var m = {stream}) {{ var f = new BinaryFormatter(); f.Serialize(m, o); {more} return f.Deserialize(m); }} }} }}"
        )
    };
    let own = "new MemoryStream()";
    assert!(cs(&src(own, "m.Seek(0, SeekOrigin.Begin);"), "CWE-502").is_empty());
    assert_eq!(cs(&src("new MemoryStream(sent)", ""), "CWE-502"), [1]);
    assert_eq!(
        cs(&src(own, "m.Write(sent, 0, sent.Length);"), "CWE-502"),
        [1]
    );
}
