//! Unit tests for the C# / .NET framework catalog (True Positives + False Positive refutation).

use std::collections::HashSet;

use crate::verifier::eval::{
    AbstractValue, CWE_MASK_ALL_INJECTION, CWE_MASK_CMDI, CWE_MASK_CODE, CWE_MASK_CRLF,
    CWE_MASK_DESER, CWE_MASK_LDAPI, CWE_MASK_PATH, CWE_MASK_REDIRECT, CWE_MASK_SQLI,
    CWE_MASK_XPATHI, CWE_MASK_XSS, CWE_MASK_XXE,
};
use crate::verifier::frameworks::{FrameworkSinkHit, SinkArgScope};

use super::*;

fn s(v: &str) -> AbstractValue {
    AbstractValue::ConstStr(v.to_string())
}

fn sink(func: &str, m: &str) -> Option<FrameworkSinkHit> {
    match_cs_sink(func, m, None, &[], &[])
}

fn sink_raw(func: &str, m: &str, raw: &[&str]) -> Option<FrameworkSinkHit> {
    let args: Vec<AbstractValue> = raw.iter().map(|_| AbstractValue::Tainted).collect();
    match_cs_sink(func, m, None, &args, raw)
}

fn sink_typed(func: &str, m: &str, ty: &str, raw: &[&str]) -> Option<FrameworkSinkHit> {
    let args: Vec<AbstractValue> = raw.iter().map(|_| AbstractValue::Tainted).collect();
    match_cs_sink(func, m, Some(ty), &args, raw)
}

fn cwe(h: Option<FrameworkSinkHit>) -> &'static str {
    h.map(|h| h.cwe).unwrap_or("none")
}

#[test]
fn catalog_frameworks_completeness_and_uniqueness() {
    assert!(
        CATALOG_FRAMEWORKS.len() >= 75,
        "expected >= 75 frameworks, got {}",
        CATALOG_FRAMEWORKS.len()
    );
    let mut seen = HashSet::new();
    for &fw in CATALOG_FRAMEWORKS {
        assert!(!fw.trim().is_empty(), "empty framework name in catalog");
        assert!(
            seen.insert(fw),
            "duplicate framework entry in CATALOG_FRAMEWORKS: {fw}"
        );
    }
    assert_eq!(seen.len(), CATALOG_FRAMEWORKS.len());
}

// 1. ASP.NET Core MVC / Minimal APIs
#[test]
fn aspnet_core_sources_sinks_and_encoders() {
    assert!(is_cs_source_param("[FromQuery] string id"));
    assert!(is_cs_source_param("[FromQuery(Name = \"q\")] string q"));
    assert!(is_cs_source_param(
        "[Microsoft.AspNetCore.Mvc.FromBody] UserDto body"
    ));
    assert!(is_cs_source_param("[FromRoute] string slug"));
    assert!(!is_cs_source_param("[FromRoute] int id"));
    assert!(!is_cs_source_param("[FromQuery] Guid? userId"));
    assert!(is_cs_source_param("[FromHeader(Name = \"X-Id\")] string h"));
    assert!(is_cs_source_param("[FromForm] IFormFile file"));
    assert!(!is_cs_source_param("[FromServices] IUserService svc"));
    assert!(!is_cs_source_param("string id"));
    assert!(is_cs_source_member("Request.Query[\"id\"]"));
    assert!(is_cs_source_member("HttpContext.Request.Form[\"x\"]"));
    assert!(is_cs_source_member("this.Request.Headers[\"User-Agent\"]"));
    assert!(is_cs_source_member("Request.Cookies[\"sid\"]"));
    assert!(!is_cs_source_member("Request.Method"));
    assert!(!is_cs_source_member("Response.Headers"));
    assert!(is_cs_source_call("Request.ReadFormAsync", "ReadFormAsync"));
    assert!(!is_cs_source_call(
        "Request.Query.ContainsKey",
        "ContainsKey"
    ));

    let h = match_cs_sink(
        "Content",
        "Content",
        None,
        &[AbstractValue::Tainted, s("text/html")],
        &[],
    );
    assert_eq!(cwe(h), "CWE-79");
    assert_eq!(h.unwrap().scope, SinkArgScope::Index(0));
    assert!(match_cs_sink(
        "Content",
        "Content",
        None,
        &[AbstractValue::Tainted, s("application/json")],
        &[]
    )
    .is_none());
    assert!(match_cs_sink("Content", "Content", None, &[AbstractValue::Tainted], &[]).is_none());
    assert_eq!(
        cwe(sink_raw(
            "Results.Content",
            "Content",
            &["x", "\"text/html\""]
        )),
        "CWE-79"
    );
    assert_eq!(cwe(sink("Redirect", "Redirect")), "CWE-601");
    assert_eq!(cwe(sink("Results.Redirect", "Redirect")), "CWE-601");
    assert!(sink("LocalRedirect", "LocalRedirect").is_none());
    assert!(sink("RedirectToAction", "RedirectToAction").is_none());
    assert_eq!(cwe(sink("PhysicalFile", "PhysicalFile")), "CWE-22");
    assert_eq!(
        cs_sanitizer_mask("HtmlEncoder.Default.Encode", "Encode"),
        Some(CWE_MASK_XSS)
    );
    assert_eq!(
        cs_sanitizer_mask("UrlEncoder.Default.Encode", "Encode"),
        Some(CWE_MASK_XSS | CWE_MASK_CRLF)
    );
    let m = cs_sanitizer_mask("HtmlEncoder.Default.Encode", "Encode").unwrap();
    assert!(AbstractValue::Sanitized(m).is_tainted_for(CWE_MASK_SQLI));
    assert!(!AbstractValue::Sanitized(m).is_tainted_for(CWE_MASK_XSS));
}

// 2. ASP.NET WebForms / System.Web
#[test]
fn webforms_sources_sinks_and_encoders() {
    assert!(is_cs_source_member("Request.QueryString[\"q\"]"));
    assert!(is_cs_source_member("Request.Params[\"q\"]"));
    assert!(is_cs_source_member("Request[\"q\"]"));
    assert!(is_cs_source_member(
        "HttpContext.Current.Request.Form[\"name\"]"
    ));
    assert!(is_cs_source_call("Request.QueryString.Get", "Get"));
    assert!(is_cs_source_call("Request.Form.GetValues", "GetValues"));
    assert_eq!(cwe(sink("Response.Write", "Write")), "CWE-79");
    assert_eq!(
        sink("Response.Write", "Write").unwrap().scope,
        SinkArgScope::All
    );
    assert_eq!(
        cwe(sink("HttpContext.Current.Response.Write", "Write")),
        "CWE-79"
    );
    assert_eq!(cwe(sink("Response.Redirect", "Redirect")), "CWE-601");
    assert_eq!(cwe(sink("Server.MapPath", "MapPath")), "CWE-22");
    assert!(sink("writer.Write", "Write").is_none());
    assert_eq!(
        cs_sanitizer_mask("HttpUtility.HtmlEncode", "HtmlEncode"),
        Some(CWE_MASK_XSS)
    );
    // UrlPathEncode encodes only spaces & non-ASCII (`<script>` passes through) -> CRLF only!
    assert_eq!(
        cs_sanitizer_mask("HttpUtility.UrlPathEncode", "UrlPathEncode"),
        Some(CWE_MASK_CRLF)
    );
    assert_eq!(
        cs_sanitizer_mask(
            "HttpUtility.JavaScriptStringEncode",
            "JavaScriptStringEncode"
        ),
        None
    );
    assert_eq!(
        cs_sanitizer_mask("AntiXssEncoder.HtmlEncode", "HtmlEncode"),
        Some(CWE_MASK_XSS)
    );
    assert_eq!(
        cs_sanitizer_mask("Server.HtmlEncode", "HtmlEncode"),
        Some(CWE_MASK_XSS)
    );
    assert_eq!(cs_sanitizer_mask("MyHelper.HtmlEncode", "HtmlEncode"), None);
}

// 3. Entity Framework Core / EF6
#[test]
fn ef_core_raw_vs_interpolated() {
    for m in [
        "FromSqlRaw",
        "ExecuteSqlRaw",
        "ExecuteSqlRawAsync",
        "SqlQueryRaw",
    ] {
        let h = sink(&format!("db.Users.{m}"), m).unwrap();
        assert_eq!(h.cwe, "CWE-89");
        assert_eq!(h.mask, CWE_MASK_SQLI);
        assert_eq!(h.scope, SinkArgScope::Index(0));
        // Parameterized positional values beyond arg 0 are never checked.
        let args = [s("SELECT * FROM u WHERE id = {0}"), AbstractValue::Tainted];
        assert_eq!(
            h.relevant_args(None, &args),
            vec![s("SELECT * FROM u WHERE id = {0}")]
        );
    }
    for m in [
        "FromSqlInterpolated",
        "ExecuteSqlInterpolated",
        "ExecuteSqlInterpolatedAsync",
        "FromSql",
    ] {
        assert!(
            sink(&format!("db.Users.{m}"), m).is_none(),
            "{m} must be safe"
        );
    }
    assert_eq!(
        cwe(sink_raw(
            "db.Database.ExecuteSqlCommand",
            "ExecuteSqlCommand",
            &["\"DELETE \" + id"]
        )),
        "CWE-89"
    );
    assert!(sink_raw(
        "db.Database.ExecuteSqlCommand",
        "ExecuteSqlCommand",
        &["$\"DELETE {id}\""]
    )
    .is_none());
    assert_eq!(
        cwe(sink_raw(
            "ctx.Database.SqlQuery<User>",
            "SqlQuery<User>",
            &["sql"]
        )),
        "CWE-89"
    );
}

// 4. Dapper
#[test]
fn dapper_template_only() {
    let h = sink("conn.Query<User>", "Query<User>").unwrap();
    assert_eq!(h.scope, SinkArgScope::Index(0));
    let args = [s("SELECT * FROM u WHERE id = @id"), AbstractValue::Tainted];
    assert!(h
        .relevant_args(None, &args)
        .iter()
        .all(|v| v.is_provably_safe_for(CWE_MASK_SQLI)));
    for m in [
        "QueryAsync",
        "QueryFirst",
        "QuerySingle",
        "Execute",
        "ExecuteAsync",
    ] {
        assert_eq!(cwe(sink(&format!("connection.{m}"), m)), "CWE-89", "{m}");
    }
    assert_eq!(
        cwe(sink(
            "_db.QueryFirstOrDefaultAsync<User>",
            "QueryFirstOrDefaultAsync<User>"
        )),
        "CWE-89"
    );
    assert_eq!(
        sink("SqlMapper.Query", "Query").unwrap().scope,
        SinkArgScope::Index(1)
    );
    assert!(sink("_mediator.Execute", "Execute").is_none());
    assert!(sink("items.Query", "Query").is_none());
}

// 5. ADO.NET
#[test]
fn ado_net_commands() {
    for t in [
        "SqlCommand",
        "NpgsqlCommand",
        "MySqlCommand",
        "SqliteCommand",
        "OdbcCommand",
    ] {
        let h = sink(&format!("new {t}"), t).unwrap();
        assert_eq!(h.cwe, "CWE-89");
        assert_eq!(h.scope, SinkArgScope::Index(0));
    }
    assert_eq!(
        cwe(sink("new System.Data.SqlClient.SqlCommand", "SqlCommand")),
        "CWE-89"
    );
    assert_eq!(cwe(sink("new SqlDataAdapter", "SqlDataAdapter")), "CWE-89");
    let h = sink("cmd.ExecuteReader", "ExecuteReader").unwrap();
    assert_eq!(h.scope, SinkArgScope::Receiver);
    assert_eq!(
        cwe(sink("command.ExecuteNonQuery", "ExecuteNonQuery")),
        "CWE-89"
    );
    assert!(sink("reader.ExecuteReader", "ExecuteReader").is_none());
}

// 6. Razor / Blazor
#[test]
fn razor_blazor() {
    assert_eq!(cwe(sink("Html.Raw", "Raw")), "CWE-79");
    assert_eq!(cwe(sink("@Html.Raw", "Raw")), "CWE-79");
    assert_eq!(cwe(sink("new HtmlString", "HtmlString")), "CWE-79");
    assert_eq!(cwe(sink("new MarkupString", "MarkupString")), "CWE-79");
    assert_eq!(
        cwe(sink("NavigationManager.NavigateTo", "NavigateTo")),
        "CWE-601"
    );
    assert_eq!(cwe(sink("Nav.NavigateTo", "NavigateTo")), "none");
    assert_eq!(
        cwe(match_cs_sink(
            "Nav.NavigateTo",
            "NavigateTo",
            Some("NavigationManager"),
            &[],
            &[]
        )),
        "CWE-601"
    );
    assert!(is_cs_source_param(
        "[SupplyParameterFromQuery] public string Q { get; set; }"
    ));
    assert!(is_cs_source_member("NavigationManager.Uri"));
    assert!(sink("Json.Raw", "Raw").is_none());
    // Blazor IJSRuntime eval TP vs normal JS interop FP refutation
    let eval_hit = match_cs_sink(
        "jsRuntime.InvokeVoidAsync",
        "InvokeVoidAsync",
        Some("IJSRuntime"),
        &[s("eval"), AbstractValue::Tainted],
        &["\"eval\"", "code"],
    );
    assert_eq!(cwe(eval_hit), "CWE-94");
    assert_eq!(eval_hit.unwrap().scope, SinkArgScope::Index(1));
    assert!(match_cs_sink(
        "jsRuntime.InvokeVoidAsync",
        "InvokeVoidAsync",
        Some("IJSRuntime"),
        &[s("console.log"), AbstractValue::Tainted],
        &["\"console.log\"", "msg"],
    )
    .is_none());
}

// 7. Nancy / Carter / FastEndpoints / ServiceStack
#[test]
fn nancy_carter_fastendpoints_servicestack() {
    assert!(is_cs_source_member("this.Request.Query[\"name\"]"));
    assert!(is_cs_source_member("req.Query[\"id\"]"));
    assert!(is_cs_source_member("request.Form[\"x\"]"));
    assert!(is_cs_source_call("this.Bind<User>", "Bind<User>"));
    assert!(is_cs_source_call("req.Bind<User>", "Bind<User>"));
    assert!(is_cs_source_call(
        "req.BindAndValidate<User>",
        "BindAndValidate<User>"
    ));
    assert!(is_cs_source_call("Query<int>", "Query<int>"));
    assert!(is_cs_source_call("Route<string>", "Route<string>"));
    assert!(is_cs_source_call("base.Request.GetParam", "GetParam"));
    assert!(is_cs_source_call("Request.Body.AsString", "AsString"));
    assert_eq!(cwe(sink("Response.AsRedirect", "AsRedirect")), "CWE-601");
    assert_eq!(cwe(sink("Response.AsFile", "AsFile")), "CWE-22");
    assert_eq!(
        cwe(sink("SendRedirectAsync", "SendRedirectAsync")),
        "CWE-601"
    );
    assert_eq!(cwe(sink("this.SendFileAsync", "SendFileAsync")), "CWE-22");
    assert_eq!(cwe(sink("HttpResult.Redirect", "Redirect")), "CWE-601");
    assert_eq!(cwe(sink("HttpResult.AsHtml", "AsHtml")), "CWE-79");
    assert_eq!(cwe(sink("res.Redirect", "Redirect")), "CWE-601");
    assert!(sink("router.Redirect", "Redirect").is_none());
}

// 8. Process / System.IO / HttpClient / WebClient
#[test]
fn process_file_http() {
    let h = sink("Process.Start", "Start").unwrap();
    assert_eq!(
        (h.cwe, h.mask, h.scope),
        ("CWE-78", CWE_MASK_CMDI, SinkArgScope::All)
    );
    assert_eq!(
        cwe(sink("System.Diagnostics.Process.Start", "Start")),
        "CWE-78"
    );
    let psi = sink("new ProcessStartInfo", "ProcessStartInfo").unwrap();
    assert_eq!((psi.cwe, psi.scope), ("CWE-78", SinkArgScope::All));
    assert!(sink("timer.Start", "Start").is_none());
    for m in ["ReadAllText", "WriteAllText", "Open", "OpenRead", "Delete"] {
        assert_eq!(cwe(sink(&format!("File.{m}"), m)), "CWE-22", "{m}");
    }
    assert_eq!(sink("File.Copy", "Copy").unwrap().scope, SinkArgScope::All);
    assert_eq!(
        sink("File.Replace", "Replace").unwrap().scope,
        SinkArgScope::All
    );
    assert_eq!(
        cwe(sink("System.IO.File.ReadAllBytes", "ReadAllBytes")),
        "CWE-22"
    );
    assert_eq!(cwe(sink("new FileStream", "FileStream")), "CWE-22");
    assert_eq!(
        sink("Directory.GetFiles", "GetFiles").unwrap().scope,
        SinkArgScope::All
    );
    assert!(sink("File.Exists", "Exists").is_none());
    let h = sink("_httpClient.GetAsync", "GetAsync").unwrap();
    assert_eq!((h.cwe, h.mask), ("CWE-918", 0));
    assert!(h.mask == 0 && AbstractValue::Sanitized(CWE_MASK_ALL_INJECTION).is_tainted_for(h.mask));
    // Arbitrary typed API clients must NOT fire SSRF; only actual HttpClient/WebClient/RestClient.
    assert!(sink("orderClient.GetAsync", "GetAsync").is_none());
    assert!(sink("userApiClient.GetAsync", "GetAsync").is_none());
    assert!(sink("client.GetStringAsync", "GetStringAsync").is_none());
    assert_eq!(
        cwe(match_cs_sink(
            "client.GetStringAsync",
            "GetStringAsync",
            Some("HttpClient"),
            &[AbstractValue::Tainted],
            &["url"],
        )),
        "CWE-918"
    );
    // Fixed-host URL prefixes (only path/query dynamic) must NOT fire SSRF.
    assert!(sink_raw(
        "_httpClient.GetAsync",
        "GetAsync",
        &["\"https://api.example.com/users/\" + id"]
    )
    .is_none());
    assert!(sink_raw(
        "_httpClient.GetAsync",
        "GetAsync",
        &["$\"https://api.example.com/users/{id}\""]
    )
    .is_none());
    assert_eq!(
        cwe(sink_raw(
            "_httpClient.GetAsync",
            "GetAsync",
            &["\"https://\" + host + \"/x\""]
        )),
        "CWE-918"
    );
    assert_eq!(
        cwe(sink("new WebClient().DownloadString", "DownloadString")),
        "CWE-918"
    );
    assert_eq!(cwe(sink("wc.DownloadString", "DownloadString")), "CWE-918");
    assert_eq!(cwe(sink("WebRequest.Create", "Create")), "CWE-918");
    assert!(sink("cache.GetAsync", "GetAsync").is_none());
    // Path.GetFileName("..") returns ".." -> NOT a CWE-22 sanitizer!
    assert_eq!(cs_sanitizer_mask("Path.GetFileName", "GetFileName"), None);
    assert_eq!(
        cs_sanitizer_mask("int.Parse", "Parse"),
        Some(CWE_MASK_ALL_INJECTION)
    );
    assert_eq!(
        cs_sanitizer_mask("Convert.ToInt32", "ToInt32"),
        Some(CWE_MASK_ALL_INJECTION)
    );
    assert_eq!(cs_sanitizer_mask("JsonDocument.Parse", "Parse"), None);
}

// 9. Deserialization
#[test]
fn deserialization() {
    let h = sink("new BinaryFormatter().Deserialize", "Deserialize").unwrap();
    assert_eq!(
        (h.cwe, h.mask, h.scope),
        ("CWE-502", CWE_MASK_DESER, SinkArgScope::Unconditional)
    );
    assert_eq!(
        cwe(sink("binaryFormatter.Deserialize", "Deserialize")),
        "CWE-502"
    );
    assert_eq!(
        cwe(match_cs_sink(
            "f.Deserialize",
            "Deserialize",
            Some("SoapFormatter"),
            &[],
            &[]
        )),
        "CWE-502"
    );
    assert_eq!(
        cwe(sink(
            "new NetDataContractSerializer().ReadObject",
            "ReadObject"
        )),
        "CWE-502"
    );
    assert_eq!(
        cwe(sink("losFormatter.Deserialize", "Deserialize")),
        "CWE-502"
    );
    assert!(sink("JsonSerializer.Deserialize<User>", "Deserialize<User>").is_none());
    assert_eq!(
        cwe(sink_raw(
            "new JavaScriptSerializer",
            "JavaScriptSerializer",
            &["new SimpleTypeResolver()"]
        )),
        "CWE-502"
    );
    assert!(sink("new JavaScriptSerializer", "JavaScriptSerializer").is_none());
    assert_eq!(
        cwe(sink_raw(
            "JsonConvert.DeserializeObject",
            "DeserializeObject",
            &[
                "json",
                "new JsonSerializerSettings { TypeNameHandling = TypeNameHandling.All }"
            ]
        )),
        "CWE-502"
    );
    assert!(sink_raw(
        "JsonConvert.DeserializeObject<User>",
        "DeserializeObject<User>",
        &["json"]
    )
    .is_none());
}

// 10. System.Xml
#[test]
fn system_xml() {
    // XmlDocument.XmlResolver defaults to null on .NET Core / .NET 5+ -> NOT flagged as XXE.
    assert!(sink("xmlDoc.LoadXml", "LoadXml").is_none());
    assert!(sink("doc.Load", "Load").is_none());
    assert!(match_cs_sink("d.Load", "Load", Some("XmlDocument"), &[], &[]).is_none());
    assert!(sink("Assembly.Load", "Load").is_none());
    assert!(sink("XDocument.Load", "Load").is_none());
    let h = sink("root.SelectNodes", "SelectNodes").unwrap();
    assert_eq!((h.cwe, h.mask), ("CWE-643", CWE_MASK_XPATHI));
    assert_eq!(cwe(sink("navigator.Select", "Select")), "CWE-643");
    assert_eq!(cwe(sink("nav.Evaluate", "Evaluate")), "CWE-643");
    assert_eq!(cwe(sink("XPathExpression.Compile", "Compile")), "CWE-643");
    assert!(
        sink("users.Select", "Select").is_none(),
        "LINQ Select is never XPath"
    );
    let xxe = sink_raw(
        "XmlReader.Create",
        "Create",
        &[
            "s",
            "new XmlReaderSettings { DtdProcessing = DtdProcessing.Parse }",
        ],
    )
    .unwrap();
    assert_eq!((xxe.cwe, xxe.mask), ("CWE-611", CWE_MASK_XXE));
    assert!(sink_raw("XmlReader.Create", "Create", &["s"]).is_none());
}

// 11. DirectoryServices & Cryptography
#[test]
fn ldap_and_crypto() {
    let h = sink("new DirectorySearcher", "DirectorySearcher").unwrap();
    assert_eq!(h.cwe, "CWE-90");
    assert_eq!(cwe(sink("new DirectoryEntry", "DirectoryEntry")), "CWE-90");
    assert_eq!(
        sink("searcher.FindAll", "FindAll").unwrap().scope,
        SinkArgScope::Receiver
    );
    assert_eq!(
        cs_sanitizer_mask("Encoder.LdapFilterEncode", "LdapFilterEncode"),
        Some(CWE_MASK_LDAPI)
    );
    assert_eq!(
        cs_sanitizer_mask(
            "Encoder.LdapDistinguishedNameEncode",
            "LdapDistinguishedNameEncode"
        ),
        None
    );
    assert_eq!(
        sink("new SearchRequest", "SearchRequest").unwrap().scope,
        SinkArgScope::All
    );
    for (f, m) in [
        ("MD5.Create", "Create"),
        ("SHA1.Create", "Create"),
        ("SHA1.HashData", "HashData"),
    ] {
        let h = sink(f, m).unwrap();
        assert_eq!((h.cwe, h.scope), ("CWE-328", SinkArgScope::Unconditional));
    }
    assert_eq!(
        cwe(sink(
            "new MD5CryptoServiceProvider",
            "MD5CryptoServiceProvider"
        )),
        "CWE-328"
    );
    assert_eq!(cwe(sink("DES.Create", "Create")), "CWE-327");
    assert_eq!(cwe(sink("RC2.Create", "Create")), "CWE-327");
    assert_eq!(
        cwe(sink(
            "new TripleDESCryptoServiceProvider",
            "TripleDESCryptoServiceProvider"
        )),
        "CWE-327"
    );
    assert!(sink("SHA256.Create", "Create").is_none());
    assert!(sink("Aes.Create", "Create").is_none());
    assert_eq!(
        cwe(sink_raw("HashAlgorithm.Create", "Create", &["\"MD5\""])),
        "CWE-328"
    );
}

#[test]
fn orm_nosql_and_rest_clients() {
    let raw =
        |r: &[&str]| -> Vec<AbstractValue> { r.iter().map(|_| AbstractValue::Tainted).collect() };
    let m = |f: &str, mn: &str, r: &[&str]| match_cs_sink(f, mn, None, &raw(r), r);
    // NHibernate
    assert_eq!(
        cwe(m("session.CreateSQLQuery", "CreateSQLQuery", &["sql"])),
        "CWE-89"
    );
    assert_eq!(
        cwe(m("_session.CreateQuery", "CreateQuery", &["hql"])),
        "CWE-89"
    );
    assert!(
        m("session.Query<User>", "Query<User>", &[]).is_none(),
        "NHibernate LINQ is safe"
    );
    // ServiceStack.OrmLite
    for mn in ["SqlList", "SqlColumn", "SqlScalar", "ExecuteSql"] {
        assert_eq!(
            cwe(m(&format!("db.{mn}<User>"), mn, &["sql"])),
            "CWE-89",
            "{mn}"
        );
    }
    assert_eq!(
        cwe(m("db.Select<User>", "Select<User>", &["\"Age > \" + age"])),
        "CWE-89"
    );
    assert!(m("db.Select<User>", "Select<User>", &["x => x.Age > age"]).is_none());
    let h = m(
        "db.Single<User>",
        "Single<User>",
        &["\"Id = @id\"", "new { id }"],
    )
    .unwrap();
    assert_eq!(h.scope, SinkArgScope::Index(0));
    // Linq2DB
    assert_eq!(cwe(m("db.SetCommand", "SetCommand", &["sql"])), "CWE-89");
    assert_eq!(cwe(m("db.Execute", "Execute", &["sql"])), "CWE-89");
    // Npgsql data source
    assert_eq!(
        cwe(m("dataSource.CreateCommand", "CreateCommand", &["sql"])),
        "CWE-89"
    );
    assert!(m("conn.CreateCommand", "CreateCommand", &[]).is_none());
    // Marten
    assert_eq!(
        cwe(m(
            "session.Query<User>",
            "Query<User>",
            &["\"where data->>'n' = '\" + n"]
        )),
        "CWE-89"
    );
    // MongoDB.Driver
    assert_eq!(
        cwe(m("new BsonDocument", "BsonDocument", &["\"$where\"", "js"])),
        "CWE-943"
    );
    assert_eq!(
        m("new BsonDocument", "BsonDocument", &["\"$where\"", "js"])
            .unwrap()
            .mask,
        0
    );
    assert_eq!(
        cwe(m(
            "new BsonDocument",
            "BsonDocument",
            &["\"$function\"", "js"]
        )),
        "CWE-943"
    );
    // Non-HTTP clients & non-SQL connections must not FP
    assert!(sink("redisClient.GetAsync", "GetAsync").is_none());
    assert!(sink("s3Client.GetAsync", "GetAsync").is_none());
    assert!(sink("cacheClient.GetStringAsync", "GetStringAsync").is_none());
    assert_eq!(cwe(sink("redisConn.Execute", "Execute")), "CWE-943");
    assert!(sink("hubConnection.Execute", "Execute").is_none());
    assert!(sink("sshConn.Execute", "Execute").is_none());
    assert!(sink("httpSession.Query", "Query").is_none());
    // Path.GetFullPath is a normalizer, NOT a sanitizer
    assert_eq!(cs_sanitizer_mask("Path.GetFullPath", "GetFullPath"), None);
    assert!(is_cs_path_normalizer("Path.GetFullPath", "GetFullPath"));
    assert_eq!(cs_sanitizer_mask("domSanitizer.Sanitize", "Sanitize"), None);
    assert_eq!(
        cs_sanitizer_mask("htmlSanitizer.Sanitize", "Sanitize"),
        Some(CWE_MASK_XSS)
    );
    assert_eq!(
        m("new BsonDocument", "BsonDocument", &["\"$where\"", "js"])
            .unwrap()
            .scope,
        SinkArgScope::Index(1)
    );
    assert!(m("new BsonDocument", "BsonDocument", &["\"name\"", "n"]).is_none());
    assert_eq!(cwe(m("BsonDocument.Parse", "Parse", &["json"])), "CWE-943");
    assert_eq!(
        cwe(m(
            "collection.Find",
            "Find",
            &["\"{ name: '\" + n + \"' }\""]
        )),
        "CWE-943"
    );
    assert!(m("collection.Find", "Find", &["x => x.Name == n"]).is_none());
    assert!(m(
        "collection.Find",
        "Find",
        &["Builders<User>.Filter.Eq(\"name\", n)"]
    )
    .is_none());
    // StackExchange.Redis
    assert_eq!(
        cwe(m(
            "db.ScriptEvaluate",
            "ScriptEvaluate",
            &["script", "keys"]
        )),
        "CWE-94"
    );
    assert_eq!(
        m("db.ScriptEvaluate", "ScriptEvaluate", &["s"])
            .unwrap()
            .mask,
        CWE_MASK_CODE
    );
    assert_eq!(cwe(m("redis.Execute", "Execute", &["cmd"])), "CWE-943");
    assert!(m("redis.StringGet", "StringGet", &["key"]).is_none());
    // Refit / RestSharp
    assert_eq!(
        cwe(m("RestService.For<IApi>", "For<IApi>", &["url"])),
        "CWE-918"
    );
    assert_eq!(cwe(m("new RestClient", "RestClient", &["url"])), "CWE-918");
    assert_eq!(
        cwe(m("new RestRequest", "RestRequest", &["path"])),
        "CWE-918"
    );
    // MassTransit
    assert!(is_cs_source_member("context.Message"));
    assert!(!is_cs_source_member("ex.Message"));
}

#[test]
fn redirect_mask_and_prefilter() {
    assert_eq!(
        sink("Redirect", "Redirect").unwrap().mask,
        CWE_MASK_REDIRECT
    );
    assert!(might_contain_cs_sink("var c = new SqlCommand(sql, conn);"));
    assert!(might_contain_cs_sink("return Redirect(url);"));
    assert!(might_contain_cs_sink("var h = MD5.Create();"));
    assert!(!might_contain_cs_sink(
        "public class Foo { int Add(int a, int b) => a + b; }"
    ));
}

// ---------------------------------------------------------------------------------------------
// Expanded catalog tests: TP detection + FP refutation across all added .NET ecosystems
// ---------------------------------------------------------------------------------------------

#[test]
fn web_rpc_messaging_and_cloud_sources_and_sinks() {
    // SignalR
    assert!(is_cs_source_call(
        "Context.GetHttpContext",
        "GetHttpContext"
    ));
    assert_eq!(
        cwe(sink_raw(
            "new HubConnectionBuilder().WithUrl",
            "WithUrl",
            &["hubUrl"]
        )),
        "CWE-918"
    );
    assert!(sink_raw(
        "new HubConnectionBuilder().WithUrl",
        "WithUrl",
        &["\"https://chat.example.com/hub\""]
    )
    .is_none());
    // Grpc.AspNetCore & Grpc.Net.Client
    assert!(is_cs_source_member("context.RequestHeaders"));
    assert_eq!(
        cwe(sink_raw("GrpcChannel.ForAddress", "ForAddress", &["addr"])),
        "CWE-918"
    );
    assert!(sink_raw(
        "GrpcChannel.ForAddress",
        "ForAddress",
        &["\"https://grpc.example.com/v1\""]
    )
    .is_none());
    // HotChocolate & GraphQL.NET
    assert!(is_cs_source_param("[Argument] string search"));
    assert!(!is_cs_source_param("[Argument] int limit"));
    assert!(is_cs_source_call(
        "context.ArgumentValue<string>",
        "ArgumentValue<string>"
    ));
    assert!(is_cs_source_call(
        "context.GetArgument<string>",
        "GetArgument<string>"
    ));
    assert!(is_cs_source_member("context.Arguments"));
    // OData
    assert!(is_cs_source_param("ODataQueryOptions<User> options"));
    assert!(is_cs_source_member("options.Filter.RawValue"));
    assert!(is_cs_source_member("odataOptions.RawValues"));
    // YARP
    let yarp = sink_raw(
        "httpForwarder.SendAsync",
        "SendAsync",
        &["httpContext", "destUrl", "httpClient"],
    )
    .unwrap();
    assert_eq!(
        (yarp.cwe, yarp.mask, yarp.scope),
        ("CWE-918", 0, SinkArgScope::Index(1))
    );
    assert!(sink_raw(
        "httpForwarder.SendAsync",
        "SendAsync",
        &[
            "httpContext",
            "\"https://backend.internal/api\"",
            "httpClient"
        ]
    )
    .is_none());
    // Ocelot
    assert!(is_cs_source_param("DownstreamRequest req"));
    assert!(is_cs_source_call(
        "HttpContext.Items.DownstreamRequest",
        "DownstreamRequest"
    ));
    // OpenRasta
    assert!(is_cs_source_member("CommunicationContext.Request"));
    assert_eq!(
        cwe(sink_raw(
            "new OperationResult.SeeOther",
            "SeeOther",
            &["url"]
        )),
        "CWE-601"
    );
    // Giraffe / Suave Interop
    assert!(is_cs_source_call(
        "ctx.BindQueryString<Search>",
        "BindQueryString<Search>"
    ));
    assert_eq!(
        cwe(sink_raw(
            "redirectTo",
            "redirectTo",
            &["false", "targetUrl"]
        )),
        "CWE-601"
    );
    assert_eq!(
        cwe(sink_raw("htmlString", "htmlString", &["body"])),
        "CWE-79"
    );
    // WCF
    assert!(is_cs_source_member(
        "OperationContext.Current.IncomingMessageHeaders"
    ));
    assert!(is_cs_source_member(
        "WebOperationContext.Current.IncomingRequest"
    ));
    assert_eq!(
        cwe(sink_raw("new EndpointAddress", "EndpointAddress", &["uri"])),
        "CWE-918"
    );
    // NServiceBus, Rebus, Wolverine, MediatR
    assert!(is_cs_source_member("context.MessageHeaders"));
    assert!(is_cs_source_member("MessageContext.Current.Headers"));
    assert!(is_cs_source_member("context.Envelope"));
    assert!(is_cs_source_member("envelope.Headers"));
    assert!(sink("mediator.Send", "Send").is_none());
    assert!(sink("_mediator.Execute", "Execute").is_none());
    // Azure Functions & AWS Lambda .NET
    assert!(is_cs_source_param(
        "[HttpTrigger(AuthorizationLevel.Function)] HttpRequestData req"
    ));
    assert!(is_cs_source_param("HttpRequestData req"));
    assert!(is_cs_source_call(
        "req.ReadAsStringAsync",
        "ReadAsStringAsync"
    ));
    assert!(is_cs_source_param("APIGatewayProxyRequest request"));
    assert!(is_cs_source_member("request.QueryStringParameters[\"id\"]"));
    assert!(is_cs_source_member("ev.PathParameters[\"slug\"]"));
    // Hangfire & Quartz.NET
    assert!(is_cs_source_call(
        "dashboardContext.Request.GetQuery",
        "GetQuery"
    ));
    assert!(is_cs_source_member("context.MergedJobDataMap"));
    assert!(is_cs_source_call("jobDataMap.GetString", "GetString"));
    assert!(!is_cs_source_call("configMap.GetString", "GetString"));
}

#[test]
fn expanded_sql_orms_and_drivers() {
    // Additional ADO.NET drivers
    for ctor in [
        "NpgsqlBatchCommand",
        "MySqlBatchCommand",
        "SQLiteCommand",
        "OleDbCommand",
        "OracleCommand",
        "FbCommand",
        "DB2Command",
        "ClickHouseCommand",
        "DuckDBCommand",
        "SnowflakeDbCommand",
    ] {
        let h = sink_raw(&format!("new {ctor}"), ctor, &["sql"]).unwrap();
        assert_eq!(
            (h.cwe, h.scope),
            ("CWE-89", SinkArgScope::Index(0)),
            "{ctor}"
        );
    }
    // MySql.Data MySqlHelper (SQL is arg 1, conn is arg 0)
    let mh = sink_raw(
        "MySqlHelper.ExecuteReader",
        "ExecuteReader",
        &["conn", "sql"],
    )
    .unwrap();
    assert_eq!((mh.cwe, mh.scope), ("CWE-89", SinkArgScope::Index(1)));
    // Linq2DB Sql.Expr
    assert_eq!(
        cwe(sink_raw("Sql.Expr<int>", "Expr<int>", &["rawSql"])),
        "CWE-89"
    );
    // RepoDb
    assert_eq!(
        cwe(sink_raw(
            "conn.ExecuteQuery<User>",
            "ExecuteQuery<User>",
            &["sql"]
        )),
        "CWE-89"
    );
    assert_eq!(
        cwe(sink_raw(
            "conn.ExecuteNonQuery",
            "ExecuteNonQuery",
            &["sql"]
        )),
        "CWE-89"
    );
    // PetaPoco / NPoco (TP raw SQL + FP lambda/no-arg)
    assert_eq!(
        cwe(sink_raw("db.Fetch<User>", "Fetch<User>", &["sql"])),
        "CWE-89"
    );
    assert!(sink_raw("db.Fetch<User>", "Fetch<User>", &["x => x.Active"]).is_none());
    assert!(sink("db.Fetch<User>", "Fetch<User>").is_none());
    assert_eq!(
        cwe(sink_raw("Sql.Builder.Append", "Append", &["rawClause"])),
        "CWE-89"
    );
    assert_eq!(cwe(sink_raw("new PetaPoco.Sql", "Sql", &["sql"])), "CWE-89");
    assert_eq!(cwe(sink_raw("new NPoco.Sql", "Sql", &["sql"])), "CWE-89");
    assert!(sink("db.SingleOrDefaultById<User>", "SingleOrDefaultById<User>").is_none());
    // SqlKata (TP raw clauses + FP parameterized Where)
    for m in [
        "WhereRaw",
        "OrWhereRaw",
        "SelectRaw",
        "OrderByRaw",
        "HavingRaw",
        "FromRaw",
    ] {
        let h = sink_raw(&format!("query.{m}"), m, &["rawClause", "param"]).unwrap();
        assert_eq!((h.cwe, h.scope), ("CWE-89", SinkArgScope::Index(0)), "{m}");
    }
    assert!(sink_raw("query.Where", "Where", &["\"Status\"", "status"]).is_none());
    // Insight.Database
    assert_eq!(
        cwe(sink_raw("conn.QuerySql<User>", "QuerySql<User>", &["sql"])),
        "CWE-89"
    );
    assert_eq!(
        cwe(sink_raw(
            "conn.SingleSqlAsync<User>",
            "SingleSqlAsync<User>",
            &["sql"]
        )),
        "CWE-89"
    );
    // SqlSugar & FreeSql
    assert_eq!(
        cwe(sink_raw(
            "db.Ado.SqlQuery<User>",
            "SqlQuery<User>",
            &["sql"]
        )),
        "CWE-89"
    );
    assert_eq!(
        cwe(sink_raw(
            "db.SqlQueryable<User>",
            "SqlQueryable<User>",
            &["sql"]
        )),
        "CWE-89"
    );
    assert_eq!(
        cwe(sink_raw("fsql.Ado.Query<User>", "Query<User>", &["sql"])),
        "CWE-89"
    );
    assert_eq!(
        cwe(sink_raw(
            "fsql.Ado.ExecuteNonQuery",
            "ExecuteNonQuery",
            &["sql"]
        )),
        "CWE-89"
    );
    // Tortuga.Chain, MightyORM, SubSonic, LLBLGen Pro
    assert_eq!(cwe(sink_raw("dataSource.Sql", "Sql", &["sql"])), "CWE-89");
    assert!(sink_raw("dataSource.From", "From", &["\"Users\""]).is_none());
    assert_eq!(
        cwe(sink_raw("mighty.QueryFromSql", "QueryFromSql", &["sql"])),
        "CWE-89"
    );
    assert_eq!(
        cwe(sink_raw("new CodingHorror", "CodingHorror", &["sql"])),
        "CWE-89"
    );
    assert_eq!(
        cwe(sink_raw("new InlineQuery().Execute", "Execute", &["sql"])),
        "CWE-89"
    );
    assert_eq!(
        cwe(sink_raw(
            "new PlainSQLRetrievalQuery",
            "PlainSQLRetrievalQuery",
            &["sql"]
        )),
        "CWE-89"
    );
}

#[test]
fn expanded_nosql_search_and_cache() {
    // ServiceStack.Redis & CSRedis
    let lua = sink_raw(
        "redisClient.ExecLuaAsString",
        "ExecLuaAsString",
        &["script"],
    )
    .unwrap();
    assert_eq!(
        (lua.cwe, lua.mask, lua.scope),
        ("CWE-94", CWE_MASK_CODE, SinkArgScope::Index(0))
    );
    assert_eq!(
        cwe(sink_raw("redisClient.Custom", "Custom", &["cmd"])),
        "CWE-943"
    );
    assert_eq!(
        cwe(sink_raw("RedisHelper.Eval", "Eval", &["lua", "key"])),
        "CWE-94"
    );
    // CouchbaseNetClient N1QL (mask == 0 for CWE-943)
    let cb = sink_raw("cluster.QueryAsync<Doc>", "QueryAsync<Doc>", &["n1ql"]).unwrap();
    assert_eq!(
        (cb.cwe, cb.mask, cb.scope),
        ("CWE-943", 0, SinkArgScope::Index(0))
    );
    // CassandraCSharpDriver CQL
    assert_eq!(
        cwe(sink_raw("new SimpleStatement", "SimpleStatement", &["cql"])),
        "CWE-943"
    );
    assert_eq!(
        cwe(sink_raw("cassandraSession.Execute", "Execute", &["cql"])),
        "CWE-943"
    );
    // Neo4j.Driver Cypher
    assert_eq!(
        cwe(sink_raw(
            "driver.ExecutableQuery",
            "ExecutableQuery",
            &["cypher"]
        )),
        "CWE-943"
    );
    assert_eq!(
        cwe(sink_typed(
            "session.RunAsync",
            "RunAsync",
            "IAsyncSession",
            &["cypher", "params"]
        )),
        "CWE-943"
    );
    // NEST & Elastic.Clients.Elasticsearch
    assert_eq!(
        cwe(sink_raw(
            "elasticClient.LowLevel.Search<string>",
            "Search<string>",
            &["body"]
        )),
        "CWE-943"
    );
    assert_eq!(
        cwe(sink_raw("new RawQuery", "RawQuery", &["raw"])),
        "CWE-943"
    );
    assert_eq!(
        cwe(sink_raw("Script.Inline", "Inline", &["painless"])),
        "CWE-94"
    );
    assert_eq!(
        cwe(sink_raw(
            "elasticClient.Transport.RequestAsync<string>",
            "RequestAsync<string>",
            &["postData"]
        )),
        "CWE-943"
    );
    assert_eq!(
        cwe(sink_raw("new QueryStringQuery", "QueryStringQuery", &["q"])),
        "CWE-943"
    );
    // RavenDB
    assert_eq!(
        cwe(sink_raw(
            "session.Advanced.RawQuery<User>",
            "RawQuery<User>",
            &["rql"]
        )),
        "CWE-943"
    );
    // Azure.Cosmos (TP raw string vs parameterized QueryDefinition)
    let qd = sink_raw("new QueryDefinition", "QueryDefinition", &["sql"]).unwrap();
    assert_eq!((qd.cwe, qd.scope), ("CWE-943", SinkArgScope::Index(0)));
    assert_eq!(
        cwe(sink_raw(
            "container.GetItemQueryIterator<Item>",
            "GetItemQueryIterator<Item>",
            &["sql"]
        )),
        "CWE-943"
    );
    assert!(sink_raw(
        "container.GetItemQueryIterator<Item>",
        "GetItemQueryIterator<Item>",
        &["new QueryDefinition(\"SELECT * FROM c WHERE c.id = @id\")"]
    )
    .is_none());
    // LiteDB & Amazon.DynamoDBv2
    assert_eq!(
        cwe(sink_raw("liteDb.Execute", "Execute", &["sql"])),
        "CWE-943"
    );
    assert_eq!(
        cwe(sink_raw(
            "dynamoDb.ExecuteStatementAsync",
            "ExecuteStatementAsync",
            &["partiql"]
        )),
        "CWE-943"
    );
    assert_eq!(
        cwe(sink_raw(
            "new ExecuteStatementRequest",
            "ExecuteStatementRequest",
            &["partiql"]
        )),
        "CWE-943"
    );
}

#[test]
fn expanded_http_net_and_browsers() {
    // Flurl.Http (TP + fixed-host FP + generic client FP)
    assert_eq!(
        cwe(sink_raw("flurlClient.Request", "Request", &["url"])),
        "CWE-918"
    );
    assert_eq!(
        cwe(sink_raw("new FlurlRequest", "FlurlRequest", &["url"])),
        "CWE-918"
    );
    assert_eq!(
        cwe(sink_raw(
            "flurlReq.PostJsonAsync",
            "PostJsonAsync",
            &["url"]
        )),
        "CWE-918"
    );
    assert!(sink_raw(
        "new FlurlRequest",
        "FlurlRequest",
        &["\"https://api.example.com/v1/\" + id"]
    )
    .is_none());
    // Polly resilience pipelines must NOT FP as SQL/NoSQL/SSRF
    assert!(sink_raw("retryPolicy.ExecuteAsync", "ExecuteAsync", &["action"]).is_none());
    assert!(sink_raw("pollyPipeline.ExecuteAsync", "ExecuteAsync", &["action"]).is_none());
    // GraphQL.Client
    assert_eq!(
        cwe(sink_raw(
            "new GraphQLHttpClient",
            "GraphQLHttpClient",
            &["endpoint"]
        )),
        "CWE-918"
    );
    // System.Net.Dns & System.Net.Sockets
    assert_eq!(
        cwe(sink_raw(
            "Dns.GetHostEntryAsync",
            "GetHostEntryAsync",
            &["host"]
        )),
        "CWE-918"
    );
    assert_eq!(
        cwe(sink_raw(
            "tcpClient.ConnectAsync",
            "ConnectAsync",
            &["host", "80"]
        )),
        "CWE-918"
    );
    assert_eq!(
        cwe(sink_raw("new TcpClient", "TcpClient", &["host", "80"])),
        "CWE-918"
    );
    // Playwright.NET & PuppeteerSharp
    assert_eq!(
        cwe(sink_raw("page.GotoAsync", "GotoAsync", &["url"])),
        "CWE-918"
    );
    assert_eq!(
        cwe(sink_raw("page.GoToAsync", "GoToAsync", &["url"])),
        "CWE-918"
    );
    assert!(sink_raw(
        "page.GotoAsync",
        "GotoAsync",
        &["\"https://app.example.com/home\""]
    )
    .is_none());
    assert_eq!(
        cwe(sink_raw(
            "page.SetContentAsync",
            "SetContentAsync",
            &["html"]
        )),
        "CWE-79"
    );
    assert_eq!(
        cwe(sink_raw("page.EvaluateAsync", "EvaluateAsync", &["js"])),
        "CWE-94"
    );
    assert_eq!(
        cwe(sink_raw(
            "page.EvaluateExpressionAsync",
            "EvaluateExpressionAsync",
            &["js"]
        )),
        "CWE-94"
    );
    // AngleSharp & HtmlAgilityPack HtmlWeb
    assert_eq!(
        cwe(sink_raw("browsingContext.OpenAsync", "OpenAsync", &["url"])),
        "CWE-918"
    );
    assert_eq!(
        cwe(sink_raw(
            "htmlWeb.LoadFromWebAsync",
            "LoadFromWebAsync",
            &["url"]
        )),
        "CWE-918"
    );
    assert!(sink_raw(
        "htmlWeb.Load",
        "Load",
        &["\"https://docs.example.com/page\""]
    )
    .is_none());
}

#[test]
fn templates_script_eval_and_shell_exec() {
    // Template engines (SSTI CWE-94)
    assert_eq!(
        cwe(sink_raw(
            "Engine.Razor.RunCompile",
            "RunCompile",
            &["tpl", "\"k\""]
        )),
        "CWE-94"
    );
    let rl = sink_raw(
        "razorLight.CompileRenderStringAsync",
        "CompileRenderStringAsync",
        &["\"key\"", "tpl", "model"],
    )
    .unwrap();
    assert_eq!((rl.cwe, rl.scope), ("CWE-94", SinkArgScope::Index(1)));
    assert_eq!(cwe(sink_raw("Template.Parse", "Parse", &["tpl"])), "CWE-94");
    assert_eq!(
        cwe(sink_raw("Template.ParseLiquid", "ParseLiquid", &["tpl"])),
        "CWE-94"
    );
    assert_eq!(
        cwe(sink_raw("fluidParser.Parse", "Parse", &["tpl"])),
        "CWE-94"
    );
    assert_eq!(
        cwe(sink_raw("Handlebars.Compile", "Compile", &["tpl"])),
        "CWE-94"
    );
    assert_eq!(
        cwe(sink_raw("stubble.Render", "Render", &["tpl", "view"])),
        "CWE-94"
    );
    // Script & expression evaluators (CWE-94)
    assert_eq!(
        cwe(sink_raw(
            "CSharpScript.EvaluateAsync",
            "EvaluateAsync",
            &["code"]
        )),
        "CWE-94"
    );
    assert_eq!(
        cwe(sink_raw("new Engine().Execute", "Execute", &["js"])),
        "CWE-94"
    );
    assert_eq!(
        cwe(sink_typed(
            "v8.Execute",
            "Execute",
            "V8ScriptEngine",
            &["js"]
        )),
        "CWE-94"
    );
    assert_eq!(
        cwe(sink_raw("lua.DoString", "DoString", &["code"])),
        "CWE-94"
    );
    assert_eq!(
        cwe(sink_raw("interpreter.Eval", "Eval", &["expr"])),
        "CWE-94"
    );
    assert_eq!(
        cwe(sink_raw(
            "DynamicExpressionParser.ParseLambda",
            "ParseLambda",
            &["typeof(User)", "expr"]
        )),
        "CWE-94"
    );
    assert_eq!(
        cwe(sink_typed(
            "users.Where",
            "Where",
            "IQueryable",
            &["\"Name == \" + input"]
        )),
        "CWE-94"
    );
    // Standard LINQ lambda must NEVER FP as Dynamic LINQ!
    assert!(sink_typed(
        "users.Where",
        "Where",
        "IQueryable",
        &["u => u.Name == input"]
    )
    .is_none());
    assert_eq!(
        cwe(sink_raw("new NCalc.Expression", "Expression", &["expr"])),
        "CWE-94"
    );
    assert_eq!(
        cwe(sink_raw(
            "new AsyncExpression",
            "AsyncExpression",
            &["expr"]
        )),
        "CWE-94"
    );
    // Shell & process runners (CWE-78) + SFTP (CWE-22)
    assert_eq!(cwe(sink_raw("Cli.Wrap", "Wrap", &["cmd"])), "CWE-78");
    assert_eq!(
        cwe(sink_raw("Command.Run", "Run", &["\"sh\"", "args"])),
        "CWE-78"
    );
    assert_eq!(
        cwe(sink_raw(
            "Command.ReadAsync",
            "ReadAsync",
            &["\"sh\"", "args"]
        )),
        "CWE-78"
    );
    assert_eq!(
        cwe(sink_raw("sshClient.RunCommand", "RunCommand", &["cmd"])),
        "CWE-78"
    );
    assert_eq!(
        cwe(sink_raw(
            "sftpClient.DownloadFile",
            "DownloadFile",
            &["remotePath"]
        )),
        "CWE-22"
    );
    assert_eq!(
        cwe(sink_raw("ps.AddScript", "AddScript", &["script"])),
        "CWE-78"
    );
    assert_eq!(
        cwe(sink_typed(
            "shell.AddCommand",
            "AddCommand",
            "PowerShell",
            &["cmd"]
        )),
        "CWE-78"
    );
}

#[test]
fn expanded_deser_xml_ldap_crypto_archive_and_sanitizers() {
    // MessagePack-CSharp: Typeless is CWE-502, typed Deserialize<T> is safe!
    assert_eq!(
        cwe(sink_raw(
            "MessagePackSerializer.Typeless.Deserialize",
            "Deserialize",
            &["bytes"]
        )),
        "CWE-502"
    );
    assert_eq!(
        cwe(sink_raw(
            "MessagePackSerializer.Deserialize<object>",
            "Deserialize<object>",
            &["bytes", "TypelessContractlessStandardResolver.Options"]
        )),
        "CWE-502"
    );
    assert!(sink_raw(
        "MessagePackSerializer.Deserialize<User>",
        "Deserialize<User>",
        &["bytes"]
    )
    .is_none());
    // YamlDotNet: safe default vs polymorphic TypeDiscriminatingNodeDeserializer
    assert!(sink_raw(
        "yamlDeserializer.Deserialize<Config>",
        "Deserialize<Config>",
        &["yaml"]
    )
    .is_none());
    assert_eq!(
        cwe(sink_raw(
            "builder.WithTypeDiscriminatingNodeDeserializer",
            "WithTypeDiscriminatingNodeDeserializer",
            &["o => {}"]
        )),
        "CWE-502"
    );
    // XmlSerializer / DataContractSerializer: typeof(T) safe, Type.GetType dynamic CWE-502
    assert!(sink_raw("new XmlSerializer", "XmlSerializer", &["typeof(User)"]).is_none());
    assert!(sink_raw(
        "new DataContractSerializer",
        "DataContractSerializer",
        &["typeof(User)"]
    )
    .is_none());
    assert_eq!(
        cwe(sink_raw(
            "new XmlSerializer",
            "XmlSerializer",
            &["Type.GetType(name)"]
        )),
        "CWE-502"
    );
    assert_eq!(
        cwe(sink_raw(
            "new DataContractSerializer",
            "DataContractSerializer",
            &["Type.GetType(name)"]
        )),
        "CWE-502"
    );
    // FsPickler, Hyperion, Wire, SharpSerializer
    assert_eq!(
        cwe(sink("fsPickler.UnPickle<object>", "UnPickle<object>")),
        "CWE-502"
    );
    assert_eq!(
        cwe(sink(
            "hyperionSerializer.Deserialize<object>",
            "Deserialize<object>"
        )),
        "CWE-502"
    );
    assert_eq!(
        cwe(sink("new Wire.Serializer().Deserialize", "Deserialize")),
        "CWE-502"
    );
    assert_eq!(
        cwe(sink("new SharpSerializer().Deserialize", "Deserialize")),
        "CWE-502"
    );
    // System.Xml.Linq XPath
    assert_eq!(
        cwe(sink_raw(
            "xdoc.XPathSelectElements",
            "XPathSelectElements",
            &["xpath"]
        )),
        "CWE-643"
    );
    assert_eq!(
        sink_raw(
            "Extensions.XPathEvaluate",
            "XPathEvaluate",
            &["doc", "xpath"]
        )
        .unwrap()
        .scope,
        SinkArgScope::Index(1)
    );
    // System.DirectoryServices.Protocols & Novell.Directory.Ldap
    assert_eq!(
        cwe(sink_raw(
            "ldapConn.SendRequest",
            "SendRequest",
            &["searchReq"]
        )),
        "CWE-90"
    );
    let novell = sink_raw(
        "ldapConnection.Search",
        "Search",
        &["baseDn", "scope", "filter", "attrs", "false"],
    )
    .unwrap();
    assert_eq!(
        (novell.cwe, novell.scope),
        ("CWE-90", SinkArgScope::FirstN(3))
    );
    // System.Security.Cryptography ECB & BouncyCastle.Cryptography weak crypto
    assert_eq!(cwe(sink("aes.EncryptEcb", "EncryptEcb")), "CWE-327");
    assert_eq!(
        cwe(sink_raw(
            "new RijndaelManaged",
            "RijndaelManaged",
            &["CipherMode.ECB"]
        )),
        "CWE-327"
    );
    assert!(sink("new RijndaelManaged", "RijndaelManaged").is_none());
    // No collision of RIPEMD-160 is known.
    assert!(sink("new RipeMD160Digest", "RipeMD160Digest").is_none());
    for hash_ctor in ["MD5Digest", "Sha1Digest", "MD4Digest"] {
        assert_eq!(cwe(sink(&format!("new {hash_ctor}"), hash_ctor)), "CWE-328");
    }
    for cipher_ctor in [
        "DesEngine",
        "DesEdeEngine",
        "RC4Engine",
        "RC2Engine",
        "BlowfishEngine",
    ] {
        assert_eq!(
            cwe(sink(&format!("new {cipher_ctor}"), cipher_ctor)),
            "CWE-327"
        );
    }
    // System.IO.Compression & SharpCompress (ZipSlip CWE-22)
    let zip = sink_raw(
        "ZipFile.ExtractToDirectory",
        "ExtractToDirectory",
        &["zipPath", "destDir"],
    )
    .unwrap();
    assert_eq!((zip.cwe, zip.mask), ("CWE-22", CWE_MASK_PATH));
    assert_eq!(
        cwe(sink_raw(
            "entry.ExtractToFile",
            "ExtractToFile",
            &["destPath"]
        )),
        "CWE-22"
    );
    assert_eq!(
        cwe(sink_raw(
            "archive.WriteToDirectory",
            "WriteToDirectory",
            &["destDir"]
        )),
        "CWE-22"
    );
    assert_eq!(
        cwe(sink_raw(
            "reader.WriteEntryToDirectory",
            "WriteEntryToDirectory",
            &["destDir"]
        )),
        "CWE-22"
    );
    // Sanitizers & CWE-typed isolation checks
    assert_eq!(
        cs_sanitizer_mask("WebUtility.HtmlEncode", "HtmlEncode"),
        Some(CWE_MASK_XSS)
    );
    assert_eq!(
        cs_sanitizer_mask("WebUtility.UrlEncode", "UrlEncode"),
        Some(CWE_MASK_XSS | CWE_MASK_CRLF)
    );
    assert_eq!(
        cs_sanitizer_mask("JavaScriptEncoder.Default.Encode", "Encode"),
        Some(CWE_MASK_XSS)
    );
    assert_eq!(
        cs_sanitizer_mask("SecurityElement.Escape", "Escape"),
        Some(CWE_MASK_XSS)
    );
    assert_eq!(
        cs_sanitizer_mask("Sanitizer.GetSafeHtmlFragment", "GetSafeHtmlFragment"),
        Some(CWE_MASK_XSS)
    );
    // Wrong-CWE sanitizer trap: HTML encoder MUST remain tainted for SQLi, CMDi, Path, LDAP, Redirect!
    let xss_only = cs_sanitizer_mask("WebUtility.HtmlEncode", "HtmlEncode").unwrap();
    for other_mask in [
        CWE_MASK_SQLI,
        CWE_MASK_CMDI,
        CWE_MASK_PATH,
        CWE_MASK_LDAPI,
        CWE_MASK_REDIRECT,
    ] {
        assert!(AbstractValue::Sanitized(xss_only).is_tainted_for(other_mask));
    }
}

#[test]
fn prefilter_parity_for_expanded_sinks() {
    let samples = [
        "query.WhereRaw(filter);",
        "fsql.Ado.ExecuteNonQuery(sql);",
        "new CodingHorror(sql).Execute();",
        "cluster.QueryAsync<Doc>(n1ql);",
        "new SimpleStatement(cql);",
        "driver.ExecutableQuery(cypher);",
        "session.Advanced.RawQuery<Doc>(rql);",
        "new QueryDefinition(sql);",
        "dynamo.ExecuteStatementAsync(req);",
        "flurlClient.Request(url);",
        "new GraphQLHttpClient(url, serializer);",
        "httpForwarder.SendAsync(ctx, dest, client);",
        "GrpcChannel.ForAddress(addr);",
        "Dns.GetHostEntryAsync(host);",
        "page.GotoAsync(url);",
        "browsingContext.OpenAsync(url);",
        "razorLight.CompileRenderStringAsync(key, tpl, model);",
        "Template.Parse(userTemplate);",
        "fluidParser.Parse(userTemplate);",
        "Handlebars.Compile(userTemplate);",
        "CSharpScript.EvaluateAsync(code);",
        "lua.DoString(code);",
        "interpreter.Eval(expr);",
        "Cli.Wrap(exe);",
        "Command.Run(\"sh\", args);",
        "sshClient.RunCommand(cmd);",
        "ps.AddScript(script);",
        "MessagePackSerializer.Typeless.Deserialize(bytes);",
        "ZipFile.ExtractToDirectory(src, dst);",
        "archive.WriteToDirectory(dst);",
        "new MD4Digest();",
        "new RC4Engine();",
        "aes.EncryptEcb(pt, PaddingMode.PKCS7);",
        "xdoc.XPathSelectElements(expr);",
        "ldapConnection.Search(dn, 2, filter, null, false);",
    ];
    for sample in samples {
        assert!(
            might_contain_cs_sink(sample),
            "SINK_TOKENS prefilter missed: {sample}"
        );
    }
    // Round 2 audit: string.Format fixed-host URL exemption vs host-injectable SSRF.
    assert!(sink_raw(
        "httpClient.GetStringAsync",
        "GetStringAsync",
        &["string.Format(\"https://api.example.com/v1/{0}\", id)"]
    )
    .is_none());
    assert_eq!(
        cwe(sink_raw(
            "httpClient.GetStringAsync",
            "GetStringAsync",
            &["string.Format(\"https://{0}/v1\", host)"]
        )),
        "CWE-918"
    );
}

#[test]
fn round4_binaryformatter_locals_wrong_cwe_sanitizers_and_collisions() {
    // Untyped formatter locals (`var bf = new BinaryFormatter(); bf.Deserialize(ms)`) inspect arg 0.
    for call in [
        "bf.Deserialize",
        "formatter.Deserialize",
        "_formatter.Deserialize",
        "binFormatter.Deserialize",
        "bf.UnsafeDeserialize",
    ] {
        let m = call.rsplit('.').next().unwrap();
        let h = sink_raw(call, m, &["ms"]).unwrap();
        assert_eq!(
            (h.cwe, h.mask, h.scope),
            ("CWE-502", CWE_MASK_DESER, SinkArgScope::Index(0)),
            "{call}"
        );
    }
    assert_eq!(
        sink_raw("soapFormatter.Deserialize", "Deserialize", &["ms"])
            .unwrap()
            .scope,
        SinkArgScope::Unconditional
    );
    // Safe formatters / typed serializers must NOT match generic `*formatter` rule.
    for safe_call in [
        "jsonFormatter.Deserialize",
        "xmlFormatter.Deserialize",
        "protoFormatter.Deserialize",
        "yamlFormatter.Deserialize",
        "JsonSerializer.Deserialize",
    ] {
        let m = safe_call.rsplit('.').next().unwrap();
        assert!(
            sink_raw(safe_call, m, &["ms"]).is_none(),
            "false positive on {safe_call}"
        );
    }
    // Fixed-host `new Uri("https://api.example.com/v1/" + id)` exemption vs host injection.
    assert!(sink_raw(
        "httpClient.GetAsync",
        "GetAsync",
        &["new Uri(\"https://api.example.com/v1/\" + id)"]
    )
    .is_none());
    assert_eq!(
        cwe(sink_raw(
            "httpClient.GetAsync",
            "GetAsync",
            &["new Uri(\"https://\" + host + \"/v1\")"]
        )),
        "CWE-918"
    );
    // Neo4j `tx` receiver fix: `ctx`/`context`/`text` MUST NOT collide with Neo4j `RunAsync`!
    for benign in ["ctx.RunAsync", "context.Run", "text.Run", "syntax.RunAsync"] {
        let m = benign.rsplit('.').next().unwrap();
        assert!(
            sink_raw(benign, m, &["arg"]).is_none(),
            "false positive on {benign}"
        );
    }
    assert_eq!(
        cwe(sink_raw("tx.RunAsync", "RunAsync", &["cypher"])),
        "CWE-943"
    );
    assert_eq!(cwe(sink_raw("db_tx.Run", "Run", &["cypher"])), "CWE-943");
    // Wrong-CWE sanitizer cross-matrix + non-sanitizers.
    let xss_m = cs_sanitizer_mask("HtmlEncoder.Default.Encode", "Encode").unwrap();
    let ldapi_m = cs_sanitizer_mask("Encoder.LdapFilterEncode", "LdapFilterEncode").unwrap();
    let crlf_m = cs_sanitizer_mask("HttpUtility.UrlPathEncode", "UrlPathEncode").unwrap();
    for other in [CWE_MASK_SQLI, CWE_MASK_CMDI, CWE_MASK_PATH, CWE_MASK_DESER] {
        assert!(AbstractValue::Sanitized(xss_m).is_tainted_for(other));
    }
    for other in [CWE_MASK_XSS, CWE_MASK_SQLI, CWE_MASK_PATH, CWE_MASK_CMDI] {
        assert!(AbstractValue::Sanitized(ldapi_m).is_tainted_for(other));
    }
    for other in [
        CWE_MASK_XSS,
        CWE_MASK_SQLI,
        CWE_MASK_REDIRECT,
        CWE_MASK_PATH,
    ] {
        assert!(AbstractValue::Sanitized(crlf_m).is_tainted_for(other));
    }
    // Mask-0 sinks remain tainted even under CWE_MASK_ALL_INJECTION.
    for (call, m, raw) in [
        ("httpClient.GetAsync", "GetAsync", &["url"][..]),
        (
            "new BsonDocument",
            "BsonDocument",
            &["\"$where\"", "js"][..],
        ),
        ("MD5.Create", "Create", &[][..]),
    ] {
        let h = sink_raw(call, m, raw).unwrap();
        assert_eq!(h.mask, 0, "{call}");
        assert!(AbstractValue::Sanitized(CWE_MASK_ALL_INJECTION).is_tainted_for(h.mask));
    }
}

#[test]
fn round5_programmatic_catalog_integrity_and_prefilter_completeness() {
    assert!(CATALOG_FRAMEWORKS.len() >= 116);
    assert_eq!(CATALOG_FRAMEWORKS.len(), 135);
    let mut seen = HashSet::new();
    for &fw in CATALOG_FRAMEWORKS {
        assert!(!fw.trim().is_empty(), "empty C# catalog entry");
        assert!(seen.insert(fw), "duplicate C# catalog entry: {fw}");
    }
    let cases: &[(&str, &str, &[&str], &str)] = &[
        (
            "new SqlCommand",
            "SqlCommand",
            &["sql", "conn"],
            "new SqlCommand(sql, conn);",
        ),
        (
            "db.Users.FromSqlRaw",
            "FromSqlRaw",
            &["sql"],
            "db.Users.FromSqlRaw(sql);",
        ),
        (
            "conn.Query<User>",
            "Query<User>",
            &["sql"],
            "conn.Query<User>(sql);",
        ),
        (
            "new BsonDocument",
            "BsonDocument",
            &["\"$where\"", "js"],
            "new BsonDocument(\"$where\", js);",
        ),
        (
            "db.ScriptEvaluate",
            "ScriptEvaluate",
            &["lua"],
            "db.ScriptEvaluate(lua);",
        ),
        ("Process.Start", "Start", &["cmd"], "Process.Start(cmd);"),
        (
            "File.ReadAllText",
            "ReadAllText",
            &["p"],
            "File.ReadAllText(p);",
        ),
        (
            "ZipFile.ExtractToDirectory",
            "ExtractToDirectory",
            &["z", "d"],
            "ZipFile.ExtractToDirectory(z, d);",
        ),
        (
            "httpClient.GetAsync",
            "GetAsync",
            &["u"],
            "httpClient.GetAsync(u);",
        ),
        ("Redirect", "Redirect", &["u"], "return Redirect(u);"),
        ("Html.Raw", "Raw", &["s"], "Html.Raw(s);"),
        (
            "bf.Deserialize",
            "Deserialize",
            &["ms"],
            "bf.Deserialize(ms);",
        ),
        (
            "new BinaryFormatter().Deserialize",
            "Deserialize",
            &["ms"],
            "new BinaryFormatter().Deserialize(ms);",
        ),
        (
            "XmlReader.Create",
            "Create",
            &[
                "s",
                "new XmlReaderSettings { DtdProcessing = DtdProcessing.Parse }",
            ],
            "XmlReader.Create(s, new XmlReaderSettings { DtdProcessing = DtdProcessing.Parse });",
        ),
        (
            "doc.SelectNodes",
            "SelectNodes",
            &["xp"],
            "doc.SelectNodes(xp);",
        ),
        (
            "new DirectorySearcher",
            "DirectorySearcher",
            &["f"],
            "new DirectorySearcher(f);",
        ),
        (
            "CSharpScript.EvaluateAsync",
            "EvaluateAsync",
            &["code"],
            "CSharpScript.EvaluateAsync(code);",
        ),
        ("Template.Parse", "Parse", &["tpl"], "Template.Parse(tpl);"),
        ("MD5.Create", "Create", &[], "MD5.Create();"),
        ("DES.Create", "Create", &[], "DES.Create();"),
    ];
    for &(func, m, raw, snippet) in cases {
        assert!(
            sink_raw(func, m, raw).is_some(),
            "expected C# sink match for {func}"
        );
        assert!(
            might_contain_cs_sink(snippet),
            "might_contain_cs_sink missed active sink snippet: {snippet}"
        );
    }
}
