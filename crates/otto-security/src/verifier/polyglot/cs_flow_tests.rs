//! C# / .NET input, property sinks and object state.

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

#[test]
fn text_boxes_are_input() {
    let web = r#"using System.Web.UI.WebControls;
class P : Page {
  TextBox name;
  void A() { new SqlCommand("select * from t where n='" + name.Text + "'", c); }
  void B() { new SqlCommand("select * from t where n='" + txtCity.Text + "'", c); }
  void C() { File.ReadAllText("/srv/" + name.Text); }
  void D() { new SqlCommand("select * from t where n='" + settings.Text + "'", c); }
}"#;
    assert_eq!(cs(web, "CWE-89"), [4, 5]);
    assert_eq!(cs(web, "CWE-22"), [6]);
    let desktop = r#"class F : Form {
  System.Windows.Forms.TextBox name;
  void A() { var q = "select * from t where n='" + name.Text + "'"; new SqlDataAdapter(q, c); }
  void B() { File.ReadAllText(root + name.Text); Process.Start(name.Text); }
  void C() { new SqlCommand("select * from t where n='" + Console.ReadLine()! + "'"); }
}"#;
    assert_eq!(cs(desktop, "CWE-89"), [3, 5]);
    assert!(cs(desktop, "CWE-22").is_empty());
    assert!(cs(desktop, "CWE-78").is_empty());
}

#[test]
fn action_parameters_are_request_input() {
    let src = r#"public class UsersController : Controller {
  public ActionResult Find(string name) { return Q(new SqlCommand("select '" + name + "'", c)); }
  public ActionResult Page(int id) { return Q(new SqlCommand("select " + id, c)); }
  private void Helper(string name) { new SqlCommand("select '" + name + "'", c); }
  [NonAction] public void Other(string name) { new SqlCommand("select '" + name + "'", c); }
  public ActionResult Svc([FromServices] string dsn, IUsers users) { return Q(new SqlCommand("select " + users.Name + dsn, c)); }
  public override void OnActionExecuting(string name) { new SqlCommand("select '" + name + "'", c); }
}
public class Users {
  public void Find(string name) { new SqlCommand("select '" + name + "'", c); }
}"#;
    assert_eq!(cs(src, "CWE-89"), [2]);
}

#[test]
fn database_rows_are_input_for_queries_and_pages_only() {
    let src = r#"class A {
  void F(SqlCommand cmd, HttpContext context) {
    var r = cmd.ExecuteReader();
    while (r.Read()) {
      new SqlCommand("select * from t where n='" + r.GetString(1) + "'", c);
      new SqlCommand("select * from t where n=" + r.GetInt32(1), c);
      new SqlCommand("select * from t where n=" + r["CustomerId"], c);
      context.Response.Write("<b>" + r["name"].ToString() + "</b>");
      context.Response.Write(HttpUtility.HtmlEncode(r["name"].ToString()));
      File.ReadAllText(root + r.GetString(2));
    }
  }
}"#;
    assert_eq!(cs(src, "CWE-89"), [5]);
    assert_eq!(cs(src, "CWE-79"), [8]);
    assert!(cs(src, "CWE-22").is_empty());
}

#[test]
fn command_text_and_start_info_properties_are_sinks() {
    let src = r#"class A {
  void F(HttpRequest Request, SqlCommand cmd) {
    var u = Request.Query["u"];
    cmd.CommandText = "select * from t where n='" + u + "'";
    cmd.CommandText = "select * from t where n=@n";
    var d = new SqlCommand { Connection = c, CommandText = "select '" + u + "'" };
    var psi = new ProcessStartInfo();
    psi.Arguments = "/c " + u;
    psi.Arguments = "/c dir";
    process.StartInfo.FileName = u;
    options.Arguments = u;
    var s = new DirectorySearcher();
    s.Filter = "(uid=" + u + ")";
    s.Filter = "(uid=" + Encoder.LdapFilterEncode(u) + ")";
    grid.Filter = u;
  }
}"#;
    assert_eq!(cs(src, "CWE-89"), [4, 6]);
    assert_eq!(cs(src, "CWE-78"), [8, 10]);
    assert_eq!(cs(src, "CWE-90"), [13]);
}

#[test]
fn location_headers_are_redirects() {
    let src = r#"class A {
  void F(HttpRequest Request, HttpResponse Response) {
    string u = Request.Query["u"];
    Response.Headers["Location"] = u;
    Response.Headers["location"] = "/home?next=" + u;
    Response.Headers["X-Name"] = u;
    Response.AddHeader("Location", u);
    Response.AddHeader("X-Name", u);
    Response.Headers.Append("Location", u);
    Response.Redirect("?next=" + u); Response.Redirect("list.aspx?next=" + u);
    Response.Redirect("list" + u + "?x=1");
    Response.RedirectLocation = u;
    headers.Location = new Uri(u);
    Server.Transfer(u);
    Server.Transfer("/page.aspx?x=" + u);
    if (new HttpRequestWrapper(Request).IsUrlLocalToHost(u)) { Response.Redirect(u); }
  }
}"#;
    assert_eq!(cs(src, "CWE-601"), [4, 7, 9, 11, 12, 13, 14]);
}

#[test]
fn raw_markup_apis_and_controls() {
    let src = r#"using System.Web.UI.WebControls;
class P : Page {
  TextBox box; Label label; Table table; Button go;
  void F(HtmlHelper html) {
    var sb = new StringBuilder();
    sb.AppendFormat("{0} test", box.Text);
    label.Text = sb.ToString();
    label.Text = HttpUtility.HtmlEncode(sb.ToString());
    box.Text = sb.ToString();
    table.Caption = sb.ToString();
    html.Raw(box.Text);
    WriteLiteral(box.Text);
    BeginWriteTagHelperAttribute();
    WriteLiteral(box.Text);
    x = EndWriteTagHelperAttribute();
    WriteLiteralTo(Output, box.Text);
    new HtmlString(value: box.Text);
    div.InnerHtml = box.Text;
  }
}
class Shown : IHtmlString {
  public string ToHtmlString() { return Request.RawUrl; }
  public string Plain() { return Request.RawUrl; }
  void Get() { WriteLiteral(1); }
}"#;
    assert_eq!(cs(src, "CWE-79"), [7, 10, 11, 12, 16, 17, 18, 22]);
}

#[test]
fn archive_entry_names_can_leave_the_folder() {
    let src = r#"class A {
  void F(ZipArchive archive, string dest) {
    foreach (var entry in archive.Entries) {
      entry.ExtractToFile(Path.Combine(dest, entry.FullName));
      entry.ExtractToFile(Path.Combine(dest, entry.Name));
      entry.ExtractToFile(Path.Combine(dest, Path.GetFileName(entry.FullName)));
      Directory.CreateDirectory(Path.Combine(dest, Path.GetFileName(entry.FullName)));
      Log(entry.FullName);
    }
    foreach (ZipArchiveEntry entry in archive.Entries) {
      var root = Path.GetFullPath(dest + Path.DirectorySeparatorChar);
      var full = Path.GetFullPath(Path.Combine(root, entry.FullName));
      if (!full.StartsWith(root)) { throw new IOException(); }
      entry.ExtractToFile(full);
    }
    if (!dest.EndsWith(Path.DirectorySeparatorChar.ToString())) dest += Path.DirectorySeparatorChar;
    foreach (ZipArchiveEntry entry in archive.Entries) {
      var full = Path.GetFullPath(Path.Combine(dest, entry.FullName));
      if (full.StartsWith(dest)) entry.ExtractToFile(full);
      if (full.StartsWith(other)) entry.ExtractToFile(full);
    }
    foreach (var person in list) { File.ReadAllText(person.FullName); }
  }
}"#;
    assert_eq!(cs(src, "CWE-22"), [4, 7, 20]);
}

#[test]
fn uploads_keep_the_name_the_client_sent() {
    let src = r#"class A {
  void F(IFormFile file) {
    new FileStream(Path.Combine(root, file.FileName), FileMode.Create);
    new FileStream(Path.Combine(root, Path.GetFileName(file.FileName)), FileMode.Create);
    new StreamWriter(Path.Combine(root, file.FileName));
    new StreamReader(Request.Body);
  }
}"#;
    assert_eq!(cs(src, "CWE-22"), [3, 5]);
}

#[test]
fn a_type_chosen_by_input_matters_when_the_data_is_too() {
    let src = r#"using System.Web.UI.WebControls;
class A {
  object F(TextBox type, TextBox data) {
    var ds = new DataContractSerializer(Type.GetType(type.Text));
    ds.ReadObject(new MemoryStream(Encoding.UTF8.GetBytes(data.Text)));
    ds.ReadObject(new MemoryStream(Encoding.UTF8.GetBytes("fixed")));
    var fixedType = new XmlSerializer(typeof(A));
    fixedType.Deserialize(new MemoryStream(Encoding.UTF8.GetBytes(data.Text)));
    new BinaryFormatter().Deserialize(new MemoryStream(Encoding.UTF8.GetBytes("fixed")));
    new BinaryFormatter().Deserialize(stream);
    new ResourceReader(new MemoryStream(Encoding.UTF8.GetBytes(data.Text)));
    new ResourceReader(stream);
  }
}"#;
    assert_eq!(cs(src, "CWE-502"), [5, 10, 11]);
}

#[test]
fn xml_readers_that_resolve_external_entities() {
    let src = r#"class A {
  void F(string content) {
    new XmlTextReader(content) { DtdProcessing = DtdProcessing.Parse, XmlResolver = new XmlUrlResolver() };
    new XmlTextReader(content) { DtdProcessing = DtdProcessing.Prohibit, XmlResolver = new XmlUrlResolver() };
    new XmlTextReader(content) { XmlResolver = null };
    var s = new XmlReaderSettings();
    s.DtdProcessing = DtdProcessing.Parse;
    XmlReader.Create(content, s);
    s.XmlResolver = new XmlUrlResolver();
    XmlReader.Create(content, s);
    s.XmlResolver = null;
    XmlReader.Create(content, s);
  }
  void G(XmlWriter writer, HttpRequest Request) {
    writer.WriteRaw("<n>" + Request.Query["n"] + "</n>");
    writer.WriteRaw("<n>" + SecurityElement.Escape(Request.Query["n"]) + "</n>");
    writer.WriteElementString("n", Request.Query["n"]);
  }
}"#;
    assert_eq!(cs(src, "CWE-611"), [3, 10]);
    assert_eq!(cs(src, "CWE-91"), [15]);
}

#[test]
fn compiled_code_and_connection_strings() {
    let src = r#"class A {
  void F(HttpRequest Request, ICodeCompiler icc) {
    string code = Request.Query["c"];
    icc.CompileAssemblyFromSource(cp, code);
    icc.CompileAssemblyFromSource(cp, "class A {}");
    var conn = new SqlConnection("server=x;user id=" + code);
    conn.ConnectionString = "server=x;user id=" + code;
    conn.ConnectionString = "server=x;user id=sa";
    var login = new SqlConnection("server=x;user id=" + txtUser.Text);
  }
}"#;
    assert_eq!(cs(src, "CWE-94"), [4]);
    assert_eq!(cs(src, "CWE-99"), [6, 7]);
}

#[test]
fn cookies_that_turn_protection_off() {
    let src = r#"class A {
  void F(HttpResponse Response) {
    var a = new CookieOptions { Secure = false, HttpOnly = true };
    var b = new CookieOptions { Secure = true, HttpOnly = true };
    var c = new HttpCookie("sessionID");
    c.HttpOnly = false;
    c.Secure = true;
    options.Cookie.SecurePolicy = CookieSecurePolicy.None;
    options.Cookie.SecurePolicy = CookieSecurePolicy.Always;
    options.Cookie.HttpOnly = false;
    channel.Secure = false;
  }
  void G(HttpResponse Response) {
    var theme = new CookieOptions { HttpOnly = false };
    Response.Cookies.Append("theme", "dark", theme);
  }
}"#;
    assert_eq!(cs(src, "CWE-614"), [3, 8]);
    assert_eq!(cs(src, "CWE-1004"), [6, 10]);
}

#[test]
fn exception_details_in_a_response() {
    let src = r#"class A {
  void F(HttpResponse Response) {
    try { Run(); } catch (Exception ex) {
      Response.Write(ex.ToString());
      Response.Write(ex.StackTrace);
      Response.Write("Something went wrong");
      Response.Write(ex.Message);
      logger.Error(ex.ToString());
    }
    Response.Write(order.ToString());
  }
}"#;
    assert_eq!(cs(src, "CWE-209"), [4, 5]);
}

#[test]
fn short_rsa_keys() {
    let src = r#"class A {
  void F(int size) {
    new RSACryptoServiceProvider(1024);
    new RSACryptoServiceProvider(2048);
    new RSACryptoServiceProvider(size);
    RSA.Create(512);
    RSA.Create(3072);
  }
}"#;
    assert_eq!(cs(src, "CWE-326"), [3, 6]);
}

#[test]
fn encryption_keys_written_in_the_code() {
    let src = r#"class A {
  void F(byte[] data, byte[] iv, byte[] given) {
    var aes = new AesManaged();
    aes.Key = new byte[] { 1, 2, 3, 4 };
    var fixedKey = Encoding.UTF8.GetBytes("a key everyone can read");
    aes.Key = fixedKey;
    aes.CreateEncryptor(fixedKey, iv);
    aes.Key = File.ReadAllBytes("secret.key");
    aes.CreateDecryptor(given, iv);
    var other = new AesManaged { Key = new byte[] { 1, 2 } };
    var buffer = new byte[16];
    rng.GetBytes(buffer);
    aes.Key = buffer;
    item.Key = Encoding.UTF8.GetBytes("name");
    using var modern = Aes.Create();
    modern.Key = new byte[] { 1, 2 };
    var late = new byte[] { 0, 0 };
    rng.GetBytes(late);
    aes.Key = late;
  }
}"#;
    assert_eq!(cs(src, "CWE-321"), [4, 6, 7, 10, 16]);
}

#[test]
fn a_loop_condition_can_read_input() {
    let src = r#"class A {
  void F(HttpRequest Request) {
    using (var sr = new StreamReader(Request.Body)) {
      string line = null;
      while ((line = sr.ReadLine()) != null) {
        new SqlCommand("select '" + line + "'", c);
      }
    }
  }
}"#;
    assert_eq!(cs(src, "CWE-89"), [6]);
}

#[test]
fn a_service_that_gets_an_id_finds_the_file_itself() {
    let src = r#"using Microsoft.AspNetCore.Mvc;
public class ExportsController : ControllerBase {
  public async Task<ActionResult> A(string exportId) { var path = await _exports.GetZipPath(exportId); return PhysicalFile(path, "application/zip"); }
  public async Task<ActionResult> B(string id) { var files = await _marks.Find(id); var zip = _archives.Pack(files, $"download_{id}"); return PhysicalFile(zip, "application/zip"); }
  public async Task<ActionResult> C(string themeName) { var path = await _themes.Pack(themeName); return PhysicalFile(path, "application/zip"); }
  public async Task<ActionResult> D(string id, [FromBody] ThemeDto dto) { var path = await _themes.Pack(id, dto.FileName); return PhysicalFile(path, "application/zip"); }
}"#;
    assert_eq!(cs(src, "CWE-22"), [5, 6]);
}

#[test]
fn text_without_dots_has_no_parent_step() {
    let src = r#"public class StatsController : ControllerBase {
  public string A(string kind) { return File.ReadAllText(Path.Join(_root, $"stats_{kind.Replace(".", string.Empty)}.csv")); }
  public string B(string kind) { return File.ReadAllText(Path.Join(_root, "stats_" + kind.Replace("..", ""))); }
  public string C(string kind) { return File.ReadAllText(Path.Join(_root, $"stats_{kind.Replace("../", "")}.csv")); }
  public string D(string kind) { return File.ReadAllText(Path.Join(_root, $"stats_{kind.Replace(".", "..")}.csv")); }
  public string E(string kind) { return File.ReadAllText(kind.Replace(".", "")); }
  public ActionResult Mvc() { return null; }
}"#;
    assert_eq!(cs(src, "CWE-22"), [4, 5, 6]);
}

#[test]
fn the_folder_of_a_checked_path_is_checked_too() {
    let src = r#"class A {
  void F(ZipFile zip, string dest) {
    foreach (ZipEntry entry in zip) {
      var full = Path.Combine(dest, entry.Name);
      var folder = Path.GetDirectoryName(full);
      Directory.CreateDirectory(folder);
      if (!Path.GetFullPath(full).StartsWith(Path.GetFullPath(dest) + Path.DirectorySeparatorChar)) { throw new IOException(); }
      Directory.CreateDirectory(folder);
      File.Create(full);
    }
  }
  void G(ZipFile zip, string dest) {
    foreach (ZipEntry entry in zip) {
      var full = Path.Combine(dest, entry.Name);
      var folder = Path.GetDirectoryName(full);
      if (more) { folder = Path.Combine(dest, entry.Name); }
      if (!Path.GetFullPath(full).StartsWith(Path.GetFullPath(dest) + Path.DirectorySeparatorChar)) { throw new IOException(); }
      Directory.CreateDirectory(folder);
    }
  }
}"#;
    assert_eq!(cs(src, "CWE-22"), [6, 18]);
}

#[test]
fn redirects_that_stay_on_the_site() {
    let src = r#"using Microsoft.AspNetCore.Mvc;
public class CartController : Controller {
  private readonly ICartService _carts; private readonly string _base;
  public async Task<IActionResult> Create(string coupon) { var cart = await _carts.Create(coupon); return Redirect($"~/cart/{cart.Id}/pay"); }
  public IActionResult A(string id) { return Redirect($"~/cart/{id}"); }
  public IActionResult B(string id) { return Redirect($"~/{id}"); }
  public IActionResult C(string id) { return Redirect($"~//{id}"); }
  public IActionResult D() { if (!string.IsNullOrEmpty(_base) && on) { return Redirect($"{_base}{Request.Path}{Request.QueryString}"); } return Ok(); }
  public IActionResult E() { return Redirect($"{_base}{Request.Path}"); }
  public IActionResult F(string id) { if (!string.IsNullOrEmpty(_base)) { return Redirect($"{_base}{id}"); } return Ok(); }
  public async Task<IActionResult> G(string kind, string name) { var type = _apps.GetApp(kind); var url = await type.SettingsLink(name); return Redirect(url); }
}"#;
    assert_eq!(cs(src, "CWE-601"), [6, 7, 9, 10]);
}

#[test]
fn a_relative_address_stays_on_the_server() {
    let src = r#"class A {
  void F(HttpContext context) {
    var here = new Uri(context.Request.Path);
    context.Response.Redirect(here.MakeRelativeUri(_home).ToString());
    context.Response.Redirect(_home.MakeRelativeUri(here).ToString());
  }
}"#;
    assert_eq!(cs(src, "CWE-601"), [5]);
}

#[test]
fn only_the_address_of_a_request_message_counts() {
    let src = r#"class A {
  void F(HttpRequest Request) {
    string u = Request.Query["u"];
    var a = new HttpRequestMessage(HttpMethod.Post, "https://api.example.org/pay") { Content = new StringContent(u) };
    var b = new HttpRequestMessage(HttpMethod.Post, _url) { Content = new StringContent(u) };
    var c = new HttpRequestMessage(new HttpMethod(Request.Method), u);
    var d = new HttpRequestMessage { RequestUri = new Uri(u) };
    var e = new HttpRequestMessage { RequestUri = new Uri(_url), Content = new StringContent(u) };
  }
}"#;
    assert_eq!(cs(src, "CWE-918"), [6, 7]);
}

#[test]
fn dtds_without_a_resolver_load_nothing() {
    let src = r#"class A {
  void F(Stream s) {
    XmlReader.Create(s, new XmlReaderSettings { DtdProcessing = DtdProcessing.Parse });
    XmlReader.Create(s, new XmlReaderSettings { DtdProcessing = DtdProcessing.Parse, XmlResolver = null });
    XmlReader.Create(s, new XmlReaderSettings { DtdProcessing = DtdProcessing.Parse, XmlResolver = new XmlUrlResolver() });
  }
}"#;
    assert_eq!(cs(src, "CWE-611"), [3, 5]);
}

#[test]
fn safe_read_with_starts_with_guard_marks_line_sink_safe() {
    let src = r#"using System.IO;
public class OrdersApi {
    public string SafeRead(string fileName) {
        var baseDir = Path.GetFullPath("/srv/files");
        var full = Path.GetFullPath(Path.Combine(baseDir, fileName));
        if (!full.StartsWith(baseDir + Path.DirectorySeparatorChar)) throw new UnauthorizedAccessException();
        return File.ReadAllText(full);
    }
}"#;
    let tree = super::parse_poly(super::PolyLang::CSharp, src).unwrap();
    let methods =
        super::analyze_poly_source(super::PolyLang::CSharp, src, None, false).expect("parsed");
    let (_, a) = methods.first().expect("SafeRead analyzed");
    assert!(
        !a.incomplete,
        "incomplete=true! sexp={} line_sink_args={:?} detected={:?}",
        tree.root_node().to_sexp(),
        a.line_sink_args,
        a.detected_sinks
    );
    let args = a
        .line_sink_args
        .get(&(7, crate::verifier::eval::CWE_MASK_PATH))
        .unwrap_or_else(|| panic!("no CWE-22 sink on line 7! all={:?}", a.line_sink_args));
    assert!(
        args.iter()
            .all(|v| v.is_provably_safe_for(crate::verifier::eval::CWE_MASK_PATH)),
        "line 7 args not provably safe: {args:?}"
    );
}
