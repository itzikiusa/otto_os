//! Unit tests for the Rust framework catalog (sources, sinks, safe exemptions, CWE-typed
//! sanitizers, prefilter parity, and catalog integrity).

use std::collections::HashSet;

use crate::verifier::eval::{
    CWE_MASK_ALL_INJECTION, CWE_MASK_CMDI, CWE_MASK_CRLF, CWE_MASK_LDAPI, CWE_MASK_PATH,
    CWE_MASK_SQLI, CWE_MASK_XSS,
};
use crate::verifier::frameworks::{FrameworkSinkHit, SinkArgScope};

use super::*;

fn idx(h: Option<FrameworkSinkHit>) -> Option<(&'static str, SinkArgScope)> {
    h.map(|h| (h.cwe, h.scope))
}

fn sink(f: &str, args: &[&str]) -> Option<(&'static str, SinkArgScope)> {
    idx(match_rust_sink(f, "", args, false))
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
        "expected >= 75 Rust frameworks/crates, got {}",
        CATALOG_FRAMEWORKS.len()
    );
}

#[test]
fn normalize_and_split() {
    assert_eq!(normalize("sqlx::query_as::<_, User>"), "sqlx::query_as");
    assert_eq!(normalize("req.query::<String>"), "req.query");
    assert_eq!(
        normalize("Command::new(\"sh\")\n    .arg"),
        "Command::new(\"sh\").arg"
    );
    assert_eq!(split_callee("Redirect::to"), ("Redirect", "to"));
    assert_eq!(split_callee("conn.execute"), ("conn", "execute"));
    assert_eq!(split_callee("Html"), ("", "Html"));
    assert_eq!(tail_segment("axum::response::Redirect"), "Redirect");
    assert_eq!(tail_segment("self.pool"), "pool");
}

// ---- 1. Axum ----

#[test]
fn axum() {
    for t in [
        "Query<Params>",
        "Path<(u32, String)>",
        "Form<Login>",
        "Json<CreateUser>",
        "HeaderMap",
        "axum::extract::Query<HashMap<String, String>>",
        "RawQuery",
        "Multipart",
        "Valid<Json<T>>",
        "Option<Query<P>>",
    ] {
        assert!(is_rust_source_param(t), "{t}");
    }
    for t in [
        "State<AppState>",
        "Extension<Db>",
        "&Path",
        "PathBuf",
        "String",
        "ConnectInfo<SocketAddr>",
        "reqwest::Request",
        "ureq::Request",
        "nyquest::Request",
    ] {
        assert!(!is_rust_source_param(t), "{t}");
    }
    assert_eq!(
        sink("Html", &["body"]),
        Some(("CWE-79", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("axum::response::Html", &["b"]),
        Some(("CWE-79", SinkArgScope::Index(0)))
    );
    for m in ["to", "permanent", "temporary"] {
        assert_eq!(
            sink(&format!("Redirect::{m}"), &["u"]),
            Some(("CWE-601", SinkArgScope::All))
        );
    }
    assert!(sink("Json", &["data"]).is_none());
    assert!(sink("axum::Json", &["data"]).is_none());
}

// ---- 2. Actix-web / Ntex ----

#[test]
fn actix_ntex() {
    for t in [
        "web::Query<Info>",
        "web::Path<(u32,)>",
        "web::Form<F>",
        "web::Json<T>",
        "HttpRequest",
        "web::Bytes",
        "web::types::Query<Q>",
    ] {
        assert!(is_rust_source_param(t), "{t}");
    }
    assert!(!is_rust_source_param("web::Data<AppState>"));
    assert!(!is_rust_source_param("bytes::Bytes"));
    assert!(is_rust_source_call("req.query_string", "query_string"));
    assert!(is_rust_source_call("req.match_info().get", "get"));
    assert!(is_rust_source_call("req.match_info().query", "query"));
    assert!(is_rust_source_call("req.headers().get", "get"));
    assert!(!is_rust_source_call("req.app_data", "app_data"));
    assert_eq!(
        sink("HttpResponse::Ok().body", &["html"]),
        Some(("CWE-79", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink(
            "HttpResponse::Ok().content_type(\"text/html\").body",
            &["h"]
        ),
        Some(("CWE-79", SinkArgScope::Index(0)))
    );
    assert!(sink(
        "HttpResponse::Ok().content_type(ContentType::json()).body",
        &["s"]
    )
    .is_none());
    assert!(sink("HttpResponse::Ok().json", &["v"]).is_none());
    assert_eq!(
        sink("NamedFile::open", &["p"]),
        Some(("CWE-22", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("actix_files::NamedFile::open_async", &["p"]),
        Some(("CWE-22", SinkArgScope::Index(0)))
    );
    // Actix `web::Redirect::new(from, to)` takes target at arg 1: MUST use `All`.
    assert_eq!(
        sink("web::Redirect::new", &["\"/old\"", "next_url"]),
        Some(("CWE-601", SinkArgScope::All))
    );
    assert_eq!(
        sink(
            "HttpResponse::Found().append_header",
            &["(header::LOCATION, url)"]
        ),
        Some(("CWE-601", SinkArgScope::All))
    );
    assert_eq!(
        sink("HttpResponse::Found().header", &["\"Location\"", "url"]),
        Some(("CWE-601", SinkArgScope::All))
    );
    assert!(sink("HttpResponse::Ok().insert_header", &["(\"X-Id\", id)"]).is_none());
}

// ---- 3. Rocket ----

#[test]
fn rocket() {
    assert!(is_rust_source_param("Form<Task>"));
    assert!(is_rust_source_param("&RawStr"));
    assert!(is_rust_source_param("&CookieJar<'_>"));
    assert!(is_rust_source_call("cookies.get", "get"));
    assert!(is_rust_source_call("jar.get_private", "get_private"));
    assert_eq!(
        sink("RawHtml", &["s"]),
        Some(("CWE-79", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("content::RawHtml", &["s"]),
        Some(("CWE-79", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("Redirect::to", &["uri"]),
        Some(("CWE-601", SinkArgScope::All))
    );
    assert_eq!(
        sink("rocket::fs::NamedFile::open", &["p"]),
        Some(("CWE-22", SinkArgScope::Index(0)))
    );
}

// ---- 4. Warp ----

#[test]
fn warp() {
    assert!(is_rust_source_call(
        "warp::query::<HashMap<String, String>>",
        ""
    ));
    assert!(is_rust_source_call("warp::query::raw", "raw"));
    assert!(is_rust_source_call("warp::path::param::<String>", ""));
    assert!(is_rust_source_call("warp::header::<String>", ""));
    assert!(is_rust_source_call("warp::body::json", "json"));
    assert!(!is_rust_source_call("warp::reply::json", "json"));
    assert_eq!(
        sink("warp::reply::html", &["b"]),
        Some(("CWE-79", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("warp::redirect", &["uri"]),
        Some(("CWE-601", SinkArgScope::All))
    );
    assert_eq!(
        sink("warp::redirect::see_other", &["uri"]),
        Some(("CWE-601", SinkArgScope::All))
    );
    assert_eq!(
        sink("warp::fs::file", &["p"]),
        Some(("CWE-22", SinkArgScope::Index(0)))
    );
    assert!(sink("warp::reply::json", &["v"]).is_none());
}

// ---- 5. Poem / Salvo / Tide / Hyper / Rouille / Gotham / Tower-HTTP ----

#[test]
fn poem_salvo_tide_hyper_rouille_gotham() {
    assert!(is_rust_source_param("poem::web::Query<P>"));
    assert!(is_rust_source_param("&mut Request"));
    assert!(is_rust_source_param("Request<State>"));
    assert!(is_rust_source_param("Request<Body>"));
    assert!(is_rust_source_param("&Request"));
    assert_eq!(
        sink("poem::web::Html", &["s"]),
        Some(("CWE-79", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("salvo::writing::Html", &["s"]),
        Some(("CWE-79", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("Text::Html", &["s"]),
        Some(("CWE-79", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("Redirect::found", &["u"]),
        Some(("CWE-601", SinkArgScope::All))
    );
    assert!(is_rust_source_call("req.query::<String>", ""));
    assert!(is_rust_source_call("req.param::<i64>", ""));
    assert!(is_rust_source_call("req.form::<String>", ""));
    assert!(is_rust_source_call("req.body_string", "body_string"));
    assert_eq!(
        sink("tide::Redirect::new", &["u"]),
        Some(("CWE-601", SinkArgScope::All))
    );
    assert_eq!(
        sink("tide::Body::from_file", &["p"]),
        Some(("CWE-22", SinkArgScope::Index(0)))
    );
    assert!(is_rust_source_call("req.uri().query", "query"));
    assert!(is_rust_source_call("req.into_body", "into_body"));
    assert!(is_rust_source_call("request.get_param", "get_param"));
    assert!(is_rust_source_call(
        "rouille::input::post::raw_urlencoded_post_input",
        ""
    ));
    assert_eq!(
        sink("Response::html", &["s"]),
        Some(("CWE-79", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("Response::redirect_302", &["u"]),
        Some(("CWE-601", SinkArgScope::All))
    );
    assert!(is_rust_source_call(
        "QueryStringExtractor::take_from",
        "take_from"
    ));
    assert!(is_rust_source_call(
        "PathExtractor::borrow_from",
        "borrow_from"
    ));
    assert!(!is_rust_source_call("AppState::borrow_from", "borrow_from"));
    assert_eq!(
        sink(
            "create_response",
            &["&state", "StatusCode::OK", "mime::TEXT_HTML", "body"]
        ),
        Some(("CWE-79", SinkArgScope::Index(3)))
    );
    assert!(sink(
        "create_response",
        &["&state", "StatusCode::OK", "mime::APPLICATION_JSON", "b"]
    )
    .is_none());
    assert_eq!(
        sink("tower_http::services::ServeFile::new", &["p"]),
        Some(("CWE-22", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("tower_http::services::ServeDir::new", &["p"]),
        Some(("CWE-22", SinkArgScope::Index(0)))
    );
}

// ---- 6. New Web, RPC & SSR Frontend Frameworks ----

#[test]
fn tonic_volo_viz_pavex_dropshot_trillium_thruster_iron_nickel_ssr() {
    // Tonic & Volo
    assert!(is_rust_source_param("tonic::Request<HelloRequest>"));
    assert!(is_rust_source_param("volo_http::Request<Body>"));
    assert!(is_rust_source_call("req.into_inner", "into_inner"));
    assert!(is_rust_source_call("req.metadata().get", "get"));
    assert!(is_rust_source_call("metadata.get", "get"));
    assert_eq!(
        sink("Channel::from_shared", &["u"]),
        Some(("CWE-918", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("tonic::transport::Endpoint::from_shared", &["u"]),
        Some(("CWE-918", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("volo_http::Client::get", &["u"]),
        Some(("CWE-918", SinkArgScope::Index(0)))
    );
    // Viz & Pavex & Dropshot
    assert!(is_rust_source_param("viz::types::Query<Q>"));
    assert!(is_rust_source_param("QueryParams<Search>"));
    assert!(is_rust_source_param("PathParams<Id>"));
    assert!(is_rust_source_param("JsonBody<Create>"));
    assert!(is_rust_source_param("dropshot::TypedBody<Payload>"));
    assert!(is_rust_source_param("dropshot::UntypedBody"));
    assert!(is_rust_source_call("rqctx.request", "request"));
    assert_eq!(
        sink("Response::see_other", &["u"]),
        Some(("CWE-601", SinkArgScope::All))
    );
    assert_eq!(
        sink("Response::temporary_redirect", &["u"]),
        Some(("CWE-601", SinkArgScope::All))
    );
    // Trillium, Thruster, Iron, Nickel
    assert!(is_rust_source_param("trillium::Conn"));
    assert!(!is_rust_source_param("rusqlite::Conn"));
    assert!(is_rust_source_call("conn.querystring", "querystring"));
    assert!(is_rust_source_call("conn.request_body_string", ""));
    assert_eq!(
        sink(
            "conn.with_header(\"content-type\", \"text/html\").with_body",
            &["h"]
        ),
        Some(("CWE-79", SinkArgScope::Index(0)))
    );
    assert!(sink("conn.with_body", &["plain"]).is_none());
    assert!(is_rust_source_param("thruster::Context"));
    assert!(is_rust_source_param("BasicContext"));
    assert!(!is_rust_source_param("std::task::Context"));
    assert!(is_rust_source_call("context.body_string", ""));
    assert_eq!(
        sink("iron::modifiers::Redirect", &["u"]),
        Some(("CWE-601", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("res.redirect", &["u"]),
        Some(("CWE-601", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("res.send_file", &["p"]),
        Some(("CWE-22", SinkArgScope::Index(0)))
    );
    // Maud, Yew, Leptos, Dioxus, Sycamore, Horrorshow, Sailfish
    for f in [
        "PreEscaped",
        "Html::from_html_unchecked",
        "div().inner_html",
        "div.dangerous_inner_html",
        "view.dangerously_set_inner_html",
        "horrorshow::Raw",
        "sailfish::runtime::Raw",
    ] {
        assert_eq!(
            sink(f, &["s"]),
            Some(("CWE-79", SinkArgScope::Index(0))),
            "{f}"
        );
    }
}

#[test]
fn env_and_args_never_sources() {
    assert!(!is_rust_source_call("std::env::var", "var"));
    assert!(!is_rust_source_call("env::var", "var"));
    assert!(!is_rust_source_call("std::env::args", "args"));
    assert!(!is_rust_source_call("env::args().nth", "nth"));
    assert!(!is_rust_source_call("dotenvy::var", "var"));
}

// ---- 7. SQLx / Diesel / SeaORM / Drivers ----

#[test]
fn sqlx() {
    for f in [
        "sqlx::query",
        "sqlx::query_as::<_, User>",
        "sqlx::query_scalar",
        "sqlx::raw_sql",
        "query_as",
    ] {
        assert_eq!(
            sink(f, &["&sql"]),
            Some(("CWE-89", SinkArgScope::Index(0))),
            "{f}"
        );
    }
    // Compile-time checked macros never match.
    assert!(match_rust_sink("sqlx::query", "query", &["\"SELECT 1\""], true).is_none());
    assert!(match_rust_sink("sqlx::query_as", "query_as", &["User", "\"..\""], true).is_none());
    // Constant SQL with `.bind()`: only arg 0 (the constant) is checked.
    let h = match_rust_sink(
        "sqlx::query",
        "query",
        &["\"SELECT * FROM u WHERE id = $1\""],
        false,
    )
    .unwrap();
    assert_eq!(h.scope, SinkArgScope::Index(0));
    assert!(sink("sqlx::query(\"SELECT $1\").bind", &["id"]).is_none());
    assert_eq!(
        sink("QueryBuilder::new", &["s"]),
        Some(("CWE-89", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("qb.push", &["s"]),
        Some(("CWE-89", SinkArgScope::Index(0)))
    );
    assert!(sink("qb.push_bind", &["v"]).is_none());
    assert!(sink("items.push", &["v"]).is_none());
    assert_eq!(
        sink("pool.execute", &["s"]),
        Some(("CWE-89", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("self.pool.execute", &["s"]),
        Some(("CWE-89", SinkArgScope::Index(0)))
    );
}

#[test]
fn diesel_and_sea_orm() {
    assert_eq!(
        sink("diesel::sql_query", &["s"]),
        Some(("CWE-89", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("sql_query", &["s"]),
        Some(("CWE-89", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("diesel::dsl::sql::<Bool>", &["s"]),
        Some(("CWE-89", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("sql::<Bool>", &["s"]),
        Some(("CWE-89", SinkArgScope::Index(0)))
    );
    assert!(sink("users.filter(name.eq(n)).load", &["&mut conn"]).is_none());
    assert!(sink("sql_query(\"..\").bind::<Text, _>", &["n"]).is_none());
    assert_eq!(
        sink("Statement::from_string", &["DbBackend::Postgres", "s"]),
        Some(("CWE-89", SinkArgScope::Index(1)))
    );
    assert_eq!(
        sink("Statement::from_sql_and_values", &["b", "s", "[id.into()]"]),
        Some(("CWE-89", SinkArgScope::Index(1)))
    );
    assert_eq!(
        sink("db.execute_unprepared", &["s"]),
        Some(("CWE-89", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("Expr::cust", &["s"]),
        Some(("CWE-89", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("Expr::cust_with_values", &["s", "[v]"]),
        Some(("CWE-89", SinkArgScope::Index(0)))
    );
    assert!(sink("Entity::find().filter", &["Column::Id.eq(id)"]).is_none());
}

#[test]
fn sql_drivers_and_pools() {
    for m in ["execute", "query_row", "execute_batch", "prepare"] {
        assert_eq!(
            sink(&format!("conn.{m}"), &["s", "params![id]"]),
            Some(("CWE-89", SinkArgScope::Index(0))),
            "{m}"
        );
    }
    assert!(sink("stmt.query", &["params![id]"]).is_none());
    assert!(sink("stmt.execute", &["[id]"]).is_none());
    for m in [
        "query",
        "query_one",
        "batch_execute",
        "simple_query",
        "execute",
    ] {
        assert_eq!(
            sink(&format!("client.{m}"), &["s", "&[&id]"]),
            Some(("CWE-89", SinkArgScope::Index(0))),
            "{m}"
        );
    }
    // reqwest `client.execute(request)` is not SQL.
    assert!(sink("client.execute", &["req"]).is_none());
    for m in ["query_drop", "exec_drop", "query_first", "exec_first"] {
        assert_eq!(
            sink(&format!("conn.{m}"), &["s"]),
            Some(("CWE-89", SinkArgScope::Index(0))),
            "{m}"
        );
    }
    assert_eq!(
        sink("client.query", &["s"]),
        Some(("CWE-89", SinkArgScope::Index(0)))
    );
    assert!(sink("client.query(\"SELECT ?\").bind", &["x"]).is_none());
    assert!(sink("vec.query", &["s"]).is_none());
    assert!(sink("ctx.query", &["s"]).is_none());
    // Extended SQL drivers & connection pools: deadpool, bb8, r2d2, libsql, turso, duckdb,
    // tiberius, oracle, odbc-api.
    for (call, args) in [
        ("deadpool_conn.query", &["s", "&[]"][..]),
        ("bb8_conn.simple_query", &["s"][..]),
        ("r2d2_conn.execute_batch", &["s"][..]),
        ("libsql_conn.execute_transactional_batch", &["s"][..]),
        ("turso_conn.query", &["s", "()"][..]),
        ("duckdb_conn.execute_batch", &["s"][..]),
        ("tiberius_client.simple_query", &["s"][..]),
        ("oracle_conn.statement", &["s"][..]),
        ("odbc_conn.execute", &["s", "()"][..]),
    ] {
        assert_eq!(
            sink(call, args),
            Some(("CWE-89", SinkArgScope::Index(0))),
            "{call}"
        );
    }
}

// ---- 8. NoSQL, Graph, Search, LDAP & XPath ----

#[test]
fn mongo_redis_nosql_graph_search_ldap_xpath() {
    let h = match_rust_sink(
        "coll.find",
        "find",
        &["doc! { \"$where\": js }", "None"],
        false,
    )
    .unwrap();
    assert_eq!(
        (h.cwe, h.mask, h.scope),
        ("CWE-943", 0, SinkArgScope::Index(0))
    );
    let h_fn = match_rust_sink(
        "coll.aggregate",
        "aggregate",
        &["doc! { \"$function\": js }", "None"],
        false,
    )
    .unwrap();
    assert_eq!(
        (h_fn.cwe, h_fn.mask, h_fn.scope),
        ("CWE-943", 0, SinkArgScope::Index(0))
    );
    assert!(sink("coll.find", &["doc! { \"name\": n }", "None"]).is_none());
    assert_eq!(
        sink("redis::Script::new", &["s"]),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("redis::cmd", &["c"]),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    assert!(sink("redis::cmd(\"SET\").arg", &["k"]).is_none());
    // fred async Redis
    assert_eq!(
        sink("fred_client.eval", &["script", "keys", "args"]),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("fred_client.custom", &["cmd", "args"]),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    // redis / database clients are never SSRF; HTTP / API clients are never SQL.
    assert!(sink("redis_client.get", &["&user_key"]).is_none());
    assert!(sink("self.cache_client.get", &["k"]).is_none());
    assert!(sink("db_client.delete", &["k"]).is_none());
    assert!(sink("api_client.query", &["q"]).is_none());
    assert!(sink("http_client.execute", &["q", "p"]).is_none());
    assert!(sink("redis_conn.query", &["q"]).is_none());
    // scylla, cassandra-cpp, neo4rs, surrealdb, elasticsearch, opensearch (CWE-943, mask 0)
    for (call, args, expected_scope) in [
        (
            "scylla_session.query_unpaged",
            &["cql", "&[]"][..],
            SinkArgScope::Index(0),
        ),
        (
            "cassandra_cpp::Statement::new",
            &["cql", "0"][..],
            SinkArgScope::Index(0),
        ),
        ("neo4rs::query", &["cypher"][..], SinkArgScope::Index(0)),
        ("graph.run", &["q"][..], SinkArgScope::Index(0)),
        ("surreal_db.query", &["sql"][..], SinkArgScope::Index(0)),
        (
            "es_client.search",
            &["json!({\"script\": s})"][..],
            SinkArgScope::All,
        ),
        (
            "opensearch_client.search",
            &["json!({\"query_string\": q})"][..],
            SinkArgScope::All,
        ),
    ] {
        let h = match_rust_sink(call, "", args, false)
            .unwrap_or_else(|| panic!("expected sink for {call}"));
        assert_eq!(
            (h.cwe, h.mask, h.scope),
            ("CWE-943", 0, expected_scope),
            "{call}"
        );
    }
    // Non-ES `users.search` must not false-positive on "es" substring.
    assert!(sink("users.search", &["json!({\"script\": s})"]).is_none());
    // roxmltree safe XML parser exemption vs sxd-xpath XPath injection
    assert!(sink("roxmltree::Document::parse", &["xml"]).is_none());
    assert_eq!(
        sink("sxd_xpath::evaluate_xpath", &["&doc", "expr"]),
        Some(("CWE-643", SinkArgScope::Index(1)))
    );
    assert_eq!(
        sink("sxd_xpath::Factory::new().build", &["expr"]),
        Some(("CWE-643", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("quick_xml::Reader::from_file", &["p"]),
        Some(("CWE-22", SinkArgScope::Index(0)))
    );
    // ldap3
    let l = match_rust_sink(
        "ldap.search",
        "search",
        &["base", "Scope::Subtree", "filter", "vec![]"],
        false,
    )
    .unwrap();
    assert_eq!((l.cwe, l.scope), ("CWE-90", SinkArgScope::All));
    assert_eq!(
        rust_sanitizer_mask("ldap3::ldap_escape", ""),
        Some(CWE_MASK_LDAPI)
    );
    assert_eq!(rust_sanitizer_mask("ldap3::dn_escape", ""), None);
    assert_eq!(rust_sanitizer_mask("ldap_escape", ""), None);
}

// ---- 9. Outbound HTTP Clients ----

#[test]
fn http_clients() {
    for f in [
        "reqwest::get",
        "reqwest::blocking::get",
        "ureq::get",
        "ureq::post",
        "surf::get",
        "isahc::get",
        "isahc::get_async",
        "attohttpc::get",
        "minreq::get",
        "awc::Client::default().get",
        "cyper::Client::new().post",
        "nyquest::Request::get",
        "hreq::Request::post",
        "hyper_util::client::legacy::Client::builder(e).build_http().get",
        "easy.url",
    ] {
        let h = match_rust_sink(f, "", &["u"], false)
            .unwrap_or_else(|| panic!("expected SSRF sink for {f}"));
        assert_eq!(
            (h.cwe, h.mask, h.scope),
            ("CWE-918", 0, SinkArgScope::Index(0)),
            "{f}"
        );
    }
    assert_eq!(
        sink("client.get", &["u"]),
        Some(("CWE-918", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("self.client.post", &["u"]),
        Some(("CWE-918", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("reqwest::Client::new().get", &["u"]),
        Some(("CWE-918", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("agent.get", &["u"]),
        Some(("CWE-918", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("client.request", &["Method::GET", "u"]),
        Some(("CWE-918", SinkArgScope::Index(1)))
    );
    assert!(sink("map.get", &["k"]).is_none());
    assert!(sink("client.get(u).query", &["&q"]).is_none());
}

// ---- 10. Process, FS, Archives, Crypto, TLS, Templates & Scripting ----

#[test]
fn std_process_fs_and_archives() {
    for f in [
        "Command::new",
        "std::process::Command::new",
        "tokio::process::Command::new",
        "async_std::process::Command::new",
        "async_process::Command::new",
        "smol::process::Command::new",
        "duct::cmd",
        "sh.cmd",
    ] {
        assert_eq!(
            sink(f, &["bin"]),
            Some(("CWE-78", SinkArgScope::All)),
            "{f}"
        );
    }
    assert_eq!(
        sink("Command::new(\"sh\").arg(\"-c\").arg", &["c"]),
        Some(("CWE-78", SinkArgScope::All))
    );
    assert_eq!(
        sink("cmd.args", &["v"]),
        Some(("CWE-78", SinkArgScope::All))
    );
    assert!(sink("parser.arg", &["x"]).is_none());
    for f in [
        "std::fs::read",
        "fs::read_to_string",
        "fs::write",
        "File::open",
        "std::fs::remove_file",
        "tokio::fs::read",
        "async_std::fs::read",
        "smol::fs::read",
        "fs_err::read_to_string",
        "fs_err::File::open",
        "tempfile::NamedTempFile::new_in",
        "tempfile::tempdir_in",
        "archive.unpack",
        "zip_archive.extract",
    ] {
        assert_eq!(
            sink(f, &["p"]),
            Some(("CWE-22", SinkArgScope::Index(0))),
            "{f}"
        );
    }
    // `ZipArchive::by_name` only reads an archive member in memory (never extracts to disk).
    assert!(sink("zip_archive.by_name", &["p"]).is_none());
    assert_eq!(
        sink("utf8_path.read_dir_utf8", &[]),
        Some(("CWE-22", SinkArgScope::Receiver))
    );
    // Non-archive `target.extract` must not false-positive on "tar" substring.
    assert!(sink("target.extract", &["x"]).is_none());
    assert_eq!(
        sink("fs::copy", &["a", "b"]),
        Some(("CWE-22", SinkArgScope::All))
    );
    assert_eq!(
        sink("OpenOptions::new().write(true).open", &["p"]),
        Some(("CWE-22", SinkArgScope::Index(0)))
    );
}

#[test]
fn weak_crypto_and_tls() {
    for f in [
        "md5::compute",
        "Md5::new",
        "Md4::new",
        "Sha1::new",
        "sha1::Sha1::digest",
        "Ripemd160::new",
        "MessageDigest::md5",
        "MessageDigest::ripemd160",
        "md5::Context::new",
    ] {
        let h = match_rust_sink(f, "", &[], false).unwrap();
        assert_eq!(
            (h.cwe, h.mask, h.scope),
            ("CWE-328", 0, SinkArgScope::Unconditional),
            "{f}"
        );
    }
    let ring_h = match_rust_sink(
        "ring::digest::digest",
        "digest",
        &["&ring::digest::SHA1_FOR_LEGACY_USE_ONLY", "data"],
        false,
    )
    .unwrap();
    assert_eq!(
        (ring_h.cwe, ring_h.mask, ring_h.scope),
        ("CWE-328", 0, SinkArgScope::Unconditional)
    );
    assert!(sink("ring::digest::digest", &["&ring::digest::SHA256", "data"]).is_none());
    for f in [
        "Des::new",
        "Rc4::new_from_slice",
        "Rc2::new_from_slice",
        "Blowfish::new_from_slice",
        "Cipher::des_ecb",
        "Cipher::bf_cbc",
    ] {
        let h = match_rust_sink(f, "", &["k"], false).unwrap();
        assert_eq!((h.cwe, h.mask), ("CWE-327", 0), "{f}");
    }
    assert!(sink("Sha256::new", &[]).is_none());
    assert!(sink("Context::new", &[]).is_none());
    // Insecure TLS bypasses (CWE-295, mask 0) vs safe explicit enablement
    assert_eq!(
        sink("builder.danger_accept_invalid_certs", &["true"]),
        Some(("CWE-295", SinkArgScope::Unconditional))
    );
    assert!(sink("builder.danger_accept_invalid_certs", &["false"]).is_none());
    assert_eq!(
        sink("easy.ssl_verify_peer", &["false"]),
        Some(("CWE-295", SinkArgScope::Unconditional))
    );
    assert!(sink("easy.ssl_verify_peer", &["true"]).is_none());
    assert_eq!(
        sink("ctx.set_verify", &["SslVerifyMode::NONE"]),
        Some(("CWE-295", SinkArgScope::Unconditional))
    );
}

#[test]
fn templates_and_eval() {
    assert_eq!(
        sink("Tera::one_off", &["tpl", "&ctx", "true"]),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("Tera::one_off", &["tpl", "&ctx", "false"]),
        Some(("CWE-79", SinkArgScope::All))
    );
    assert_eq!(
        sink("tera.render_str", &["tpl", "&ctx"]),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("tera.add_raw_template", &["\"n\"", "tpl"]),
        Some(("CWE-94", SinkArgScope::Index(1)))
    );
    assert_eq!(
        sink("hb.render_template", &["tpl", "&data"]),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("hb.register_escape_fn", &["handlebars::no_escape"]),
        Some(("CWE-79", SinkArgScope::Unconditional))
    );
    assert!(sink("hb.register_escape_fn", &["html_escape"]).is_none());
    assert_eq!(
        sink("env.template_from_str", &["src"]),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("env.add_template", &["\"n\"", "src"]),
        Some(("CWE-94", SinkArgScope::Index(1)))
    );
    // MiniJinja `render_named_str(name, source, ctx)` takes source at arg 1, not arg 0.
    assert_eq!(
        sink("env.render_named_str", &["\"page.html\"", "src", "&ctx"]),
        Some(("CWE-94", SinkArgScope::Index(1)))
    );
    assert_eq!(
        sink("env.set_auto_escape_callback", &["|_| AutoEscape::None"]),
        Some(("CWE-79", SinkArgScope::Unconditional))
    );
    // Liquid, Ramhorns, TinyTemplate
    assert_eq!(
        sink("liquid_parser.parse", &["tpl"]),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("liquid_parser.parse_file", &["p"]),
        Some(("CWE-22", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("ramhorns::Template::new", &["tpl"]),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink(
            "tt.set_default_formatter",
            &["&tinytemplate::format_unescaped"]
        ),
        Some(("CWE-79", SinkArgScope::Unconditional))
    );
    // Askama / Rinja / Tera auto-escape -> safe.
    assert!(sink("tpl.render", &[]).is_none());
    assert!(sink("tera.render", &["\"index.html\"", "&ctx"]).is_none());
    // Embedded scripting & WASM engines
    assert_eq!(
        sink("engine.eval", &["script"]),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("lua.load", &["chunk"]),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("boa_ctx.eval", &["src"]),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    assert!(sink("board.eval", &["pos"]).is_none());
    assert_eq!(
        sink("boa_engine::Source::from_bytes", &["src"]),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("qjs_ctx.eval", &["src"]),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("js_runtime.execute_script", &["\"m.js\"", "src"]),
        Some(("CWE-94", SinkArgScope::Index(1)))
    );
    assert_eq!(
        sink("v8::Script::compile", &["scope", "src", "None"]),
        Some(("CWE-94", SinkArgScope::Index(1)))
    );
    assert_eq!(
        sink("rune::Source::memory", &["src"]),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("cel_interpreter::Program::compile", &["expr"]),
        Some(("CWE-94", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink("wasmtime::Module::new", &["&engine", "bytes"]),
        Some(("CWE-94", SinkArgScope::Index(1)))
    );
    assert_eq!(
        sink("wasmer::Module::from_file", &["&store", "path"]),
        Some(("CWE-22", SinkArgScope::Index(1)))
    );
    assert!(sink("serde_json::from_str", &["s"]).is_none());
}

#[test]
fn sanitizers_are_cwe_typed() {
    for f in [
        "ammonia::clean",
        "html_escape::encode_text",
        "askama_escape::escape",
        "htmlescape::encode_minimal",
        "rinja::filters::escape",
        "sailfish::runtime::escape::escape_to_string",
        "v_htmlescape::escape",
        "html_sanitizer::sanitize",
    ] {
        assert_eq!(rust_sanitizer_mask(f, ""), Some(CWE_MASK_XSS), "{f}");
    }
    let h = rust_sanitizer_mask("ammonia::clean", "clean").unwrap();
    assert_eq!(h & (CWE_MASK_SQLI | CWE_MASK_CMDI | CWE_MASK_PATH), 0);
    // Bare names, single-quote-only escapers, and buffer wrappers are NOT sanitizers.
    assert_eq!(rust_sanitizer_mask("encode_text", ""), None);
    assert_eq!(rust_sanitizer_mask("encode_safe", ""), None);
    assert_eq!(rust_sanitizer_mask("maud::Escaper::new", ""), None);
    assert_eq!(
        rust_sanitizer_mask("html_escape::encode_double_quoted_attribute", ""),
        None
    );
    // urlencoding & percent-encoding are CRLF-only (no XSS or Redirect bit).
    assert_eq!(
        rust_sanitizer_mask("urlencoding::encode", ""),
        Some(CWE_MASK_CRLF)
    );
    assert_eq!(
        rust_sanitizer_mask("percent_encoding::utf8_percent_encode", ""),
        Some(CWE_MASK_CRLF)
    );
    // Basename/filename strippers are NOT CWE-22 path sanitizers.
    assert_eq!(
        rust_sanitizer_mask("Path::new(p).file_name", "file_name"),
        None
    );
    assert_eq!(rust_sanitizer_mask("field.file_name", "file_name"), None);
    assert_eq!(rust_sanitizer_mask("sanitize_filename::sanitize", ""), None);
    assert_eq!(
        rust_sanitizer_mask("shlex::try_quote", ""),
        Some(CWE_MASK_CMDI)
    );
    assert_eq!(
        rust_sanitizer_mask("shell_escape::unix::escape", ""),
        Some(CWE_MASK_CMDI)
    );
    assert_eq!(
        rust_sanitizer_mask("uuid::Uuid::parse_str", ""),
        Some(CWE_MASK_ALL_INJECTION)
    );
    assert_eq!(rust_sanitizer_mask("MyUuid::parse_str", ""), None);
    assert_eq!(
        rust_sanitizer_mask("id.parse::<i64>", ""),
        Some(CWE_MASK_ALL_INJECTION)
    );
    assert_eq!(
        rust_sanitizer_mask("s.trim().parse::<u32>", "parse"),
        Some(CWE_MASK_ALL_INJECTION)
    );
    assert_eq!(rust_sanitizer_mask("s.parse::<Url>", ""), None);
    assert_eq!(rust_sanitizer_mask("Url::parse", "parse"), None);
    assert_eq!(rust_sanitizer_mask("regex::escape", ""), None);
    assert_eq!(
        rust_sanitizer_mask("ammonia::Builder::new().clean", "clean"),
        Some(CWE_MASK_XSS)
    );
    assert_eq!(
        rust_sanitizer_mask("PathBuilder::new().clean", "clean"),
        None
    );
    assert_eq!(rust_sanitizer_mask("QueryBuilder::clean", "clean"), None);
    assert_eq!(rust_sanitizer_mask("fs::canonicalize", ""), None);
}

#[test]
fn prefilter_parity() {
    for snippet in [
        "let r = sqlx::query(&q)",
        "Redirect::to(&next)",
        "Command::new(bin)",
        "duct::cmd(bin, args)",
        "sh.cmd(bin)",
        "fs_err::read_to_string(p)",
        "archive.unpack(dst)",
        "boa_ctx.eval(src)",
        "js_runtime.execute_script(\"m\", src)",
        "scylla_session.query_unpaged(q, &[])",
        "neo4rs::query(q)",
        "sxd_xpath::evaluate_xpath(&doc, expr)",
        "builder.danger_accept_invalid_certs(true)",
        "div().inner_html(s)",
        "ramhorns::Template::new(tpl)",
        "minreq::get(u)",
        "conn.query_row_and_then(q, [], f)",
        "conn.prepare_cached(q)",
        "conn.exec_iter(q, ())",
        "conn.query_map(q, f)",
        "ldap.streaming_search(base, Scope::Subtree, filter, attrs)",
    ] {
        assert!(
            might_contain_rust_sink(snippet),
            "prefilter missed: {snippet}"
        );
    }
    assert!(!might_contain_rust_sink(
        "fn add(a: i32, b: i32) -> i32 { a + b }"
    ));
}

#[test]
fn fixed_host_ssrf_exemption_vs_host_injection() {
    assert!(sink(
        "reqwest::get",
        &["format!(\"https://api.example.com/v1/{}\", id)"]
    )
    .is_none());
    assert!(sink(
        "client.get",
        &["&format!(\"https://api.example.com/users/{id}\")"]
    )
    .is_none());
    assert_eq!(
        sink("reqwest::get", &["format!(\"https://{}/v1\", host)"]),
        Some(("CWE-918", SinkArgScope::Index(0)))
    );
    assert_eq!(
        sink(
            "reqwest::get",
            &["format!(\"https://api.example.com{}\", suffix)"]
        ),
        Some(("CWE-918", SinkArgScope::Index(0)))
    );
}

#[test]
fn round4_tokio_fs_ureq_wrong_cwe_sanitizers_and_collisions() {
    use crate::verifier::eval::{AbstractValue, CWE_MASK_REDIRECT};

    // Round 4 tokio::fs & ureq hardening (TP + fixed-host FP refutation).
    for f in [
        "tokio::fs::read_to_string",
        "tokio::fs::try_exists",
        "tokio::fs::symlink_metadata",
        "tokio::fs::File::open",
    ] {
        assert_eq!(
            sink(f, &["path"]),
            Some(("CWE-22", SinkArgScope::Index(0))),
            "{f}"
        );
    }
    assert_eq!(
        sink("tokio::fs::symlink", &["src", "dst"]),
        Some(("CWE-22", SinkArgScope::All))
    );
    for f in [
        "ureq::get",
        "ureq::post",
        "ureq::Agent::new().get",
        "ureq::Agent::new_with_defaults().post",
    ] {
        let h = match_rust_sink(f, "", &["url"], false).unwrap();
        assert_eq!(
            (h.cwe, h.mask, h.scope),
            ("CWE-918", 0, SinkArgScope::Index(0)),
            "{f}"
        );
    }
    assert_eq!(
        sink("ureq::Agent::new().request", &["\"GET\"", "url"]),
        Some(("CWE-918", SinkArgScope::Index(1)))
    );
    assert!(sink(
        "ureq::Agent::new().get",
        &["&format!(\"https://api.example.com/v1/{id}\")"]
    )
    .is_none());
    assert_eq!(
        sink(
            "ureq::Agent::new().get",
            &["&format!(\"https://{host}/v1\")"]
        ),
        Some(("CWE-918", SinkArgScope::Index(0)))
    );
    // Wrong-CWE sanitizer cross-matrix.
    let xss_m = rust_sanitizer_mask("ammonia::clean", "clean").unwrap();
    let cmdi_m = rust_sanitizer_mask("shlex::try_quote", "try_quote").unwrap();
    let ldapi_m = rust_sanitizer_mask("ldap3::ldap_escape", "ldap_escape").unwrap();
    let crlf_m = rust_sanitizer_mask("urlencoding::encode", "encode").unwrap();
    for other in [
        CWE_MASK_SQLI,
        CWE_MASK_CMDI,
        CWE_MASK_PATH,
        CWE_MASK_LDAPI,
        CWE_MASK_REDIRECT,
    ] {
        assert!(AbstractValue::Sanitized(xss_m).is_tainted_for(other));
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
    // Mask-0 sinks remain tainted even under CWE_MASK_ALL_INJECTION.
    for (f, args) in [
        ("ureq::get", &["url"][..]),
        ("coll.find", &["doc! { \"$where\": js }"][..]),
        ("Md5::new", &[][..]),
    ] {
        let h = match_rust_sink(f, "", args, false).unwrap();
        assert_eq!(h.mask, 0, "{f}");
        assert!(AbstractValue::Sanitized(CWE_MASK_ALL_INJECTION).is_tainted_for(h.mask));
    }
    // Cross-framework receiver collisions must NEVER fire SSRF or SQLi.
    for benign in [
        "kv_client.get",
        "blob_client.delete",
        "vault_client.get",
        "nats_client.get",
        "kafka_client.get",
        "ldap_client.get",
        "dynamo_client.get",
        "stmt.query",
        "stmt.execute",
        "client.execute",
    ] {
        assert!(
            sink(benign, &["arg"]).is_none(),
            "false positive on {benign}"
        );
    }
    assert!(might_contain_rust_sink("tokio::fs::symlink(a, b)"));
    assert!(might_contain_rust_sink("ureq::Agent::new().get(u)"));
}

#[test]
fn round5_programmatic_catalog_integrity_and_prefilter_completeness() {
    use std::collections::HashSet;

    assert!(CATALOG_FRAMEWORKS.len() >= 116);
    assert_eq!(CATALOG_FRAMEWORKS.len(), 125);
    let mut seen = HashSet::new();
    for &fw in CATALOG_FRAMEWORKS {
        assert!(!fw.trim().is_empty(), "empty Rust catalog entry");
        assert!(seen.insert(fw), "duplicate Rust catalog entry: {fw}");
    }
    let cases: &[(&str, &[&str], &str)] = &[
        ("Command::new", &["bin"], "Command::new(bin)"),
        (
            "tokio::fs::read_to_string",
            &["p"],
            "tokio::fs::read_to_string(p)",
        ),
        (
            "tokio::fs::symlink",
            &["a", "b"],
            "tokio::fs::symlink(a, b)",
        ),
        ("archive.unpack", &["dst"], "archive.unpack(dst)"),
        ("sqlx::query", &["q"], "sqlx::query(&q)"),
        ("diesel::sql_query", &["q"], "diesel::sql_query(&q)"),
        ("conn.execute", &["q", "params"], "conn.execute(&q, params)"),
        (
            "coll.find",
            &["doc! { \"$where\": js }"],
            "coll.find(doc! { \"$where\": js })",
        ),
        (
            "coll.aggregate",
            &["doc! { \"$function\": js }"],
            "coll.aggregate(doc! { \"$function\": js })",
        ),
        ("redis::cmd", &["c"], "redis::cmd(&c)"),
        ("neo4rs::query", &["q"], "neo4rs::query(&q)"),
        (
            "ldap.search",
            &["base", "Scope::Subtree", "f", "attrs"],
            "ldap.search(base, Scope::Subtree, f, attrs)",
        ),
        (
            "sxd_xpath::evaluate_xpath",
            &["&doc", "xp"],
            "sxd_xpath::evaluate_xpath(&doc, xp)",
        ),
        ("reqwest::get", &["u"], "reqwest::get(&u)"),
        (
            "ureq::Agent::new().get",
            &["u"],
            "ureq::Agent::new().get(&u)",
        ),
        ("Redirect::to", &["u"], "Redirect::to(&u)"),
        ("Html", &["s"], "Html(s)"),
        (
            "Tera::one_off",
            &["tpl", "&ctx", "true"],
            "Tera::one_off(tpl, &ctx, true)",
        ),
        ("engine.eval", &["code"], "engine.eval(&code)"),
        ("lua.load", &["code"], "lua.load(&code)"),
        ("Md5::new", &[], "Md5::new()"),
        ("Des::new", &["k"], "Des::new(k)"),
        (
            "builder.danger_accept_invalid_certs",
            &["true"],
            "builder.danger_accept_invalid_certs(true)",
        ),
    ];
    for &(func, args, snippet) in cases {
        assert!(
            match_rust_sink(func, "", args, false).is_some(),
            "expected Rust sink match for {func}"
        );
        assert!(
            might_contain_rust_sink(snippet),
            "might_contain_rust_sink missed active sink snippet: {snippet}"
        );
    }
}
