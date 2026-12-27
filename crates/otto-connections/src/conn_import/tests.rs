//! Parser unit tests over SYNTHETIC fixtures only — never the user's real
//! config files. Fixtures mirror the real on-disk shapes (verified read-only
//! against the author's machine, with all hosts/users/secrets fabricated).

use super::*;
use serde_json::json;

// --- parse_jdbc_url ---------------------------------------------------------

#[test]
fn dbeaver_url_fallback_uses_engine_scheme_only() {
    let (rows, _) = parse_dbeaver(
        r#"{"connections":{"c":{"configuration":{"url":"jdbc:postgresql://redis.example.test/mysql"}}}}"#,
    );
    assert_eq!(rows[0].kind, Some(ImportConnectionKind::Postgres));
}

#[test]
fn dbeaver_merges_missing_endpoint_parts_without_overwriting_explicit_ones() {
    let (rows, _) = parse_dbeaver(
        r#"{"connections":{"c":{"provider":"mysql","configuration":{"host":"db","url":"jdbc:mysql://db:3307/main"}}}}"#,
    );
    assert_eq!(rows[0].params, json!({"host":"db","port":3307,"db":"main"}));
    let (rows, _) = parse_dbeaver(
        r#"{"connections":{"c":{"provider":"mysql","configuration":{"port":"3308","database":"preferred","url":"jdbc:mysql://db:3307/main"}}}}"#,
    );
    assert_eq!(
        rows[0].params,
        json!({"host":"db","port":3308,"db":"preferred"})
    );
}

#[test]
fn nosqlbooster_encodes_mongo_uri_components() {
    let (rows, _) = parse_nosqlbooster(
        r#"{"connections":[{"uri":{"hosts":[{"host":"db"}],"database":"sales&ops","options":{"appName":"one & two"}}}]}"#,
    );
    assert_eq!(
        rows[0].params["conn_string"],
        "mongodb://db/sales%26ops?appName=one%20%26%20two"
    );
}

#[test]
fn nosqlbooster_brackets_ipv6_once_before_adding_the_port() {
    let (rows, _) = parse_nosqlbooster(
        r#"{"connections":[{"uri":{"hosts":[{"host":"::1","port":27017},{"host":"[::2]","port":27018}]}}]}"#,
    );
    assert_eq!(
        rows[0].params["conn_string"],
        "mongodb://[::1]:27017,[::2]:27018/"
    );
}

#[test]
fn datagrip_uses_jdbc_username_when_local_file_is_missing() {
    let xml = r#"<data-source uuid="c"><jdbc-url>jdbc:postgresql://analyst@db/app</jdbc-url></data-source>"#;
    let mut local = DatagripLocal::default();
    let (rows, _) = parse_datagrip(xml, &local);
    assert_eq!(rows[0].params["user"], "analyst");
    assert!(rows[0].needs_password);
    local.users.insert("c".into(), "writer".into());
    let (rows, _) = parse_datagrip(xml, &local);
    assert_eq!(rows[0].params["user"], "writer");
}

#[test]
fn dbeaver_generic_provider_can_identify_a_supported_jdbc_driver() {
    let (rows, _) = parse_dbeaver(
        r#"{"connections":{"db":{"provider":"generic","driver":"redis","configuration":{"url":"jdbc:redis://db:6380/3"}}}}"#,
    );
    assert_eq!(rows[0].kind, Some(ImportConnectionKind::Redis));
    assert_eq!(rows[0].params["db"], "3");
}

#[test]
fn jdbc_mysql_full() {
    let j = parse_jdbc_url("jdbc:mysql://db.example.com:3306/appdb?useSSL=true").unwrap();
    assert_eq!(j.scheme, "mysql");
    assert_eq!(j.host, "db.example.com");
    assert_eq!(j.port, Some(3306));
    assert_eq!(j.db.as_deref(), Some("appdb"));
}

#[test]
fn jdbc_clickhouse_and_no_db() {
    let j = parse_jdbc_url("jdbc:clickhouse://ch.example.com:8123").unwrap();
    assert_eq!(j.scheme, "clickhouse");
    assert_eq!(j.host, "ch.example.com");
    assert_eq!(j.port, Some(8123));
    assert_eq!(j.db, None);
}

#[test]
fn jdbc_no_port() {
    let j = parse_jdbc_url("jdbc:mysql://localhost/mydb").unwrap();
    assert_eq!(j.host, "localhost");
    assert_eq!(j.port, None);
    assert_eq!(j.db.as_deref(), Some("mydb"));
}

#[test]
fn jdbc_userinfo_stripped_and_replica_set() {
    // userinfo dropped from host; first host of a replica list used.
    let j = parse_jdbc_url("jdbc:mongodb://user:pw@a.example.com:27017,b.example.com:27017/admin")
        .unwrap();
    assert_eq!(j.host, "a.example.com");
    assert_eq!(j.port, Some(27017));
    assert_eq!(j.db.as_deref(), Some("admin"));
}

#[test]
fn jdbc_ipv6() {
    let j = parse_jdbc_url("jdbc:mysql://[::1]:3306/db").unwrap();
    assert_eq!(j.host, "::1");
    assert_eq!(j.port, Some(3306));
}

#[test]
fn jdbc_garbage_is_none() {
    assert!(parse_jdbc_url("not a url").is_none());
    assert!(parse_jdbc_url("jdbc:mysql://").is_none());
}

// --- kind_for_engine --------------------------------------------------------

#[test]
fn engine_mapping() {
    assert_eq!(kind_for_engine("mysql").unwrap(), ConnectionKind::Mysql);
    assert_eq!(kind_for_engine("mysql8").unwrap(), ConnectionKind::Mysql);
    assert_eq!(kind_for_engine("mariadb").unwrap(), ConnectionKind::Mysql);
    assert_eq!(
        kind_for_engine("com.mysql.rdbms.mysql.driver.native").unwrap(),
        ConnectionKind::Mysql
    );
    assert_eq!(
        kind_for_engine("com_clickhouse").unwrap(),
        ConnectionKind::Clickhouse
    );
    assert_eq!(kind_for_engine("mongo").unwrap(), ConnectionKind::Mongodb);
    assert_eq!(kind_for_engine("redis").unwrap(), ConnectionKind::Redis);
    // Postgres is now a first-class engine (jdbc:postgresql / postgis map to it).
    assert_eq!(
        kind_for_engine("postgresql").unwrap(),
        ConnectionKind::Postgres
    );
    assert_eq!(
        kind_for_engine("postgis").unwrap(),
        ConnectionKind::Postgres
    );
    // Unsupported engines carry an explanatory note.
    assert!(kind_for_engine("oracle").unwrap_err().contains("Oracle"));
    assert!(kind_for_engine("mssql").unwrap_err().contains("SQL Server"));
    assert!(kind_for_engine("sqlite").unwrap_err().contains("SQLite"));
}

// --- MySQL Workbench --------------------------------------------------------

const WB_XML: &str = r#"<?xml version="1.0"?>
<data grt_format="2.0">
 <value type="list" content-type="object" content-struct-name="db.mgmt.Connection">
  <value type="object" struct-name="db.mgmt.Connection" id="AAA">
   <link type="object" struct-name="db.mgmt.Driver" key="driver">com.mysql.rdbms.mysql.driver.native</link>
   <value type="dict" key="parameterValues">
    <value type="string" key="hostName">db.example.com</value>
    <value type="int" key="port">3306</value>
    <value type="string" key="userName">appuser</value>
    <value type="string" key="schema">appdb</value>
    <value type="int" key="useSSL">0</value>
   </value>
   <value type="string" key="name">Local App DB</value>
  </value>
  <value type="object" struct-name="db.mgmt.Connection" id="BBB">
   <link type="object" struct-name="db.mgmt.Driver" key="driver">com.mysql.rdbms.mysql.driver.native</link>
   <value type="dict" key="parameterValues">
    <value type="string" key="hostName">secure.example.com</value>
    <value type="int" key="port">3307</value>
    <value type="string" key="userName">admin</value>
    <value type="string" key="schema"></value>
    <value type="int" key="useSSL">2</value>
    <value type="string" key="sslCA">/etc/ssl/ca.pem</value>
   </value>
   <value type="string" key="name">Secure DB (SSL)</value>
  </value>
 </value>
</data>"#;

#[test]
fn workbench_normal_and_ssl() {
    let (conns, warnings) = parse_mysql_workbench(WB_XML);
    assert!(warnings.is_empty(), "warnings: {warnings:?}");
    assert_eq!(conns.len(), 2);

    let a = &conns[0];
    assert_eq!(a.name, "Local App DB");
    assert_eq!(a.kind, Some(ImportConnectionKind::Mysql));
    assert!(a.supported);
    assert!(a.needs_password);
    assert_eq!(
        a.params,
        json!({"host":"db.example.com","port":3306,"user":"appuser","db":"appdb"})
    );

    let b = &conns[1];
    assert_eq!(b.name, "Secure DB (SSL)");
    // Empty schema → no db; useSSL=2 → "Require" mode but NOT verify (level 2 only
    // encrypts; verify is levels 3/4). mode is the valid `required` (not `require`)
    // and verify is emitted explicitly as false so the import isn't forced to
    // validate a self-signed cert. The CA is still carried through.
    assert_eq!(
        b.params,
        json!({
            "host":"secure.example.com","port":3307,"user":"admin",
            "tls":{"mode":"required","verify":false,"ca_cert":"/etc/ssl/ca.pem"}
        })
    );
}

#[test]
fn workbench_ssl_levels_map_to_mode_and_verify() {
    // useSSL 1=preferred/no-verify, 2=required/no-verify, 3=required/verify,
    // 4=required/verify. One <db.mgmt.Connection> per level.
    let mk = |level: i64| {
        format!(
            r#"<?xml version="1.0"?>
<data><value type="list">
 <value type="object" struct-name="db.mgmt.Connection" id="X">
  <value type="dict" key="parameterValues">
   <value type="string" key="hostName">h</value>
   <value type="int" key="port">3306</value>
   <value type="int" key="useSSL">{level}</value>
  </value>
  <value type="string" key="name">c</value>
 </value>
</value></data>"#
        )
    };
    let cases = [
        (1, "preferred", false),
        (2, "required", false),
        (3, "required", true),
        (4, "required", true),
    ];
    for (level, mode, verify) in cases {
        let (conns, _) = parse_mysql_workbench(&mk(level));
        let tls = &conns[0].params["tls"];
        // mode must be a valid TlsMode spelling (the bug emitted "require"); the
        // round-trip through the real enum is asserted in otto-dbviewer's tests.
        assert_eq!(tls["mode"], json!(mode), "useSSL={level}");
        assert_eq!(tls["verify"], json!(verify), "useSSL={level}");
    }
}

#[test]
fn workbench_missing_host_skipped() {
    let xml = r#"<?xml version="1.0"?><data>
     <value type="object" struct-name="db.mgmt.Connection">
      <value type="dict" key="parameterValues">
       <value type="string" key="userName">x</value>
      </value>
      <value type="string" key="name">No Host</value>
     </value></data>"#;
    let (conns, warnings) = parse_mysql_workbench(xml);
    assert!(conns.is_empty());
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("No Host"));
}

// --- DBeaver ----------------------------------------------------------------

const DBEAVER_JSON: &str = r#"{
  "folders": {},
  "connections": {
    "mysql-1": {
      "provider": "mysql",
      "driver": "mysql8",
      "name": "Prod MySQL",
      "save-password": true,
      "configuration": {
        "host": "mysql.example.com",
        "port": "3306",
        "url": "jdbc:mysql://mysql.example.com:3306",
        "auth-model": "native",
        "handlers": {
          "ssh_tunnel": {
            "type": "tunnel",
            "enabled": true,
            "properties": {
              "host": "bastion.example.com",
              "port": "22",
              "authType": "PUBLIC_KEY",
              "keyPath": "/home/me/.ssh/id_rsa",
              "userName": "deploy"
            }
          }
        }
      }
    },
    "ch-1": {
      "provider": "clickhouse",
      "driver": "com_clickhouse",
      "name": "Analytics CH",
      "configuration": {
        "host": "ch.example.com",
        "port": "8443",
        "database": "metrics",
        "url": "jdbc:clickhouse://ch.example.com:8443/metrics",
        "handlers": { "clickhouse-ssl": { "enabled": true } }
      }
    },
    "pg-1": {
      "provider": "postgresql",
      "driver": "postgres-jdbc",
      "name": "Reporting PG",
      "configuration": {
        "host": "pg.example.com", "port": "5432",
        "url": "jdbc:postgresql://pg.example.com:5432/reports"
      }
    }
  }
}"#;

#[test]
fn dbeaver_mysql_with_ssh_tunnel() {
    let (conns, warnings) = parse_dbeaver(DBEAVER_JSON);
    assert!(warnings.is_empty(), "warnings: {warnings:?}");
    let mysql = conns.iter().find(|c| c.name == "Prod MySQL").unwrap();
    assert_eq!(mysql.kind, Some(ImportConnectionKind::Mysql));
    assert!(mysql.supported);
    assert_eq!(mysql.params["host"], json!("mysql.example.com"));
    assert_eq!(mysql.params["port"], json!(3306));
    // Nested SSH tunnel block.
    assert_eq!(mysql.params["ssh"]["host"], json!("bastion.example.com"));
    assert_eq!(mysql.params["ssh"]["port"], json!(22));
    assert_eq!(mysql.params["ssh"]["user"], json!("deploy"));
    assert_eq!(
        mysql.params["ssh"]["identity_file"],
        json!("/home/me/.ssh/id_rsa")
    );
}

#[test]
fn dbeaver_clickhouse_with_ssl() {
    let (conns, _) = parse_dbeaver(DBEAVER_JSON);
    let ch = conns.iter().find(|c| c.name == "Analytics CH").unwrap();
    assert_eq!(ch.kind, Some(ImportConnectionKind::Clickhouse));
    assert_eq!(ch.params["host"], json!("ch.example.com"));
    assert_eq!(ch.params["port"], json!(8443));
    assert_eq!(ch.params["db"], json!("metrics"));
    assert_eq!(ch.params["tls"], json!({"mode":"required","verify":false}));
}

#[test]
fn dbeaver_postgres_supported() {
    let (conns, _) = parse_dbeaver(DBEAVER_JSON);
    let pg = conns.iter().find(|c| c.name == "Reporting PG").unwrap();
    assert_eq!(pg.kind, Some(ImportConnectionKind::Postgres));
    assert!(pg.supported);
}

#[test]
fn dbeaver_ssh_disabled_not_emitted() {
    let j = r#"{"connections":{"c":{"provider":"mysql","name":"X",
      "configuration":{"host":"h","port":"3306",
        "handlers":{"ssh_tunnel":{"enabled":false,"properties":{"host":"b","port":"22"}}}}}}}"#;
    let (conns, _) = parse_dbeaver(j);
    assert!(conns[0].params.get("ssh").is_none());
}

// --- DataGrip ---------------------------------------------------------------

const DG_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<project version="4">
  <component name="DataSourceManagerImpl" format="xml">
    <data-source source="LOCAL" name="MySQL Local" uuid="uuid-mysql">
      <driver-ref>mysql.8</driver-ref>
      <jdbc-url>jdbc:mysql://localhost:3306/shop</jdbc-url>
    </data-source>
    <data-source source="LOCAL" name="CH Cluster" uuid="uuid-ch">
      <driver-ref>clickhouse</driver-ref>
      <jdbc-url>jdbc:clickhouse://ch.internal:9000</jdbc-url>
    </data-source>
    <data-source source="LOCAL" name="Mongo" uuid="uuid-mongo">
      <driver-ref>mongo</driver-ref>
      <jdbc-url>jdbc:mongodb://mongo.example.com:27017/store</jdbc-url>
    </data-source>
    <data-source source="LOCAL" name="Postgres" uuid="uuid-pg">
      <driver-ref>postgresql</driver-ref>
      <jdbc-url>jdbc:postgresql://pg.example.com:5432/rep</jdbc-url>
    </data-source>
  </component>
</project>"#;

const DG_LOCAL_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<project version="4">
  <component name="dataSourceStorageLocal" created-in="DataGrip">
    <data-source name="MySQL Local" uuid="uuid-mysql">
      <database-info product="MySQL"/>
      <user-name>shopadmin</user-name>
      <ssl-config><mode>require</mode></ssl-config>
    </data-source>
    <data-source name="Mongo" uuid="uuid-mongo">
      <user-name>mongouser</user-name>
    </data-source>
  </component>
</project>"#;

#[test]
fn datagrip_local_parses_user_and_ssl() {
    let local = parse_datagrip_local(DG_LOCAL_XML);
    assert_eq!(local.users.get("uuid-mysql").unwrap(), "shopadmin");
    assert_eq!(local.users.get("uuid-mongo").unwrap(), "mongouser");
    assert_eq!(
        local.ssl.get("uuid-mysql").map(String::as_str),
        Some("REQUIRE")
    );
}

#[test]
fn datagrip_mysql_joins_local_user_and_ssl() {
    let local = parse_datagrip_local(DG_LOCAL_XML);
    let (conns, warnings) = parse_datagrip(DG_XML, &local);
    assert!(warnings.is_empty(), "warnings: {warnings:?}");
    let my = conns.iter().find(|c| c.name == "MySQL Local").unwrap();
    assert_eq!(my.kind, Some(ImportConnectionKind::Mysql));
    assert_eq!(my.params["host"], json!("localhost"));
    assert_eq!(my.params["port"], json!(3306));
    assert_eq!(my.params["db"], json!("shop"));
    assert_eq!(my.params["user"], json!("shopadmin"));
    assert_eq!(my.params["tls"], json!({"mode":"required","verify":false}));
    assert!(my.needs_password);
}

#[test]
fn datagrip_clickhouse_no_db_no_user() {
    let local = parse_datagrip_local(DG_LOCAL_XML);
    let (conns, _) = parse_datagrip(DG_XML, &local);
    let ch = conns.iter().find(|c| c.name == "CH Cluster").unwrap();
    assert_eq!(ch.kind, Some(ImportConnectionKind::Clickhouse));
    assert_eq!(ch.params["host"], json!("ch.internal"));
    assert_eq!(ch.params["port"], json!(9000));
    assert!(ch.params.get("db").is_none());
    assert!(ch.params.get("user").is_none());
    assert!(ch.params.get("tls").is_none());
    assert!(!ch.needs_password);
}

#[test]
fn datagrip_mongo_builds_conn_string() {
    let local = parse_datagrip_local(DG_LOCAL_XML);
    let (conns, _) = parse_datagrip(DG_XML, &local);
    let mongo = conns.iter().find(|c| c.name == "Mongo").unwrap();
    assert_eq!(mongo.kind, Some(ImportConnectionKind::Mongodb));
    // user known → {secret} placeholder present.
    assert_eq!(
        mongo.params["conn_string"],
        json!("mongodb://mongouser:{secret}@mongo.example.com:27017/store")
    );
    assert!(mongo.needs_password);
}

#[test]
fn datagrip_postgres_supported() {
    let local = parse_datagrip_local(DG_LOCAL_XML);
    let (conns, _) = parse_datagrip(DG_XML, &local);
    let pg = conns.iter().find(|c| c.name == "Postgres").unwrap();
    assert!(pg.supported);
    assert_eq!(pg.kind, Some(ImportConnectionKind::Postgres));
}

// --- NoSQLBooster -----------------------------------------------------------

const NSB_JSON: &str = r#"{
  "connections": [
    {
      "name": "Atlas SRV",
      "uri": {
        "scheme": "mongodb+srv",
        "hosts": [ { "host": "cluster0.abcde.mongodb.net" } ],
        "database": "prod",
        "username": "svcuser",
        "options": { "authSource": "admin", "ssl": true }
      }
    },
    {
      "name": "Replica Set",
      "uri": {
        "scheme": "mongodb",
        "hosts": [
          { "host": "m1.example.com", "port": 27017, "role": "primary" },
          { "host": "m2.example.com", "port": 27017, "role": "secondary" },
          { "host": "m3.example.com", "port": 27017, "role": "secondary" }
        ],
        "username": "rsadmin",
        "options": { "authSource": "admin", "replicaSet": "rs0" }
      }
    },
    {
      "name": "Local No Auth",
      "uri": {
        "scheme": "mongodb",
        "hosts": [ { "host": "127.0.0.1", "port": 27017 } ],
        "database": "test",
        "options": {}
      }
    }
  ]
}"#;

#[test]
fn nosqlbooster_srv() {
    let (conns, warnings) = parse_nosqlbooster(NSB_JSON);
    assert!(warnings.is_empty(), "warnings: {warnings:?}");
    let srv = conns.iter().find(|c| c.name == "Atlas SRV").unwrap();
    assert_eq!(srv.kind, Some(ImportConnectionKind::Mongodb));
    assert!(srv.needs_password);
    let cs = srv.params["conn_string"].as_str().unwrap();
    // srv → no ports; username → {secret} placeholder; options preserved.
    assert!(cs.starts_with("mongodb+srv://svcuser:{secret}@cluster0.abcde.mongodb.net/prod?"));
    assert!(cs.contains("authSource=admin"));
    assert!(cs.contains("ssl=true"));
    assert!(!cs.contains(":27017"));
}

#[test]
fn nosqlbooster_replica_set() {
    let (conns, _) = parse_nosqlbooster(NSB_JSON);
    let rs = conns.iter().find(|c| c.name == "Replica Set").unwrap();
    let cs = rs.params["conn_string"].as_str().unwrap();
    // All three hosts with ports, comma-joined; no database (empty path).
    assert!(cs.starts_with(
        "mongodb://rsadmin:{secret}@m1.example.com:27017,m2.example.com:27017,m3.example.com:27017/?"
    ));
    assert!(cs.contains("replicaSet=rs0"));
    assert!(cs.contains("authSource=admin"));
}

#[test]
fn nosqlbooster_no_auth_omits_secret() {
    let (conns, _) = parse_nosqlbooster(NSB_JSON);
    let local = conns.iter().find(|c| c.name == "Local No Auth").unwrap();
    assert!(!local.needs_password);
    assert_eq!(
        local.params["conn_string"],
        json!("mongodb://127.0.0.1:27017/test")
    );
}

// --- json_port leniency -----------------------------------------------------

#[test]
fn json_port_accepts_number_string_and_float_string() {
    assert_eq!(json_port(Some(&json!(3306))), Some(3306));
    assert_eq!(json_port(Some(&json!("3306"))), Some(3306));
    // DBeaver writes ssh ports as `22.0` sometimes.
    assert_eq!(json_port(Some(&json!(22.0))), Some(22));
    assert_eq!(json_port(Some(&json!("22.0"))), Some(22));
    assert_eq!(json_port(Some(&json!("not-a-port"))), None);
    assert_eq!(json_port(None), None);
}

// --- dedupe -----------------------------------------------------------------

#[test]
fn dedupe_drops_identical() {
    let mk = || ParsedConnection {
        source: ImportSource::Dbeaver,
        name: "Dup".into(),
        kind: Some(ImportConnectionKind::Mysql),
        params: json!({"host":"h","port":3306}),
        supported: true,
        needs_password: true,
        note: None,
        ..Default::default()
    };
    let out = dedupe(vec![mk(), mk()]);
    assert_eq!(out.len(), 1);
}

#[test]
fn dedupe_warnings_keeps_first_seen_order() {
    let w = |s: &str| s.to_string();
    let out = dedupe_warnings(vec![
        w("'X' has no parseable JDBC URL — skipped"),
        w("'Y' has no host — skipped"),
        w("'X' has no parseable JDBC URL — skipped"),
    ]);
    assert_eq!(
        out,
        vec![
            w("'X' has no parseable JDBC URL — skipped"),
            w("'Y' has no host — skipped"),
        ]
    );
}

#[test]
#[allow(clippy::disallowed_methods)]
fn source_status_probes_presence_without_parsing_and_bounds_idea_walk() {
    let dir = std::env::temp_dir().join(format!("otto-import-probe-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let wb = dir.join("Library/Application Support/MySQL/Workbench/connections.xml");
    std::fs::create_dir_all(wb.parent().unwrap()).unwrap();
    // Invalid XML proves source_status checks file presence only without parsing.
    std::fs::write(&wb, "<<<not valid xml>>>").unwrap();

    let status = source_status_in(&dir, ImportSource::MysqlWorkbench);
    assert!(status.present);
    assert_eq!(status.path.as_deref(), Some(wb.to_str().unwrap()));
    assert_eq!(status.count, None);

    // Bounded walk stops once max_dirs is reached even on misses.
    for i in 0..10 {
        std::fs::create_dir_all(dir.join(format!("proj-{i}"))).unwrap();
    }
    let deep_idea = dir.join("proj-9/.idea/dataSources.xml");
    std::fs::create_dir_all(deep_idea.parent().unwrap()).unwrap();
    std::fs::write(&deep_idea, "<project/>").unwrap();
    // With a budget of 2 visited dirs, BFS stops before reaching proj-9.
    assert!(find_idea_datasources_in(&dir, 50, 2).is_empty());
    // With enough budget, it finds proj-9's file and stops at max_files=1.
    assert_eq!(find_idea_datasources_in(&dir, 1, 50).len(), 1);

    let _ = std::fs::remove_dir_all(&dir);
}

// --- Navicat .ncx (C-457, C-458, C-465, C-470) -------------------------------

/// Navicat 12+ cipher of "This is a test" — the published HyperSine sample.
const NCX_SAMPLE: &str = "B75D320B6211468D63EB3B67C9E85933";

fn ncx(rows: &str) -> String {
    format!(r#"<?xml version="1.0" encoding="UTF-8"?><Connections Ver="1.5">{rows}</Connections>"#)
}

fn one(file: &str) -> ParsedConnection {
    let scan = parse_import_file(file);
    assert_eq!(scan.connections.len(), 1, "{scan:?}");
    scan.connections.into_iter().next().unwrap()
}

#[test]
fn navicat_password_cipher_matches_the_published_vector() {
    assert_eq!(
        navicat_decrypt(NCX_SAMPLE).as_deref(),
        Some("This is a test")
    );
    assert_eq!(navicat_encrypt("This is a test"), NCX_SAMPLE);
    assert_eq!(
        navicat_decrypt(&navicat_encrypt("p@ss:wörd/16bytes!")).as_deref(),
        Some("p@ss:wörd/16bytes!")
    );
    // Navicat 11 Blowfish (not a whole AES block), bad hex, wrong key: no password.
    assert_eq!(navicat_decrypt("0EA71F51DD37BFB60CCBA219BE3A"), None);
    assert_eq!(navicat_decrypt("zz"), None);
    assert_eq!(navicat_decrypt("00112233445566778899AABBCCDDEEFF"), None);
}

#[test]
fn navicat_conn_types_map_and_the_rest_are_listed_with_a_reason() {
    let file = ncx(r#"
      <Connection ConnectionName="my" ConnType="MYSQL" Host="my.example.test" Port="3306" UserName="app" Database="shop"/>
      <Connection ConnectionName="maria" ConnType="5" Host="maria.example.test" Port="3307"/>
      <Connection ConnectionName="pg" ConnType="2" Host="pg.example.test" Port="5432" UserName="pg" Database="rep"/>
      <Connection ConnectionName="redis" ConnType="9" Host="r.example.test" Port="6380" Database="3"/>
      <Connection ConnectionName="mongo" ConnType="8" Host="ignored" UserName="admin" ReplicaSetName="rs0" AuthSource="admin">
        <Member Host="h1" Port="27017"/><Member Host="h2" Port="27017"/><Member Host="h3" Port="27017"/>
      </Connection>
      <Connection ConnectionName="ora" ConnType="ORACLE" Host="o"/>
      <Connection ConnectionName="lite" ConnType="3" Host="x"/>
      <Connection ConnectionName="mssql" ConnType="7" Host="x"/>
      <Connection ConnectionName="odd" ConnType="FOO" Host="x"/>
      <Connection ConnectionName="web" ConnType="MYSQL" Host="x" HTTP="true" HTTP_URL="https://x/ntunnel_mysql.php"/>
    "#);
    let scan = parse_import_file(&file);
    assert_eq!(scan.source, ImportSource::Navicat);
    let by = |n: &str| {
        scan.connections
            .iter()
            .find(|c| c.name == n)
            .unwrap()
            .clone()
    };
    let my = by("my");
    assert_eq!(my.kind, Some(ImportConnectionKind::Mysql));
    assert_eq!(
        my.params,
        json!({"host":"my.example.test","port":3306,"user":"app","db":"shop"})
    );
    assert!(my.needs_password && my.saved_password.is_none());
    assert_eq!(by("maria").kind, Some(ImportConnectionKind::Mysql));
    assert_eq!(by("pg").kind, Some(ImportConnectionKind::Postgres));
    assert_eq!(
        by("redis").params,
        json!({"host":"r.example.test","port":6380,"db":"3"})
    );
    assert_eq!(
        by("mongo").params["conn_string"],
        "mongodb://admin:{secret}@h1:27017,h2:27017,h3:27017/?replicaSet=rs0&authSource=admin"
    );
    for (name, why) in [
        ("ora", "Oracle"),
        ("lite", "SQLite"),
        ("mssql", "SQL Server"),
        ("odd", "FOO"),
        ("web", "HTTP tunnel"),
    ] {
        let row = by(name);
        assert!(!row.supported && row.kind.is_none(), "{name}");
        assert!(
            row.note.as_deref().unwrap().contains(why),
            "{name}: {:?}",
            row.note
        );
    }
}

#[test]
fn navicat_saved_password_travels_encrypted_and_never_as_plaintext() {
    let file = ncx(&format!(
        r#"<Connection ConnectionName="a" ConnType="1" Host="h" UserName="u" Password="{NCX_SAMPLE}"/>
        <Connection ConnectionName="b" ConnType="1" Host="h" UserName="u" Password="0EA71F51DD37BFB60CCBA219BE3A"/>"#
    ));
    let scan = parse_import_file(&file);
    let wire = serde_json::to_string(&scan).unwrap();
    assert!(!wire.contains("This is a test"), "{wire}");
    let (a, b) = (&scan.connections[0], &scan.connections[1]);
    assert_eq!(a.saved_password.as_deref(), Some(NCX_SAMPLE));
    assert!(!a.needs_password && a.note.is_none());
    // An unreadable (Navicat 11) password is flagged, never imported as empty.
    assert!(b.saved_password.is_none() && b.needs_password);
    assert!(b.note.as_deref().unwrap().contains("could not be read"));
}

fn item(saved_password: Option<&str>) -> ImportCreateItem {
    serde_json::from_value(json!({"name":"imported","kind":"mysql","params":{"host":"new"},"saved_password":saved_password})).unwrap()
}

#[test]
fn import_upsert_stores_the_password_on_create_and_keeps_name_and_secret_on_update() {
    let created = import_upsert(item(Some(NCX_SAMPLE)), None, None).unwrap();
    assert_eq!(created.secret.as_deref(), Some("This is a test"));
    assert!(import_upsert(item(Some("BAD")), None, None).is_err());
    let existing = Connection {
        id: "c1".into(),
        workspace_id: None,
        name: "orders-prod".into(),
        kind: ConnectionKind::Mysql,
        params: json!({"host":"old","advanced":"keep"}),
        secret_ref: Some("ref".into()),
        first_command: Some("select 1".into()),
        section_id: Some("sec".into()),
        environment: Default::default(),
        read_only: false,
        created_by: "u".into(),
        created_at: chrono::Utc::now(),
        last_opened_at: None,
        pinned: false,
    };
    // C-466: Update changes the endpoint only — never renames the profile.
    let updated = import_upsert(item(Some(NCX_SAMPLE)), None, Some(&existing)).unwrap();
    assert_eq!(updated.name, "orders-prod");
    assert_eq!(updated.secret, None);
    assert_eq!(updated.params, json!({"host":"new","advanced":"keep"}));
    assert_eq!(updated.section_id.as_deref(), Some("sec"));
    assert_eq!(updated.first_command.as_deref(), Some("select 1"));
}

#[test]
fn navicat_ssh_tunnel_key_and_password_variants() {
    let key = one(&ncx(
        r#"<Connection ConnectionName="k" ConnType="1" Host="10.0.0.5" Port="3306" SSH="true" SSH_Host="bastion.example.test" SSH_Port="2222" SSH_UserName="ops" SSH_AuthenMethod="PUBLICKEY" SSH_PrivateKey="/Users/x/.ssh/id_ed25519"/>"#,
    ));
    assert_eq!(
        key.params["ssh"],
        json!({"host":"bastion.example.test","port":2222,"user":"ops","identity_file":"/Users/x/.ssh/id_ed25519"})
    );
    assert!(key.note.is_none());
    let pw = one(&ncx(
        r#"<Connection ConnectionName="p" ConnType="1" Host="10.0.0.5" SSH="true" SSH_Host="bastion" SSH_UserName="ops" SSH_AuthenMethod="PASSWORD" SSH_Password="ABCD" SSH_PrivateKey="/stale"/>"#,
    ));
    assert_eq!(pw.params["ssh"], json!({"host":"bastion","user":"ops"}));
    assert!(pw.note.as_deref().unwrap().contains("password"));
    let off = one(&ncx(
        r#"<Connection ConnectionName="o" ConnType="1" Host="h" SSH="false" SSH_Host="bastion"/>"#,
    ));
    assert!(off.params.get("ssh").is_none());
}

#[test]
fn navicat_ssl_maps_onto_tls_params() {
    let off = one(&ncx(
        r#"<Connection ConnectionName="a" ConnType="2" Host="h" SSL="false" SSL_CACert="/ca.pem"/>"#,
    ));
    assert!(off.params.get("tls").is_none());
    let ca = one(&ncx(
        r#"<Connection ConnectionName="b" ConnType="2" Host="h" SSL="true" SSL_CACert="/etc/ssl/ca.pem"/>"#,
    ));
    assert_eq!(
        ca.params["tls"],
        json!({"mode":"required","verify":true,"ca_cert":"/etc/ssl/ca.pem"})
    );
    assert!(ca.note.is_none());
    let pair = one(&ncx(
        r#"<Connection ConnectionName="c" ConnType="2" Host="h" SSL="true" SSL_PGSSLMode="REQUIRE" SSL_ClientCert="/c.pem" SSL_ClientKey="/k.pem"/>"#,
    ));
    assert_eq!(
        pair.params["tls"],
        json!({"mode":"required","verify":false,"client_cert":"/c.pem","client_key":"/k.pem"})
    );
    assert!(pair.note.as_deref().unwrap().contains("not verified"));
    let full = one(&ncx(
        r#"<Connection ConnectionName="d" ConnType="2" Host="h" SSL="true" SSL_PGSSLMode="VERIFY-FULL"/>"#,
    ));
    assert_eq!(full.params["tls"], json!({"mode":"required","verify":true}));
}

// --- picked files: Otto export, RedisInsight (C-456, C-467) -----------------

fn export_profile(kind: &str, params: Value) -> crate::conn_export::ExportProfile {
    crate::conn_export::ExportProfile {
        record: json!({"id":format!("id-{kind}"),"name":format!("{kind} profile"),"kind":kind,"workspace_id":null,"params":params,"secret_ref":"opaque","first_command":null,"environment":"staging","read_only":true}),
        password: Some(format!("pw-{kind}")),
        extra_secrets: Vec::new(),
    }
}

fn seven_kinds() -> Vec<crate::conn_export::ExportProfile> {
    vec![
        export_profile("ssh", json!({"host":"s.example.test","user":"ops"})),
        export_profile(
            "mysql",
            json!({"host":"m.example.test","port":3306,"user":"app","db":"shop","tls":{"mode":"required","verify":true}}),
        ),
        export_profile(
            "postgres",
            json!({"host":"p.example.test","user":"pg","ssh":{"host":"jump","user":"ops"}}),
        ),
        export_profile(
            "redis",
            json!({"host":"r.example.test","port":6380,"db":"3"}),
        ),
        export_profile(
            "mongodb",
            json!({"conn_string":"mongodb://app:{secret}@h1,h2/db?replicaSet=rs0"}),
        ),
        export_profile(
            "clickhouse",
            json!({"host":"c.example.test","user":"default"}),
        ),
        export_profile("custom", json!({"command_template":"psql {host}"})),
    ]
}

#[test]
fn otto_profile_name_does_not_select_the_navicat_parser() {
    for format in ["json", "csv"] {
        let mut profile = export_profile("mysql", json!({"host":"db.example.test"}));
        profile.record["name"] = json!("<Connections> staging");
        let exported = crate::conn_export::render(format, vec![profile], false).unwrap();
        let scan = parse_import_file(&exported.files[0].content);
        assert_eq!(scan.source, ImportSource::Otto);
        assert_eq!(scan.connections[0].name, "<Connections> staging");
    }
}

#[test]
fn otto_json_and_csv_exports_import_back_with_passwords_as_secrets() {
    for format in ["json", "csv"] {
        let profiles = seven_kinds();
        let exported = crate::conn_export::render(format, profiles.clone(), true).unwrap();
        let scan = parse_import_file(&exported.files[0].content);
        assert_eq!(scan.source, ImportSource::Otto, "{format}");
        assert_eq!(scan.connections.len(), 7, "{format}: {:?}", scan.warnings);
        for (p, c) in profiles.iter().zip(&scan.connections) {
            let kind = p.record["kind"].as_str().unwrap();
            assert_eq!(
                serde_json::to_value(c.kind).unwrap(),
                json!(kind),
                "{format}"
            );
            assert_eq!(c.name, p.record["name"].as_str().unwrap());
            assert_eq!(c.params, p.record["params"], "{format} {kind}");
            assert_eq!(c.environment, Some(Environment::Staging));
            assert_eq!(c.read_only, Some(true));
            let token = c.saved_password.as_deref().unwrap();
            assert_eq!(navicat_decrypt(token).unwrap(), format!("pw-{kind}"));
            assert!(!c.needs_password);
        }
        assert!(!serde_json::to_string(&scan).unwrap().contains("pw-mysql"));
    }
    // Without passwords, rows that sign in say so.
    let plain = crate::conn_export::render("json", seven_kinds(), false).unwrap();
    let scan = parse_import_file(&plain.files[0].content);
    let mysql = scan
        .connections
        .iter()
        .find(|c| c.kind == Some(ImportConnectionKind::Mysql))
        .unwrap();
    assert!(mysql.needs_password && mysql.saved_password.is_none());
}

#[test]
fn otto_json_and_csv_exports_round_trip_kafka_with_and_without_passwords() {
    let kafka = crate::conn_export::ExportProfile {
        record: json!({
            "id": "k-1",
            "name": "Prod Kafka",
            "kind": "kafka",
            "workspace_id": null,
            "params": {
                "bootstrap_servers": "b1.prod:9092,b2.prod:9092",
                "security_protocol": "sasl_ssl",
                "sasl_mechanism": "scram_sha_256",
                "sasl_username": "ops",
                "tls_skip_verify": false,
                "schema_registry_url": "https://sr.prod:8081",
                "schema_registry_username": "sr-user",
                "metrics_url": "http://prom:9100/metrics",
                "color": "#ff5f57",
                "ssh": {"host": "bastion.prod", "port": 22, "user": "jump"}
            },
            "secret_ref": "broker-k-1",
            "sr_secret_ref": "broker-sr-k-1",
            "environment": "prod",
            "read_only": true
        }),
        password: Some("sasl-s3cr3t!".into()),
        extra_secrets: vec![("schema_registry_password".into(), "sr-s3cr3t!".into())],
    };

    for format in ["json", "csv"] {
        // With passwords: both SASL and Schema Registry passwords round-trip encrypted.
        let with_pw = crate::conn_export::render(format, vec![kafka.clone()], true).unwrap();
        assert!(with_pw.contains_passwords, "{format}");
        assert_eq!(with_pw.exported_connections, 1, "{format}");
        assert!(!with_pw.files[0].content.contains("broker-k-1"));
        assert!(!with_pw.files[0].content.contains("broker-sr-k-1"));
        let scan = parse_import_file(&with_pw.files[0].content);
        assert_eq!(scan.source, ImportSource::Otto, "{format}");
        assert_eq!(scan.connections.len(), 1, "{format}");
        let row = &scan.connections[0];
        assert_eq!(row.kind, Some(ImportConnectionKind::Kafka));
        assert!(row.supported);
        assert!(!row.needs_password);
        assert_eq!(row.environment, Some(Environment::Prod));
        assert_eq!(row.read_only, Some(true));
        assert_eq!(
            navicat_decrypt(row.saved_password.as_deref().unwrap()).as_deref(),
            Some("sasl-s3cr3t!")
        );
        assert_eq!(
            navicat_decrypt(row.saved_sr_password.as_deref().unwrap()).as_deref(),
            Some("sr-s3cr3t!")
        );
        let wire = serde_json::to_string(&scan).unwrap();
        assert!(!wire.contains("sasl-s3cr3t!"));
        assert!(!wire.contains("sr-s3cr3t!"));

        // Without passwords: zero secrets exported, import flags needs_password.
        let no_pw = crate::conn_export::render(format, vec![kafka.clone()], false).unwrap();
        assert!(!no_pw.contains_passwords, "{format}");
        assert!(!no_pw.files[0].content.contains("sasl-s3cr3t!"));
        assert!(!no_pw.files[0].content.contains("sr-s3cr3t!"));
        let scan_plain = parse_import_file(&no_pw.files[0].content);
        let row_plain = &scan_plain.connections[0];
        assert_eq!(row_plain.kind, Some(ImportConnectionKind::Kafka));
        assert!(row_plain.needs_password);
        assert!(row_plain.saved_password.is_none());
        assert!(row_plain.saved_sr_password.is_none());
    }

    // Native DB-only formats skip Kafka explicitly without leaking credentials.
    let native = crate::conn_export::render("dbeaver_mysql", vec![kafka], true).unwrap();
    assert_eq!(native.exported_connections, 0);
    assert_eq!(native.skipped.len(), 1);
    assert_eq!(native.skipped[0].kind, "kafka");
    assert!(!native.contains_passwords);
}

#[test]
fn redisinsight_export_imports_back_with_host_port_db_and_tls() {
    let mut p = export_profile(
        "redis",
        json!({"host":"r.example.test","port":6380,"db":"3","user":"acl","tls":{"mode":"required","verify":true,"server_name":"r.internal"}}),
    );
    p.record["name"] = json!("cache");
    let exported = crate::conn_export::render("redisinsight", vec![p], true).unwrap();
    let c = one(&exported.files[0].content);
    assert_eq!(c.source, ImportSource::Redisinsight);
    assert_eq!(c.name, "cache");
    assert_eq!(
        c.params,
        json!({"host":"r.example.test","port":6380,"db":"3","user":"acl","tls":{"mode":"required","verify":true,"server_name":"r.internal"}})
    );
    assert_eq!(
        navicat_decrypt(c.saved_password.as_deref().unwrap()).as_deref(),
        Some("pw-redis")
    );
}

#[test]
fn an_unknown_file_says_what_otto_reads() {
    let scan = parse_import_file("just some text");
    assert!(scan.connections.is_empty());
    assert!(scan.warnings[0].contains("Navicat .ncx"));
}

// --- tool parsers: SSH, Mongo URI, Redis db, TLS verify, folders -------------

#[test]
fn workbench_ssh_tunnel_is_imported() {
    let xml = WB_XML.replacen(
        r#"<value type="int" key="useSSL">0</value>"#,
        r#"<value type="int" key="useSSL">0</value><value type="string" key="sshHost">bastion.example.test:2222</value><value type="string" key="sshUserName">ops</value><value type="string" key="sshKeyFile">~/.ssh/id_rsa</value>"#,
        1,
    );
    let (conns, _) = parse_mysql_workbench(&xml);
    assert_eq!(
        conns[0].params["ssh"],
        json!({"host":"bastion.example.test","port":2222,"user":"ops","identity_file":"~/.ssh/id_rsa"})
    );
    assert!(conns[1].params.get("ssh").is_none());
}

const DG_ONE: &str = r#"<project version="4"><component name="DataSourceManagerImpl">
  <data-source source="LOCAL" name="X" uuid="u1" group="Prod/EU"><driver-ref>DRIVER</driver-ref><jdbc-url>URL</jdbc-url></data-source>
</component></project>"#;

fn datagrip_one(driver: &str, url: &str, local: &str) -> ParsedConnection {
    let xml = DG_ONE.replace("DRIVER", driver).replace("URL", url);
    let (conns, _) = parse_datagrip(&xml, &parse_datagrip_local(local));
    conns.into_iter().next().unwrap()
}

#[test]
fn datagrip_ssh_note_verify_mode_mongo_uri_redis_db_and_folder() {
    let local = |inner: &str| {
        format!(
            r#"<project><component><data-source uuid="u1"><user-name>u</user-name>{inner}</data-source></component></project>"#
        )
    };
    let ssh = datagrip_one(
        "mysql",
        "jdbc:mysql://10.0.0.5:3306/db",
        &local("<ssh-properties><enabled>true</enabled></ssh-properties>"),
    );
    assert!(ssh
        .note
        .as_deref()
        .unwrap()
        .contains("SSH tunnel not imported"));
    assert_eq!(ssh.folder.as_deref(), Some("Prod/EU"));
    let full = datagrip_one(
        "postgresql",
        "jdbc:postgresql://pg:5432/db",
        &local("<ssl-config><mode>VERIFY_FULL</mode></ssl-config>"),
    );
    assert_eq!(full.params["tls"], json!({"mode":"required","verify":true}));
    assert!(full.note.is_none());
    let req = datagrip_one(
        "postgresql",
        "jdbc:postgresql://pg:5432/db",
        &local("<ssl-config><mode>REQUIRE</mode></ssl-config>"),
    );
    assert_eq!(req.params["tls"]["verify"], json!(false));
    assert_eq!(
        req.note.as_deref(),
        Some("TLS on, certificate not verified")
    );
    // C-460: every host and option survive; the password becomes {secret}.
    let mongo = datagrip_one(
        "mongo",
        "mongodb://u:p@h1,h2/db?replicaSet=rs0&amp;authSource=admin",
        "<project/>",
    );
    assert_eq!(
        mongo.params["conn_string"],
        "mongodb://u:{secret}@h1,h2/db?replicaSet=rs0&authSource=admin"
    );
    let mongo_user = datagrip_one(
        "mongo",
        "jdbc:mongodb://h1:27017,h2:27017/db?tls=true",
        &local(""),
    );
    assert_eq!(
        mongo_user.params["conn_string"],
        "mongodb://u:{secret}@h1:27017,h2:27017/db?tls=true"
    );
    // C-461: the Redis index is a string, which is what both readers read.
    let redis = datagrip_one("redis", "jdbc:redis://r:6379/3", "<project/>");
    assert_eq!(redis.params["db"], json!("3"));
}

#[test]
fn dbeaver_unverified_tls_note_and_folder() {
    let json = r#"{"folders":{"Prod":{},"Prod/EU":{"parent":"Prod"}},"connections":{"a":{"provider":"mysql","name":"A","folder":"Prod/EU","configuration":{"host":"h","port":"3306","handlers":{"mysql_ssl":{"enabled":true}}}}}}"#;
    let (conns, _) = parse_dbeaver(json);
    assert_eq!(
        conns[0].params["tls"],
        json!({"mode":"required","verify":false})
    );
    assert_eq!(
        conns[0].note.as_deref(),
        Some("TLS on, certificate not verified")
    );
    assert_eq!(conns[0].folder.as_deref(), Some("Prod/EU"));
}

#[cfg(unix)]
#[test]
#[allow(clippy::disallowed_methods)] // sync fixture setup in a plain test
fn an_unreadable_config_is_a_warning_not_an_empty_tool() {
    use std::os::unix::fs::PermissionsExt;
    let home = std::env::temp_dir().join(format!("otto-import-unreadable-{}", std::process::id()));
    let dir = home.join("Library/Application Support/MySQL/Workbench");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("connections.xml");
    std::fs::write(&path, WB_XML).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    let scan = scan_source_in(&home, ImportSource::MysqlWorkbench);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let missing = scan_source_in(&home.join("nowhere"), ImportSource::MysqlWorkbench);
    let _ = std::fs::remove_dir_all(&home);
    assert!(scan.connections.is_empty());
    assert!(
        scan.warnings
            .iter()
            .any(|w| w.contains("could not read") && w.contains("connections.xml")),
        "{:?}",
        scan.warnings
    );
    assert!(missing.warnings.is_empty());
}

#[test]
fn imported_ports_must_be_whole_and_in_range() {
    for value in [
        json!("70000"),
        json!(22.5),
        json!("NaN"),
        json!(-1),
        json!("0"),
    ] {
        assert_eq!(json_port(Some(&value)), None);
    }
    assert_eq!(json_port(Some(&json!("65535.0"))), Some(65535));
}

#[test]
fn malformed_otto_csv_records_are_reported_alongside_valid_profiles() {
    let scan = parse_import_file(
        "record_json\n\"{\"\"kind\"\":\"\"ssh\"\",\"\"name\"\":\"\"kept\"\"}\"\ntruncated\n",
    );
    assert_eq!(scan.connections.len(), 1);
    assert_eq!(scan.connections[0].name, "kept");
    assert_eq!(scan.warnings.len(), 1);
    assert!(scan.warnings[0].contains("record 3"));
}
