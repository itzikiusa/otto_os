use super::*;
use crate::verifier::eval::CWE_MASK_SQLI;

fn analyze(src: &str) -> FileMethodAnalyses {
    analyze_python_source(src, Path::new("."), None, false).expect("parse python")
}

pub(super) fn hits(src: &str, cwe: &str) -> Vec<u64> {
    let mut lines: Vec<u64> = analyze(src)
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
fn sinks_inside_a_field_read_on_a_call_result_are_seen() {
    let src = "from flask import request\ndef h(cur):\n    n = cur.execute(\"SELECT * FROM t WHERE a='\" + request.args.get('a') + \"'\").rowcount\n";
    assert_eq!(hits(src, "CWE-89"), [3]);
}

#[test]
fn comprehensions_carry_taint_and_are_checked() {
    let src = "from flask import request\ndef h(cur):\n    ids = [x.strip() for x in request.args.getlist('id')]\n    cur.execute(\"SELECT * FROM t WHERE a IN (\" + ','.join(ids) + \")\")\n    ok = [x.strip() for x in ['a', 'b']]\n    cur.execute(\"SELECT * FROM t WHERE a IN (\" + ','.join(ok) + \")\")\n    [cur.execute(\"DELETE FROM t WHERE a='\" + x + \"'\") for x in request.args.getlist('id')]\n";
    assert_eq!(hits(src, "CWE-89"), [4, 7]);
}

#[test]
fn a_host_list_that_may_hold_an_empty_host_is_not_a_check() {
    let src = "from flask import request, redirect\nfrom urllib.parse import urlparse\n@app.route('/')\ndef f():\n    t = request.args.get('t')\n    good = ['a.com', 'b.com']\n    bad = ['', 'a.com']\n    text = 'a.com'\n    if urlparse(t).netloc in good:\n        redirect(t)\n    if urlparse(t).netloc in bad:\n        redirect(t)\n    if urlparse(t).netloc in text:\n        redirect(t)\n    if urlparse(t).netloc in [host(), 'a.com']:\n        redirect(t)\n    if urlparse(t).netloc in ('a.com', 'b.com'):\n        redirect(t)\n    if urlparse(t).netloc in ALLOWED_HOSTS:\n        redirect(t)\n";
    assert_eq!(hits(src, "CWE-601"), [12, 14, 16]);
}

#[test]
fn a_url_checked_to_have_no_scheme_or_host_is_not_a_redirect() {
    let h = |clean: &str, parse: &str, cond: &str| {
        let src = format!("from flask import request, redirect\nfrom urllib.parse import urlparse, urlsplit\n@app.route('/')\ndef f():\n    t = request.args.get('t', ''){clean}\n    p = {parse}\n    if {cond}:\n        return redirect(t)\n    return redirect('/')\n");
        hits(&src, "CWE-601").len()
    };
    let clean = ".replace(\"\\\\\", \"/\").strip()";
    let all = "t.isprintable() and not t.startswith('///') and not p.scheme and not p.netloc";
    let safe = [
            (clean, "urlparse(t)", all),
            (".replace('\\\\', '').lstrip()", "urlsplit(url=t)", "t.isprintable() and not t.startswith('//') and p.scheme == '' and p.netloc == ''"),
            (clean, "urlparse(t)", "t.isprintable() and not t.startswith(('///', 'x')) and not p.scheme and p.netloc in ['', 'a.com']"),
            (clean, "0", "t.isprintable() and not t.startswith('///') and not urlparse(t).scheme and not urlparse(t).netloc"),
        ];
    for (c, p, cond) in safe {
        assert_eq!(h(c, p, cond), 0, "{c} {p} {cond}");
    }
    let open = [
            ("", "urlparse(t)", all),
            (".strip()", "urlparse(t)", all),
            (".replace('\\\\', '/')", "urlparse(t)", all),
            (".strip().replace('\\\\', '')", "urlparse(t)", all),
            (clean, "urlparse(u)", all),
            (clean, "urlparse(t)", "not t.startswith('///') and not p.scheme and not p.netloc"),
            (clean, "urlparse(t)", "t.isprintable() and not t.startswith('///', 1) and not p.scheme and not p.netloc"),
            (clean, "urlparse(t)", "t.isprintable() and not p.scheme and not p.netloc"),
            (clean, "urlparse(t)", "t.isprintable() and not t.startswith('///') and not p.netloc"),
            (clean, "urlparse(t)", "t.isprintable() and not t.startswith('///') and not p.scheme"),
            (clean, "urlparse(t)", "t.isprintable() and not t.startswith('///') and not p.scheme and p.netloc in ['', host()]"),
            (clean, "urlparse(t)", "t.isprintable() or not t.startswith('///') or not p.scheme or not p.netloc"),
        ];
    for (c, p, cond) in open {
        assert_eq!(h(c, p, cond), 1, "{c} {p} {cond}");
    }
    // Rejecting the bad ones first is the same check; a new value needs a new check.
    let src = "from flask import request, redirect\nfrom urllib.parse import urlparse\n@app.route('/')\ndef f():\n    t = request.args.get('t', '').replace('\\\\', '/').strip()\n    p = urlparse(t)\n    if not t.isprintable() or t.startswith('///') or p.scheme != '' or p.netloc not in ['', 'a.com']:\n        return redirect('/')\n    redirect(t)\n    t = request.args.get('u')\n    return redirect(t)\n";
    assert_eq!(hits(src, "CWE-601"), [11]);
}

#[test]
fn a_host_read_from_a_constant_url_is_constant() {
    let src = "from flask import request, redirect\nfrom urllib.parse import urlparse\n@app.route('/')\ndef f():\n    t = request.args.get('t')\n    host = urlparse('https://a.com').hostname\n    if urlparse(t).netloc == host:\n        redirect(t)\n    if urlparse(t).netloc in [host, 'b.com']:\n        redirect(t)\n    mine = urlparse(request.args.get('o')).hostname\n    if urlparse(t).netloc == mine:\n        redirect(t)\n    none = urlparse('/x').hostname\n    if urlparse(t).netloc == none:\n        redirect(t)\n";
    assert_eq!(hits(src, "CWE-601"), [13, 16]);
}

#[test]
fn ldap_names_and_filters_need_their_own_escaping() {
    let src = "import ldap3\nfrom ldap3.utils.dn import escape_rdn\nfrom ldap3.utils.conv import escape_filter_chars\nfrom flask import request\n@app.route('/')\ndef f():\n    dn = 'dc={}'.format(escape_rdn(request.args['d']))\n    flt = '(user={})'.format(escape_filter_chars(request.args['u']))\n    bad = '(user={})'.format(escape_rdn(request.args['u']))\n    conn = ldap3.Connection('srv')\n    conn.search(dn, flt)\n    conn.search(dn, bad)\n    conn.search(request.args['d'], flt)\n    conn.search(search_base=dn, search_filter=flt)\n    conn.search(search_base=dn, search_filter=bad)\n";
    assert_eq!(hits(src, "CWE-90"), [12, 13, 15]);
    let src = "import ldap.dn, ldap.filter\nfrom flask import request\n@app.route('/')\ndef f():\n    dn = 'dc={}'.format(ldap.dn.escape_dn_chars(request.args['d']))\n    flt = '(user={})'.format(ldap.filter.escape_filter_chars(request.args['u']))\n    con = ldap.initialize('ldap://h')\n    con.search_s(dn, ldap.SCOPE_SUBTREE, flt)\n    con.search_s(dn, ldap.SCOPE_SUBTREE, dn)\n";
    assert_eq!(hits(src, "CWE-90"), [9]);
}

#[test]
fn more_xpath_engines_and_old_shell_calls_are_sinks() {
    let src = "import elementpath\nimport os, popen2\nfrom lxml import etree\nfrom flask import request\ndef a(root):\n    q = request.args['q']\n    elementpath.select(root, \"/a[@b='\" + q + \"']\")\n    etree.ETXPath(q)\n    elementpath.select(root, '/a')\n    os.popen3('ls ' + q)\n    popen2.popen4('ls ' + q)\n    popen2.popen4('ls')\n";
    assert_eq!(hits(src, "CWE-643"), [7, 8]);
    assert_eq!(hits(src, "CWE-78"), [10, 11]);
}

#[test]
fn cloud_and_low_level_clients_take_no_client_url() {
    let src = "from azure.keyvault.secrets import SecretClient\nfrom azure.storage.blob import ContainerClient\nfrom http.client import HTTPConnection\nfrom flask import request\ndef a(cred):\n    u = request.args['u']\n    SecretClient(vault_url=f'https://{u}', credential=cred)\n    ContainerClient.from_container_url(f'https://{u}')\n    HTTPConnection(u)\n    SecretClient(vault_url='https://a.example', credential=cred)\n    HTTPConnection('a.example', timeout=int(u))\n";
    assert_eq!(hits(src, "CWE-918"), [7, 8, 9]);
}

#[test]
fn a_page_below_the_current_one_is_no_open_redirect() {
    let src = "from flask import redirect, request\ndef a():\n    q = request.args['q']\n    redirect('wiki/%s/' % q)\n    redirect('wiki/' + q)\n    redirect('?page=' + q)\n    redirect('wiki' + q)\n    redirect('%s/wiki' % q)\n    redirect('/' + q)\n";
    assert_eq!(hits(src, "CWE-601"), [7, 8, 9]);
}

#[test]
fn an_edited_project_file_is_read_again() {
    let dir = tempfile::tempdir().unwrap();
    let src = "import os, lib\nfrom flask import request\ndef f():\n    os.system(lib.pick(request.args['a']))\n";
    let count = || {
        let found = analyze_python_source(src, dir.path(), None, false).unwrap();
        found
            .iter()
            .map(|(_, a)| a.detected_sinks.len())
            .sum::<usize>()
    };
    std::fs::write(dir.path().join("lib.py"), "def pick(x):\n    return 'a'\n").unwrap();
    assert_eq!(count(), 0);
    std::fs::write(
        dir.path().join("lib.py"),
        "def pick(x):\n    return x + 'a'\n",
    )
    .unwrap();
    assert_eq!(count(), 1);
}

#[test]
fn a_response_object_holds_only_its_body() {
    let src = "from flask import Flask, request, make_response, escape\napp = Flask(__name__)\n@app.route('/a')\ndef a():\n    r = make_response('hi ' + escape(request.args['x']))\n    r.set_cookie('c', request.args['x'])\n    return r\n@app.route('/b')\ndef b():\n    r = make_response('hi ' + request.args['x'])\n    return r\n@app.route('/c')\ndef c():\n    r = make_response('hi')\n    r.set_data(request.args['x'])\n    return r\n";
    assert_eq!(hits(src, "CWE-79"), [10, 11, 16]);
    assert_eq!(refuted_lines(src, CWE_MASK_XSS), [5, 7, 14]);
}

#[test]
fn a_rendered_template_file_is_not_known_to_be_unsafe() {
    let src = "from flask import Flask, request, make_response\napp = Flask(__name__)\ndef page(env):\n    t = env.get_template('a.html')\n    return t.render(name=request.args['x'])\n@app.route('/a')\ndef a():\n    return page(ENV)\n@app.route('/b')\ndef b():\n    t = make(request.args['x'])\n    return t.render()\n";
    // Neither call was read, so the page is not reported, but it is not called safe either.
    assert_eq!(hits(src, "CWE-79"), [0u64; 0]);
    assert!(refuted_lines(src, CWE_MASK_XSS).is_empty());
}

#[test]
fn a_sanitized_mongo_filter_has_no_operators() {
    let src = "import json\nfrom flask import request\nfrom mongoengine import Document\nfrom mongosanitizer.sanitizer import sanitize\ndef a():\n    q = sanitize(json.loads(request.args['q']))\n    return Movie.objects(__raw__=q)\ndef b():\n    q = json.loads(request.args['q'])\n    return Movie.objects(__raw__=q)\n";
    assert_eq!(hits(src, "CWE-943"), [10]);
}

#[test]
fn a_helper_that_only_normalizes_is_a_normalizer() {
    let src = "import os\nfrom flask import request\ndef norm(p):\n    return os.path.normpath(p)\ndef keep(p):\n    return p\ndef a():\n    p = norm(request.args['p'])\n    if p.startswith('files/'):\n        open(p)\ndef b():\n    p = keep(request.args['p'])\n    if p.startswith('files/'):\n        open(p)\n";
    assert_eq!(hits(src, "CWE-22"), [14]);
}

#[test]
fn a_value_without_quotes_stays_in_its_xpath_string() {
    let src = "from flask import request\nimport lxml.etree\ndef a(root):\n    x = request.args['x']\n    q = f'//a[@b=\\'{x.replace('\\'', '&apos;')}\\']'\n    root.xpath(q)\ndef b(root):\n    x = request.args['x']\n    q = f'//a[@b={x.replace('\\'', '&apos;')}]'\n    root.xpath(q)\ndef c(root):\n    x = request.args['x']\n    q = f'//a[@b=\\'{x.replace('\\'', '\\'\\'')}\\']'\n    root.xpath(q)\n";
    assert_eq!(hits(src, "CWE-643"), [10, 14]);
}

#[test]
fn setting_a_module_attribute_changes_no_local() {
    let src = "import conf.app\nimport pickle\nfrom flask import request\ndef a():\n    x = b'abc'\n    conf.app.note = 'hi'\n    pickle.loads(x)\ndef b(o):\n    o.x = request.data\n    pickle.loads(o.x)\n";
    assert_eq!(refuted_lines(src, super::super::eval::CWE_MASK_DESER), [7]);
}

#[test]
fn escaped_text_cannot_declare_xml_entities() {
    let src = "import markupsafe\nimport lxml.etree\nfrom flask import request\ndef a():\n    x = markupsafe.escape(request.args['x'])\n    lxml.etree.fromstring(x)\ndef b():\n    x = request.args['x']\n    lxml.etree.fromstring(x)\n";
    assert_eq!(hits(src, "CWE-611"), [9]);
}

fn refuted_lines(src: &str, mask: u32) -> Vec<u64> {
    let found = analyze(src);
    (1..=src.lines().count() as u64)
        .filter(|&l| {
            found.iter().any(|((s, e), _)| l >= *s && l <= *e)
                && can_refute_line(analysis_for_line(&found, l), l, mask)
        })
        .collect()
}

#[test]
fn a_missing_host_alone_does_not_clear_a_redirect() {
    let src = "from flask import request, redirect\nfrom urllib.parse import urlparse\nimport yarl\n@app.route('/a')\ndef f():\n    t = request.args.get('t', '')\n    if not urlparse(t).netloc:\n        return redirect(t, code=302)\n    return redirect('/', code=302)\n@app.route('/b')\ndef g():\n    t = request.args.get('t', '')\n    if not yarl.URL(t).is_absolute():\n        return redirect(t, code=302)\n    return redirect('/', code=302)\n@app.route('/c')\ndef k():\n    t = request.args.get('t', '')\n    if urlparse(t).netloc in ['', request.host]:\n        return redirect(t, code=302)\n    return redirect('/', code=302)\n";
    assert_eq!(hits(src, "CWE-601"), [8, 14, 20]);
}

#[test]
fn the_path_of_a_fixed_route_is_not_input() {
    let page = |route: &str, app: &str| {
        format!("from flask import Flask, request\n{app}\n@app.route({route})\ndef f():\n    p = request.path.split('/')[1]\n    open('/srv/' + p)\n")
    };
    let own = "app = Flask(__name__)";
    assert_eq!(
        hits(&page("'/a/b', methods=['POST']", own), "CWE-22"),
        [] as [u64; 0]
    );
    assert_eq!(refuted_lines(&page("'/a/b'", own), CWE_MASK_PATH), [6]);
    for (route, app) in [
        ("'/a/<b>'", own),
        ("'/a/<path:b>'", own),
        ("PREFIX + '/b'", own),
        ("'/a/b'", "app = Blueprint('x', __name__)"),
        ("'/a/b'", "app.add_url_rule('/<x>', view_func=f)"),
    ] {
        assert_eq!(hits(&page(route, app), "CWE-22"), [6], "{route} {app}");
    }
    // Another handler with an open route calls this one.
    let shared = page("'/a/b'", own) + "@app.route('/<x>')\ndef g(x):\n    return f()\n";
    assert_eq!(hits(&shared, "CWE-22"), [6]);
    // The query string is input on any route.
    let query = page("'/a/b'", own).replace("request.path", "request.full_path");
    assert_eq!(hits(&query, "CWE-22"), [6]);
}

#[test]
fn evaluating_one_plain_string_literal_runs_no_code() {
    let run = |check: &str| {
        format!("from flask import request\ndef f():\n    b = request.args.get('b')\n    if {check}:\n        return ''\n    eval(b)\n")
    };
    let whole = "not b.startswith('\\'') or not b.endswith('\\'') or '\\'' in b[1:-1]";
    assert_eq!(hits(&run(whole), "CWE-94"), [] as [u64; 0]);
    assert_eq!(refuted_lines(&run(whole), CWE_MASK_CODE), [6]);
    for check in [
        "not b.startswith('\\'') or not b.endswith('\\'')",
        "not b.startswith('\\'') or '\\'' in b[1:-1]",
        "not b.startswith('\\'') or not b.endswith('\\'') or '\"' in b[1:-1]",
        "not b.startswith('\\'') or not b.endswith('\\'') or '\\'' in b[2:-1]",
        "not b.startswith('\\'') or not c.endswith('\\'') or '\\'' in b[1:-1]",
        "not b.startswith('\\'') and not b.endswith('\\'') and '\\'' in b[1:-1]",
    ] {
        assert_eq!(hits(&run(check), "CWE-94"), [6], "{check}");
    }
}

#[test]
fn helpers_of_the_same_file_are_followed() {
    let src = "import os, html\nfrom flask import request\ndef source():\n    return request.args.get('p', '')\ndef norm(x):\n    return os.path.normpath(x)\ndef kind(x):\n    if x == 'a':\n        return 'one'\n    return 'two'\ndef clean(x):\n    return html.escape(x)\ndef run(cmd, quiet=False):\n    os.system(cmd)\n@app.route('/')\ndef f():\n    p = source()\n    open(p)\n    open(norm(p))\n    open(kind(p))\n    run('ls ' + p)\n    return clean(p)\n";
    assert_eq!(hits(src, "CWE-22"), [18, 19]);
    assert_eq!(refuted_lines(src, CWE_MASK_PATH), [20]);
    assert_eq!(hits(src, "CWE-78"), [14]);
    assert_eq!(hits(src, "CWE-79"), [] as [u64; 0]);
    // A decorated or redefined helper is not what its body says.
    let src = "from flask import request\n@wrap\ndef kind(x):\n    return 'one'\ndef two(x):\n    return 'a'\ntwo = other\ndef f():\n    p = request.args.get('p')\n    open(kind(p))\n    open(two(p))\n";
    assert_eq!(hits(src, "CWE-22"), [10, 11]);
    assert_eq!(refuted_lines(src, CWE_MASK_PATH), [] as [u64; 0]);
}

#[test]
fn helpers_of_other_project_files_are_followed() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("lib")).unwrap();
    std::fs::write(
            dir.path().join("lib/web.py"),
            "import html\nclass Wrapper:\n    def __init__(self, request):\n        self.request = request\n    def param(self, name):\n        return self.request.args.get(name)\n    def fixed(self, name):\n        return 'bar'\ndef esc(x):\n    return html.escape(x)\ndef same(x):\n    return x\n",
        )
        .unwrap();
    let src = "import lib.web\nfrom lib.web import esc, same\nfrom flask import request\n@app.route('/')\ndef f():\n    w = lib.web.Wrapper(request)\n    a = w.param('a')\n    b = w.fixed('b')\n    open(a)\n    open(b)\n    open(same(a))\n    w = other(request)\n    open(w.fixed('b'))\n    return esc(a)\n";
    let found = analyze_python_source(src, dir.path(), None, false).unwrap();
    let lines = |cwe: &str| {
        let mut l: Vec<u64> = found
            .iter()
            .flat_map(|(_, a)| &a.detected_sinks)
            .filter(|s| s.cwe == cwe)
            .map(|s| s.line)
            .collect();
        l.sort_unstable();
        l
    };
    assert_eq!(lines("CWE-22"), [9, 11, 13]);
    assert_eq!(lines("CWE-79"), [] as [u64; 0]);
    assert!(can_refute_line(
        analysis_for_line(&found, 10),
        10,
        CWE_MASK_PATH
    ));
}

#[test]
fn route_parameters_are_input() {
    let src = "from flask import Flask\nfrom fastapi import FastAPI\n@app.route('/u/<name>/<int:n>')\ndef f(name, n, other=None):\n    cur.execute(\"SELECT * FROM t WHERE a='\" + name + \"'\")\n    cur.execute('SELECT * FROM t WHERE a=' + n)\n    cur.execute('SELECT * FROM t WHERE a=' + other)\n";
    assert_eq!(hits(src, "CWE-89"), [5]);
    let src = "from fastapi import FastAPI, Depends\n@app.get('/u/{name}')\nasync def f(name: str, n: int, q: str | None = None, o: Optional[str] = None, db=Depends(get_db), body: Item = None):\n    cur.execute('SELECT ' + name)\n    cur.execute('SELECT ' + n)\n    cur.execute('SELECT ' + q)\n    cur.execute('SELECT ' + o)\n    cur.execute('SELECT ' + db)\ndef g(name: str):\n    cur.execute('SELECT ' + name)\n";
    assert_eq!(hits(src, "CWE-89"), [4, 6, 7]);
}

#[test]
fn parsed_json_in_a_mongo_filter_can_hold_operators() {
    let src = "import json\nfrom flask import request\nfrom pymongo import MongoClient\ndef f():\n    text = request.args['a']\n    doc = json.loads(text)\n    db.users.find({'name': doc})\n    db.users.find_one(filter={'name': doc})\n    db.users.find({'name': text})\n    db.users.find({'name': request.json['name']})\n    db.users.find({'name': str(doc)})\n    db.users.find({'name': {'$eq': doc}})\n    db.users.find(doc)\n    doc = 'x'\n    db.users.find({'name': doc})\n";
    assert_eq!(hits(src, "CWE-943"), [7, 8, 10, 13]);
}

#[test]
fn a_base_name_joined_last_stays_in_its_folder() {
    let src = "import os\nfrom flask import request\n@app.route('/')\ndef f():\n    t = request.args.get('t')\n    open(os.path.join('/srv/up', os.path.basename(t)))\n    n = os.path.basename(t)\n    open(os.path.join(ROOT, 'a', n))\n    open(os.path.join('/srv/up', n, 'config'))\n    open(os.path.join(t, n))\n    open(os.path.join('/srv/up', t))\n    shutil.rmtree(os.path.join('/srv/up', n))\n    os.listdir(os.path.join('/srv/up', n))\n    shutil.rmtree(os.path.join('/srv/up', t))\n";
    // A name can be `..`, which opens no file but deletes or lists the parent folder.
    let without_check = hits(&src.replace("os.path.basename(t)", "t"), "CWE-22");
    let folders: Vec<u64> = [12, 13, 14]
        .into_iter()
        .filter(|l| without_check.contains(l))
        .collect();
    assert_eq!(hits(src, "CWE-22"), [vec![9, 10, 11], folders].concat());
}

#[test]
fn a_fixed_url_prefix_is_lost_when_the_text_is_cut() {
    let src = "import requests\nfrom flask import request\nAPI = 'https://a.com/'\n@app.route('/')\ndef f():\n    t = request.args.get('t')\n    u = API + t\n    requests.get(u)\n    requests.get(u.split('/')[3])\n    requests.get(u[14:])\n    if t.startswith('https://a.com/'):\n        requests.get(t)\n    if t.startswith('https://a.com'):\n        requests.get(t)\n";
    assert_eq!(hits(src, "CWE-918"), [9, 10, 14]);
}

#[test]
fn a_resolved_path_checked_against_its_base_is_safe() {
    let src = "import pathlib\nfrom flask import request\n@app.route('/')\ndef f():\n    t = request.args.get('t')\n    base = pathlib.Path('/srv/files')\n    p = (base / t).resolve()\n    if not str(p).startswith(str(base)):\n        return 'no'\n    open(p)\n@app.route('/b')\ndef g():\n    t = request.args.get('t')\n    base = pathlib.Path('/srv/files')\n    p = base / t\n    if not str(p).startswith(str(base)):\n        return 'no'\n    open(p)\n@app.route('/c')\ndef h():\n    t = request.args.get('t')\n    p = (pathlib.Path('/srv/files') / t).resolve()\n    open(p)\n";
    assert_eq!(hits(src, "CWE-22"), [18, 23]);
    let rel = "import pathlib\nfrom flask import request\n@app.route('/')\ndef f():\n    t = request.args.get('t')\n    p = (pathlib.Path('/srv') / t).resolve()\n    if p.is_relative_to('/srv'):\n        open(p)\n    if p.is_relative_to(t):\n        open(p)\n";
    assert_eq!(hits(rel, "CWE-22"), [10]);
}

#[test]
fn config_parser_values_are_tracked_by_section_and_key() {
    let src = "import configparser, os\nfrom flask import request\n@app.route('/')\ndef f():\n    t = request.args.get('t')\n    c = configparser.ConfigParser()\n    c.add_section('s')\n    c.set('s', 'a', 'fixed')\n    c.set('s', 'b', t)\n    os.system(c.get('s', 'a'))\n    os.system(c.get('s', 'b'))\n    os.system(c.get('s', t))\n    c.read(t)\n    os.system('x' + c.get('s', 'b'))\n";
    assert_eq!(hits(src, "CWE-78"), [11, 12, 14]);
}

#[test]
fn a_match_on_a_constant_runs_one_arm() {
    let src = "import os\nfrom flask import request\n@app.route('/')\ndef f():\n    t = request.args.get('t')\n    k = 'ABC'[1]\n    match k:\n        case 'A':\n            b = t\n        case 'B':\n            b = 'bob'\n        case 'C' | 'D':\n            b = t\n        case _:\n            b = t\n    os.system(b)\n    match 'D':\n        case 'A':\n            b = 'x'\n        case 'C' | 'D':\n            b = t\n    os.system(b)\n    match t:\n        case 'A':\n            b = 'x'\n        case _:\n            b = t\n    os.system(b)\n";
    assert_eq!(hits(src, "CWE-78"), [22, 28]);
}

#[test]
fn response_header_values_are_not_markup() {
    let src = "from flask import request, make_response\n@app.route('/')\ndef f():\n    t = request.args.get('t')\n    r = make_response(('ok', {'X-A': t}))\n    r = make_response((t, {'X-A': 'a'}))\n    r = make_response(t)\n    return 'ok'\n";
    assert_eq!(hits(src, "CWE-79"), [6, 7]);
}

#[test]
fn a_value_without_parent_steps_below_a_folder_is_safe() {
    let src = "import os\nfrom flask import request\n@app.route('/')\ndef f():\n    t = request.args.get('t')\n    if '../' in t:\n        return 'no'\n    open(f'/srv/files/{t}')\n    open('/srv/files/' + t)\n    open(t)\n    open(os.path.join('/srv/files', t))\n    open(f'{t}/x')\n";
    assert_eq!(hits(src, "CWE-22"), [10, 11, 12]);
}

#[test]
fn a_partial_check_does_not_hide_a_value_passed_through_a_call() {
    let src = "import os\nfrom flask import request\n@app.route('/')\ndef f():\n    t = request.args.get('t')\n    if '..' in t:\n        return 'no'\n    u = decorate(t)\n    os.system('ls ' + u)\n";
    assert_eq!(hits(src, "CWE-78"), [9]);
}

#[test]
fn a_value_without_quotes_cannot_leave_a_quoted_xpath_string() {
    let src = "from flask import request\nimport lxml.etree\n@app.route('/')\ndef f():\n    t = request.args.get('t')\n    root = lxml.etree.parse('a.xml')\n    if '\\'' in t:\n        return 'no'\n    root.xpath(f'/a/b[@id=\\'{t}\\']')\n@app.route('/b')\ndef g():\n    t = request.args.get('t')\n    root = lxml.etree.parse('a.xml')\n    if '\\'' in t:\n        return 'no'\n    root.xpath(f'/a/b[@id={t}]')\n";
    assert_eq!(hits(src, "CWE-643"), [16]);
}

#[test]
fn a_compiled_pattern_check_clears_the_value() {
    let src = "import re, os\nfrom flask import request\nSAFE = re.compile(r'^[a-z0-9_]+$')\nOPEN = re.compile(r'[a-z]+')\n@app.route('/')\ndef f():\n    t = request.args.get('t')\n    if SAFE.match(t):\n        os.system(t)\n    if OPEN.match(t):\n        os.system(t)\n";
    assert_eq!(hits(src, "CWE-78"), [11]);
}

#[test]
fn a_fixed_host_or_checked_host_is_not_ssrf_or_redirect() {
    let src = "def h():\n    t = request.args.get('t')\n    a = 'https://api.example.com/u/' + t\n    requests.get(a)\n    b = f'https://api.example.com/u?id={t}'\n    requests.get(b)\n    requests.get('https://api.example.com/{}'.format(t))\n    requests.get('https://api.example.com/%s' % t)\n    requests.get('https://' + t + '/x')\n    requests.get('https://api.example.com' + t)\n    return redirect('https://api.example.com/' + t)\n";
    assert_eq!(hits(src, "CWE-918"), [9, 10]);
    assert_eq!(hits(src, "CWE-601"), [] as [u64; 0]);
    let guards = "def h():\n    t = request.args.get('t')\n    if urlparse(t).netloc in ('a.com', 'b.com'):\n        requests.get(t)\n    p = urlparse(t)\n    if t.isprintable() and p.netloc == 'a.com':\n        requests.get(t)\n    if t.isalnum():\n        requests.get('https://' + t)\n    if p.scheme == 'https':\n        requests.get(t)\n    if not p.netloc and not p.scheme:\n        redirect(t)\n    if p.netloc not in ALLOWED:\n        return None\n    requests.get(t)\n";
    assert_eq!(hits(guards, "CWE-918"), [11]);
    assert_eq!(hits(guards, "CWE-601"), [13]);
}

#[test]
fn match_arms_run_as_statements() {
    let src = "from flask import request\ndef h(cur):\n    a = request.args.get('a')\n    match request.method:\n        case 'GET':\n            cur.execute(\"SELECT * FROM t WHERE a='\" + a + \"'\")\n        case _:\n            cur.execute(\"SELECT 1\")\n";
    assert_eq!(hits(src, "CWE-89"), [6]);
}

fn analysis_for_line(analyses: &FileMethodAnalyses, line: u64) -> &MethodAnalysis {
    analyses
        .iter()
        .filter(|((s, e), _)| line >= *s && line <= *e)
        .min_by_key(|((s, e), _)| e.saturating_sub(*s))
        .map(|(_, a)| a)
        .expect("expected analysis covering line")
}

fn can_refute_line(a: &MethodAnalysis, line: u64, mask: u32) -> bool {
    if a.incomplete || mask == 0 {
        return false;
    }
    let mut saw = false;
    for (&(sl, sm), args) in &a.line_sink_args {
        if sl == line && (sm & mask) != 0 {
            if args.is_empty() || !args.iter().all(|v| v.is_provably_safe_for(mask)) {
                return false;
            }
            saw = true;
        }
    }
    saw
}

#[test]
fn n1_nested_def_and_class_mark_outer_incomplete() {
    let src = r#"import subprocess
def outer(request):
    cmd = ["ls"]
    def add(x):
        cmd.append(x)
    add(request.args["d"])
    subprocess.run(cmd)
"#;
    let analyses = analyze(src);
    let a = analysis_for_line(&analyses, 7);
    assert!(a.incomplete, "nested def must mark outer incomplete");
    assert!(!can_refute_line(a, 7, CWE_MASK_CMDI));

    let cls_src = r#"import subprocess
def outer_cls(request):
    cmd = ["ls"]
    class Mut:
        cmd.append(request.args["d"])
    subprocess.run(cmd)
"#;
    let cls_analyses = analyze(cls_src);
    let ca = analysis_for_line(&cls_analyses, 6);
    assert!(ca.incomplete, "nested class must mark outer incomplete");
    assert!(!can_refute_line(ca, 6, CWE_MASK_CMDI));
}

#[test]
fn n2_loop_call_args_and_non_identifier_stores_never_refute() {
    // Loop plain call receiving tracked list arg.
    let loop_src = r#"import subprocess
def loop_call(xs, add_arg):
    cmd = ["ls"]
    for f in xs:
        subprocess.run(cmd)
        add_arg(cmd, f)
"#;
    let la = analyze(loop_src);
    assert!(!can_refute_line(
        analysis_for_line(&la, 5),
        5,
        CWE_MASK_CMDI
    ));

    // Attribute alias `self.cmd = cmd`.
    let attr_src = r#"import subprocess
def attr_alias(self, request):
    cmd = ["git", "log"]
    self.cmd = cmd
    self._add(request)
    subprocess.run(cmd)
"#;
    let aa = analyze(attr_src);
    assert!(!can_refute_line(
        analysis_for_line(&aa, 6),
        6,
        CWE_MASK_CMDI
    ));

    // Container alias `o = {"a": cmd}; o["a"].append(t)`.
    let cont_src = r#"import subprocess
def container_alias(request):
    cmd = ["ls"]
    o = {"a": cmd}
    o["a"].append(request.args["d"])
    subprocess.run(cmd)
"#;
    let ca = analyze(cont_src);
    assert!(!can_refute_line(
        analysis_for_line(&ca, 6),
        6,
        CWE_MASK_CMDI
    ));

    // Subscript `+=` on dict (`d["q"] += tainted`).
    let aug_src = r#"def sub_aug(cursor, request):
    d = {"q": "a"}
    d["q"] += request.args["x"]
    cursor.execute("SELECT " + d["q"])
"#;
    let ga = analyze(aug_src);
    let g = analysis_for_line(&ga, 4);
    assert!(!can_refute_line(g, 4, CWE_MASK_SQLI));
    assert!(g
        .detected_sinks
        .iter()
        .any(|s| s.line == 4 && s.cwe == "CWE-89"));

    // Subscript write on `.split()` Clean variable (`cmd[2] = tainted`).
    let split_src = r#"import subprocess
def split_write(request):
    cmd = "ffmpeg -i X".split()
    cmd[2] = request.args["f"]
    subprocess.run(cmd)
"#;
    let sa = analyze(split_src);
    assert!(!can_refute_line(
        analysis_for_line(&sa, 5),
        5,
        CWE_MASK_CMDI
    ));

    // Plain call receiving `.split()` Clean variable (`add_args(cmd, request)`).
    let split_call_src = r#"import subprocess
def split_call(request, add_args):
    cmd = "ffmpeg -i X".split()
    add_args(cmd, request)
    subprocess.run(cmd)
"#;
    let sca = analyze(split_call_src);
    assert!(!can_refute_line(
        analysis_for_line(&sca, 5),
        5,
        CWE_MASK_CMDI
    ));
}

#[test]
fn n3_with_statement_models_exception_edge() {
    let src = r#"import contextlib
def with_suppress(cursor, request, ALLOWED):
    order = request.args.get("o")
    with contextlib.suppress(KeyError):
        order = ALLOWED[order]
    cursor.execute("SELECT * FROM t ORDER BY " + order)
"#;
    let analyses = analyze(src);
    let a = analysis_for_line(&analyses, 6);
    assert!(!can_refute_line(a, 6, CWE_MASK_SQLI));
    assert!(a
        .detected_sinks
        .iter()
        .any(|s| s.line == 6 && s.cwe == "CWE-89"));
}

#[test]
fn n4_expression_list_and_over_64_list_items() {
    let expr_list_src = r#"import subprocess
def expr_list(request):
    parts = ["ls"]
    print(1), parts.append(request.args["d"])
    subprocess.run(parts)
"#;
    let ea = analyze(expr_list_src);
    let e = analysis_for_line(&ea, 5);
    assert!(!can_refute_line(e, 5, CWE_MASK_CMDI));
    assert!(e
        .detected_sinks
        .iter()
        .any(|s| s.line == 5 && s.cwe == "CWE-78"));

    let mut big = String::from("import subprocess\ndef big_list(request):\n    xs = [");
    for _ in 0..64 {
        big.push_str("\"a\", ");
    }
    big.push_str("request.args[\"d\"]]\n    subprocess.run(xs)\n");
    let ba = analyze(&big);
    let b = analysis_for_line(&ba, 4);
    assert!(b.incomplete);
    assert!(!can_refute_line(b, 4, CWE_MASK_CMDI));
    assert!(b
        .detected_sinks
        .iter()
        .any(|s| s.line == 4 && s.cwe == "CWE-78"));
}

#[test]
fn n5_walrus_in_short_circuit_and_ternary_joins_envs() {
    let or_src = r#"def walrus_or(cursor, request):
    name = request.args["n"]
    name or (name := "anon")
    cursor.execute("SELECT * FROM t WHERE n = '" + name + "'")
"#;
    let oa = analyze(or_src);
    let o = analysis_for_line(&oa, 4);
    assert!(!can_refute_line(o, 4, CWE_MASK_SQLI));
    assert!(o
        .detected_sinks
        .iter()
        .any(|s| s.line == 4 && s.cwe == "CWE-89"));

    let tern_src = r#"def walrus_ternary(cursor, request, flag):
    name = request.args["n"]
    _ = (name := "anon") if flag else "keep"
    cursor.execute("SELECT * FROM t WHERE n = '" + name + "'")
"#;
    let ta = analyze(tern_src);
    let t = analysis_for_line(&ta, 4);
    assert!(!can_refute_line(t, 4, CWE_MASK_SQLI));
    assert!(t
        .detected_sinks
        .iter()
        .any(|s| s.line == 4 && s.cwe == "CWE-89"));
}

#[test]
fn n6_b4_module_imports_and_same_file_sanitizers_and_xml_etree() {
    // `from re import escape` MUST NOT refute XSS.
    let re_src = r#"from re import escape
from flask import request

@app.route("/x")
def view():
    return escape(request.args["x"])
"#;
    let ra = analyze(re_src);
    let r = analysis_for_line(&ra, 6);
    assert!(!can_refute_line(r, 6, CWE_MASK_XSS));
    assert!(r
        .detected_sinks
        .iter()
        .any(|s| s.line == 6 && s.cwe == "CWE-79"));

    // Same-file `def escape(s): return s` MUST NOT count as sanitizer even with `from html import escape`.
    let local_src = r#"from html import escape
from flask import request

def escape(s):
    return s

@app.route("/x")
def view():
    return escape(request.args["x"])
"#;
    let la = analyze(local_src);
    let l = analysis_for_line(&la, 9);
    assert!(!can_refute_line(l, 9, CWE_MASK_XSS));

    // Verified `from html import escape` DOES refute XSS.
    let html_src = r#"from html import escape
from flask import request

@app.route("/x")
def view():
    return escape(request.args["x"])
"#;
    let ha = analyze(html_src);
    let h = analysis_for_line(&ha, 6);
    assert!(can_refute_line(h, 6, CWE_MASK_XSS));
    assert!(h.detected_sinks.is_empty());

    // Module-level `from rest_framework.response import Response` prevents DRF XSS FP.
    let drf_src = r#"from rest_framework.decorators import api_view
from rest_framework.response import Response

@api_view(["GET"])
def drf_view(request):
    return Response({"q": request.query_params.get("q")})
"#;
    let da = analyze(drf_src);
    assert!(analysis_for_line(&da, 6).detected_sinks.is_empty());

    // Stdlib `xml.etree.ElementTree.fromstring` is NEVER XXE even when `lxml` is also imported!
    let xml_src = r#"from lxml import etree
import xml.etree.ElementTree as ET
import xml.etree.ElementTree

def parse_all(request):
    ET.fromstring(request.args["a"])
    xml.etree.ElementTree.fromstring(request.args["b"])
    etree.fromstring(request.args["c"])
"#;
    let xa = analyze(xml_src);
    let x = analysis_for_line(&xa, 8);
    assert!(!x.detected_sinks.iter().any(|s| s.line == 6 || s.line == 7));
    assert!(x
        .detected_sinks
        .iter()
        .any(|s| s.line == 8 && s.cwe == "CWE-611"));
}

#[test]
fn n7_fastapi_and_dict_returns_do_not_emit_xss() {
    let src = r#"from fastapi import FastAPI, Query
from fastapi.responses import HTMLResponse

@app.get("/dict")
def ret_dict(q: str = Query(None)):
    return {"q": q}

@app.get("/var")
def ret_dict_var(q: str = Query(None)):
    d = {"q": q}
    return d

@app.get("/str")
def ret_str(q: str = Query(None)):
    return q

@app.get("/html", response_class=HTMLResponse)
def ret_html_class(q: str = Query(None)):
    return "<b>" + q + "</b>"

@app.get("/html-resp")
def ret_html_resp(q: str = Query(None)):
    return HTMLResponse("<b>" + q + "</b>")
"#;
    let analyses = analyze(src);
    assert!(analysis_for_line(&analyses, 6).detected_sinks.is_empty());
    assert!(analysis_for_line(&analyses, 11).detected_sinks.is_empty());
    assert!(analysis_for_line(&analyses, 15).detected_sinks.is_empty());
    assert!(analysis_for_line(&analyses, 19)
        .detected_sinks
        .iter()
        .any(|s| s.line == 19 && s.cwe == "CWE-79"));
    assert!(analysis_for_line(&analyses, 23)
        .detected_sinks
        .iter()
        .any(|s| s.line == 23 && s.cwe == "CWE-79"));
}

#[test]
fn fixed_host_ssrf_variable_is_not_augmented() {
    let src = r#"import requests
def fetch_user(request):
    url = "https://api.x/users/" + request.args["id"]
    requests.get(url)
    requests.get("https://" + request.args["host"] + "/users")
"#;
    let analyses = analyze(src);
    let a = analysis_for_line(&analyses, 4);
    assert!(!a.detected_sinks.iter().any(|s| s.line == 4));
    assert!(a
        .detected_sinks
        .iter()
        .any(|s| s.line == 5 && s.cwe == "CWE-918"));
}

#[test]
fn step_budget_exhaustion_never_suppresses_python_standalone_detectors() {
    let mut src = String::from("import hashlib\nimport requests\n\ndef giant_py():\n    x = 0\n");
    for i in 0..600 {
        src.push_str(&format!("    x = x + {i} + 1\n"));
    }
    src.push_str(
        r#"    requests.get("https://api.example.com", verify=False)
    hashlib.md5(b"payload")
    return x
"#,
    );
    let analyses = analyze(&src);
    let a = &analyses[0].1;
    assert!(
        a.incomplete,
        "giant Python function should exhaust MAX_PY_STEPS"
    );
    assert!(
        a.detected_sinks
            .iter()
            .any(|s| s.rule_id == "otto.verifier.python.insecure-tls"),
        "verify=False must still fire after step budget exhaustion: {:?}",
        a.detected_sinks
    );
    assert!(
        a.detected_sinks
            .iter()
            .any(|s| s.rule_id == "otto.verifier.python.weak-hash"),
        "hashlib.md5 must still fire after step budget exhaustion: {:?}",
        a.detected_sinks
    );
}

#[test]
fn what_an_unknown_function_returns_is_not_known_to_be_markup() {
    let src = "from flask import request, session\nfrom lib import page, find\n@app.route('/')\ndef f():\n    t = request.args.get('t')\n    if a():\n        return page(t)\n    if b():\n        return '<p>' + t\n    if c():\n        return t.replace('a', 'b')\n    p = find(t)\n    session['p'] = str(p.code)\n    session['t'] = t\n    cur.execute('SELECT ' + find(t))\n    if d():\n        return json.dumps(json.loads(t))\n    open(f'{DIR}/{find(t)}')\n    return local(t)\ndef local(x):\n    return page(x)\nimport json\n";
    assert_eq!(hits(src, "CWE-79"), [9, 11, 17]);
    assert_eq!(hits(src, "CWE-501"), [14]);
    assert_eq!(hits(src, "CWE-89"), [15]);
    assert_eq!(hits(src, "CWE-22"), [18]);
    // Not reported, but no proof that the line is safe either.
    assert_eq!(
        refuted_lines(src, crate::verifier::eval::CWE_MASK_XSS),
        [0u64; 0]
    );
}

#[test]
fn a_path_from_safe_join_or_a_checking_helper_is_safe() {
    let src = "import os\nfrom pathlib import Path\nfrom fastapi import APIRouter\nfrom werkzeug.utils import safe_join\nrouter = APIRouter()\n@controller(router)\nclass A:\n    def _path(self, name: str) -> Path:\n        base = dirs().BACKUP\n        p = (base / name).resolve()\n        if not p.is_relative_to(base.resolve()):\n            raise HTTPException(400)\n        return p\n    def _plain(self, name: str) -> Path:\n        return (dirs().BACKUP / name).resolve()\n    @router.get('/{name:path}')\n    def one(self, name: str):\n        p = self._path(name)\n        open(p)\n        q = self._plain(name)\n        open(q)\n    @router.get('/x/{name:path}')\n    def two(self, name: str):\n        for p in (safe_join('/srv', t, name) for t in (name, 'b')):\n            open(p)\n        for p in (os.path.join('/srv', name) for t in (1, 2)):\n            open(p)\n";
    assert_eq!(hits(src, "CWE-22"), [21, 27]);
}

#[test]
fn the_last_part_of_a_path_is_one_name() {
    let src = "from pathlib import Path\nfrom flask import request\ndef f():\n    t = request.args.get('t')\n    n = Path(t).name\n    open(BASE / n)\n    s = Path(t).stem\n    open(BASE / f'{s}.zip')\n    open(BASE / Path(t).parent)\n    open(BASE / other(t).name)\n    p = Path(t)\n    open(BASE.joinpath(p.name))\n";
    assert_eq!(hits(src, "CWE-22"), [9, 10]);
}

#[test]
fn a_check_that_a_path_is_inside_a_folder_clears_it() {
    let src = "from flask import request\ndef f():\n    t = request.args.get('t')\n    if is_within_directory(BASE, t):\n        open(t)\n    if is_outside_directory(BASE, t):\n        open(t)\n    open(t)\n";
    assert_eq!(hits(src, "CWE-22"), [7, 8]);
}

#[test]
fn what_skips_a_round_of_the_loop_is_not_there_after_the_check() {
    let src = "import re\nfrom flask import request\ndef h():\n    for p in request.args.getlist('p'):\n        if not re.fullmatch(r'[a-z]+', p):\n            continue\n        open('/d/' + p)\n    last = 'a'\n    for p in request.args.getlist('p'):\n        if not re.fullmatch(r'[a-z]+', p):\n            last = p\n            break\n    open('/d/' + last)\n    for p in request.args.getlist('p'):\n        if not re.fullmatch(r'[a-z]+', p):\n            print(p)\n        open('/d/' + p)\n";
    assert_eq!(hits(src, "CWE-22"), [13, 17]);
}

#[test]
fn session_cookies_readable_by_scripts() {
    let src = r#"SESSION_COOKIE = "app_session"

def login(response, token, theme, value):
    response.set_cookie(SESSION_COOKIE, value, httponly=False, secure=True)
    response.set_cookie("id", token, max_age=60, httponly=False)
    response.set_cookie(key="auth", value=value, httponly=False)
    response.set_cookie("session", token, httponly=True)
    response.set_cookie("session", token)
    response.set_cookie("session", token, httponly=flag)
    response.set_cookie("csrf_token", token, httponly=False)
    response.set_cookie("theme", theme, httponly=False)
    response.set_cookie("lang", value, httponly=False)
    response.set_cookie("session", "", httponly=False)
    response.set_cookie("session", token, max_age=0, httponly=False)
"#;
    assert_eq!(hits(src, "CWE-1004"), [4, 5, 6]);
}

#[test]
fn session_cookie_setting_turned_off() {
    let src = r#"SESSION_COOKIE_HTTPONLY = False
CSRF_COOKIE_HTTPONLY = False

class Config:
    SESSION_COOKIE_HTTPONLY = False

class TestConfig:
    SESSION_COOKIE_HTTPONLY = False

app.config["SESSION_COOKIE_HTTPONLY"] = False
app.config.update(SESSION_COOKIE_HTTPONLY=False)
if DEBUG:
    SESSION_COOKIE_HTTPONLY = False
"#;
    assert_eq!(hits(src, "CWE-1004"), [1, 5, 10, 11]);
}

#[test]
fn session_cookie_setting_that_is_on_or_undecided() {
    for src in [
        "SESSION_COOKIE_HTTPONLY = True\n",
        "CSRF_COOKIE_HTTPONLY = False\n",
        "SESSION_COOKIE_HTTPONLY = env.bool('HTTPONLY')\n",
        "SESSION_COOKIE_HTTPONLY = False\nif PROD:\n    SESSION_COOKIE_HTTPONLY = True\n",
    ] {
        assert_eq!(hits(src, "CWE-1004"), [0u64; 0], "{src}");
    }
}

#[test]
fn session_cookies_in_functions_too_long_to_follow() {
    let mut src = String::from("def giant(response, token):\n    x = 0\n");
    for i in 0..600 {
        src.push_str(&format!("    x = x + {i} + 1\n"));
    }
    src.push_str("    response.set_cookie('session', token, httponly=False)\n");
    src.push_str("    response.set_cookie('session', token, httponly=True)\n");
    assert_eq!(hits(&src, "CWE-1004"), [603]);
}

#[test]
fn local_request_shadowing_and_fixed_argv_varargs_helpers() {
    let safe_src = r#"import os, subprocess

def call(*command, env=None):
    return subprocess.run(command, capture_output=True, text=True, env=env)

def make_certificates(folder):
    ca, key, request, cert = (os.path.join(folder, n) for n in ("ca.pem", "key.pem", "req.csr", "cert.pem"))
    call("openssl", "req", "-new", "-keyout", key, "-out", request)

def safe_varargs_with_tainted_arg():
    arg = request.args["arg"]
    call("openssl", "x509", "-in", arg)
"#;
    assert_eq!(hits(safe_src, "CWE-78"), Vec::<u64>::new());

    let unsafe_src = r#"import subprocess

def call(*command):
    return subprocess.run(command, capture_output=True)

def shell_varargs():
    arg = request.args["arg"]
    call("sh", "-c", arg)

def tainted_prog_varargs():
    prog = request.args["prog"]
    call(prog, "--version")

def docker_varargs():
    arg = request.args["arg"]
    call("docker", "run", arg)

def shell_true_varargs():
    arg = request.args["arg"]
    subprocess.run(["openssl", "x509", "-in", arg], shell=True)
"#;
    let lines = hits(unsafe_src, "CWE-78");
    assert!(
        lines.contains(&4),
        "shell/tainted/docker varargs must flag line 4: {lines:?}"
    );
    assert!(
        lines.contains(&20),
        "shell=True must flag line 20: {lines:?}"
    );
}
