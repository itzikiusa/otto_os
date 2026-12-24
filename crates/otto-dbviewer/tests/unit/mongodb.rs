use super::*;

fn script_cfg(params: Value) -> ResolvedConfig {
    ResolvedConfig {
        lifecycle: None,
        engine: crate::types::Engine::Mongodb,
        host: "127.0.0.1".into(),
        port: 27017,
        user: Some("root".into()),
        password: Some("p@ss/w".into()),
        database: None,
        tls: Default::default(),
        params,
    }
}

#[test]
fn capped_nested_document_carries_explicit_write_provenance() {
    let big = "x".repeat(types::MAX_CELL_CHARS + 7);
    let result = docs_to_result(
        vec![doc! {"_id": 1, "profile": {"bio": big, "name": "before"}}],
        false,
        Instant::now(),
    );
    let wire = serde_json::to_value(result).unwrap();
    assert_eq!(wire.get("cells_truncated"), Some(&Value::Bool(true)));
    let intact = docs_to_result(
        vec![doc! {"_id": 2, "bio": "ordinary…[truncated 7 chars]"}],
        false,
        Instant::now(),
    );
    assert!(serde_json::to_value(intact)
        .unwrap()
        .get("cells_truncated")
        .is_none());
}

#[test]
fn grid_expansion_counts_escaped_values_and_late_columns() {
    // Control characters expand to six JSON bytes each, and the last
    // document widens every preceding row by hundreds of null slots.
    let mut docs = (0..500)
        .map(|i| doc! {"_id": i, "text": "\u{0001}".repeat(16_000)})
        .collect::<Vec<_>>();
    let mut late = Document::new();
    for i in 0..498 {
        late.insert(format!("late_{i}"), i);
    }
    docs.push(late);
    let r = docs_to_result(docs, false, Instant::now());
    assert_eq!(r.columns.len(), 500);
    assert!(r.truncated);
    assert_eq!(r.truncated_reason, Some(types::TruncatedReason::Bytes));
    assert!(serde_json::to_vec(&r).unwrap().len() <= types::RESULT_BYTE_BUDGET);
    assert_eq!(r.rows[0][0], serde_json::json!(0));
    assert_eq!(r.rows[0][499], Value::Null);
}

#[test]
fn sparse_grid_expansion_obeys_cell_and_byte_budgets() {
    let docs = (0..100_000)
        .map(|i| {
            let mut d = doc! {"_id": i};
            d.insert(format!("field_{}", i % 499), i);
            d
        })
        .collect();
    let r = docs_to_result(docs, false, Instant::now());
    assert!(r.rows.len() * r.columns.len() <= 1_000_000);
    assert!(r.truncated);
    assert_eq!(r.truncated_reason, Some(types::TruncatedReason::Bytes));
    assert!(serde_json::to_vec(&r).unwrap().len() < 32 * 1024 * 1024);
    assert_eq!(r.rows[0][0], serde_json::json!(0));
}

/// Script output is collected within its caps as it streams: lines past
/// the line cap and bytes past the byte budget are counted as truncation,
/// never buffered; chunk boundaries never split a line; the tail survives
/// for error reports.
#[test]
fn script_output_is_bounded_while_streaming() {
    let mut out = ScriptOutput::new(3, 1024);
    out.push(b"one\ntw");
    out.push(b"o\r\nthree\nfour\nfive");
    let (lines, truncated, tail) = out.finish();
    assert_eq!(lines, vec!["one", "two", "three"]);
    assert!(truncated);
    assert!(tail.ends_with("four\nfive"));

    let mut exact = ScriptOutput::new(2, 1024);
    exact.push(b"a\nb\n");
    let (lines, truncated, _) = exact.finish();
    assert_eq!(lines, vec!["a", "b"]);
    assert!(!truncated, "exactly the cap is not truncation");

    let mut small = ScriptOutput::new(100, 4);
    small.push(b"abcdef\nxyz\n");
    let (lines, truncated, _) = small.finish();
    assert_eq!(lines, vec!["abcd"]);
    assert!(truncated);

    // The error tail stays bounded however much is written.
    let mut err = ScriptOutput::new(0, 0);
    for _ in 0..100 {
        err.push(&[b'x'; 4096]);
    }
    let (lines, _, tail) = err.finish();
    assert!(lines.is_empty());
    assert!(tail.len() <= 2 * SCRIPT_TAIL_BYTES);
}

/// A script honours the tab timeout (it used to run for up to 30 minutes
/// whatever the tab said); unset keeps the generous default, 0 is no limit.
#[test]
fn script_timeout_honours_the_tab_timeout() {
    use std::time::Duration;
    let default = Duration::from_secs(30 * 60);
    assert_eq!(script_timeout(None, default), default);
    assert!(script_timeout(Some(0), default) > Duration::from_secs(24 * 3600));
    assert_eq!(
        script_timeout(Some(90_000), default),
        Duration::from_secs(90)
    );
    assert_eq!(human_duration(default), "30 minutes");
    assert_eq!(human_duration(Duration::from_secs(90)), "1m 30s");
    assert_eq!(human_duration(Duration::from_secs(5)), "5s");
    assert_eq!(human_duration(Duration::from_millis(250)), "250ms");
}

/// The database selected in the tree wins over a profile `db` param for
/// every entry point (they all resolve through `resolve_db`); the profile
/// database is only the fallback.
#[test]
fn selected_database_wins_over_the_profile_default() {
    let mut cfg = script_cfg(serde_json::json!({}));
    cfg.database = Some("frb".into());
    assert_eq!(
        resolve_db(&cfg, Some("games_management")).unwrap(),
        "games_management"
    );
    assert_eq!(
        resolve_db(&cfg, Some("db:games_management/coll:users")).unwrap(),
        "games_management"
    );
    assert_eq!(resolve_db(&cfg, None).unwrap(), "frb");
    assert_eq!(resolve_db(&cfg, Some("  ")).unwrap(), "frb");
    // A database literally named `db` keeps its scope.
    assert_eq!(resolve_db(&cfg, Some("db")).unwrap(), "db");
    cfg.database = None;
    assert!(resolve_db(&cfg, None).is_err());
}

/// The script runner must dial EXACTLY what the native client dials:
/// host/port + percent-encoded credentials + authSource/replicaSet, the
/// selected database in the URI path, and — when the service opened an SSH
/// tunnel — the SOCKS5 proxy as Node-driver URI options.
#[test]
fn mongosh_invocation_builds_the_native_equivalent_uri() {
    let uri = mongosh_invocation(&script_cfg(json!({})), Some("db:promotions")).unwrap();
    assert_eq!(
        uri,
        "mongodb://root:p%40ss%2Fw@127.0.0.1:27017/promotions?authSource=admin"
    );

    // Tunnelled → SOCKS options appended to the existing query string.
    let uri = mongosh_invocation(
        &script_cfg(json!({ "__socks_port": 1080, "replica_set": "rs0" })),
        Some("db:promotions"),
    )
    .unwrap();
    assert!(uri.contains("replicaSet=rs0"), "uri: {uri}");
    assert!(
        uri.ends_with("&proxyHost=127.0.0.1&proxyPort=1080"),
        "uri: {uri}"
    );
}

/// A full `conn_string` wins verbatim (with `{secret}` substituted), and
/// the SOCKS options join with the right separator.
#[test]
fn mongosh_invocation_conn_string_wins_with_secret_substitution() {
    let mut cfg = script_cfg(json!({
        "conn_string": "mongodb+srv://u:{secret}@cluster.example.net/app?retryWrites=true",
        "__socks_port": 1081,
    }));
    cfg.password = Some("s3c".into());
    let uri = mongosh_invocation(&cfg, None).unwrap();
    assert_eq!(
            uri,
            "mongodb+srv://u:s3c@cluster.example.net/app?retryWrites=true&proxyHost=127.0.0.1&proxyPort=1081"
        );
}

/// The credential-bearing URI reaches mongosh through the 0600 script file
/// (`db = connect("…")`), never argv — the prelude must be a valid JS string
/// literal even when the URI holds quotes/backslashes.
#[test]
fn mongosh_prelude_json_escapes_the_uri() {
    assert_eq!(
        mongosh_script_prelude("mongodb://u:p@h:1/db", None),
        "db = connect(\"mongodb://u:p@h:1/db\");\n"
    );
    assert_eq!(
        mongosh_script_prelude("mongodb://u:p\"x\\@h:1/db", None),
        "db = connect(\"mongodb://u:p\\\"x\\\\@h:1/db\");\n"
    );
}

/// A syntax error's code frame echoes the connect prelude; its URI (raw or JSON-escaped)
/// must never reach the error text.
#[test]
fn mongosh_error_text_scrubs_the_connection_uri() {
    let uri = "mongodb://u:p\"x@h:1/db";
    let frame = format!(
        "> 1 | {}let x = ;\nraw {uri}",
        mongosh_script_prelude(uri, None)
    );
    let scrubbed = scrub_uri(&frame, uri);
    assert!(
        !scrubbed.contains("p\\\"x") && !scrubbed.contains("mongodb://"),
        "{scrubbed}"
    );
    assert_eq!(scrubbed.matches("<connection uri>").count(), 2);
}

/// A delimited export's header is the union of the sampled documents, `_id` first.
#[test]
fn export_header_is_the_union_of_sampled_documents() {
    let docs = [
        doc! {"a": 1},
        doc! {"a": 2, "b": 3},
        doc! {"_id": 1, "c": 4, "a": 5},
    ];
    assert_eq!(doc_columns(&docs), vec!["_id", "a", "b", "c"]);
    assert!(doc_columns(&[]).is_empty());
}

#[test]
fn mongo_import_rejects_duplicate_unmapped_headers() {
    let mut table =
        crate::import::parse_rows(crate::import::ImportFormat::Csv, b"name,name\nA,B\n").unwrap();
    let err = row_to_doc(&table.columns, &table.rows[0]).unwrap_err();
    assert!(
        err.to_string().contains("duplicate import column name"),
        "{err}"
    );
    table
        .apply_mapping(&[Some("given".into()), Some("family".into())])
        .unwrap();
    assert_eq!(
        row_to_doc(&table.columns, &table.rows[0]).unwrap(),
        doc! {"given":"A","family":"B"}
    );
}

/// An import cell with an invalid typed value fails naming its column instead of becoming null.
#[test]
fn import_row_with_an_invalid_typed_value_is_an_error() {
    let cols = vec!["a".to_string(), "d".to_string()];
    let err = row_to_doc(&cols, &[json!(1), json!({"$date": "nope"})]).unwrap_err();
    assert!(err.to_string().contains("column d"), "{err}");
    let ok = row_to_doc(&cols, &[json!(1)]).unwrap();
    assert_eq!(ok, doc! {"a": 1, "d": Bson::Null});
}

/// A conn_string names its own path database (here `frb`); a script run with another
/// database selected in the tree must run against the selected one, not the URI's.
#[test]
fn mongosh_prelude_switches_to_the_selected_database() {
    assert_eq!(
            mongosh_script_prelude("mongodb+srv://u:p@c.example.net/frb", Some("games_management")),
            "db = connect(\"mongodb+srv://u:p@c.example.net/frb\");\ndb = db.getSiblingDB(\"games_management\");\n"
        );
    assert_eq!(
        mongosh_script_prelude("mongodb://u:p@h:1/app", Some("  ")),
        "db = connect(\"mongodb://u:p@h:1/app\");\n"
    );
    assert_eq!(
        mongosh_script_prelude("mongodb://u:p@h:1/app", Some("we\"ird")),
        "db = connect(\"mongodb://u:p@h:1/app\");\ndb = db.getSiblingDB(\"we\\\"ird\");\n"
    );
}

#[test]
fn binary_uuid_subtype_renders_uuid_string() {
    use mongodb::bson::spec::BinarySubtype;
    let uuid = BsonUuid::new();
    let bin = mongodb::bson::Binary {
        subtype: BinarySubtype::Uuid,
        bytes: uuid.bytes().to_vec(),
    };
    assert_eq!(binary_to_string(&bin), uuid.to_string());
    // Non-UUID subtypes stay base64.
    let raw = mongodb::bson::Binary {
        subtype: BinarySubtype::Generic,
        bytes: vec![1, 2, 3],
    };
    assert_eq!(binary_to_string(&raw), base64_encode(&[1, 2, 3]));
    // A malformed 15-byte "uuid" must not panic — falls back to base64.
    let bad = mongodb::bson::Binary {
        subtype: BinarySubtype::Uuid,
        bytes: vec![0; 15],
    };
    assert_eq!(binary_to_string(&bad), base64_encode(&[0; 15]));
}

// --- SQL-dialect completion routing + collection resolution ----------------

#[test]
fn sql_routing_predicate() {
    use crate::complete::sql::current_statement;
    // SQL statements route to the SQL completion path…
    assert!(mongo_sql::looks_like_sql(current_statement(
        "SELECT * FROM customers WHERE "
    )));
    assert!(mongo_sql::looks_like_sql(current_statement(
        "db.x.find({}); SELECT * FROM c WHERE "
    )));
    // …native Mongo shorthand / JSON commands do NOT.
    assert!(!mongo_sql::looks_like_sql(current_statement(
        "db.customers.find({ "
    )));
    assert!(!mongo_sql::looks_like_sql(current_statement(
        "db.customers.aggregate([{ $match: { "
    )));
}

#[test]
fn resolve_collection_unqualified_uses_base() {
    let sctx = crate::complete::sql::analyze("SELECT * FROM customers WHERE ", "");
    assert_eq!(
        resolve_sql_collection(&sctx, None).as_deref(),
        Some("customers")
    );
}

#[test]
fn resolve_collection_alias_qualifier() {
    let sctx = crate::complete::sql::analyze("SELECT * FROM orders o WHERE o.", "");
    assert_eq!(
        resolve_sql_collection(&sctx, None).as_deref(),
        Some("orders")
    );
}

#[test]
fn resolve_collection_embedded_path_falls_back_to_base() {
    // `WHERE address.` — `address` is NOT a table; it's an embedded field path
    // on the base collection, so completion targets the base collection.
    let sctx = crate::complete::sql::analyze("SELECT * FROM profiles WHERE address.", "");
    assert_eq!(
        resolve_sql_collection(&sctx, None).as_deref(),
        Some("profiles")
    );
}

#[test]
fn resolve_collection_no_from_uses_tree_node() {
    let sctx = crate::complete::sql::analyze("WHERE ", "");
    assert_eq!(
        resolve_sql_collection(&sctx, Some("customers")).as_deref(),
        Some("customers")
    );
}

#[test]
fn shorthand_find_basic() {
    let p = parse_command("db.customers.find({})").unwrap();
    assert_eq!(p.collection, "customers");
    assert_eq!(p.op, MongoOp::Find);
}

#[test]
fn shorthand_find_with_filter_limit_sort() {
    let p =
        parse_command(r#"db.orders.find({"status":"paid"}).sort({"total":-1}).limit(5)"#).unwrap();
    assert_eq!(p.collection, "orders");
    assert_eq!(p.op, MongoOp::Find);
    assert_eq!(p.limit, Some(5));
    assert_eq!(p.filter.unwrap().get_str("status").unwrap(), "paid");
    // serde_json integers that fit become BSON Int32.
    assert_eq!(p.sort.unwrap().get_i32("total").unwrap(), -1);
}

#[test]
fn shorthand_aggregate() {
    let p = parse_command(r#"db.events.aggregate([{"$match":{"k":1}},{"$count":"n"}])"#).unwrap();
    assert_eq!(p.collection, "events");
    assert_eq!(p.op, MongoOp::Aggregate);
    assert_eq!(p.pipeline.unwrap().len(), 2);
}

#[test]
fn shorthand_count() {
    let p = parse_command(r#"db.users.countDocuments({"active":true})"#).unwrap();
    assert_eq!(p.collection, "users");
    assert_eq!(p.op, MongoOp::CountDocuments);
}

#[test]
fn shorthand_replace_one() {
    // The grid's JSON-view document editor emits replaceOne by `_id`.
    let p = parse_command(
            r#"db.orders.replaceOne({"_id": {"$oid": "6725e2532c39b0477e55d679"}}, {"status": "paid", "items": [{"qty": 5}]})"#,
        )
        .unwrap();
    assert_eq!(p.collection, "orders");
    assert_eq!(p.op, MongoOp::ReplaceOne);
    assert!(p.filter.unwrap().contains_key("_id"));
    let replacement = p.update.unwrap();
    assert_eq!(replacement.get_str("status").unwrap(), "paid");
    assert!(replacement.contains_key("items"));
}

/// `\"` inside a string literal must not miscount bracket depth or split
/// args — `find({k:"a\"b)"})` is valid input.
#[test]
fn shorthand_honours_escaped_quotes_in_strings() {
    let p = parse_command(r#"db.c.find({k:"a\"b)"})"#).unwrap();
    assert_eq!(p.op, MongoOp::Find);
    assert_eq!(p.filter.unwrap().get_str("k").unwrap(), "a\"b)");
    // And in a two-arg call the top-level comma split ignores an escaped
    // quote followed by a comma inside the string.
    let p = parse_command(r#"db.c.find({k:"a\",b"}, {k:1})"#).unwrap();
    assert_eq!(p.filter.unwrap().get_str("k").unwrap(), "a\",b");
    assert!(p.projection.is_some());
}

#[test]
fn splits_multi_statement_paste_with_comments() {
    let src = r#"
            // header comment
            db.dashboards.deleteOne({ dashboardId: "x" });
            db.dashboards.insertOne({ dashboardId: "x", note: "a; b inside a string" });
        "#;
    let stmts = split_statements(src);
    assert_eq!(stmts.len(), 2);
    assert!(stmts[0].starts_with("db.dashboards.deleteOne"));
    assert!(stmts[1].starts_with("db.dashboards.insertOne"));
}

#[test]
fn single_statement_without_semicolon_is_one() {
    assert_eq!(split_statements("db.players.find({})").len(), 1);
    // Comment-only / blank input yields no statements.
    assert!(split_statements("// just a comment\n").is_empty());
}

#[test]
fn parses_mongosh_insert_with_date_and_backtick() {
    // The exact troublesome shape: unquoted keys, new Date(), a backtick SQL
    // template with parens + single quotes, nested array, trailing commas.
    let p = parse_command(
        "db.dashboards.insertOne({ dashboardId: \"player-activities\", createdAt: new Date(), \
             widgets: [{ id: \"w1\", query: `SELECT a FROM t WHERE x IN ('A','B')` },], })",
    )
    .unwrap();
    assert_eq!(p.collection, "dashboards");
    assert_eq!(p.op, MongoOp::InsertOne);
    let docs = p.documents.unwrap();
    assert_eq!(docs.len(), 1);
    let doc = &docs[0];
    assert_eq!(doc.get_str("dashboardId").unwrap(), "player-activities");
    // new Date() decoded to a real BSON DateTime, not a string/object.
    assert!(matches!(doc.get("createdAt"), Some(Bson::DateTime(_))));
    // Backtick SQL preserved verbatim inside the nested widget.
    let w0 = doc.get_array("widgets").unwrap()[0].as_document().unwrap();
    assert!(w0.get_str("query").unwrap().contains("IN ('A','B')"));
}

#[test]
fn json_command_form() {
    let p = parse_command(
        r#"{"collection":"products","op":"find","filter":{"price":{"$gt":10}},"limit":3}"#,
    )
    .unwrap();
    assert_eq!(p.collection, "products");
    assert_eq!(p.op, MongoOp::Find);
    assert_eq!(p.limit, Some(3));
}

#[test]
fn json_command_pipeline_defaults_to_aggregate() {
    let p = parse_command(r#"{"collection":"e","pipeline":[{"$count":"n"}]}"#).unwrap();
    assert_eq!(p.op, MongoOp::Aggregate);
    assert_eq!(p.pipeline.unwrap().len(), 1);
}

#[test]
fn bson_to_json_simple_doc() {
    let oid = mongodb::bson::oid::ObjectId::new();
    let doc = doc! {
        "_id": oid,
        "email": "a@b.com",
        "n": 42i32,
        "active": true,
        "tags": ["x", "y"],
    };
    let v = bson_to_json(&Bson::Document(doc));
    let obj = v.as_object().unwrap();
    assert_eq!(obj.get("_id").unwrap(), &Value::String(oid.to_hex()));
    assert_eq!(obj.get("email").unwrap(), "a@b.com");
    assert_eq!(obj.get("n").unwrap(), &json!(42));
    assert_eq!(obj.get("active").unwrap(), &Value::Bool(true));
    assert_eq!(obj.get("tags").unwrap(), &json!(["x", "y"]));
}

#[test]
fn structure_sample_is_bounded_by_bytes_not_document_count() {
    // Small documents: the flat sample is already cheap, keep it.
    assert_eq!(structure_sample_size(Some(1_024)), SAMPLE_SIZE);
    assert_eq!(structure_sample_size(Some(20_480)), SAMPLE_SIZE);
    // Fat documents (the `lobby_format_history` case, ~370KB): a flat 100
    // would pull ~37MB per pass. Bound it by the byte budget instead.
    let n = structure_sample_size(Some(370_000));
    assert!(n < SAMPLE_SIZE, "expected a reduced sample, got {n}");
    assert!(
        n * 370_000 <= STRUCTURE_SAMPLE_BYTES,
        "over budget: {n} docs"
    );
    // Never collapse to nothing — a heterogeneous collection still needs a
    // few documents to show its shape, even when each one is enormous.
    assert_eq!(
        structure_sample_size(Some(50_000_000)),
        STRUCTURE_SAMPLE_MIN
    );
    // Unknown / nonsense stats fall back to the old behaviour.
    assert_eq!(structure_sample_size(None), SAMPLE_SIZE);
    assert_eq!(structure_sample_size(Some(0)), SAMPLE_SIZE);
}

#[test]
fn bson_to_json_typed_preserves_oid_and_date() {
    let oid = mongodb::bson::oid::ObjectId::new();
    let dt = mongodb::bson::DateTime::from_millis(1_565_191_869_123);
    let doc = doc! {
        "_id": oid,
        "createdDate": dt,
        "name": "x",
        "nested": { "innerDate": dt },
    };
    let v = bson_to_json_typed(&Bson::Document(doc));
    let obj = v.as_object().unwrap();
    // ObjectId → {"$oid": hex}; the UI renders this as ObjectId("…").
    assert_eq!(obj.get("_id").unwrap(), &json!({ "$oid": oid.to_hex() }));
    // DateTime → {"$date": iso}; nested dates are typed too (recursive).
    assert!(obj.get("createdDate").unwrap().get("$date").is_some());
    assert!(obj
        .get("nested")
        .unwrap()
        .get("innerDate")
        .unwrap()
        .get("$date")
        .is_some());
    // Plain scalars are unchanged.
    assert_eq!(obj.get("name").unwrap(), "x");
}

// ---- server-side cancel helpers -----------------------------------------

#[test]
fn mongo_comment_tag_is_server_owned_and_unique() {
    let first = mongo_comment_tag();
    let second = mongo_comment_tag();
    assert!(first.starts_with("otto:"));
    assert_ne!(first, second);
}

#[test]
fn current_op_pipeline_matches_comment_and_projects_opid() {
    let p = current_op_pipeline("otto:q-42");
    assert_eq!(
        p,
        vec![
            doc! { "$currentOp": { "allUsers": true, "localOps": true } },
            doc! { "$match": { "command.comment": "otto:q-42" } },
            doc! { "$project": { "opid": 1 } },
        ]
    );
    // The unprivileged retry differs ONLY in `allUsers`.
    let scoped = current_op_pipeline_scoped("otto:q-42", false);
    assert_eq!(
        scoped[0],
        doc! { "$currentOp": { "allUsers": false, "localOps": true } }
    );
    assert_eq!(scoped[1..], p[1..]);
}

#[test]
fn opids_from_current_op_keeps_raw_bson_and_skips_rows_without_one() {
    // mongod reports a number, mongos a "shard:n" string — both go back to
    // killOp verbatim; a row without `opid` is ignored.
    let docs = vec![
        doc! { "opid": 1234 },
        doc! { "opid": "shard01:987" },
        doc! { "desc": "conn12" },
    ];
    assert_eq!(
        opids_from_current_op(&docs),
        vec![Bson::Int32(1234), Bson::String("shard01:987".into())]
    );
    assert!(opids_from_current_op(&[]).is_empty());
}

#[test]
fn is_unauthorized_matches_privilege_refusals_only() {
    assert!(is_unauthorized(&"Command failed: Unauthorized"));
    assert!(is_unauthorized(
            &"not authorized on admin to execute command { aggregate: 1, pipeline: [ { $currentOp: … } ] }"
        ));
    assert!(!is_unauthorized(&"connection reset by peer"));
}

// ---- keyset pagination --------------------------------------------------

#[test]
fn keyset_filter_rejects_explicit_limit_other_sort_and_id_filter() {
    // An explicit `.limit(n)` is never paged (neither by offset nor keyset).
    assert!(keyset_filter(None, None, true, None).unwrap().is_none());
    // A sort on another field (or descending `_id`) needs the offset path.
    assert!(keyset_filter(None, Some(&doc! { "age": -1 }), false, None)
        .unwrap()
        .is_none());
    assert!(keyset_filter(None, Some(&doc! { "_id": -1 }), false, None)
        .unwrap()
        .is_none());
    assert!(
        keyset_filter(None, Some(&doc! { "_id": 1, "age": 1 }), false, None)
            .unwrap()
            .is_none()
    );
    // A filter already pinning `_id` keeps the order the user asked for.
    let f = doc! { "_id": { "$in": [1, 2] } };
    assert!(keyset_filter(Some(&f), None, false, None)
        .unwrap()
        .is_none());
}

#[test]
fn keyset_filter_forces_id_sort_on_page_one() {
    // Eligible without a cursor: the filter is untouched, the sort becomes
    // `{_id: 1}` — page 1 included, so every page shares one order.
    let f = doc! { "country": "US" };
    let (filter, sort) = keyset_filter(Some(&f), None, false, None).unwrap().unwrap();
    assert_eq!(filter, f);
    assert_eq!(sort, doc! { "_id": 1 });
    // No filter at all ⇒ an empty filter document.
    let (filter, sort) = keyset_filter(None, None, false, None).unwrap().unwrap();
    assert_eq!(filter, doc! {});
    assert_eq!(sort, doc! { "_id": 1 });
    // An explicit `{_id: 1}` sort is eligible too (any numeric 1).
    assert!(
        keyset_filter(None, Some(&doc! { "_id": 1_i64 }), false, None)
            .unwrap()
            .is_some()
    );
    assert!(keyset_filter(None, Some(&doc! { "_id": 1.0 }), false, None)
        .unwrap()
        .is_some());
}

#[test]
fn keyset_filter_with_cursor_ands_a_typed_gt_on_id() {
    let oid = mongodb::bson::oid::ObjectId::new();
    let f = doc! { "$or": [{ "a": 1 }, { "b": 2 }] };
    let cursor = json!({ "$oid": oid.to_hex() });
    let (filter, sort) = keyset_filter(Some(&f), None, false, Some(&cursor))
        .unwrap()
        .unwrap();
    // `$and` keeps a top-level `$or` intact, and the cursor is decoded to a
    // real ObjectId (not compared as a string / sub-document); the later BSON
    // types follow it in `{_id: 1}` order.
    let after_oid = doc! { "$or": [
        { "_id": { "$gt": oid } },
        { "_id": { "$type": ["bool", "date", "timestamp", "regex", "maxKey"] } },
    ] };
    assert_eq!(filter, doc! { "$and": [f, after_oid] });
    assert_eq!(sort, doc! { "_id": 1 });
    // No filter + cursor ⇒ `$and: [{}, …]` (harmless, and keeps one shape).
    let cursor = json!(41);
    let (filter, _) = keyset_filter(None, None, false, Some(&cursor))
        .unwrap()
        .unwrap();
    let after_41 = id_after(Bson::Int32(41));
    assert_eq!(filter, doc! { "$and": [{}, after_41] });
    // A cursor that cannot be decoded is the caller's error, not a silent skip.
    let bad = json!({ "$oid": "nope" });
    assert!(keyset_filter(None, None, false, Some(&bad)).is_err());
}

#[test]
fn computed_or_partial_id_does_not_supply_a_keyset_cursor() {
    for projection in [
        doc! {"_id":"$n"},
        doc! {"_id.part":1},
        doc! {"_id": {"$literal": 1}},
    ] {
        assert!(!keyset::projects_original_id(&projection));
    }
    for projection in [doc! {"_id":1}, doc! {"n":1}, doc! {"_id":true}] {
        assert!(keyset::projects_original_id(&projection));
    }
}

#[test]
fn last_row_id_never_uses_a_truncated_display_key_as_a_cursor() {
    let r = docs_to_result(
        vec![doc! { "_id": "x".repeat(types::MAX_CELL_CHARS + 1) }],
        true,
        Instant::now(),
    );
    assert!(r.cells_truncated);
    assert!(last_row_id(&r).is_none());
}

#[test]
fn last_row_id_reads_the_id_column_of_the_last_row() {
    let started = Instant::now();
    let a = mongodb::bson::oid::ObjectId::new();
    let b = mongodb::bson::oid::ObjectId::new();
    let r = docs_to_result(
        vec![doc! { "_id": a, "n": 1 }, doc! { "n": 2, "_id": b }],
        true,
        started,
    );
    // `_id` is pinned to column 0 whatever the document order was.
    assert_eq!(last_row_id(&r), Some(json!({ "$oid": b.to_hex() })));
    // No `_id` column (projected away) / no rows ⇒ no cursor.
    let r = docs_to_result(vec![doc! { "n": 1 }], true, started);
    assert!(last_row_id(&r).is_none());
    assert!(last_row_id(&QueryResult::empty()).is_none());
}

// ---- type fidelity ------------------------------------------------------

#[test]
fn bson_to_json_typed_gates_int64_at_2_pow_53() {
    // Within ±2^53 a Long is exact in a JS number — keep it plain.
    assert_eq!(bson_to_json_typed(&Bson::Int64(42)), json!(42));
    assert_eq!(
        bson_to_json_typed(&Bson::Int64(1 << 53)),
        json!(9007199254740992_i64)
    );
    assert_eq!(
        bson_to_json_typed(&Bson::Int64(-(1 << 53))),
        json!(-9007199254740992_i64)
    );
    // Beyond it the digits would round in the webview — sentinel, both signs.
    assert_eq!(
        bson_to_json_typed(&Bson::Int64((1 << 53) + 1)),
        json!({ "$numberLong": "9007199254740993" })
    );
    assert_eq!(
        bson_to_json_typed(&Bson::Int64(i64::MIN)),
        json!({ "$numberLong": "-9223372036854775808" })
    );
    // …and it decodes back to the same Int64.
    let back = json_to_bson(&json!({ "$numberLong": "9007199254740993" })).unwrap();
    assert_eq!(back, Bson::Int64(9007199254740993));
    // Int32 is never a sentinel.
    assert_eq!(bson_to_json_typed(&Bson::Int32(7)), json!(7));
}

#[test]
fn bson_to_json_typed_binary_uuid_vs_generic() {
    let uuid = BsonUuid::new();
    let v = bson_to_json_typed(&Bson::Binary(BsonBinary::from(uuid)));
    assert_eq!(v, json!({ "$uuid": uuid.to_string() }));
    // Legacy UUID subtype (3) must keep its subtype; $uuid always means 4.
    let legacy = BsonBinary {
        subtype: BinarySubtype::UuidOld,
        bytes: uuid.bytes().to_vec(),
    };
    assert_eq!(
        bson_to_json_typed(&Bson::Binary(legacy))["$binary"]["subType"],
        json!("03")
    );
    // Generic bytes → canonical `$binary` with a 2-hex lowercase subtype.
    let raw = BsonBinary {
        subtype: BinarySubtype::Generic,
        bytes: b"hello".to_vec(),
    };
    assert_eq!(
        bson_to_json_typed(&Bson::Binary(raw)),
        json!({ "$binary": { "base64": "aGVsbG8=", "subType": "00" } })
    );
    let user = BsonBinary {
        subtype: BinarySubtype::UserDefined(0x80),
        bytes: vec![1, 2],
    };
    assert_eq!(
        bson_to_json_typed(&Bson::Binary(user))["$binary"]["subType"],
        json!("80")
    );
}

#[test]
fn binary_and_uuid_round_trip_through_typed_json() {
    let raw = Bson::Binary(BsonBinary {
        subtype: BinarySubtype::Md5,
        bytes: vec![0, 255, 16],
    });
    assert_eq!(json_to_bson(&bson_to_json_typed(&raw)).unwrap(), raw);
    let uuid = Bson::Binary(BsonBinary::from(BsonUuid::new()));
    assert_eq!(json_to_bson(&bson_to_json_typed(&uuid)).unwrap(), uuid);
    // A missing subType defaults to generic; a bad one is an error.
    assert_eq!(
        json_to_bson(&json!({ "$binary": { "base64": "AQI=" } })).unwrap(),
        Bson::Binary(BsonBinary {
            subtype: BinarySubtype::Generic,
            bytes: vec![1, 2]
        })
    );
    assert!(json_to_bson(&json!({ "$binary": { "base64": "AQI=", "subType": "zz" } })).is_err());
    assert!(json_to_bson(&json!({ "$binary": { "base64": "not base64!" } })).is_err());
}

#[test]
fn timestamp_round_trips_through_typed_json() {
    let ts = Bson::Timestamp(BsonTimestamp {
        time: 1_700_000_000,
        increment: 7,
    });
    let v = bson_to_json_typed(&ts);
    assert_eq!(
        v,
        json!({ "$timestamp": { "t": 1_700_000_000_u32, "i": 7 } })
    );
    assert_eq!(json_to_bson(&v).unwrap(), ts);
    // Nested inside a document/array it is typed and decoded the same way.
    let doc = doc! { "ops": [ts.clone()] };
    let back = json_to_bson(&bson_to_json_typed(&Bson::Document(doc.clone()))).unwrap();
    assert_eq!(back, Bson::Document(doc));
    // Out-of-range / missing fields are errors.
    assert!(json_to_bson(&json!({ "$timestamp": { "t": 1 } })).is_err());
    assert!(json_to_bson(&json!({ "$timestamp": { "t": 1, "i": 4294967296_u64 } })).is_err());
}

#[test]
fn parses_update_one_with_set_unset_rename_and_typed_sentinels() {
    let p = parse_command(
            r#"db.c.updateOne({_id:{"$oid":"5f1d7f3e2c4b1a0001234567"}}, {"$set":{"a.b":1,"big":{"$numberLong":"9007199254740993"},"at":{"$date":"2024-01-02T03:04:05Z"}},"$unset":{"x":""},"$rename":{"o":"n"}})"#,
        )
        .unwrap();
    assert_eq!(p.collection, "c");
    assert_eq!(p.op, MongoOp::UpdateOne);
    // The `_id` filter decodes to a real ObjectId.
    let filter = p.filter.unwrap();
    assert!(matches!(filter.get("_id"), Some(Bson::ObjectId(_))));
    // All three operators survive as separate top-level keys…
    let update = p.update.unwrap();
    let set = update.get_document("$set").unwrap();
    assert_eq!(set.get("a.b"), Some(&Bson::Int32(1)));
    assert_eq!(set.get("big"), Some(&Bson::Int64(9007199254740993)));
    assert!(matches!(set.get("at"), Some(Bson::DateTime(_))));
    assert_eq!(
        update.get_document("$unset").unwrap().get_str("x").unwrap(),
        ""
    );
    assert_eq!(
        update
            .get_document("$rename")
            .unwrap()
            .get_str("o")
            .unwrap(),
        "n"
    );
}

// --- DB2-03: bulk schema-graph sample ---------------------------------

#[test]
fn graph_sample_pipeline_ships_only_names_and_types() {
    let p = graph_sample_pipeline(100);
    let stages: Vec<&str> = p
        .iter()
        .map(|s| s.keys().next().map(String::as_str).unwrap_or(""))
        .collect();
    assert_eq!(
        stages,
        ["$sample", "$project", "$unwind", "$group", "$sort", "$limit"]
    );
    assert_eq!(p[0], doc! { "$sample": { "size": 100_i64 } });
    // The fold happens server-side: one row per field, never a document.
    let group = p[3].get_document("$group").unwrap();
    assert_eq!(group.get_str("_id").unwrap(), "$kv.k");
    assert_eq!(
        group.get_document("t").unwrap(),
        &doc! { "$addToSet": { "$type": "$kv.v" } }
    );
    assert_eq!(
        p[5].get_i64("$limit").unwrap(),
        MAX_DOC_COLUMNS as i64,
        "the field list is capped like a read's columns"
    );
}

#[test]
fn type_aliases_match_the_explorer_labels() {
    // Every `$type` alias the server can emit lands on the label
    // `bson_type_name` gives the same value.
    let cases: &[(&str, Bson)] = &[
        ("double", Bson::Double(1.0)),
        ("string", Bson::String("s".into())),
        ("object", Bson::Document(doc! {})),
        ("array", Bson::Array(vec![])),
        ("bool", Bson::Boolean(true)),
        ("null", Bson::Null),
        ("int", Bson::Int32(1)),
        ("long", Bson::Int64(1)),
        ("objectId", Bson::ObjectId(Default::default())),
        ("date", Bson::DateTime(BsonDateTime::from_millis(0))),
        ("decimal", Bson::Decimal128(Decimal128::from_bytes([0; 16]))),
        (
            "timestamp",
            Bson::Timestamp(BsonTimestamp {
                time: 0,
                increment: 0,
            }),
        ),
        (
            "binData",
            Bson::Binary(BsonBinary {
                subtype: BinarySubtype::Generic,
                bytes: vec![],
            }),
        ),
        ("minKey", Bson::MinKey),
        ("maxKey", Bson::MaxKey),
    ];
    for (alias, value) in cases {
        assert_eq!(
            mongo_type_alias_label(alias),
            bson_type_name(value),
            "{alias}"
        );
    }
}

#[test]
fn grouped_rows_become_graph_columns() {
    let rows = vec![
        doc! { "_id": "_id", "t": ["objectId"], "p": 0_i64 },
        doc! { "_id": "qty", "t": ["int", "long"], "p": 1_i64 },
        doc! { "_id": "note", "t": ["string", "null"], "p": 2_i64 },
        doc! { "_id": "gone", "t": ["null"], "p": 3_i64 },
        doc! { "_id": "tags", "t": ["array"], "p": 4_i64 },
        doc! { "t": ["string"] }, // no name → skipped
    ];
    let cols = graph_columns(&rows);
    let shape: Vec<(&str, &str, bool, bool)> = cols
        .iter()
        .map(|c| {
            (
                c.name.as_str(),
                c.data_type.as_str(),
                c.nullable,
                c.primary_key,
            )
        })
        .collect();
    assert_eq!(
        shape,
        [
            ("_id", "objectId", false, true),
            ("qty", "int32|int64", false, false),
            ("note", "string", true, false),
            ("gone", "null", true, false),
            ("tags", "array", false, false),
        ]
    );
    assert!(cols.iter().all(|c| !c.foreign_key));
}

#[test]
fn graph_columns_put_id_first() {
    let rows = vec![
        doc! { "_id": "a", "t": ["string"] },
        doc! { "_id": "_id", "t": ["int"] },
    ];
    let names: Vec<String> = graph_columns(&rows).into_iter().map(|c| c.name).collect();
    assert_eq!(names, ["_id", "a"]);
}

#[test]
fn distinct_is_a_supported_read() {
    for statement in [
        r#"db.users.distinct("country")"#,
        "db.users.distinct('profile.country', {active: true})",
        r#"{collection: 'users', op: 'distinct', field: 'country', filter: {active: true}}"#,
    ] {
        assert!(parse_command(statement).is_ok(), "{statement}");
        assert!(statement_is_read_only(statement));
    }
}

#[test]
fn distinct_preserves_field_and_nested_filter() {
    let parsed =
        parse_command("db.users.distinct('profile.country', {active: true, age: {$gt: 20}})")
            .unwrap();
    assert_eq!(parsed.op, MongoOp::Distinct);
    assert_eq!(parsed.distinct_field.as_deref(), Some("profile.country"));
    assert_eq!(
        parsed.filter,
        Some(doc! {"active": true, "age": {"$gt": 20}})
    );
}

#[test]
fn distinct_rejects_invalid_or_ignored_arguments() {
    for statement in [
        "db.users.distinct()",
        "db.users.distinct(123)",
        "db.users.distinct('')",
        "db.users.distinct('a', [])",
        "db.users.distinct('a', {}, {collation: {locale: 'en'}})",
        "db.users.distinct('a').limit(1)",
        "db.users.distinct('a').sort({a: 1})",
        "db.users.distinct('a').find({})",
        "db.users.find({}).distinct('a')",
        "{collection:'users', op:'distinct'}",
        "{collection:'users', op:'distinct', field:123}",
        "{collection:'users', op:'distinct', field:'a', limit:1}",
    ] {
        assert!(parse_command(statement).is_err(), "{statement}");
    }
}

#[test]
fn distinct_read_gate_checks_all_statements() {
    use crate::types::{statement_is_write, Engine};
    assert!(!statement_is_write(
        Engine::Mongodb,
        "db.c.distinct('x'); db.c.distinct('y', {active:true});"
    ));
    assert!(statement_is_write(
        Engine::Mongodb,
        "db.c.distinct('x'); db.c.deleteMany({});"
    ));
    assert!(!statement_is_write(
        Engine::Mongodb,
        "db.c.distinct('x', {text:'deleteMany({})'})"
    ));
}

#[test]
fn distinct_values_keep_types_and_cap_without_pagination() {
    let result = distinct_to_result(
        vec![
            Bson::String("a".into()),
            Bson::Int32(2),
            Bson::Null,
            Bson::Boolean(true),
        ],
        3,
        Instant::now(),
    );
    assert_eq!(result.columns[0].name, "value");
    assert_eq!(
        result.rows,
        vec![vec![json!("a")], vec![json!(2)], vec![Value::Null]]
    );
    assert_eq!(result.stats.row_count, 3);
    assert!(result.truncated);
    assert!(result.auto_limited.is_none());
    assert!(result.next_cursor.is_none());
    let empty = distinct_to_result(vec![], 10, Instant::now());
    assert_eq!(empty.columns[0].name, "value");
    assert!(empty.rows.is_empty());
    assert!(!empty.truncated);
}

#[test]
fn native_parser_never_silently_discards_shell_semantics() {
    for statement in [
        "db.c.find({}, {}, {collation: {locale: 'en'}})",
        "db.c.updateOne({}, {$set: {a: 1}}, {upsert: true})",
        "db.c.replaceOne({}, {a: 1}, {upsert: true})",
        "db.c.find({}).limit('bad')",
        "db.c.find({}).limit(-2)",
        "db.c.find({}).countDocuments({})",
        "db.c.count({}).sort({a: 1})",
        "db.c.find({}).aggregate([])",
        "db.c.find({}).explain('everything')",
        "db.c.find({}).explain(true)",
        "db.c.createIndex({a:1}, {}, {extra:true})",
    ] {
        assert!(
            parse_command(statement).is_err(),
            "silently accepted: {statement}"
        );
    }
}

#[test]
fn shell_constructors_decode_to_their_bson_types() {
    let parsed = parse_command(
        "db.c.find({ts: Timestamp(1, 2), b: BinData(0, 'AQI='), k: MinKey(), d: Double(10), at: ISODate('2024-01-02 03:04:05')})",
    )
    .unwrap();
    let f = parsed.filter.unwrap();
    assert_eq!(
        f.get("ts"),
        Some(&Bson::Timestamp(mongodb::bson::Timestamp {
            time: 1,
            increment: 2
        }))
    );
    assert!(matches!(f.get("b"), Some(Bson::Binary(b)) if b.bytes == [1, 2]));
    assert_eq!(f.get("k"), Some(&Bson::MinKey));
    assert_eq!(f.get("d"), Some(&Bson::Double(10.0)));
    let at = BsonDateTime::parse_rfc3339_str("2024-01-02T03:04:05Z").unwrap();
    assert_eq!(f.get("at"), Some(&Bson::DateTime(at)));
}

/// Completion offers exactly what the native parser runs.
#[test]
fn every_completed_method_parses_natively() {
    for (method, _) in MONGO_METHODS {
        let args = match *method {
            "updateOne" | "updateMany" => "{}, {$set: {a: 1}}",
            "replaceOne" => "{}, {a: 1}",
            "insertOne" | "createIndex" => "{a: 1}",
            "insertMany" => "[{a: 1}]",
            "aggregate" => "[]",
            "deleteOne" | "deleteMany" => "{a: 1}",
            "dropIndex" | "distinct" => "'a'",
            _ => "",
        };
        let statement = format!("db.c.{method}({args})");
        assert!(parse_command(&statement).is_ok(), "{statement}");
    }
    for (method, _) in crate::complete::mongo::MONGO_CURSOR_METHODS {
        let args = match *method {
            "sort" | "projection" => "{a: 1}",
            "limit" | "skip" | "maxTimeMS" => "5",
            _ => "",
        };
        let statement = format!("db.c.find({{}}).{method}({args})");
        assert!(parse_command(&statement).is_ok(), "{statement}");
    }
}

#[test]
fn native_explain_carries_its_verbosity() {
    let parsed = parse_command(r#"db.c.find({}).explain("executionStats")"#).unwrap();
    assert!(parsed.explain);
    assert_eq!(explain_verbosity(&parsed), "executionStats");
    let parsed = parse_command("db.c.aggregate([]).explain('allPlansExecution')").unwrap();
    assert_eq!(explain_verbosity(&parsed), "allPlansExecution");
    assert_eq!(
        explain_verbosity(&parse_command("db.c.find({}).explain()").unwrap()),
        "queryPlanner"
    );
}

#[test]
fn native_zero_limit_means_no_explicit_limit() {
    assert_eq!(parse_command("db.c.find({}).limit(0)").unwrap().limit, None);
}

#[test]
fn native_dotted_collection_preserves_collection_name() {
    let parsed = parse_command("db.system.profile.find({})").unwrap();
    assert_eq!(parsed.collection, "system.profile");
}

#[test]
fn native_literals_do_not_change_special_values_or_constructor_arguments() {
    for statement in [
        "db.c.find({a: NaN})",
        "db.c.find({a: Infinity})",
        "db.c.find({a: undefined})",
        "db.c.find({a: Date()})",
        "db.c.find({a: new Date(2020, 1, 1)})",
        r#"db.c.find({a: '\uD83D\uDE00'})"#,
    ] {
        assert!(
            parse_command(statement).is_err(),
            "lossy literal: {statement}"
        );
    }
}

#[test]
fn sql_translation_rejects_clauses_it_cannot_preserve() {
    for statement in [
        "SELECT DISTINCT country FROM users",
        "SELECT * FROM users LIMIT 5 OFFSET 2",
        "SELECT * FROM users LIMIT 0",
    ] {
        assert!(
            mongo_sql::translate(statement).is_err(),
            "silently ignored clause: {statement}"
        );
    }
}

#[test]
fn json_commands_reject_unimplemented_fields_and_bad_limits() {
    for statement in [
        r#"{collection:'c',op:'find',skip:2}"#,
        r#"{collection:'c',op:'find',limit:-2}"#,
        r#"{collection:'c',op:'find',limit:'invalid'}"#,
        r#"{collection:'c',op:'updateOne',filter:{},update:{$set:{a:1}},upsert:true}"#,
        r#"{collection:'c',op:'count',sort:{a:1}}"#,
    ] {
        assert!(
            parse_command(statement).is_err(),
            "ignored command option: {statement}"
        );
    }
    assert_eq!(
        parse_command("{collection:'c',limit:0}").unwrap().limit,
        None
    );
}

#[test]
fn canonical_ejson_double_and_bounds_are_real_bson_values() {
    let value = json_to_bson(&json!({"$numberDouble":"NaN"})).unwrap();
    assert!(matches!(value, Bson::Double(v) if v.is_nan()));
    assert_eq!(json_to_bson(&json!({"$minKey":1})).unwrap(), Bson::MinKey);
    assert_eq!(json_to_bson(&json!({"$maxKey":1})).unwrap(), Bson::MaxKey);
    assert!(json_to_bson(&json!({"$numberDouble":"not-a-double"})).is_err());
}

#[test]
fn rare_bson_values_round_trip_without_turning_into_strings_or_null() {
    for value in [
        Bson::MinKey,
        Bson::MaxKey,
        Bson::Undefined,
        Bson::RegularExpression(mongodb::bson::Regex {
            pattern: "^a".into(),
            options: "i".into(),
        }),
        Bson::JavaScriptCode("return 1".into()),
        Bson::Symbol("legacy".into()),
        Bson::Binary(BsonBinary {
            subtype: BinarySubtype::UuidOld,
            bytes: vec![1; 16],
        }),
    ] {
        let wire = bson_to_json_typed(&value);
        assert_eq!(
            json_to_bson(&wire).unwrap(),
            value,
            "lost BSON type: {wire}"
        );
    }
    assert_eq!(
        bson_to_json_typed(&Bson::Double(f64::INFINITY)),
        json!({"$numberDouble":"Infinity"})
    );
}

#[test]
fn sql_aggregate_arguments_are_not_silently_ignored() {
    for statement in [
        "SELECT COUNT(DISTINCT country) FROM users",
        "SELECT SUM(1) FROM users",
        "SELECT SUM(age) OVER () FROM users",
        "SELECT COUNT(*) OVER () FROM users",
    ] {
        assert!(
            mongo_sql::translate(statement).is_err(),
            "ignored aggregate semantics: {statement}"
        );
    }
    let translated = mongo_sql::translate("SELECT country AS region FROM users").unwrap();
    let parsed = parse_command(&translated).unwrap();
    assert_eq!(
        parsed.projection.unwrap().get_str("region").unwrap(),
        "$country"
    );
    let translated = mongo_sql::translate("SELECT COUNT(age) FROM users").unwrap();
    assert!(
        translated.contains("$cond"),
        "COUNT(field) must exclude null and missing values"
    );
}

#[test]
fn mongosh_uri_encodes_discrete_options_and_ipv6() {
    let mut cfg = script_cfg(json!({"auth_source":"auth&other=x", "replica_set":"rs&other=y"}));
    cfg.host = "::1".into();
    let uri = mongosh_invocation(&cfg, Some("shop")).unwrap();
    assert!(uri.contains("@[::1]:27017/shop?"), "{uri}");
    assert!(uri.contains("authSource=auth%26other%3Dx"));
    assert!(uri.contains("replicaSet=rs%26other%3Dy"));
}

#[test]
fn native_missing_delete_filter_and_malformed_json_cannot_expand_scope() {
    for statement in [
        "db.c.deleteMany()",
        "db.c.deleteMany({} /*)",
        "db.c.deleteOne()",
        "{collection:'c',pipeline:'not-an-array'}",
        "{collection:'c',op:42}",
        "{collection:'c',op:'deleteMany'}",
        "{collection:'c',op:'deleteMany',filter:null}",
        "{collection:'c',op:'deleteMany',filter:{},explain:'true'}",
    ] {
        assert!(
            parse_command(statement).is_err(),
            "invalid input silently widened: {statement}"
        );
    }
}

#[tokio::test]
async fn explain_never_executes_an_arbitrary_script() {
    let error = MongoDriver::default()
        .run(
            &script_cfg(json!({})),
            &QueryRequest {
                statement: "print('must not run')".into(),
                explain: true,
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("explain"), "{error}");
}

#[tokio::test]
async fn repeated_client_query_ids_do_not_share_cancel_tags() {
    let first = CancelToken::new();
    let second = CancelToken::new();
    let request = QueryRequest {
        statement: "unsupported".into(),
        query_id: Some("same".into()),
        explain: true,
        ..Default::default()
    };
    let driver = MongoDriver::default();
    for token in [&first, &second] {
        assert!(driver
            .run_tracked(&script_cfg(json!({})), &request, token)
            .await
            .is_err());
    }
    let Some(QueryHandle::MongoComment(first)) = first.handle() else {
        panic!("missing first handle")
    };
    let Some(QueryHandle::MongoComment(second)) = second.handle() else {
        panic!("missing second handle")
    };
    assert_ne!(first, second);
}

#[test]
fn shell_expression_detection_preserves_formatted_chains_and_actual_scripts() {
    assert!(single_db_expression("/* comment */\ndb.getSiblingDB('x')\n.c.find({})").is_some());
    assert!(single_db_expression("db.getSiblingDB('x');\nprint('done')").is_none());
    assert!(single_db_expression("db.getSiblingDB('x')\ndb.c.find({})").is_none());
    assert!(single_db_expression("const x = db.getSiblingDB('x'); print(x)").is_none());
}

#[test]
fn extreme_bson_dates_round_trip_through_grid_and_export() {
    for millis in [i64::MIN, i64::MAX] {
        let value = Bson::DateTime(BsonDateTime::from_millis(millis));
        assert_eq!(json_to_bson(&bson_to_json_typed(&value)).unwrap(), value);
    }
}

#[test]
fn legacy_count_is_not_count_documents() {
    for text in [
        "db.c.count()",
        "db.c.find({}).limit(2).count()",
        r#"{"collection":"c","op":"count"}"#,
    ] {
        assert_eq!(parse_command(text).unwrap().op, MongoOp::Count, "{text}");
    }
    assert_eq!(
        parse_command(r#"{"collection":"c","op":"countDocuments"}"#)
            .unwrap()
            .op,
        MongoOp::CountDocuments
    );
    let command = legacy_count_command("c", None, Some(1200), Some("execution"));
    assert!(!command.contains_key("query"));
    assert_eq!(command.get_i64("maxTimeMS").unwrap(), 1200);
    assert_eq!(command.get_str("comment").unwrap(), "execution");
    for n in [Bson::Int32(3), Bson::Int64(3), Bson::Double(3.0)] {
        assert_eq!(mongo_count_value(&doc! {"n": n}).unwrap(), 3);
    }
    for n in [
        Bson::Int32(-1),
        Bson::Double(1.5),
        Bson::Double(f64::NAN),
        Bson::String("3".into()),
    ] {
        assert!(mongo_count_value(&doc! {"n": n}).is_err());
    }
}

#[tokio::test]
async fn native_cancel_timeout_returns_error_for_service_abort_fallback() {
    let error =
        mongo_cancel_with_timeout(std::time::Duration::from_millis(1), std::future::pending())
            .await
            .unwrap_err();
    assert!(error.to_string().contains("native cancellation timed out"));
    mongo_cancel_with_timeout(std::time::Duration::from_secs(1), async { Ok(()) })
        .await
        .unwrap();
    let error = mongo_cancel_with_timeout(std::time::Duration::from_secs(1), async {
        Err(types::upstream("control connection failed"))
    })
    .await
    .unwrap_err();
    assert!(error.to_string().contains("control connection failed"));
}

#[test]
fn native_chains_accept_comment_trivia_but_not_unclosed_comments() {
    for query in [
        "db.c.find({}) // process.env db.getSiblingDB(",
        "db.c.find({}) /* comment */",
        "db.c.find({}) /* comment */ .limit(2)",
        "db.c.find({}) // comment\n.sort({x:1})",
    ] {
        assert_eq!(parse_command(query).unwrap().op, MongoOp::Find, "{query}");
        assert!(statement_is_read_only(query));
    }
    assert!(parse_command("db.c.find({}) /* unfinished").is_err());
    assert!(parse_command("db.c.find({}) /* closed */ garbage").is_err());
    assert!(parse_command("db.c.find({}) // comment\ndb.c.deleteMany({})").is_err());
}

/// BP-6-02: the 5-minute reaper must reach the Mongo completion cache too —
/// an evicted client's snapshot / field lists / first-db probe are dropped
/// with it instead of staying resident for the daemon's lifetime.
#[tokio::test]
async fn evict_idle_drops_the_evicted_clients_completion_cache() {
    let driver = MongoDriver::default();
    // Never connects: the driver opens sockets lazily, on the first operation.
    let client = Client::with_uri_str("mongodb://127.0.0.1:1/?serverSelectionTimeoutMS=50")
        .await
        .unwrap();
    driver.clients.insert_ready("idle".into(), client);
    driver.completions.put_first_db("idle", Some("app".into()));
    driver
        .completions
        .put_first_db("live", Some("other".into()));
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert_eq!(
        driver.evict_idle(std::time::Duration::from_millis(5)).await,
        1
    );
    assert_eq!(driver.completions.get_first_db("idle"), None);
    assert_eq!(
        driver.completions.get_first_db("live"),
        Some(Some("other".into())),
        "a key with no evicted client keeps its (fresh) entry"
    );
}

/// backend-correctness-6-03: a page boundary inside the string `_id`s must
/// still reach the ObjectId-keyed documents. `$gt: "<last string>"` alone is
/// type-bracketed (strings only), so the walk used to stop at the type change.
#[test]
fn keyset_after_a_string_id_reaches_later_bson_types() {
    let cursor = json!("import-0999");
    let (filter, _) = keyset_filter(None, None, false, Some(&cursor))
        .unwrap()
        .unwrap();
    let clause = filter.get_array("$and").unwrap()[1]
        .as_document()
        .unwrap()
        .clone();
    let arms = clause.get_array("$or").unwrap();
    assert_eq!(
        arms[0].as_document().unwrap(),
        &doc! { "_id": { "$gt": "import-0999" } },
        "the rest of the strings, as before"
    );
    let types: Vec<&str> = arms[1]
        .as_document()
        .unwrap()
        .get_document("_id")
        .unwrap()
        .get_array("$type")
        .unwrap()
        .iter()
        .map(|t| t.as_str().unwrap())
        .collect();
    assert_eq!(
        types,
        [
            "object",
            "binData",
            "objectId",
            "bool",
            "date",
            "timestamp",
            "regex",
            "maxKey"
        ],
        "every type that sorts after a string — ObjectId included"
    );
    // Numbers sort before strings: a numeric cursor reaches the strings too.
    let after_num = id_after(Bson::Int32(7));
    let num_types = after_num.get_array("$or").unwrap()[1]
        .as_document()
        .unwrap()
        .get_document("_id")
        .unwrap()
        .get_array("$type")
        .unwrap()
        .clone();
    assert!(num_types.contains(&Bson::String("string".into())));
    assert!(!num_types.contains(&Bson::String("number".into())));
    // MaxKey sorts last: nothing follows its bracket.
    assert_eq!(
        id_after(Bson::MaxKey),
        doc! { "_id": { "$gt": Bson::MaxKey } }
    );
}

#[test]
fn everyday_read_forms_are_verified_reads() {
    for stmt in [
        "db.users.find({a: 1}).skip(10).limit(5)",
        "db.users.find({a: 1}).toArray()",
        "db.users.find({a: 1}).pretty()",
        "db.users.find({a: 1}).maxTimeMS(1000)",
        "db.users.findOne({a: 1})",
        "db.users.findOne({a: 1}, {b: 1})",
        "db.users.estimatedDocumentCount()",
        r#"db.getCollection("users").find({})"#,
        "db.getCollection('my-users').find({}).sort({a: 1}).limit(1)",
        "db.users.aggregate([{$limit: 1}]).toArray()",
        "db.getCollection.find({})",
    ] {
        assert!(statement_is_read_only(stmt), "{stmt}");
    }
}

#[test]
fn new_read_forms_do_not_open_a_write_or_a_silent_rewrite() {
    for stmt in [
        r#"db.getCollection("users").deleteMany({a: 1})"#,
        r#"db.getCollection("users").aggregate([{$merge: "copy"}])"#,
        "db.users.findOne({}).limit(2)",
        "db.users.find({}).toArray().map(d => d.a)",
        "db.users.find({}).skip(-1)",
        "db.users.find({}).maxTimeMS(-1)",
        "db.users.skip(1)",
        "db.users.estimatedDocumentCount({maxTimeMS: 1})",
    ] {
        assert!(!statement_is_read_only(stmt), "{stmt}");
    }
}

#[test]
fn new_read_forms_parse_to_what_they_ask_for() {
    let p = parse_command("db.users.find({}).skip(10).maxTimeMS(500)").unwrap();
    assert_eq!(
        (p.skip, p.max_time_ms, p.limit),
        (Some(10), Some(500), None)
    );
    let p = parse_command(r#"db.getCollection("a.b-c").findOne({x: 1})"#).unwrap();
    assert_eq!(
        (p.collection.as_str(), p.op, p.limit),
        ("a.b-c", MongoOp::Find, Some(1))
    );
    let p = parse_command("db.users.estimatedDocumentCount()").unwrap();
    assert_eq!(p.op, MongoOp::Count);
    assert!(p.filter.is_none());
}

#[test]
fn json_integers_that_fit_stay_int32() {
    assert_eq!(json_to_bson(&json!(5)).unwrap(), Bson::Int32(5));
    assert_eq!(json_to_bson(&json!(-5)).unwrap(), Bson::Int32(-5));
    assert_eq!(
        json_to_bson(&json!(1_u64 << 40)).unwrap(),
        Bson::Int64(1 << 40)
    );
    assert_eq!(json_to_bson(&json!(1.5)).unwrap(), Bson::Double(1.5));
    assert_eq!(
        json_to_bson(&json!({ "a": [7] })).unwrap(),
        Bson::Document(doc! { "a": [Bson::Int32(7)] })
    );
}

#[test]
fn show_helpers_run_their_db_method_and_strings_print_bare() {
    assert_eq!(
        shell_helper("show collections"),
        Some("db.getCollectionNames()")
    );
    assert_eq!(
        shell_helper("  show tables; "),
        Some("db.getCollectionNames()")
    );
    assert_eq!(shell_helper("show dbs"), Some("db.getMongo().getDBNames()"));
    assert_eq!(
        shell_helper("show databases"),
        Some("db.getMongo().getDBNames()")
    );
    assert_eq!(shell_helper("db.show.find()"), None);
    assert_eq!(shell_helper("show users"), None);
    assert!(mongosh_expression("db.x()", 10).contains("typeof item === 'string' ? item"));
}

#[test]
fn sparse_document_past_the_export_sample_cannot_lose_a_field() {
    let columns = doc_columns(&[doc! {"_id": 1, "early": true}]);
    let doc = doc! {"_id": 201, "late": 7};
    let err = export_row(&doc, &columns, false, EXPORT_HEADER_SAMPLE).unwrap_err();
    assert!(err.to_string().contains("NDJSON"));
    assert_eq!(
        export_row(&doc, &doc_columns(std::slice::from_ref(&doc)), true, 0).unwrap(),
        vec![json!(201), json!(7)]
    );
    assert_eq!(
        export_row(&doc! {"_id": 202}, &columns, false, 201).unwrap(),
        vec![json!(202), Value::Null]
    );
}
