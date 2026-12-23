//! C# control flow with one outcome, same-class calls, and values proven at a guard.

use super::super::eval::CWE_MASK_SQLI;
use super::{analyze_poly_source, PolyLang};

/// Lines `cwe` is reported on, each once.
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

/// Lines with a query sink whose text is proven to be the program's own.
fn fixed(src: &str) -> Vec<u64> {
    let methods = analyze_poly_source(PolyLang::CSharp, src, None, false).unwrap_or_default();
    let mut lines: Vec<u64> = methods
        .iter()
        .flat_map(|((start, end), a)| {
            (*start..=*end).filter(|l| a.fixed_args_on_line(*l, CWE_MASK_SQLI))
        })
        .collect();
    lines.sort_unstable();
    lines.dedup();
    lines
}

#[test]
fn command_text_of_constants_is_proven() {
    let src = r#"class A {
  private const bool ON = true;
  private static readonly int FIVE = 5;
  private bool on = true;
  private bool changed = true;
  protected bool open = true;
  void Set() { changed = false; }
  void F(HttpRequest Request, SqlCommand cmd) {
    var u = Request.Query["u"];
    string d;
    if (ON) { d = "foo"; } else { d = u; }
    cmd.CommandText = "select '" + d + "'";
    if (FIVE != 5) { d = u; } else { d = "foo"; }
    cmd.CommandText = "select '" + d + "'";
    if (on) { d = "foo"; } else { d = u; }
    cmd.CommandText = "select '" + d + "'";
    if (changed) { d = "foo"; } else { d = u; }
    cmd.CommandText = "select '" + d + "'";
    if (open) { d = "foo"; } else { d = u; }
    cmd.CommandText = "select '" + d + "'";
    cmd.CommandText = "select '" + other + "'";
    int.TryParse(u, out var n);
    cmd.CommandText = "select 1";
  }
}"#;
    assert_eq!(fixed(src), [12, 14, 16, 23]);
    assert_eq!(cs(src, "CWE-89"), [18, 20]);
}

#[test]
fn a_loop_that_runs_once_is_a_block() {
    let src = r#"class A {
  void F(HttpRequest Request, SqlCommand cmd) {
    var u = Request.Query["u"];
    string d = u;
    while (true) { d = "foo"; break; }
    cmd.CommandText = "select '" + d + "'";
    d = u;
    for (int i = 0; i < 1; i++) { d = "foo"; }
    cmd.CommandText = "select '" + d + "'";
    while (true) { if (More()) { d = u; break; } d = "foo"; break; }
    cmd.CommandText = "select '" + d + "'";
    d = "foo";
    for (int i = 0; i < 2; i++) { cmd.CommandText = "select '" + d + "'"; d = u; }
    d = "foo";
    for (int i = 0; i < 1; i++) { if (More()) { d = u; continue; } d = "foo"; }
    cmd.CommandText = "select '" + d + "'";
    d = "foo";
    while (More()) { d = u; break; }
    cmd.CommandText = "select '" + d + "'";
    d = "foo";
    for (int i = 0; i < 1; i++) { cmd.CommandText = "select '" + d + "'"; d = u; i--; }
  }
}"#;
    assert_eq!(fixed(src), [6, 9]);
    assert_eq!(cs(src, "CWE-89"), [11, 16, 19]);
}

#[test]
fn switch_arms_are_alternatives() {
    let src = r#"class A {
  void F(HttpRequest Request, SqlCommand cmd, int k) {
    var u = Request.Query["u"];
    string d;
    switch (6) { case 5: d = u; break; case 6: d = "foo"; break; default: d = u; break; }
    cmd.CommandText = "select '" + d + "'";
    switch (6) { case 5: d = "foo"; break; case 7: case 6: d = u; break; default: d = "foo"; break; }
    cmd.CommandText = "select '" + d + "'";
    switch (k) { case 5: d = "a"; break; case 6: d = "b"; break; default: d = "c"; break; }
    cmd.CommandText = "select '" + d + "'";
    d = u;
    switch (k) { case 5: d = "a"; break; case 6: d = "b"; break; }
    cmd.CommandText = "select '" + d + "'";
    switch (6) { case 6: if (More()) { d = u; break; } d = "foo"; break; default: d = "foo"; break; }
    cmd.CommandText = "select '" + d + "'";
    d = "foo";
    switch (6) { case FIVE: d = u; break; default: d = "foo"; break; }
    cmd.CommandText = "select '" + d + "'";
  }
}"#;
    assert_eq!(fixed(src), [6, 10]);
    assert_eq!(cs(src, "CWE-89"), [8, 13, 15, 18]);
}

#[test]
fn methods_of_the_same_class_are_followed() {
    let src = r#"class A {
  private string kept;
  private string shown;
  private bool On() { return true; }
  protected virtual bool Open() { return true; }
  private string Read(HttpRequest Request) { string d; d = Request.Query["u"]; return d; }
  private static string Fixed() { return "foo"; }
  private void Run(string d) { cmd.CommandText = "select '" + d + "'"; }
  private void RunSafe(string d) { cmd.CommandText = "select '" + d + "'"; }
  private void RunKept() { cmd.CommandText = "select '" + kept + "'"; }
  private void RunShown() { cmd.CommandText = "select '" + shown + "'"; }
  public void RunAnyone(string d) { cmd.CommandText = "select '" + d + "'"; }
  private void RunPassed(string d) { cmd.CommandText = "select '" + d + "'"; }
  public void F(HttpRequest Request, SqlCommand cmd) {
    var u = Read(Request);
    Run(u);
    Run("foo");
    RunSafe(Fixed());
    kept = u;
    RunKept();
    shown = "foo";
    RunShown();
    RunAnyone("foo");
    RunPassed("foo");
    list.ForEach(RunPassed);
    string d = "foo";
    if (On()) { d = "foo"; } else { d = u; }
    cmd.CommandText = "select '" + d + "'";
    if (Open()) { d = "foo"; } else { d = u; }
    cmd.CommandText = "select '" + d + "'";
  }
}"#;
    assert_eq!(cs(src, "CWE-89"), [8, 10, 30]);
    assert_eq!(fixed(src), [9, 11, 28]);
}

#[test]
fn a_call_that_is_not_followed_may_change_fields() {
    let src = r#"class A {
  private string name;
  void Load(HttpRequest Request) { name = Request.Query["n"]; }
  void Load(int id) { }
  void F(SqlCommand cmd, HttpRequest Request) {
    name = "foo";
    cmd.CommandText = "select '" + name + "'";
    Load(Request);
    cmd.CommandText = "select '" + name + "'";
  }
}"#;
    assert_eq!(fixed(src), [7]);
}

#[test]
fn escaped_text_is_safe_inside_xpath_quotes_only() {
    let src = r#"class A {
  void F(HttpRequest Request, XPathNavigator nav) {
    string[] parts = Request.Query["u"].ToString().Split(':');
    string n = System.Security.SecurityElement.Escape(parts[0]);
    string p = HttpUtility.HtmlEncode(parts[1]);
    string raw = parts[1];
    nav.Evaluate("//user[name='" + n + "' and pass='" + p + "']/id");
    nav.Evaluate("//user[@id=" + n + "]");
    nav.Evaluate("//user[name='" + n + "' and @id=" + n + "]");
    nav.Evaluate("//user[name='" + n + "' and pass='" + raw + "']");
    nav.Evaluate("//user[name='" + unknown + "' and pass='" + n + "']");
    nav.Evaluate($"//user[name='{n}' and pass=\"{p}\"]");
    nav.Evaluate($"//user[name='{n}' and @id={p}]");
  }
}"#;
    assert_eq!(cs(src, "CWE-643"), [8, 9, 10, 13]);
}

#[test]
fn lines_and_settings_count_behind_other_text() {
    let src = r#"class A {
  void F(TcpClient tcp, WebClient web, HttpResponse Response) {
    using (StreamReader r = new StreamReader("list.txt")) {
      string line = r.ReadLine();
      File.ReadAllText("/srv/" + line); File.ReadAllText(line);
      new SqlCommand("select '" + line + "'", c);
      new SqlCommand(line, c);
      string sql = "";
      while (More()) { sql += r.ReadLine(); }
      new SqlCommand(sql, c);
      Response.Write("<b>" + line);
      new SqlCommand(r.ReadToEnd(), c);
    }
    string name = Environment.GetEnvironmentVariable("NAME");
    File.ReadAllText("/srv/" + name);
    File.ReadAllText(name);
    Process.Start("ls " + name);
    Process.Start(name);
    Process.Start("ls " + Environment.GetEnvironmentVariable("TEMP"));
    using (StreamReader r = new StreamReader(tcp.GetStream())) { File.ReadAllText(r.ReadLine()); }
    using (StreamReader r = new StreamReader(web.OpenRead(u))) {
      string got = r.ReadLine();
      Process.Start("ls " + got);
      Process.Start(got);
      string.Format(got);
    }
  }
}"#;
    assert_eq!(cs(src, "CWE-89"), [6]);
    assert_eq!(cs(src, "CWE-79"), [11]);
    assert_eq!(cs(src, "CWE-22"), [5, 15, 20]);
    assert_eq!(cs(src, "CWE-78"), [17, 23]);
    assert!(cs(src, "CWE-134").is_empty());
}

#[test]
fn formats_and_type_names_from_a_request() {
    let src = r#"class A {
  void F(HttpRequest Request, Assembly plugin) {
    string u = Request.Query["u"];
    string.Format(u, 1);
    string.Format("{0}", u);
    string.Format(CultureInfo.InvariantCulture, u, 1);
    string.Format(CultureInfo.InvariantCulture, "{0}", u);
    Activator.CreateInstance(null, u);
    Activator.CreateInstance(typeof(Box), u);
    Type.GetType(u);
    plugin.GetType(u);
    thing.GetType(u);
    new StreamReader(root + u);
  }
}"#;
    assert_eq!(cs(src, "CWE-134"), [4, 6]);
    assert_eq!(cs(src, "CWE-470"), [8, 10, 11]);
}

#[test]
fn keys_and_first_blocks_written_in_the_source() {
    let src = r#"class A {
  void F(string given) {
    string text = "k3y";
    byte[] key = Encoding.UTF8.GetBytes(text);
    byte[] own = Encoding.UTF8.GetBytes(given);
    byte[] iv = { 1, 2, 3 };
    byte[] free = new byte[16];
    rng.GetBytes(free);
    using (Aes aes = Aes.Create()) {
      aes.Key = key;
      aes.Key = own;
      aes.CreateEncryptor(own, iv);
      aes.CreateEncryptor(own, free);
      aes.CreateDecryptor(own, iv);
    }
  }
}"#;
    assert_eq!(cs(src, "CWE-321"), [10]);
    assert_eq!(cs(src, "CWE-329"), [12]);
}

#[test]
fn text_that_parsed_as_a_number_is_a_number() {
    let src = r#"class A {
  void F(HttpRequest Request, CodeDomProvider p, CompilerParameters c) {
    string d = Request.Query["n"];
    int? n = null;
    try { n = int.Parse(d); } catch (FormatException e) { Log(e); }
    if (n != null) { p.CompileAssemblyFromSource(c, "return " + d + ";"); }
    if (n.HasValue) { p.CompileAssemblyFromSource(c, "return " + d + ";"); }
    if (n == null) { p.CompileAssemblyFromSource(c, "return " + d + ";"); }
    p.CompileAssemblyFromSource(c, "return " + d + ";");
  }
  void Twice(HttpRequest Request, CodeDomProvider p, CompilerParameters c) {
    string d = Request.Query["n"];
    if (On()) { int? n = null; try { n = int.Parse(d); } catch (FormatException e) { Log(e); } if (n != null) { p.CompileAssemblyFromSource(c, "return " + d + ";"); } }
    else { int? n = null; try { n = int.Parse(d); } catch (FormatException e) { Log(e); } if (n != null) { p.CompileAssemblyFromSource(c, "return " + d + ";"); } }
  }
  void G(HttpRequest Request, CodeDomProvider p, CompilerParameters c) {
    string d = Request.Query["n"];
    int? n = null;
    try { n = int.Parse(d); } catch (FormatException e) { Log(e); }
    d = Request.Query["m"];
    if (n != null) { p.CompileAssemblyFromSource(c, "return " + d + ";"); }
  }
  void H(HttpRequest Request, CodeDomProvider p, CompilerParameters c) {
    string d = Request.Query["n"];
    int? n = 1;
    try { n = int.Parse(d); } catch (FormatException e) { Log(e); }
    if (n != null) { p.CompileAssemblyFromSource(c, "return " + d + ";"); }
  }
  void I(HttpRequest Request, CodeDomProvider p, CompilerParameters c) {
    int? n = null;
    foreach (var d in Request.Query["n"]) {
      try { n = int.Parse(d); } catch (FormatException e) { Log(e); }
      if (n != null) { p.CompileAssemblyFromSource(c, "return " + d + ";"); }
    }
  }
}"#;
    assert_eq!(cs(src, "CWE-94"), [8, 9, 21, 27, 33]);
}

#[test]
fn a_field_checked_to_be_inside_a_folder_is_safe() {
    let src = r#"using Microsoft.AspNetCore.Mvc;
public class FilesController : ControllerBase {
  public string A([FromBody] FileDto dto) {
    if (!IsPathWithinDirectory(_root, dto.FileName)) return "";
    return File.ReadAllText(Path.Join(_root, dto.FileName));
  }
  public string B([FromBody] FileDto dto) {
    if (!IsPathWithinDirectory(_root, dto.FileName)) return "";
    return File.ReadAllText(Path.Join(_root, dto.OtherName));
  }
  public string C([FromBody] FileDto dto, [FromBody] FileDto other) {
    if (!IsPathWithinDirectory(_root, dto.FileName)) return "";
    dto.FileName = other.FileName;
    dto = other;
    return File.ReadAllText(Path.Join(_root, dto.FileName));
  }
}"#;
    assert_eq!(cs(src, "CWE-22"), [9, 15]);
}

#[test]
fn a_validator_that_returns_null_for_good_names() {
    let class = |test: &str, check: &str| {
        format!(
            r#"using Microsoft.AspNetCore.Mvc;
public class FilesController : ControllerBase {{
  public async Task<string> A(string name) {{
    var error = await ValidateAsync(name);
    {test}
    return File.ReadAllText(Path.Join(_root, name));
  }}
  private async Task<string> ValidateAsync(string given) {{
    var known = given.EndsWith(".txt");
    if ({check}) {{
      return "bad name";
    }}
    return null;
  }}
}}"#
        )
    };
    let tested = "if (error != null) return error;";
    let inside = "!known || !IsPathWithinDirectory(_root, given)";
    assert!(cs(&class(tested, inside), "CWE-22").is_empty());
    assert_eq!(cs(&class("Log(error);", inside), "CWE-22"), [6]);
    for check in [
        "!known",
        "!known && !IsPathWithinDirectory(_root, given)",
        "IsPathWithinDirectory(_root, given)",
        "!IsPathWithinDirectory(_root, known)",
    ] {
        assert_eq!(cs(&class(tested, check), "CWE-22"), [6], "{check}");
    }
}
