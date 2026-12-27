//! Unit tests for the Go framework catalog (sources, sinks, safe exemptions, CWE-typed
//! sanitizers, prefilter parity, and catalog integrity).

use std::collections::HashSet;

use crate::verifier::eval::{
    CWE_MASK_ALL_INJECTION, CWE_MASK_CMDI, CWE_MASK_CRLF, CWE_MASK_LDAPI, CWE_MASK_PATH,
    CWE_MASK_REDIRECT, CWE_MASK_SQLI, CWE_MASK_XSS, CWE_MASK_XXE,
};
use crate::verifier::frameworks::{FrameworkSinkHit, SinkArgScope};

use super::*;

fn idx(h: Option<FrameworkSinkHit>) -> Option<(&'static str, SinkArgScope)> {
    h.map(|h| (h.cwe, h.scope))
}

// ---- Catalog integrity ----

#[test]
fn catalog_frameworks_unique_and_at_least_75() {
    let unique: HashSet<&str> = CATALOG_FRAMEWORKS.iter().copied().collect();
    assert_eq!(
        unique.len(),
        CATALOG_FRAMEWORKS.len(),
        "CATALOG_FRAMEWORKS must not contain duplicates"
    );
    assert!(
        CATALOG_FRAMEWORKS.len() >= 75,
        "expected >= 75 Go frameworks, got {}",
        CATALOG_FRAMEWORKS.len()
    );
}

// ---- 1. net/http + database/sql + os/exec + html/template ----

#[test]
fn nethttp_sources() {
    assert!(is_go_source_call("r.URL.Query().Get", "Get"));
    assert!(is_go_source_call("r.FormValue", "FormValue"));
    assert!(is_go_source_call("r.PostFormValue", "PostFormValue"));
    assert!(is_go_source_call("r.Header.Get", "Get"));
    assert!(is_go_source_call("r.Cookie", "Cookie"));
    assert!(is_go_source_call("req.PathValue", ""));
    assert!(is_go_source_member("r.URL.Path"));
    assert!(is_go_source_member("r.Body"));
    assert!(is_go_source_member("req.Form"));
    assert!(!is_go_source_call("r.Context", "Context"));
    assert!(!is_go_source_call("r.ParseForm", "ParseForm"));
    assert!(!is_go_source_member("cfg.URL"));
}

#[test]
fn env_and_args_never_sources() {
    assert!(!is_go_source_call("os.Getenv", "Getenv"));
    assert!(!is_go_source_call("os.LookupEnv", "LookupEnv"));
    assert!(!is_go_source_member("os.Args"));
    assert!(!is_go_source_call("flag.String", "String"));
}

#[test]
fn database_sql_checks_only_sql_arg() {
    assert_eq!(
        idx(match_go_sink("db.Query", "Query", &["q", "id"])),
        Some(("CWE-89", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink(
            "db.QueryContext",
            "QueryContext",
            &["ctx", "q", "id"]
        )),
        Some(("CWE-89", SinkArgScope::Index(1)))
    );
    assert_eq!(
        idx(match_go_sink("db.ExecContext", "", &["r.Context()", "q"])),
        Some(("CWE-89", SinkArgScope::Index(1)))
    );
    assert!(match_go_sink("stmt.Exec", "Exec", &["userId"]).is_none());
    assert!(match_go_sink("r.URL.Query", "Query", &[]).is_none());
}

#[test]
fn nethttp_sinks() {
    assert_eq!(
        idx(match_go_sink(
            "exec.Command",
            "Command",
            &["\"sh\"", "\"-c\"", "x"]
        )),
        Some(("CWE-78", SinkArgScope::All))
    );
    assert_eq!(
        idx(match_go_sink(
            "exec.CommandContext",
            "",
            &["ctx", "\"sh\"", "\"-c\"", "\"ls \" + r.FormValue(\"d\")"]
        )),
        Some(("CWE-78", SinkArgScope::All))
    );
    assert_eq!(
        idx(match_go_sink(
            "os.StartProcess",
            "",
            &["bin", "argv", "attr"]
        )),
        Some(("CWE-78", SinkArgScope::All))
    );
    assert_eq!(
        idx(match_go_sink(
            "http.Redirect",
            "Redirect",
            &["w", "r", "u", "302"]
        )),
        Some(("CWE-601", SinkArgScope::Index(2)))
    );
    for f in ["http.Get", "http.Post", "http.Head"] {
        let h = match_go_sink(f, "", &["u"]).unwrap();
        assert_eq!(
            (h.cwe, h.mask, h.scope),
            ("CWE-918", 0, SinkArgScope::Index(0))
        );
    }
    for f in [
        "os.Open",
        "os.ReadFile",
        "os.WriteFile",
        "os.Create",
        "os.Remove",
    ] {
        assert_eq!(
            idx(match_go_sink(f, "", &["p"])),
            Some(("CWE-22", SinkArgScope::Index(0)))
        );
    }
    assert_eq!(
        idx(match_go_sink("template.HTML", "HTML", &["s"])),
        Some(("CWE-79", SinkArgScope::Index(0)))
    );
}

#[test]
fn fprintf_only_on_http_writers() {
    assert_eq!(
        idx(match_go_sink(
            "fmt.Fprintf",
            "Fprintf",
            &["w", "\"<p>%s</p>\"", "\"Hi \" + name"]
        )),
        Some(("CWE-79", SinkArgScope::From(1)))
    );
    assert_eq!(
        idx(match_go_sink(
            "fmt.Fprintf",
            "",
            &["w", "\"%s %s\"", "a", "b"]
        )),
        Some(("CWE-79", SinkArgScope::From(1)))
    );
    assert_eq!(
        idx(match_go_sink("io.WriteString", "", &["w", "s"])),
        Some(("CWE-79", SinkArgScope::Index(1)))
    );
    assert!(match_go_sink("io.WriteString", "", &["c.Writer", "s"]).is_some());
    assert!(match_go_sink("w.Write", "Write", &["b"]).is_some());
    assert!(match_go_sink("nrw.Write", "Write", &["b"]).is_some());
    for wr in ["os.Stderr", "os.Stdout", "buf", "&buf", "f", "sb"] {
        assert!(match_go_sink("fmt.Fprintf", "Fprintf", &[wr, "\"%s\"", "x"]).is_none());
        assert!(match_go_sink("io.WriteString", "", &[wr, "x"]).is_none());
    }
    assert!(match_go_sink("buf.WriteString", "WriteString", &["x"]).is_none());
    assert!(match_go_sink("json.NewEncoder(w).Encode", "Encode", &["v"]).is_none());
}

#[test]
fn is_literal_arg_rejects_concat_and_ops() {
    assert!(is_literal_arg("\"sh\""));
    assert!(is_literal_arg("\"a\\\"b\""));
    assert!(is_literal_arg("\"a\\\\\""));
    assert!(is_literal_arg("`raw`"));
    assert!(is_literal_arg("302"));
    assert!(is_literal_arg("nil"));
    assert!(is_literal_arg("true"));
    assert!(is_literal_arg("http.StatusFound"));
    assert!(!is_literal_arg("\"ls \" + r.FormValue(\"d\")"));
    assert!(!is_literal_arg("\"a\" + \"b\""));
    assert!(!is_literal_arg("\"a\\\\\" + \"b\""));
    assert!(!is_literal_arg("`a` + `b`"));
    assert!(!is_literal_arg("302 + x"));
    assert!(!is_literal_arg("http.StatusFound + x"));
    assert!(!is_literal_arg(""));
}

#[test]
fn stdlib_sanitizers_are_cwe_typed() {
    assert_eq!(
        go_sanitizer_mask("html.EscapeString", ""),
        Some(CWE_MASK_XSS)
    );
    assert_eq!(
        go_sanitizer_mask("template.HTMLEscapeString", ""),
        Some(CWE_MASK_XSS)
    );
    // JS escapers do not HTML-entity-encode quotes for HTML attributes.
    assert_eq!(go_sanitizer_mask("template.JSEscapeString", ""), None);
    assert_eq!(go_sanitizer_mask("template.JSEscaper", ""), None);
    // Basename returns ".." for "..": never a CWE-22 path sanitizer.
    let login = go_sanitizer_mask("conf.AuthCodeURL", "AuthCodeURL").unwrap();
    assert!(login & CWE_MASK_REDIRECT != 0 && login & CWE_MASK_SQLI == 0);
    assert!(go_sanitizer_mask("cast.ToInt", "ToInt").is_some());
    assert_eq!(go_sanitizer_mask("cast.ToString", "ToString"), None);
    assert_eq!(go_sanitizer_mask("filepath.Base", "Base"), None);
    assert_eq!(go_sanitizer_mask("path.Base", "Base"), None);
    // url.PathEscape leaves ':' unescaped (javascript: URI): CRLF bit ONLY.
    assert_eq!(go_sanitizer_mask("url.PathEscape", ""), Some(CWE_MASK_CRLF));
    let p = go_sanitizer_mask("url.PathEscape", "").unwrap();
    assert_eq!(p & (CWE_MASK_XSS | CWE_MASK_REDIRECT), 0);
    let q = go_sanitizer_mask("url.QueryEscape", "").unwrap();
    assert_eq!(
        q & (CWE_MASK_SQLI | CWE_MASK_CMDI | CWE_MASK_PATH | CWE_MASK_REDIRECT),
        0
    );
    let h = go_sanitizer_mask("html.EscapeString", "").unwrap();
    assert_eq!(h & (CWE_MASK_SQLI | CWE_MASK_CMDI | CWE_MASK_PATH), 0);
    assert_eq!(go_sanitizer_mask("filepath.Clean", "Clean"), None);
    assert_eq!(go_sanitizer_mask("url.Parse", "Parse"), None);
    assert_eq!(go_sanitizer_mask("strings.TrimSpace", ""), None);
}

// ---- 2. Gin ----

#[test]
fn gin_sources_and_sinks() {
    for m in [
        "Query",
        "DefaultQuery",
        "Param",
        "PostForm",
        "DefaultPostForm",
        "GetHeader",
    ] {
        assert!(is_go_source_call(&format!("c.{m}"), m), "{m}");
    }
    // Gin `c.Get(key)` reads server-side middleware context storage, never attacker input.
    assert!(!is_go_source_call("c.Get", "Get"));
    assert!(!is_go_source_call("ctx.UserValue", "UserValue"));
    assert!(is_go_source_call("c.Cookie", "Cookie"));
    assert!(is_go_source_call("c.Request.URL.Query().Get", "Get"));
    assert!(is_go_source_member("c.Request.Header"));
    assert_eq!(
        idx(match_go_sink(
            "c.Redirect",
            "Redirect",
            &["http.StatusFound", "u"]
        )),
        Some(("CWE-601", SinkArgScope::All))
    );
    assert_eq!(
        idx(match_go_sink("c.Redirect", "Redirect", &["302", "u"])),
        Some(("CWE-601", SinkArgScope::All))
    );
    assert_eq!(
        idx(match_go_sink("c.Redirect", "Redirect", &["code", "u"])),
        Some(("CWE-601", SinkArgScope::All))
    );
    assert_eq!(
        idx(match_go_sink(
            "c.Data",
            "Data",
            &["200", "\"text/html\"", "b"]
        )),
        Some(("CWE-79", SinkArgScope::Index(2)))
    );
    assert!(match_go_sink("c.Data", "Data", &["200", "\"application/json\"", "b"]).is_none());
    assert!(match_go_sink("c.Data", "Data", &["200", "gin.MIMEJSON", "b"]).is_none());
    assert!(match_go_sink("c.Data", "Data", &["200", "gin.MIMEHTML", "b"]).is_some());
    // Concatenated content type must not be exempted as a safe JSON literal.
    assert!(match_go_sink("c.Data", "Data", &["200", "\"application/json\" + ct", "b"]).is_some());
    assert!(match_go_sink("c.String", "String", &["200", "\"%s\"", "x"]).is_none());
    assert_eq!(
        idx(match_go_sink("c.File", "File", &["p"])),
        Some(("CWE-22", SinkArgScope::Index(0)))
    );
    // Gin c.HTML renders an auto-escaped template: only the (constant) name arg is checked.
    assert_eq!(
        idx(match_go_sink(
            "c.HTML",
            "HTML",
            &["200", "\"index.tmpl\"", "data"]
        )),
        Some(("CWE-79", SinkArgScope::Index(1)))
    );
    assert_eq!(
        idx(match_go_sink("c.Redirect", "Redirect", &[])),
        Some(("CWE-601", SinkArgScope::All))
    );
}

#[test]
fn gin_json_and_query_not_sql() {
    for m in [
        "JSON",
        "IndentedJSON",
        "PureJSON",
        "SecureJSON",
        "XML",
        "YAML",
    ] {
        assert!(
            match_go_sink(&format!("c.{m}"), m, &["200", "obj"]).is_none(),
            "{m}"
        );
    }
    assert!(match_go_sink("c.Query", "Query", &["\"id\""]).is_none());
}

// ---- 3. Echo ----

#[test]
fn echo_sources_and_sinks() {
    for m in [
        "QueryParam",
        "Param",
        "FormValue",
        "Cookie",
        "QueryParams",
        "FormParams",
    ] {
        assert!(is_go_source_call(&format!("c.{m}"), m), "{m}");
    }
    assert!(is_go_source_call("c.Request().Header.Get", "Get"));
    assert_eq!(
        idx(match_go_sink("c.HTML", "HTML", &["http.StatusOK", "html"])),
        Some(("CWE-79", SinkArgScope::Index(1)))
    );
    assert_eq!(
        idx(match_go_sink(
            "c.Redirect",
            "Redirect",
            &["http.StatusMovedPermanently", "u"]
        )),
        Some(("CWE-601", SinkArgScope::All))
    );
    assert_eq!(
        idx(match_go_sink("c.Attachment", "Attachment", &["p", "n"])),
        Some(("CWE-22", SinkArgScope::Index(0)))
    );
    assert!(match_go_sink("c.JSON", "JSON", &["200", "v"]).is_none());
    assert!(match_go_sink("c.JSONBlob", "JSONBlob", &["200", "v"]).is_none());
}

// ---- 4. Fiber ----

#[test]
fn fiber_sources_and_sinks() {
    for m in [
        "Query",
        "Params",
        "Queries",
        "GetReqHeaders",
        "FormValue",
        "Cookies",
        "Body",
    ] {
        assert!(is_go_source_call(&format!("c.{m}"), m), "{m}");
    }
    assert!(!is_go_source_call("c.Get", "Get"));
    // Fiber `SendString` defaults to text/plain: XSS only with an HTML content type.
    assert!(match_go_sink("c.SendString", "SendString", &["s"]).is_none());
    assert!(match_go_sink("c.Send", "Send", &["b"]).is_none());
    assert_eq!(
        idx(match_go_sink(
            "c.Type(\"html\").SendString",
            "SendString",
            &["s"]
        )),
        Some(("CWE-79", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink("c.Redirect", "Redirect", &["u"])),
        Some(("CWE-601", SinkArgScope::All))
    );
    assert_eq!(
        idx(match_go_sink(
            "c.Redirect",
            "Redirect",
            &["u", "fiber.StatusFound"]
        )),
        Some(("CWE-601", SinkArgScope::All))
    );
    assert_eq!(
        idx(match_go_sink("c.SendFile", "SendFile", &["p"])),
        Some(("CWE-22", SinkArgScope::Index(0)))
    );
    assert!(match_go_sink("c.JSON", "JSON", &["v"]).is_none());
}

// ---- 5. Chi / Gorilla Mux / httprouter ----

#[test]
fn chi_mux_httprouter_sources() {
    assert!(is_go_source_call("chi.URLParam", "URLParam"));
    assert!(is_go_source_call("chi.URLParamFromCtx", "URLParamFromCtx"));
    assert!(is_go_source_call("mux.Vars", "Vars"));
    assert!(is_go_source_call("ps.ByName", "ByName"));
    assert!(!is_go_source_call("mux.NewRouter", "NewRouter"));
    assert!(!is_go_source_call("chi.NewRouter", "NewRouter"));
    assert_eq!(
        idx(match_go_sink("render.HTML", "HTML", &["w", "r", "html"])),
        Some(("CWE-79", SinkArgScope::Index(2)))
    );
    assert!(match_go_sink("render.JSON", "JSON", &["w", "r", "obj"]).is_none());
    assert!(match_go_sink("render.PlainText", "PlainText", &["w", "r", "s"]).is_none());
}

// ---- 6. GORM / Squirrel ----

#[test]
fn gorm_checks_only_sql_string() {
    for m in ["Raw", "Exec", "Where", "Order", "Having", "Group", "Joins"] {
        assert_eq!(
            idx(match_go_sink(&format!("db.{m}"), m, &["q", "userId"])),
            Some(("CWE-89", SinkArgScope::Index(0))),
            "{m}"
        );
    }
    // `db.Where("id = ?", userId)` -> only the constant template is checked.
    let h = match_go_sink("db.Where", "Where", &["\"id = ?\"", "userId"]).unwrap();
    assert_eq!(h.scope, SinkArgScope::Index(0));
    assert!(match_go_sink("db.Where", "Where", &["&User{Name: n}"]).is_none());
    assert!(match_go_sink("db.Where", "Where", &["map[string]interface{}{\"n\": n}"]).is_none());
    assert!(match_go_sink("db.Model(&User{}).Where", "Where", &["\"name = \" + n"]).is_some());
    assert!(match_go_sink("tx.Order", "Order", &["sort"]).is_some());
    assert!(match_go_sink("list.Order", "Order", &["x"]).is_none());
    // A comparison of a generated column binds its value; the same call on a package may not.
    let column = ["u.Name.Eq(c.Query(\"n\"))"];
    assert!(match_go_sink("db.Where", "Where", &column).is_none());
    for text in ["helpers.Like(n)", "u.Name.Eq(n) + q", "u.Name.Raw(n)"] {
        assert!(
            match_go_sink("db.Where", "Where", &[text]).is_some(),
            "{text}"
        );
    }
    assert!(match_go_sink("userRepo.Select", "Select", &["filter"]).is_none());
    assert!(match_go_sink("myCtx.Where", "Where", &["x"]).is_none());
    assert!(match_go_sink("appContext.Select", "Select", &["x"]).is_none());
    // Concatenated SQL ending with a `*Ctx` identifier must not be mistaken for a context arg.
    assert_eq!(
        idx(match_go_sink(
            "db.Query",
            "Query",
            &["\"SELECT * FROM t WHERE c = \" + reqCtx"]
        )),
        Some(("CWE-89", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink("sq.Expr", "Expr", &["s"])),
        Some(("CWE-89", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink("gorm.Expr", "Expr", &["s"])),
        Some(("CWE-89", SinkArgScope::Index(0)))
    );
}

// ---- 7. sqlx & pgx ----

#[test]
fn sqlx_checks_only_sql_arg() {
    assert_eq!(
        idx(match_go_sink("db.Select", "Select", &["&users", "q", "id"])),
        Some(("CWE-89", SinkArgScope::Index(1)))
    );
    assert_eq!(
        idx(match_go_sink("db.Get", "Get", &["&u", "q", "id"])),
        Some(("CWE-89", SinkArgScope::Index(1)))
    );
    assert_eq!(
        idx(match_go_sink(
            "db.GetContext",
            "GetContext",
            &["ctx", "&u", "q"]
        )),
        Some(("CWE-89", SinkArgScope::Index(2)))
    );
    for m in ["Queryx", "MustExec", "NamedQuery", "NamedExec"] {
        assert_eq!(
            idx(match_go_sink(&format!("db.{m}"), m, &["q", "arg"])),
            Some(("CWE-89", SinkArgScope::Index(0))),
            "{m}"
        );
    }
    assert!(match_go_sink("cache.Get", "Get", &["key"]).is_none());
    assert!(match_go_sink("m.Get", "Get", &["\"k\""]).is_none());
}

#[test]
fn pgx_sql_after_ctx() {
    for m in ["Query", "QueryRow", "Exec"] {
        assert_eq!(
            idx(match_go_sink(&format!("conn.{m}"), m, &["ctx", "q", "id"])),
            Some(("CWE-89", SinkArgScope::Index(1))),
            "{m}"
        );
    }
    assert_eq!(
        idx(match_go_sink(
            "pool.Query",
            "Query",
            &["context.Background()", "q"]
        )),
        Some(("CWE-89", SinkArgScope::Index(1)))
    );
}

// ---- 8. Beego / Iris / Revel / Buffalo ----

#[test]
fn beego_iris_revel_buffalo() {
    assert!(is_go_source_call("c.GetString", "GetString"));
    assert!(is_go_source_call("this.GetString", "GetString"));
    assert!(is_go_source_call("c.Ctx.Input.Query", "Query"));
    assert!(is_go_source_call("ctx.Input.Param", "Param"));
    assert!(is_go_source_member("this.Ctx.Input.RequestBody"));
    assert!(is_go_source_call("ctx.URLParam", "URLParam"));
    assert!(is_go_source_call("ctx.FormValue", "FormValue"));
    assert!(is_go_source_call("ctx.Params().Get", "Get"));
    assert!(is_go_source_call("c.Params.Get", "Get"));
    assert!(is_go_source_call("c.Params.Query.Get", "Get"));
    assert_eq!(
        idx(match_go_sink("c.Ctx.WriteString", "WriteString", &["s"])),
        Some(("CWE-79", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink("c.Ctx.Output.Body", "Body", &["b"])),
        Some(("CWE-79", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink(
            "ctx.HTML",
            "HTML",
            &["\"<b>%s</b>\"", "n", "x"]
        )),
        Some(("CWE-79", SinkArgScope::All))
    );
    assert_eq!(
        idx(match_go_sink(
            "ctx.HTML",
            "HTML",
            &["\"<b>%s</b>\"", "\"x\" + v"]
        )),
        Some(("CWE-79", SinkArgScope::All))
    );
    // Beego / Iris / Revel / Buffalo redirects all use `All`.
    assert_eq!(
        idx(match_go_sink("c.Redirect", "Redirect", &["u", "302"])),
        Some(("CWE-601", SinkArgScope::All))
    );
    assert_eq!(
        idx(match_go_sink("c.Redirect", "Redirect", &["302", "u"])),
        Some(("CWE-601", SinkArgScope::All))
    );
    assert!(match_go_sink("c.RenderHTML", "RenderHTML", &["s"]).is_some());
    assert!(!is_go_source_call("c.Ctx.Input.IsAjax", "IsAjax"));
}

// ---- 9. Crypto, TLS, SSH, templates, LDAP, XML/XPath/XXE ----

#[test]
fn weak_crypto_and_tls_unconditional() {
    for f in [
        "md5.New",
        "md5.Sum",
        "sha1.New",
        "sha1.Sum",
        "md4.New",
        "ripemd160.New",
    ] {
        let h = match_go_sink(f, "", &[]).unwrap();
        assert_eq!(
            (h.cwe, h.mask, h.scope),
            ("CWE-328", 0, SinkArgScope::Unconditional),
            "{f}"
        );
    }
    for f in [
        "des.NewCipher",
        "des.NewTripleDESCipher",
        "rc4.NewCipher",
        "blowfish.NewCipher",
        "blowfish.NewSaltedCipher",
    ] {
        let h = match_go_sink(f, "", &["k"]).unwrap();
        assert_eq!(
            (h.cwe, h.mask, h.scope),
            ("CWE-327", 0, SinkArgScope::Unconditional),
            "{f}"
        );
    }
    assert!(match_go_sink("sha256.Sum256", "", &["b"]).is_none());
    let ssh = match_go_sink("ssh.InsecureIgnoreHostKey", "", &[]).unwrap();
    assert_eq!(
        (ssh.cwe, ssh.mask, ssh.scope),
        ("CWE-295", 0, SinkArgScope::Unconditional)
    );
    let tls_bad = match_go_sink(
        "tls.Dial",
        "Dial",
        &["\"tcp\"", "addr", "&tls.Config{InsecureSkipVerify: true}"],
    )
    .unwrap();
    assert_eq!(
        (tls_bad.cwe, tls_bad.mask, tls_bad.scope),
        ("CWE-295", 0, SinkArgScope::Unconditional)
    );
    assert!(match_go_sink(
        "tls.Dial",
        "Dial",
        &["\"tcp\"", "addr", "&tls.Config{InsecureSkipVerify: false}"]
    )
    .is_none());
}

#[test]
fn templates_ldap_xpath_xxe() {
    let src_text = "import (\n\"text/template\"\n)";
    let src_html = "import (\n\"html/template\"\n)";
    assert!(go_imports_text_template(src_text));
    assert!(!go_imports_text_template(src_html));
    assert_eq!(
        idx(match_go_text_template_exec("Execute", &["w", "data"], true)),
        Some(("CWE-79", SinkArgScope::Index(1)))
    );
    assert!(match_go_text_template_exec("Execute", &["w", "data"], false).is_none());
    assert!(match_go_text_template_exec("Execute", &["os.Stdout", "d"], true).is_none());
    assert_eq!(
        idx(match_go_sink(
            "template.New(\"x\").Parse",
            "Parse",
            &["src"]
        )),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    assert!(match_go_sink("url.Parse", "Parse", &["u"]).is_none());
    let l = match_go_sink("ldap.NewSearchRequest", "", &["base"]).unwrap();
    assert_eq!((l.cwe, l.mask), ("CWE-90", CWE_MASK_LDAPI));
    let args = [
        "\"ou=\" + x",
        "ldap.ScopeWholeSubtree",
        "ldap.NeverDerefAliases",
        "0",
        "0",
        "false",
        "\"(cn=admin)\"",
        "nil",
        "nil",
    ];
    let l = match_go_sink("ldap.NewSearchRequest", "", &args).unwrap();
    assert_eq!(l.scope, SinkArgScope::All);
    assert_eq!(
        go_sanitizer_mask("ldap.EscapeFilter", ""),
        Some(CWE_MASK_LDAPI)
    );
    // DN escaper does not escape `*()` for LDAP filter context.
    assert_eq!(go_sanitizer_mask("ldap.EscapeDN", ""), None);
    assert_eq!(
        idx(match_go_sink("xmlquery.Find", "Find", &["doc", "expr"])),
        Some(("CWE-643", SinkArgScope::Index(1)))
    );
    assert_eq!(
        idx(match_go_sink("etree.CompilePath", "", &["expr"])),
        Some(("CWE-643", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink("doc.FindElement", "FindElement", &["expr"])),
        Some(("CWE-643", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink("xmlpath.Compile", "", &["expr"])),
        Some(("CWE-643", SinkArgScope::Index(0)))
    );
    let xxe = match_go_sink(
        "p.ParseString",
        "ParseString",
        &["xmlStr", "parser.XMLParseNoEnt"],
    )
    .unwrap();
    assert_eq!(
        (xxe.cwe, xxe.mask, xxe.scope),
        ("CWE-611", CWE_MASK_XXE, SinkArgScope::Unconditional)
    );
    assert!(match_go_sink("p.ParseString", "ParseString", &["xmlStr"]).is_none());
}

#[test]
fn third_party_sanitizers_and_wrong_cwe_rejection() {
    assert_eq!(
        go_sanitizer_mask("bluemonday.UGCPolicy().Sanitize", "Sanitize"),
        Some(CWE_MASK_XSS)
    );
    assert_eq!(go_sanitizer_mask("myPolicy.Sanitize", "Sanitize"), None);
    assert_eq!(
        go_sanitizer_mask("pgx.Identifier{\"t\"}.Sanitize", "Sanitize"),
        Some(CWE_MASK_SQLI)
    );
    assert_eq!(go_sanitizer_mask("myIdentifier.Sanitize", "Sanitize"), None);
    assert_eq!(
        go_sanitizer_mask("pq.QuoteIdentifier", ""),
        Some(CWE_MASK_SQLI)
    );
    assert_eq!(
        go_sanitizer_mask("shellescape.Quote", ""),
        Some(CWE_MASK_CMDI)
    );
    assert_eq!(
        go_sanitizer_mask("shellquote.Join", ""),
        Some(CWE_MASK_CMDI)
    );
    assert_eq!(
        go_sanitizer_mask("templ.EscapeString", ""),
        Some(CWE_MASK_XSS)
    );
    assert_eq!(go_sanitizer_mask("raymond.Escape", ""), Some(CWE_MASK_XSS));
    assert_eq!(
        go_sanitizer_mask("quicktemplate.AppendHTMLEscapeString", ""),
        Some(CWE_MASK_XSS)
    );
    assert_eq!(go_sanitizer_mask("sanitize.HTML", ""), Some(CWE_MASK_XSS));
    // Basename / path strippers are never CWE-22 sanitizers.
    assert_eq!(go_sanitizer_mask("sanitize.BaseName", ""), None);
    assert_eq!(go_sanitizer_mask("sanitize.Path", ""), None);
    // SecureJoin(root, sub) takes the untrusted sub-path at arg 1: never a sanitizer.
    assert_eq!(go_sanitizer_mask("securejoin.SecureJoin", ""), None);
    // Typed numeric & UUID parsers neutralize all injection classes.
    for f in [
        "strconv.Atoi",
        "strconv.ParseInt",
        "strconv.ParseBool",
        "govalidator.ToInt",
        "uuid.Parse",
        "uuid.MustParse",
    ] {
        assert_eq!(
            go_sanitizer_mask(f, ""),
            Some(CWE_MASK_ALL_INJECTION),
            "{f}"
        );
    }
    // Wrong-CWE sanitizer check: HTML sanitizer never sets SQLI/CMDI/PATH bits.
    let xss_only = go_sanitizer_mask("sanitize.HTML", "").unwrap();
    assert_eq!(
        xss_only & (CWE_MASK_SQLI | CWE_MASK_CMDI | CWE_MASK_PATH),
        0
    );
}

// ---- 10. Extended ORMs & Drivers ----

#[test]
fn orm_extensions() {
    for f in ["queries.Raw", "qm.Where", "qm.OrderBy", "qm.SQL"] {
        assert_eq!(
            idx(match_go_sink(f, "", &["q", "id"])),
            Some(("CWE-89", SinkArgScope::Index(0))),
            "{f}"
        );
    }
    for f in [
        "postgres.RawStatement",
        "mysql.Raw",
        "sql.ExprP",
        "bun.Safe",
        "pg.Safe",
        "dbr.Expr",
        "bob.RawQuery",
        "psql.Raw",
        "sm.Where",
        "goqu.L",
        "sqlbuilder.Buildf",
    ] {
        assert_eq!(
            idx(match_go_sink(f, "", &["q"])),
            Some(("CWE-89", SinkArgScope::Index(0))),
            "{f}"
        );
    }
    // Bun
    assert_eq!(
        idx(match_go_sink("db.NewRaw", "NewRaw", &["q", "id"])),
        Some(("CWE-89", SinkArgScope::Index(0)))
    );
    assert!(match_go_sink("db.NewSelect().Model(&u).OrderExpr", "", &["o"]).is_some());
    assert!(match_go_sink(
        "db.NewSelect().Model(&u).Where",
        "Where",
        &["\"id = ?\"", "id"]
    )
    .is_some_and(|h| h.scope == SinkArgScope::Index(0)));
    // go-pg: model first, SQL second.
    assert_eq!(
        idx(match_go_sink("db.Query", "Query", &["&users", "q", "p"])),
        Some(("CWE-89", SinkArgScope::Index(1)))
    );
    assert_eq!(
        idx(match_go_sink(
            "db.QueryOne",
            "QueryOne",
            &["pg.Scan(&n)", "q"]
        )),
        Some(("CWE-89", SinkArgScope::Index(1)))
    );
    // ClickHouse-go v2.
    assert_eq!(
        idx(match_go_sink(
            "conn.Select",
            "Select",
            &["ctx", "&rows", "q"]
        )),
        Some(("CWE-89", SinkArgScope::Index(2)))
    );
    assert_eq!(
        idx(match_go_sink("conn.PrepareBatch", "", &["ctx", "q"])),
        Some(("CWE-89", SinkArgScope::Index(1)))
    );
    // xorm, upper/db, dbr, ksql, pop, go-zero sqlx.SqlConn.
    assert_eq!(
        idx(match_go_sink("engine.SQL", "SQL", &["q", "id"])),
        Some(("CWE-89", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink("engine.QueryString", "", &["q"])),
        Some(("CWE-89", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink("sess.SQL().Query", "Query", &["q"])),
        Some(("CWE-89", SinkArgScope::Index(0)))
    );
    assert!(match_go_sink("sess.SQL", "SQL", &[]).is_none());
    assert_eq!(
        idx(match_go_sink("sess.SelectBySql", "", &["q", "id"])),
        Some(("CWE-89", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink("tx.RawQuery", "", &["q", "id"])),
        Some(("CWE-89", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink(
            "db.Query",
            "Query",
            &["ctx", "&records", "q"]
        )),
        Some(("CWE-89", SinkArgScope::Index(2)))
    );
    assert_eq!(
        idx(match_go_sink(
            "sqlConn.QueryRowCtx",
            "QueryRowCtx",
            &["ctx", "&v", "q", "id"]
        )),
        Some(("CWE-89", SinkArgScope::Index(2)))
    );
    assert_eq!(
        idx(match_go_sink("sqlConn.ExecCtx", "ExecCtx", &["ctx", "q"])),
        Some(("CWE-89", SinkArgScope::Index(1)))
    );
    // Struct-field receivers (`s.db.Query`).
    assert!(match_go_sink("s.db.Model(&u).Order", "Order", &["sort"]).is_some());
    assert!(match_go_sink("s.db.Query", "Query", &["q"]).is_some());
}

// ---- 11. NoSQL, Graph, Search & KV ----

#[test]
fn mongo_redis_nosql_graph_search_kv() {
    let h = match_go_sink("coll.Find", "Find", &["ctx", "bson.M{\"$where\": js}"]).unwrap();
    assert_eq!(
        (h.cwe, h.mask, h.scope),
        ("CWE-943", 0, SinkArgScope::Index(1))
    );
    let h_fn = match_go_sink(
        "coll.Aggregate",
        "Aggregate",
        &["ctx", "bson.M{\"$function\": js}"],
    )
    .unwrap();
    assert_eq!(
        (h_fn.cwe, h_fn.mask, h_fn.scope),
        ("CWE-943", 0, SinkArgScope::Index(1))
    );
    assert!(match_go_sink("coll.Find", "Find", &["ctx", "bson.M{\"name\": n}"]).is_none());
    assert!(match_go_sink("db.Find", "Find", &["&users"]).is_none());
    assert_eq!(
        idx(match_go_sink(
            "rdb.Eval",
            "Eval",
            &["ctx", "script", "keys"]
        )),
        Some(("CWE-94", SinkArgScope::Index(1)))
    );
    assert!(match_go_sink("rdb.Get", "Get", &["ctx", "key"]).is_none());
    assert!(match_go_sink("client.Get", "Get", &["ctx", "key"]).is_none());
    // redigo
    assert_eq!(
        idx(match_go_sink("conn.Do", "Do", &["\"EVAL\"", "script", "0"])),
        Some(("CWE-94", SinkArgScope::Index(1)))
    );
    assert_eq!(
        idx(match_go_sink("redisConn.Do", "Do", &["cmdName", "arg"])),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    assert!(match_go_sink("redisConn.Do", "Do", &["\"GET\"", "key"]).is_none());
    // rueidis
    assert_eq!(
        idx(match_go_sink("rueidis.NewLuaScript", "", &["src"])),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink("rdb.B().Eval().Script", "Script", &["src"])),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    // gocql (CQLi CWE-943, mask 0)
    let cql = match_go_sink("cqlSession.Query", "Query", &["q", "id"]).unwrap();
    assert_eq!(
        (cql.cwe, cql.mask, cql.scope),
        ("CWE-943", 0, SinkArgScope::Index(0))
    );
    // neo4j-go-driver (Cypher CWE-943, mask 0)
    let cy = match_go_sink("neo4j.ExecuteQuery", "", &["ctx", "drv", "q", "params"]).unwrap();
    assert_eq!(
        (cy.cwe, cy.mask, cy.scope),
        ("CWE-943", 0, SinkArgScope::Index(2))
    );
    assert_eq!(
        idx(match_go_sink("neo4jSession.Run", "Run", &["ctx", "q", "p"])),
        Some(("CWE-943", SinkArgScope::Index(1)))
    );
    // Gin `r.Run(":8080")` / `cmd.Run()` must never be mistaken for Neo4j Run.
    assert!(match_go_sink("r.Run", "Run", &["\":8080\""]).is_none());
    assert!(match_go_sink("cmd.Run", "Run", &[]).is_none());
    // Elasticsearch / olivere/elastic / OpenSearch
    assert_eq!(
        idx(match_go_sink("es.Search.WithQuery", "", &["q"])),
        Some(("CWE-943", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink(
            "opensearchClient.Search.WithQuery",
            "",
            &["q"]
        )),
        Some(("CWE-943", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink("elastic.NewScriptInline", "", &["s"])),
        Some(("CWE-943", SinkArgScope::Index(0)))
    );
    // badger / bbolt / gjson safe KV exemptions vs path open
    assert!(match_go_sink("badgerTxn.Get", "Get", &["key"]).is_none());
    assert!(match_go_sink("bucket.Get", "Get", &["key"]).is_none());
    assert!(match_go_sink("gjson.Get", "Get", &["json", "path"]).is_none());
    assert_eq!(
        idx(match_go_sink("badger.DefaultOptions", "", &["dir"])),
        Some(("CWE-22", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink("bbolt.Open", "", &["path", "0600", "nil"])),
        Some(("CWE-22", SinkArgScope::Index(0)))
    );
}

// ---- 12. Outbound HTTP Clients, Crawlers & WebSockets ----

#[test]
fn http_clients_resty_fasthttp_and_new_clients() {
    assert_eq!(
        idx(match_go_sink("client.R().Get", "Get", &["u"])),
        Some(("CWE-918", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink(
            "resty.New().R().Execute",
            "",
            &["\"GET\"", "u"]
        )),
        Some(("CWE-918", SinkArgScope::Index(1)))
    );
    assert!(match_go_sink("http.DefaultClient.Get", "Get", &["u"]).is_some());
    assert!(match_go_sink("client.Get", "Get", &["u"]).is_some());
    assert_eq!(
        idx(match_go_sink(
            "http.NewRequestWithContext",
            "",
            &["ctx", "m", "u", "nil"]
        )),
        Some(("CWE-918", SinkArgScope::Index(2)))
    );
    assert_eq!(
        idx(match_go_sink("fasthttp.Get", "", &["nil", "u"])),
        Some(("CWE-918", SinkArgScope::Index(1)))
    );
    for (call, args, expected_idx) in [
        ("req.Get", &["u"][..], 0),
        ("req.R().Post", &["u"][..], 0),
        ("retryablehttp.Get", &["u"][..], 0),
        ("retryablehttp.NewRequest", &["\"GET\"", "u", "nil"][..], 1),
        ("cleanhttp.DefaultClient().Get", &["u"][..], 0),
        ("heimdallClient.Get", &["u", "hdr"][..], 0),
        ("sling.New().Get", &["u"][..], 0),
        ("gorequest.New().Post", &["u"][..], 0),
        ("gentleman.New().URL", &["u"][..], 0),
        ("requests.URL", &["u"][..], 0),
        ("collector.Visit", &["u"][..], 0),
        ("colly.NewCollector().Visit", &["u"][..], 0),
        ("chromedp.Navigate", &["u"][..], 0),
        ("page.Navigate", &["u"][..], 0),
        ("browser.MustPage", &["u"][..], 0),
        ("websocket.DefaultDialer.Dial", &["u", "nil"][..], 0),
        ("websocket.Dial", &["ctx", "u", "nil"][..], 1),
        ("grpc.Dial", &["addr"][..], 0),
        ("grpc.DialContext", &["ctx", "addr"][..], 1),
        ("httptransport.NewClient", &["\"GET\"", "u"][..], 1),
    ] {
        let h = match_go_sink(call, "", args).unwrap_or_else(|| panic!("expected sink for {call}"));
        assert_eq!(
            (h.cwe, h.mask, h.scope),
            ("CWE-918", 0, SinkArgScope::Index(expected_idx)),
            "{call}"
        );
    }
    // Non-crawler `flag.Visit` must never trigger SSRF.
    assert!(match_go_sink("flag.Visit", "Visit", &["fn"]).is_none());
    assert!(is_go_source_call("ctx.QueryArgs().Peek", "Peek"));
    assert!(is_go_source_call("ctx.PostArgs().Peek", "Peek"));
    assert!(is_go_source_call("ctx.Request.Header.Peek", "Peek"));
    assert!(match_go_sink("ctx.SetBodyString", "", &["s"]).is_none());
    assert!(match_go_sink(
        "ctx.SetContentType(\"text/html\").SetBodyString",
        "",
        &["s"]
    )
    .is_some());
    assert!(match_go_sink("fmt.Fprintf", "", &["ctx", "\"%s\"", "s"]).is_some());
    assert_eq!(
        idx(match_go_sink(
            "ctx.Redirect",
            "Redirect",
            &["u", "fasthttp.StatusFound"]
        )),
        Some(("CWE-601", SinkArgScope::All))
    );
}

// ---- 13. Web/RPC/GraphQL/WebSocket/Archive Sources ----

#[test]
fn grpc_gokit_micro_hertz_kratos_and_new_sources() {
    assert!(is_go_source_call("in.GetName", "GetName"));
    assert!(is_go_source_call("req.GetQuery", "GetQuery"));
    // A bare `in` struct parameter (`func run(in Config)`) is not a gRPC source.
    assert!(!is_go_source_member("in.Name"));
    assert!(!is_go_source_member("in.Path"));
    assert!(is_go_source_call("metadata.FromIncomingContext", ""));
    assert!(is_go_source_call("metadata.FromContext", ""));
    assert!(!is_go_source_call("in.Read", "Read"));
    assert!(!is_go_source_call("svc.GetUser", "GetUser"));
    // Hertz & Kratos & Fuego
    assert!(is_go_source_call("c.Query", "Query"));
    assert!(is_go_source_call("c.PathParam", "PathParam"));
    assert_eq!(
        idx(match_go_sink(
            "c.Redirect",
            "",
            &["consts.StatusFound", "[]byte(u)"]
        )),
        Some(("CWE-601", SinkArgScope::All))
    );
    assert!(is_go_source_call("ctx.Vars", "Vars"));
    // go-zero, kitex, connect-go, twirp, gqlgen, graphql-go, go-restful, huma, openapi, ws, melody, tar
    assert!(is_go_source_call("httpx.Parse", "Parse"));
    assert!(is_go_source_call("metainfo.GetValue", ""));
    assert!(is_go_source_member("req.Msg"));
    assert!(is_go_source_call("req.Header().Get", "Get"));
    assert!(is_go_source_call("twirp.HTTPRequestHeaders", ""));
    assert!(is_go_source_call("graphql.GetOperationContext", ""));
    assert!(is_go_source_member("resolveParams.Args"));
    assert!(is_go_source_call("req.QueryParameter", "QueryParameter"));
    assert!(is_go_source_call("req.PathParameter", "PathParameter"));
    assert!(is_go_source_call("huma.ReadCookie", ""));
    assert!(is_go_source_member("params.HTTPRequest.URL"));
    assert!(is_go_source_call("ws.ReadMessage", "ReadMessage"));
    assert!(is_go_source_call("wsjson.Read", "Read"));
    assert!(is_go_source_member("s.Request.URL"));
    assert!(is_go_source_call("tarReader.Next", "Next"));
    assert!(is_go_source_member("tarHeader.Name"));
}

// ---- 14. New Templates, Scripting, Shell & Filesystem ----

#[test]
fn new_templates_scripting_shell_and_fs() {
    // Templates: templ, pongo2, jet, raymond, quicktemplate, mustache, goldmark, x/net/html
    assert_eq!(
        idx(match_go_sink("templ.Raw", "", &["s"])),
        Some(("CWE-79", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink("pongo2.FromString", "", &["tpl"])),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink("pongo2.FromFile", "", &["p"])),
        Some(("CWE-22", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink("views.Parse", "Parse", &["\"n\"", "tpl"])),
        Some(("CWE-94", SinkArgScope::Index(1)))
    );
    assert_eq!(
        idx(match_go_sink("raymond.Render", "", &["tpl", "ctx"])),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink("raymond.SafeString", "", &["html"])),
        Some(("CWE-79", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink("qw.N().S", "S", &["s"])),
        Some(("CWE-79", SinkArgScope::Index(0)))
    );
    // quicktemplate auto-escaped writer `qw.E().S` is safe.
    assert!(match_go_sink("qw.E().S", "S", &["s"]).is_none());
    assert_eq!(
        idx(match_go_sink("mustache.Render", "", &["tpl", "data"])),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink("html.WithUnsafe", "", &[])),
        Some(("CWE-79", SinkArgScope::Unconditional))
    );
    assert_eq!(
        idx(match_go_sink("html.Render", "", &["w", "node"])),
        Some(("CWE-79", SinkArgScope::Index(1)))
    );
    assert!(match_go_sink("html.Render", "", &["&buf", "node"]).is_none());
    // Scripting / eval: otto, goja, expr, cel-go, starlark, gopher-lua, chromedp, rod
    assert_eq!(
        idx(match_go_sink("vm.Run", "Run", &["src"])),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink("vm.RunString", "RunString", &["src"])),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink("goja.Compile", "", &["\"f\"", "src", "true"])),
        Some(("CWE-94", SinkArgScope::Index(1)))
    );
    assert_eq!(
        idx(match_go_sink("expr.Eval", "", &["code", "env"])),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink("celEnv.Compile", "Compile", &["expr"])),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    assert!(match_go_sink("regexp.Compile", "Compile", &["pat"]).is_none());
    assert_eq!(
        idx(match_go_sink(
            "starlark.Eval",
            "",
            &["thread", "\"f\"", "src", "env"]
        )),
        Some(("CWE-94", SinkArgScope::Index(2)))
    );
    assert_eq!(
        idx(match_go_sink(
            "starlark.ExecFile",
            "",
            &["thread", "path", "nil", "env"]
        )),
        Some(("CWE-22", SinkArgScope::Index(1)))
    );
    assert_eq!(
        idx(match_go_sink("L.DoString", "DoString", &["src"])),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink("L.DoFile", "DoFile", &["p"])),
        Some(("CWE-22", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink("chromedp.Evaluate", "", &["js", "&res"])),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink("page.MustEval", "MustEval", &["js"])),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    // Shell wrappers & filesystem: bitfield/script, mvdan.cc/sh, go-cmd, go-sh, afero, sftp, zip
    assert_eq!(
        idx(match_go_sink("script.Exec", "", &["cmd"])),
        Some(("CWE-78", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink("shell.Expand", "", &["s", "nil"])),
        Some(("CWE-78", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink("cmd.NewCmd", "", &["bin", "arg"])),
        Some(("CWE-78", SinkArgScope::All))
    );
    assert_eq!(
        idx(match_go_sink("sh.Command", "", &["bin", "arg"])),
        Some(("CWE-78", SinkArgScope::All))
    );
    assert_eq!(
        idx(match_go_sink("afero.ReadFile", "", &["fs", "p"])),
        Some(("CWE-22", SinkArgScope::Index(1)))
    );
    // The file system of one user stays in that user's folder.
    assert!(match_go_sink("afero.Walk", "", &["d.user.Fs", "p", "walk"]).is_none());
    assert!(match_go_sink("afero.Walk", "", &["app.Fs", "p", "walk"]).is_some());
    assert_eq!(
        idx(match_go_sink("sftpClient.Open", "Open", &["p"])),
        Some(("CWE-22", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink("zip.OpenReader", "", &["p"])),
        Some(("CWE-22", SinkArgScope::Index(0)))
    );
}

#[test]
fn prefilter_parity() {
    for snippet in [
        "db.Query(q)",
        "c.Redirect(302, u)",
        "h := md5.New()",
        "templ.Raw(s)",
        "pongo2.FromString(s)",
        "vm.RunString(s)",
        "expr.Eval(s, env)",
        "L.DoString(s)",
        "afero.ReadFile(fs, p)",
        "sftpClient.Open(p)",
        "neo4j.ExecuteQuery(ctx, d, q, p)",
        "collector.Visit(u)",
        "chromedp.Navigate(u)",
        "ssh.InsecureIgnoreHostKey()",
        "tls.Dial(\"tcp\", a, &tls.Config{InsecureSkipVerify: true})",
        "script.Exec(cmd)",
        "c.Ctx.Output.Body(html)",
        "ctx.Writef(html)",
        "db.Table(tbl).Group(g).Joins(j).Pluck(col)",
        "db.NewSelect().TableExpr(t).GroupExpr(g).WhereOr(w)",
    ] {
        assert!(
            might_contain_go_sink(snippet),
            "prefilter missed: {snippet}"
        );
    }
    assert!(!might_contain_go_sink(
        "func add(a, b int) int { return a + b }"
    ));
}

#[test]
fn fixed_host_ssrf_exemption_vs_host_injection() {
    // Fixed host + slash prefix is NOT SSRF.
    assert!(match_go_sink("http.Get", "Get", &["\"https://api.example.com/v1/\" + id"]).is_none());
    assert!(match_go_sink(
        "http.Get",
        "Get",
        &["fmt.Sprintf(\"https://api.example.com/v1/%s\", id)"]
    )
    .is_none());
    assert!(match_go_sink(
        "http.NewRequest",
        "NewRequest",
        &["\"GET\"", "\"https://api.example.com/items/\" + id", "nil"]
    )
    .is_none());
    // Host-injectable forms MUST still fire CWE-918!
    assert_eq!(
        idx(match_go_sink(
            "http.Get",
            "Get",
            &["\"https://\" + host + \"/v1\""]
        )),
        Some(("CWE-918", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink(
            "http.Get",
            "Get",
            &["\"https://api.example.com\" + suffix"]
        )),
        Some(("CWE-918", SinkArgScope::Index(0)))
    );
    assert_eq!(
        idx(match_go_sink(
            "http.Get",
            "Get",
            &["fmt.Sprintf(\"https://%s/v1\", host)"]
        )),
        Some(("CWE-918", SinkArgScope::Index(0)))
    );
}

#[test]
fn round4_adversarial_wrong_cwe_sanitizers_and_collisions() {
    use crate::verifier::eval::{AbstractValue, CWE_MASK_ALL_INJECTION, CWE_MASK_REDIRECT};

    // Wrong-CWE sanitizer cross-matrix: every narrow sanitizer MUST remain tainted for every other CWE.
    let xss_m = go_sanitizer_mask("html.EscapeString", "EscapeString").unwrap();
    let sqli_m = go_sanitizer_mask("pq.QuoteLiteral", "QuoteLiteral").unwrap();
    let cmdi_m = go_sanitizer_mask("shellescape.Quote", "Quote").unwrap();
    let ldapi_m = go_sanitizer_mask("ldap.EscapeFilter", "EscapeFilter").unwrap();
    let crlf_m = go_sanitizer_mask("url.PathEscape", "PathEscape").unwrap();
    for other in [
        CWE_MASK_SQLI,
        CWE_MASK_CMDI,
        CWE_MASK_PATH,
        CWE_MASK_LDAPI,
        CWE_MASK_REDIRECT,
    ] {
        assert!(AbstractValue::Sanitized(xss_m).is_tainted_for(other));
    }
    for other in [CWE_MASK_XSS, CWE_MASK_CMDI, CWE_MASK_PATH, CWE_MASK_LDAPI] {
        assert!(AbstractValue::Sanitized(sqli_m).is_tainted_for(other));
    }
    for other in [CWE_MASK_XSS, CWE_MASK_SQLI, CWE_MASK_PATH, CWE_MASK_LDAPI] {
        assert!(AbstractValue::Sanitized(cmdi_m).is_tainted_for(other));
    }
    for other in [CWE_MASK_XSS, CWE_MASK_SQLI, CWE_MASK_CMDI, CWE_MASK_PATH] {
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
    // Non-sanitizers (filepath.Base, filepath.Clean, ldap.EscapeDN, url.Parse) must return None.
    for non_san in [
        "filepath.Base",
        "filepath.Clean",
        "path.Base",
        "ldap.EscapeDN",
        "url.Parse",
        "template.JSEscapeString",
    ] {
        assert_eq!(go_sanitizer_mask(non_san, ""), None, "{non_san}");
    }
    // Mask-0 sinks (SSRF, NoSQLi, weak crypto/TLS) stay tainted even under CWE_MASK_ALL_INJECTION.
    for (call, args) in [
        ("http.Get", &["u"][..]),
        ("coll.Find", &["ctx", "bson.M{\"$where\": js}"][..]),
        ("neo4jSession.Run", &["ctx", "cypher", "params"][..]),
        ("md5.New", &[][..]),
    ] {
        let h = match_go_sink(call, "", args).unwrap();
        assert_eq!(h.mask, 0, "{call}");
        assert!(AbstractValue::Sanitized(CWE_MASK_ALL_INJECTION).is_tainted_for(h.mask));
    }
    // Cross-framework collision: ssh.Session.Run/Output is CWE-78 (NOT Neo4j CWE-943)!
    for m in ["Run", "Start", "Output", "CombinedOutput"] {
        let h = match_go_sink(&format!("sshSession.{m}"), m, &["cmd"]).unwrap();
        assert_eq!((h.cwe, h.scope), ("CWE-78", SinkArgScope::Index(0)), "{m}");
    }
    assert!(might_contain_go_sink(
        "out, _ := sshSession.CombinedOutput(cmd)"
    ));
    assert!(might_contain_go_sink("out, _ := sshSession.Output(cmd)"));
    // Benign collisions must NEVER fire.
    assert!(match_go_sink("cache.Get", "Get", &["key"]).is_none());
    assert!(match_go_sink("map.Get", "Get", &["key"]).is_none());
    assert!(match_go_sink("worker.Run", "Run", &["job"]).is_none());
    assert!(match_go_sink("stmt.Exec", "Exec", &["userId"]).is_none());
    assert!(match_go_sink("buf.WriteString", "WriteString", &["s"]).is_none());
}

#[test]
fn round5_programmatic_catalog_integrity_and_prefilter_completeness() {
    use std::collections::HashSet;

    assert!(CATALOG_FRAMEWORKS.len() >= 116);
    assert_eq!(CATALOG_FRAMEWORKS.len(), 129);
    let mut seen = HashSet::new();
    for &fw in CATALOG_FRAMEWORKS {
        assert!(!fw.trim().is_empty(), "empty Go catalog entry");
        assert!(seen.insert(fw), "duplicate Go catalog entry: {fw}");
    }
    let cases: &[(&str, &str, &[&str], &str)] = &[
        (
            "exec.Command",
            "Command",
            &["bin", "arg"],
            "exec.Command(bin, arg)",
        ),
        (
            "sshSession.CombinedOutput",
            "CombinedOutput",
            &["cmd"],
            "sshSession.CombinedOutput(cmd)",
        ),
        ("os.ReadFile", "ReadFile", &["p"], "os.ReadFile(p)"),
        ("sftpClient.Open", "Open", &["p"], "sftpClient.Open(p)"),
        ("db.Query", "Query", &["q"], "db.Query(q)"),
        ("db.Where", "Where", &["q"], "db.Where(q)"),
        (
            "coll.Find",
            "Find",
            &["ctx", "bson.M{\"$where\": js}"],
            "coll.Find(ctx, bson.M{\"$where\": js})",
        ),
        (
            "coll.Aggregate",
            "Aggregate",
            &["ctx", "bson.M{\"$accumulator\": js}"],
            "coll.Aggregate(ctx, bson.M{\"$accumulator\": js})",
        ),
        (
            "rdb.Eval",
            "Eval",
            &["ctx", "script", "keys"],
            "rdb.Eval(ctx, script, keys)",
        ),
        (
            "neo4jSession.Run",
            "Run",
            &["ctx", "cypher", "params"],
            "neo4jSession.Run(ctx, cypher, params)",
        ),
        (
            "es.Search.WithQuery",
            "WithQuery",
            &["q"],
            "es.Search.WithQuery(q)",
        ),
        ("http.Get", "Get", &["u"], "http.Get(u)"),
        ("client.R().Get", "Get", &["u"], "client.R().Get(u)"),
        (
            "http.Redirect",
            "Redirect",
            &["w", "r", "u", "302"],
            "http.Redirect(w, r, u, 302)",
        ),
        ("template.HTML", "HTML", &["s"], "template.HTML(s)"),
        (
            "pongo2.FromString",
            "FromString",
            &["tpl"],
            "pongo2.FromString(tpl)",
        ),
        ("vm.RunString", "RunString", &["src"], "vm.RunString(src)"),
        (
            "ldap.NewSearchRequest",
            "NewSearchRequest",
            &["base", "0", "0", "0", "0", "false", "filter", "nil", "nil"],
            "ldap.NewSearchRequest(base, 0, 0, 0, 0, false, filter, nil, nil)",
        ),
        (
            "xmlquery.Find",
            "Find",
            &["doc", "xp"],
            "xmlquery.Find(doc, xp)",
        ),
        ("md5.New", "New", &[], "md5.New()"),
        ("des.NewCipher", "NewCipher", &["k"], "des.NewCipher(k)"),
        (
            "ssh.InsecureIgnoreHostKey",
            "InsecureIgnoreHostKey",
            &[],
            "ssh.InsecureIgnoreHostKey()",
        ),
    ];
    for &(func, m, args, snippet) in cases {
        assert!(
            match_go_sink(func, m, args).is_some(),
            "expected Go sink match for {func}"
        );
        assert!(
            might_contain_go_sink(snippet),
            "might_contain_go_sink missed active sink snippet: {snippet}"
        );
    }
}

#[test]
fn squirrel_parameterized_eq_is_safe_while_raw_where_still_flags_sqli() {
    use crate::verifier::polyglot::{analyze_poly_source, PolyLang};

    let safe_src = r#"package dao
import (
    "context"
    "github.com/Masterminds/squirrel"
    "github.com/gofiber/fiber/v2"
)
func (d *Dao) GetCurrency(c *fiber.Ctx) error {
    country := c.Query("country")
    query, args, err := squirrel.Select("currency_code").From("brand_country_currency").
        Where(squirrel.Eq{"brand_id": 1, "iso2_country_code": country}).
        OrderBy("brand_id DESC").Limit(1).ToSql()
    if err != nil { return err }
    var out string
    return d.conn.GetContext(context.Background(), &out, query, args...)
}
"#;
    let safe_hits: Vec<_> = analyze_poly_source(PolyLang::Go, safe_src, None, false)
        .expect("parse go")
        .into_iter()
        .flat_map(|(_, a)| a.detected_sinks)
        .filter(|s| s.cwe == "CWE-89")
        .collect();
    assert!(
        safe_hits.is_empty(),
        "parameterized squirrel.Eq must not FP as SQLi: {safe_hits:?}"
    );

    let unsafe_src = r#"package dao
import (
    "context"
    "github.com/Masterminds/squirrel"
    "github.com/gofiber/fiber/v2"
)
func (d *Dao) GetCurrencyRaw(c *fiber.Ctx) error {
    country := c.Query("country")
    query, args, err := squirrel.Select("currency_code").From("brand_country_currency").
        Where("iso2_country_code = '" + country + "'").ToSql()
    if err != nil { return err }
    var out string
    return d.conn.GetContext(context.Background(), &out, query, args...)
}
"#;
    let unsafe_hits: Vec<_> = analyze_poly_source(PolyLang::Go, unsafe_src, None, false)
        .expect("parse go")
        .into_iter()
        .flat_map(|(_, a)| a.detected_sinks)
        .filter(|s| s.cwe == "CWE-89")
        .collect();
    assert!(
        !unsafe_hits.is_empty(),
        "raw string concat in squirrel.Where must still be flagged as SQLi"
    );
}
