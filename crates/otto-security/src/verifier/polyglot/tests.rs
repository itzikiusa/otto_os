use super::*;
use crate::verifier::eval::{CWE_MASK_CMDI, CWE_MASK_SQLI, CWE_MASK_XSS};

fn analyze_single(lang: PolyLang, src: &str) -> MethodAnalysis {
    let analyses = analyze_poly_source(lang, src, None, false).expect("parse poly");
    analyses
        .into_iter()
        .next()
        .expect("at least one function analysis")
        .1
}

fn line_all_safe(analysis: &MethodAnalysis, line: u64, mask: u32) -> bool {
    if analysis.incomplete {
        return false;
    }
    let Some(vals) = analysis.line_sink_args.get(&(line, mask)) else {
        return false;
    };
    !vals.is_empty() && vals.iter().all(|v| v.is_provably_safe_for(mask))
}

/// 1-based lines with a detected sink for `cwe`, over every function in `src`.
fn hits(lang: PolyLang, src: &str, cwe: &str) -> Vec<u64> {
    let mut lines: Vec<u64> = analyze_poly_source(lang, src, None, false)
        .expect("parse poly")
        .iter()
        .flat_map(|(_, a)| &a.detected_sinks)
        .filter(|s| s.cwe == cwe)
        .map(|s| s.line)
        .collect();
    lines.sort_unstable();
    lines.dedup();
    lines
}

/// 1-based lines whose every recorded sink argument is safe for `mask`, as the refuter reads
/// them: from the smallest function around the line.
fn safe_lines(lang: PolyLang, src: &str, mask: u32) -> Vec<u64> {
    let all = analyze_poly_source(lang, src, None, false).expect("parse poly");
    (1..=src.lines().count() as u64)
        .filter(|line| {
            all.iter()
                .filter(|((start, end), _)| start <= line && line <= end)
                .min_by_key(|((start, end), _)| end - start)
                .is_some_and(|(_, a)| line_all_safe(a, *line, mask))
        })
        .collect()
}

#[test]
fn go_escaped_text_in_a_response_is_safe() {
    let go = r#"package main
func encode(s string) ([]byte, error) {
	return json.Marshal(s)
}
func decode(s string) ([]byte, error) {
	return base64.Decode(s)
}
func a(w http.ResponseWriter, r *http.Request) {
	t := r.FormValue("t")
	fmt.Fprintf(w, "<b>%s</b>", html.EscapeString(t))
	fmt.Fprintf(w, "<b>%s</b>", t)
	safe, _ := encode(t)
	w.Write(safe)
	raw, _ := decode(t)
	w.Write(raw)
	u, _ := json.Marshal(User{t})
	w.Write(u)
	v := template.HTML("<b>" + template.HTMLEscapeString(t) + "</b>")
	list := []string{t, "x"}
	w.Write([]byte(strings.Join(list, " ")))
}
"#;
    assert_eq!(safe_lines(PolyLang::Go, go, CWE_MASK_XSS), [10, 13, 17, 18]);
    assert_eq!(hits(PolyLang::Go, go, "CWE-79"), [11, 15, 20]);
}

#[test]
fn js_input_keeps_its_way_through_spreads_filters_and_koa_params() {
    let js = r#"
const route = require('koa-route');
app.get('/a', (req, res) => {
  fs.readFileSync(path.join('base', ...req.query.x.split('/')));
  fs.readFileSync(path.join('base', ...parts));
  const key = req.param('key');
  new RegExp(key.split(".").filter(x => x).join("-"));
});
app.use(route.get('/b/:name', (context, name) => {
  db.query("SELECT * FROM t WHERE name = '" + name + "'");
  db.query("SELECT * FROM t WHERE name = ?", [name]);
}));
module.exports = {
  inputs: { filename: { type: 'string' } },
  async fn(inputs, exits) {
    return exits.success(fs.readFileSync(path.join('/srv', inputs.filename)));
  }
};
function plain(inputs) { return fs.readFileSync(path.join('/srv', inputs.filename)); }
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-22"), [4, 16]);
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-1333"), [7]);
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-89"), [10]);
}

#[test]
fn folder_checks_need_a_separator() {
    let js = r#"
async function a(opts, entry) {
  opts.path = path.resolve(opts.path);
  const p = path.join(opts.path, entry.path);
  if (p.indexOf(opts.path) != 0) { return; }
  fs.createWriteStream(p);
}
function b(root, name) {
  const p = path.join(root, name);
  if (!p.startsWith(root + path.sep)) { return; }
}
function c(root, name) {
  const base = path.resolve(root) + path.sep;
  const p = path.join(root, name);
  if (!p.startsWith(base)) { return; }
}
function d(root, name) {
  const p = path.join(root, name);
  if (p.startsWith(other)) { return; }
}
const ROOT = '/var/www/';
function e(name) {
  const p = path.resolve(ROOT, name);
  if (!p.startsWith(ROOT)) { return; }
}
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-22"), [5]);
    let go = r#"package main
func a(dest, name string) error {
	target := filepath.Clean(filepath.Join(dest, name))
	clean := filepath.Clean(dest)
	if !strings.HasPrefix(target, clean) {
		return errBad
	}
	return write(target)
}
func b(dest, name string) error {
	target := filepath.Join(dest, name)
	clean := filepath.Clean(dest) + string(os.PathSeparator)
	if !strings.HasPrefix(target, clean) {
		return errBad
	}
	return write(target)
}
func c(dest, name string) error {
	target := filepath.Join(dest, name)
	if target != dest && !strings.HasPrefix(target, dest+"/") {
		return errBad
	}
	return write(target)
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-22"), [5]);
}

#[test]
fn rust_archive_names_are_checked_before_the_join() {
    let rs = r#"
fn open(src: File, dest: PathBuf) -> Result<(), Error> {
    let mut seven = ArchiveReader::new(src)?;
    seven.for_each_entries(|entry, reader| {
        let path = dest.join(entry.name());
        save(entry, reader, &path)
    })
}
fn checked(src: File, dest: PathBuf) -> Result<(), Error> {
    let mut seven = ArchiveReader::new(src)?;
    seven.for_each_entries(|entry, reader| {
        if Path::new(entry.name()).components().any(|c| c == Component::ParentDir) { return Err(Error::Bad); }
        let path = dest.join(entry.name());
        save(entry, reader, &path)
    })
}
fn copy(src: &Path, dest: &Path) -> Result<(), Error> {
    for entry in list(src)? {
        let path = dest.join(entry.name());
        save(entry, &path)?;
    }
    Ok(())
}
"#;
    assert_eq!(hits(PolyLang::Rust, rs, "CWE-22"), [5]);
}

#[test]
fn js_mcp_tool_arguments_are_input() {
    let js = r#"
register_tool('tail', { inputSchema: { file: z.string() } }, async ({ file, lines = 10 }) => {
  const ssh = await connect();
  await ssh.execCommand(`tail "${file}"`);
  await ssh.execCommand(`tail ${shellEscape(file)}`);
});
server.registerTool('tail', { inputSchema: { file: z.string() } }, async ({ file, lines = 10 }) => {
  const ssh = await connect();
  await ssh.execCommand(`tail "${file}"`);
  await ssh.execCommand(buildTailCommand(file, lines));
});
server.registerPrompt('tail', { title: 'Tail' }, async ({ file }) => {
  await ssh.execCommand(`tail "${file}"`);
});
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-78"), [4, 9]);
}

#[test]
fn js_values_keep_their_way_into_queries_and_patterns() {
    let js = r#"
const route = require('koa-route');
const Koa = require('koa');
const mysql = require('mysql2');
const app = new Koa();
const xss = require('xss');
const connection = mysql.createConnection({ host: 'localhost' });
app.use(route.get('/test1/:name', (context, param1) => {
    param1 = xss(param1)
    connection.query(
        `SELECT * FROM \`table\` WHERE \`name\` =` + param1,
    );
}));
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-89"), [10]);
    let js = r#"
app.get('/findKey', function(req, res) {
  var key = req.param("key");
  use(key);
  new RegExp(key.split(".").filter(x => x).join("-"));
});
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-1333"), [5]);
}

#[test]
fn go_mcp_tool_arguments_are_input() {
    let go = r#"package main
func run(ctx context.Context, request mcp.CallToolRequest) (*mcp.CallToolResult, error) {
	command, err := request.RequireString("command")
	if err != nil {
		return nil, err
	}
	return out(exec.CommandContext(ctx, "bash", "-c", command).Output())
}
func other(ctx context.Context, request config.Request) error {
	command, err := request.RequireString("command")
	if err != nil {
		return err
	}
	return exec.CommandContext(ctx, "bash", "-c", command).Run()
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-78"), [7]);
}

#[test]
fn js_nested_loops_need_two_readings_to_backtrack() {
    let js = r#"
export function modifiers(s) { return /^(?:public\s+|static\s+)*class\s+(\w+)/.exec(s); }
export function dotted(s) { return /^\w+(?:\.\w+)*$/.test(s); }
export function words(s) { return /^(?:\w+\s*)*$/.test(s); }
export function letters(s) { return new RegExp("^([a-z]+)+$").test(s); }
export function named(s, k) { return new RegExp(`^${k}=(\\w+\\s*)+$`).test(s); }
export function either(s, a, b) { return new RegExp(`^(?:${a}|${b}|\\d)+$`).test(s); }
export function first(s) { return /(\w+\s*)+/.test(s); }
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-1333"), [4, 5, 6]);
}

#[test]
fn js_copying_into_a_new_object_is_no_prototype_pollution() {
    let js = r#"
export function copy(value) {
  const out = {};
  for (const [k, v] of Object.entries(value)) {
    out[k] = typeof v === 'object' ? copy(v) : v;
  }
  return out;
}
export function twice(value) {
  let out = '';
  if (typeof value === 'string') { out = value.trim(); return out; }
  const copy = { ...value };
  for (const k of Object.keys(value)) { copy[k] = twice(value[k]); }
  return copy;
}
export function mergeInto(out, value) {
  for (const k in value) {
    if (typeof value[k] === 'object') { mergeInto(out[k], value[k]); continue; }
    out[k] = value[k];
  }
}
export function mergeNew(value) {
  const out = {};
  for (const k in value) {
    if (typeof value[k] === 'object') { mergeInto(out[k], value[k]); continue; }
    out[k] = value[k];
  }
  return out;
}
export function shared(value) {
  let out = {};
  out = defaults;
  for (const k in value) {
    if (typeof value[k] === 'object') { shared(value[k]); }
    out[k] = value[k];
  }
}
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-1321"), [19, 26]);
}

#[test]
fn keys_split_from_a_parameter_can_name_the_prototype() {
    let app = |object: &str, check: &str, keys: &str| {
        let js = format!(
            "export function build(filter) {{\n  const found = {object};\n  filter.split(',').forEach(item => {{\n    const [key, sub] = {keys};\n{check}\n    found[key][sub.trim()] = true;\n  }});\n  return found;\n}}\n"
        );
        hits(PolyLang::JavaScript, &js, "CWE-1321")
    };
    let split = "item.split('.')";
    assert_eq!(app("{}", "", split), [6]);
    assert!(app("Object.create(null)", "", split).is_empty());
    assert!(app("{}", "    if (key === '__proto__') return;", split).is_empty());
    assert!(app("{}", "    if (!FIELDS.includes(key)) return;", split).is_empty());
    assert!(app("{}", "", "item.split('.').map(Number)").is_empty());
}

#[test]
fn js_another_prototype_for_one_object_changes_no_other() {
    let js = r#"
const row = {};
row.__proto__ = model;
Child.prototype.__proto__ = Parent.prototype;
app.post('/x', (req, res) => {
  row.__proto__ = shared;
  row.__proto__ = req.body;
  row.__proto__.admin = true;
});
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-1321"), [7, 8]);
}

#[test]
fn js_only_a_write_through_a_chosen_key_reaches_the_prototype() {
    let js = r#"
export function flat(target, source) {
  for (const k in source) {
    if (typeof source[k] === 'object') target[k] = JSON.stringify(source[k]);
  }
}
export function mergeCopy(target, source) {
  const out = { ...target };
  for (const k of Object.keys(source)) {
    if (typeof source[k] === 'object') out[k] = mergeCopy(out[k] || {}, source[k]);
    else out[k] = source[k];
  }
  return out;
}
export function expand(target, source) {
  for (const k of Object.keys(source)) {
    const old = target[k];
    if (typeof old === 'object') expand(old, source[k]);
    else target[k] = source[k];
  }
}
export function onto(target, source) {
  for (const k of Object.keys(source)) {
    if (typeof source[k] === 'object') Object.assign(target[k], source[k]);
    else target[k] = source[k];
  }
}
export function mark(target, source) {
  for (const k of Object.keys(source)) {
    target[k] = Object.assign(target[k], { seen: true });
  }
}
export function filters(list) {
  const out = {};
  for (const item of list) {
    const [key, sub] = item.split('.');
    if (sub) out[key][sub] = true;
  }
  return out;
}
app.post('/sell', (req, res) => {
  user.items[req.params.type][req.params.key] -= 1;
  user.items[req.params.type][req.params.key] = 1;
});
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-1321"), [19, 25, 37, 43]);
}

#[test]
fn rust_transmute_between_lifetimes_keeps_the_type() {
    let rs = r#"
fn longer<'a>(v: &Page<'a>) -> &Page<'static> {
    unsafe { std::mem::transmute::<&Page<'a>, &Page<'static>>(v) }
}
fn other<'a>(v: &Page<'a>) -> &Book<'static> {
    unsafe { std::mem::transmute::<&Page<'a>, &Book<'static>>(v) }
}
fn kind(raw: u16) -> Kind {
    unsafe { std::mem::transmute::<u16, Kind>(raw) }
}
"#;
    assert_eq!(hits(PolyLang::Rust, rs, "CWE-119"), [6, 9]);
}

#[test]
fn go_escapers_are_known_under_a_renamed_import() {
    let go = r#"package main
import (
	"net/http"
	page "html"
	dir "github.com/go-ldap/ldap/v3"
	mine "example.com/shop/text"
)
func a(w http.ResponseWriter, r *http.Request) {
	t := r.FormValue("t")
	fmt.Fprintf(w, "<b>%s</b>", page.EscapeString(t))
	fmt.Fprintf(w, "<b>%s</b>", mine.EscapeString(t))
	dir.NewSearchRequest("dc=x", 0, 0, 0, 0, false, "(uid="+dir.EscapeFilter(t)+")", nil, nil)
	dir.NewSearchRequest("dc=x", 0, 0, 0, 0, false, "(uid="+mine.EscapeFilter(t)+")", nil, nil)
}
"#;
    // The body of `mine.EscapeString` is not seen: neither reported as a page nor called safe.
    assert_eq!(hits(PolyLang::Go, go, "CWE-79"), [0u64; 0]);
    assert!(!safe_lines(PolyLang::Go, go, CWE_MASK_XSS).contains(&11));
    assert_eq!(hits(PolyLang::Go, go, "CWE-90"), [13]);
}

#[test]
fn go_numbers_in_a_format_are_safe() {
    let go = r#"package main
type Req struct {
	Id   int
	Name string
}
func a(db *sql.DB, r *http.Request) {
	var in Req
	json.NewDecoder(r.Body).Decode(&in)
	q := fmt.Sprintf("SELECT a FROM b WHERE c='%d'", in.Id)
	db.Query(q)
	p := fmt.Sprintf("SELECT a FROM b WHERE c='%s'", in.Name)
	db.Query(p)
	m := map[string]interface{}{}
	json.NewDecoder(r.Body).Decode(&m)
	o := fmt.Sprintf("SELECT a FROM b WHERE c='%d'", m["id"])
	db.Query(o)
	n := fmt.Sprintf("SELECT a FROM b WHERE c=%d", r.ContentLength)
	db.Query(n)
}
func b(db *sql.DB, r *http.Request) {
	var in Req
	hold(&in)
	db.Query(fmt.Sprintf("SELECT %d", in.Id))
}
"#;
    assert_eq!(safe_lines(PolyLang::Go, go, CWE_MASK_SQLI), [9, 10, 17, 18]);
    assert_eq!(hits(PolyLang::Go, go, "CWE-89"), [12, 16]);
}

#[test]
fn go_scanned_columns_compared_with_a_constant_are_safe() {
    let go = r#"package main
func a(w http.ResponseWriter, r *http.Request) {
	rows, _ := db.Query("SELECT id, name FROM u")
	var id int64
	var name string
	rows.Scan(&id, &name)
	if name == "Sam" {
		io.WriteString(w, name)
	}
	io.WriteString(w, name)
}
"#;
    assert_eq!(safe_lines(PolyLang::Go, go, CWE_MASK_XSS), [8]);
}

#[test]
fn go_upload_names_are_single_files() {
    let go = r#"package main
func a(w http.ResponseWriter, r *http.Request) {
	form := r.MultipartForm
	files, ok := form.File["f"]
	os.ReadFile(files[0].Filename)
	os.RemoveAll(files[0].Filename)
	for _, fh := range r.MultipartForm.File["g"] {
		os.Create(fh.Filename)
	}
	reader, _ := r.MultipartReader()
	part, _ := reader.NextPart()
	os.ReadFile(part.FileName())
	var in Upload
	json.NewDecoder(r.Body).Decode(&in)
	os.ReadFile(in.Filename)
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-22"), [6, 15]);
}

#[test]
fn go_mux_cleans_paths_unless_told_not_to() {
    let go = |setup: &str| {
        format!("package main\nfunc h(w http.ResponseWriter, r *http.Request) {{\n\tid := mux.Vars(r)[\"id\"]\n\tos.Open(filepath.Join(\"/srv\", id))\n}}\nfunc main() {{\n\trouter := mux.NewRouter()\n\t{setup}\n}}\n")
    };
    for ok in ["", "router.SkipClean(false)"] {
        assert_eq!(
            hits(PolyLang::Go, &go(ok), "CWE-22"),
            [] as [u64; 0],
            "{ok}"
        );
    }
    for bad in [
        "router.SkipClean(true)",
        "router.SkipClean(raw)",
        "router.SkipClean(false); router.SkipClean(true)",
    ] {
        assert_eq!(hits(PolyLang::Go, &go(bad), "CWE-22"), [4], "{bad}");
    }
}

#[test]
fn go_plain_text_first_writes_are_not_html() {
    let go = |body: &str| {
        format!("package main\nfunc main() {{\n\thttp.HandleFunc(\"/e\", func(w http.ResponseWriter, r *http.Request) {{\n\t\tdata := r.FormValue(\"d\")\n\t\t{body}\n\t}})\n}}\n")
    };
    for ok in [
        r#"fmt.Fprintf(w, "Hello: %s", data)"#,
        r#"fmt.Fprintf(w, "\nEchoed:\n%s", data)"#,
        r#"io.WriteString(w, "Hello " + data)"#,
        r#"w.WriteHeader(200); fmt.Fprint(w, "Hello ", data)"#,
    ] {
        let src = go(ok);
        assert_eq!(hits(PolyLang::Go, &src, "CWE-79"), [] as [u64; 0], "{ok}");
    }
    for bad in [
        r#"fmt.Fprintf(w, "%s", data)"#,
        r#"fmt.Fprintf(w, "\t<html>%s", data)"#,
        r#"fmt.Fprintf(w, "\n  %s", data)"#,
        r#"w.Header().Set("Content-Type", "text/html"); fmt.Fprintf(w, "Hello %s", data)"#,
        r#"fmt.Fprint(w, head); fmt.Fprintf(w, "Hello %s", data)"#,
        r#"page(w); fmt.Fprintf(w, "Hello %s", data)"#,
        r#"for { fmt.Fprintf(w, "Hello %s", data) }"#,
    ] {
        let src = go(bad);
        assert_eq!(hits(PolyLang::Go, &src, "CWE-79"), [5], "{bad}");
    }
    // A helper that continues a page someone else started.
    let part = "package main\nfunc row(w http.ResponseWriter, r *http.Request) {\n\tfmt.Fprintf(w, \"Name: %s\", r.FormValue(\"n\"))\n}\nfunc page(w http.ResponseWriter, r *http.Request) {\n\tio.WriteString(w, \"<html>\")\n\trow(w, r)\n}\n";
    assert_eq!(hits(PolyLang::Go, part, "CWE-79"), [3]);
}

#[test]
fn go_redirects_to_the_same_host_stay_there() {
    let go = r#"package main
func h(w http.ResponseWriter, r *http.Request) {
	http.Redirect(w, r, "https://"+host+r.URL.RequestURI(), 302)
	http.Redirect(w, r, "https://"+r.Host+r.URL.Path, 302)
	http.Redirect(w, r, "https://"+r.URL.RequestURI(), 302)
	http.Redirect(w, r, "https://"+r.FormValue("h")+r.URL.RequestURI(), 302)
	http.Redirect(w, r, "https://"+host+r.FormValue("p"), 302)
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-601"), [5, 6, 7]);
    assert_eq!(safe_lines(PolyLang::Go, go, CWE_MASK_REDIRECT), [3, 4]);
}

#[test]
fn go_argument_lists_carry_input_to_programs() {
    let go = r#"package main
func h(w http.ResponseWriter, r *http.Request) {
	t := r.FormValue("t")
	a := []string{"--", t}
	exec.Command("git", a...)
	exec.Command("sudo", a...)
	b := []string{}
	b = append(b, t, "--")
	exec.Command("git", b...)
	c := []string{"--"}
	c = append(c, "x")
	c = append(c, t)
	exec.Command("git", c...)
	d := [1]string{t}
	exec.Command("git", d[:]...)
	exec.Command("git", a[:]...)
	exec.Command("git", "log", "--", t)
	exec.Command("git", "log", t, "--")
	exec.Command("bash", c...)
	e := []string{t}
	e = append(e, "--")
	exec.Command("git", e...)
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-78"), [6, 9, 15, 18, 19, 22]);
}

#[test]
fn go_struct_fields_keep_their_own_values() {
    let go = r#"package main
func h(w http.ResponseWriter, r *http.Request) {
	q := Query{Table: "users", Name: r.FormValue("n")}
	db.Query("SELECT * FROM " + q.Table)
	db.Query("SELECT * FROM " + q.Name)
	q.Table = r.FormValue("t")
	db.Query("SELECT * FROM " + q.Table)
	q = Query{}
	db.Query("SELECT * FROM " + q.Table)
	p := &Query{}
	(*p).Name = r.FormValue("n")
	db.Query("SELECT * FROM " + p.Name)
	_, up, _ := r.FormFile("f")
	db.Query("SELECT * FROM " + up.Filename)
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-89"), [5, 7, 12, 14]);
}

#[test]
fn go_more_xpath_websocket_and_location_sinks() {
    let go = r#"package main
import (
	nhooyr "nhooyr.io/websocket"
	gob "github.com/gobwas/ws"
	kxpath "github.com/jbowtie/gokogiri/xpath"
)
func h(w http.ResponseWriter, r *http.Request) {
	t := r.FormValue("t")
	q := "//u[@n='" + t + "']"
	xpath.Select(nav, q)
	jsonquery.Find(doc, q)
	xmlquery.FindEach(doc, q, nil)
	goxpath.MustParse(q)
	e := kxpath.Compile(q)
	node.EvalXPath(q, nil); node.EvalXPath("//u", e)
	jsonquery.Find(doc, "//u")
	index.Search(q)
	node.EvalXPath(e, nil)
}
func s(w http.ResponseWriter, r *http.Request) {
	u := r.FormValue("u")
	websocket.Dial(u, "", "http://localhost/")
	nhooyr.Dial(context.TODO(), u, nil)
	gob.Dial(ctx, u)
	websocket.Dial("ws://a.com/", u, u)
	w.Header().Set("Location", u)
	w.Header().Set("Location", "/x"+u)
	w.Header().Set("Location", "/"+u)
	w.Header().Set("X-Id", u)
	w.WriteHeader(302)
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-643"), [10, 11, 12, 13, 14, 15]);
    assert_eq!(hits(PolyLang::Go, go, "CWE-918"), [22, 23, 24]);
    assert_eq!(hits(PolyLang::Go, go, "CWE-601"), [26, 28]);
}

#[test]
fn go_archive_entry_names_are_input() {
    let go = r#"package main
func unzip(name string) {
	r, _ := zip.OpenReader(name)
	for _, f := range r.File {
		p := filepath.Join("/tmp/x", f.Name)
		os.Create(p)
	}
}
func checked(name string) {
	r, _ := zip.OpenReader(name)
	for _, f := range r.File {
		p := filepath.Join("/tmp/x", f.Name)
		if !inside("/tmp/x", p) {
			return
		}
		os.Create(p)
	}
}
func untar(f io.Reader) {
	r := tar.NewReader(f)
	h, _ := r.Next()
	if err := os.Symlink(h.Linkname, h.Name); err != nil {
		return
	}
}
func list(d Dir) {
	for _, f := range d.File {
		os.Create(f.Name)
	}
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-22"), [6, 22]);
}

#[test]
fn go_links_from_an_archive_need_a_check_of_their_target() {
    let go = r#"package main
var (
	symlink = os.Symlink
)
func x(f io.Reader, dir string) error {
	r := tar.NewReader(f)
	for {
		hdr, err := r.Next()
		if err != nil {
			return err
		}
		cleaned, err := safeJoin(dir, hdr.Name)
		if err != nil {
			return err
		}
		// before
		if err := symlink(hdr.Linkname, cleaned); err != nil {
			return err
		}
		src, err := safeJoin(dir, hdr.Linkname)
	}
}
"#;
    let found = |from: &str, to: &str| {
        assert!(go.contains(from), "{from}");
        hits(PolyLang::Go, &go.replace(from, to), "CWE-22")
    };
    // The name is checked, and the target too late.
    assert_eq!(found("// before", ""), [17]);
    assert_eq!(found("symlink(hdr", "os.Symlink(hdr"), [17]);
    for (from, to) in [
        (
            "// before",
            "if _, err := safeJoin(dir, hdr.Linkname); err != nil { return err }",
        ),
        (
            "// before",
            "if err := checkEntry(dir, hdr); err != nil { return err }",
        ),
        ("// before", "real, err := filepath.EvalSymlinks(dir)"),
        ("symlink(hdr", "root.Symlink(hdr"),
        // Not a function of the library, or another one of that name.
        ("= os.Symlink", "= noLinks"),
        (
            "r := tar",
            "symlink := func(a, b string) error { return nil }; r := tar",
        ),
    ] {
        assert_eq!(found(from, to), [0u64; 0], "{to}");
    }
}

#[test]
fn go_certificate_checks_turned_off_by_an_assignment() {
    let go = r#"package vault
import "crypto/tls"
func setUp(config *tls.Config, insecure bool) {
	if insecure {
		config.InsecureSkipVerify = true
	}
	config.InsecureSkipVerify = false
	config.InsecureSkipVerify = insecure
}
func pinned(config *tls.Config) {
	config.InsecureSkipVerify = true
	config.VerifyConnection = checkPin
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-295"), [5]);
    let double = go.replace("package vault", "package vaulttest");
    assert_eq!(hits(PolyLang::Go, &double, "CWE-295"), [0u64; 0]);
    // An option of the program, not the setting of a connection.
    let settings = go.replace("import \"crypto/tls\"", "");
    assert_eq!(hits(PolyLang::Go, &settings, "CWE-295"), [0u64; 0]);
}

#[test]
fn go_joined_paths_can_be_compared_with_their_folder() {
    let go = r#"package main
func h(w http.ResponseWriter, r *http.Request) {
	p := filepath.Join("/srv/files", r.FormValue("p"))
	os.Open(p)
	if !strings.HasPrefix(p, "/srv/files/") {
		return
	}
	os.Open(p)
	q := "/srv/files/" + r.FormValue("q")
	if !strings.HasPrefix(q, "/srv/files/") {
		return
	}
	os.Open(q)
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-22"), [4, 13]);
}

#[test]
fn go_redirect_checks_must_look_past_the_first_slash() {
    let go = r#"package main
func isValidRedirect(url string) bool {
	return len(url) >= 2 && url[0] == '/' && url[1] != '/'
}
func okRedirect(url string) bool {
	return len(url) >= 2 && url[0] == '/' && url[1] != '/' && url[1] != '\\'
}
func safeTarget(redir string) string {
	if !strings.HasPrefix(redir, "/") || strings.HasPrefix(redir, "//") {
		return "/"
	}
	return redir
}
func b(redirect string) bool {
	return strings.HasPrefix(redirect, "/") && !strings.HasPrefix(redirect, "//") && !strings.HasPrefix(redirect, "/\\")
}
func c(path string) bool {
	return strings.HasPrefix(path, "/")
}
func isAllowedRedirect(redir string) bool {
	return strings.HasPrefix(redir, "/") && !strings.HasPrefix(redir, "//") && !other.MatchString(redir)
}
func isSafeRedirect(redir string) bool {
	return strings.HasPrefix(redir, "/") && !other.MatchString(redir)
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-601"), [3, 9, 24]);
}

#[test]
fn rust_values_keep_their_taint_through_conversions() {
    let rs = r#"
async fn h(Query(q): Query<String>, conn: Pool) {
    let a = String::from("SELECT * FROM t WHERE n='") + &q + "'";
    sqlx::query(a.as_str()).execute(&conn).await?;
    let n = q.parse::<i32>().unwrap_or(0);
    let b = format!("SELECT * FROM t WHERE n={n}");
    sqlx::query(b.as_str()).execute(&conn).await?;
    let c = format!("SELECT * FROM t WHERE n='{q}'");
    conn.query_first_opt(c.trim().to_owned()).await?;
    conn.query_map_opt(b.clone(), one).await?;
    let e = html_escape::encode_text(&q).to_string();
    let page = format!("<p>{e}</p>");
    Html::new(page);
    Html::new(format!("<p>{q}</p>"));
}
"#;
    assert_eq!(hits(PolyLang::Rust, rs, "CWE-89"), [4, 9]);
    assert_eq!(hits(PolyLang::Rust, rs, "CWE-79"), [14]);
    assert!(safe_lines(PolyLang::Rust, rs, CWE_MASK_SQLI).contains(&7));
}

#[test]
fn rust_formats_of_numbers_are_not_sql_injection() {
    let rs = r#"
fn ok(raw: &str) -> String {
    let n = raw.parse::<i32>().unwrap_or(0);
    format!("SELECT * FROM t WHERE n='{n}'")
}
fn bad(raw: &str) -> String {
    let n = raw.trim().to_string();
    format!("SELECT * FROM t WHERE n='{n}'")
}
"#;
    assert_eq!(hits(PolyLang::Rust, rs, "CWE-89"), [8]);
}

/// SQL built from values nobody saw arrive is a different, weaker rule than SQL built from input.
#[test]
fn rust_sql_formats_say_whether_input_was_seen() {
    let rs = r#"
fn shape(conn: Pool, columns: &str) {
    let sql = format!("SELECT {columns} FROM t");
}
fn input(Query(name): Query<String>) {
    let name = name.trim().to_string();
    let sql = format!("SELECT * FROM t WHERE n = '{name}'");
}
"#;
    let analysis = analyze_poly_source(PolyLang::Rust, rs, None, false).unwrap();
    let mut rules: Vec<_> = analysis
        .iter()
        .flat_map(|(_, a)| &a.detected_sinks)
        .filter(|s| s.cwe == "CWE-89")
        .map(|s| (s.line, s.rule_id))
        .collect();
    rules.sort_unstable();
    assert_eq!(
        rules,
        [
            (3, "otto.verifier.rust.sql-format"),
            (7, "otto.verifier.rust.sql-injection")
        ]
    );
}

#[test]
fn rust_helpers_that_promise_a_safe_path_are_not_input() {
    let rs = r#"
fn a(Query(p): Query<String>) -> Result<String> {
    let path = util::safe_path_join(&base, &p)?;
    std::fs::read_to_string(path)
}
fn b(Query(p): Query<String>) -> Result<String> {
    let path = util::path_join(&base, &p)?;
    std::fs::read_to_string(path)
}
fn c(Query(p): Query<String>) -> Result<String> {
    let path = safe_join(&p)?;
    std::fs::read_to_string(path)
}
fn safe_join(p: &str) -> Result<PathBuf> { Ok(PathBuf::from(p)) }
"#;
    assert_eq!(hits(PolyLang::Rust, rs, "CWE-22"), [8, 12]);
}

#[test]
fn rust_downloaded_text_is_input_for_commands_and_sql_only() {
    let rs = r#"
fn h(conn: Pool) {
    let text = reqwest::blocking::get("https://example.com/").unwrap().text().unwrap_or(String::from("ls"));
    Command::new("sh").arg("-c").arg(text.as_str()).output();
    Command::new("bash").args(&["-c", text.as_str()]).output();
    conn.query_drop(text.as_str());
    std::fs::read(text.as_str());
    reqwest::blocking::get(text.as_str());
    let fixed = String::from("ls");
    Command::new("sh").arg("-c").arg(fixed.as_str()).output();
}
"#;
    assert_eq!(hits(PolyLang::Rust, rs, "CWE-78"), [4, 5]);
    assert_eq!(hits(PolyLang::Rust, rs, "CWE-89"), [6]);
    assert!(hits(PolyLang::Rust, rs, "CWE-22").is_empty());
    assert!(hits(PolyLang::Rust, rs, "CWE-918").is_empty());
    // Not reported, but not proven safe either.
    assert!(!safe_lines(PolyLang::Rust, rs, CWE_MASK_PATH).contains(&7));
}

#[test]
fn rust_canonical_paths_can_be_compared_with_a_fixed_folder() {
    let rs = r#"
fn ok(Query(p): Query<String>) -> Result<String> {
    let root = "/var/www/public";
    let p = Path::new(&p);
    let p = p.canonicalize().unwrap();
    if !p.starts_with(root) {
        return Err(bad());
    }
    fs::read_to_string(p)
}
fn not_canonical(Query(p): Query<String>) -> Result<String> {
    let root = "/var/www/public";
    let p = Path::new(&p);
    if !p.starts_with(root) {
        return Err(bad());
    }
    fs::read_to_string(p)
}
fn root_is_everything(Query(p): Query<String>) -> Result<String> {
    let root = "/";
    let p = Path::new(&p);
    let p = p.canonicalize().unwrap();
    if !p.starts_with(root) {
        return Err(bad());
    }
    fs::read_to_string(p)
}
"#;
    assert_eq!(hits(PolyLang::Rust, rs, "CWE-22"), [17, 26]);
}

#[test]
fn rust_warp_handlers_receive_input() {
    let rs = r#"
fn routes() {
    let a = warp::path("greet").and(warp::path::param()).map(|name: String| {
        let body = format!("<h1>{name}</h1>");
        warp::reply::html(body)
    });
    let b = warp::path::param().map(|id: u32| {
        let body = format!("<h1>{id}</h1>");
        warp::reply::html(body)
    });
    let c = names.iter().map(|name: String| {
        warp::reply::html(name)
    });
}
"#;
    assert_eq!(hits(PolyLang::Rust, rs, "CWE-79"), [5]);
}

#[test]
fn js_module_code_is_evaluated_beside_functions() {
    let js = r#"
function own() { return document.location.search; }
function show(html) {
  document.write(html);
}
show(document.location.search);
document.write(own());
document.write("<p>fixed</p>");
window.location = /.*redirect=([^&]*).*/.exec(document.location.href)[1];
window.location = "/home";
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-79"), [4, 7]);
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-601"), [9]);
}

#[test]
fn js_required_modules_are_known_by_any_name() {
    let js = r#"
const runner = require('child_process');
const { promisify } = require('util');
const disk = require('graceful-fs');
const runAsync = promisify(runner.exec);
const wipe = require('rimraf');
const escape = require('escape-html');
app.get('/', (req, res) => {
  const v = req.query.v;
  runner.exec(v);
  runAsync(v);
  require('execa').shell(v);
  require('pify')(runner.exec)(v);
  disk.readFileSync(v);
  wipe.sync(v);
  res.send(escape(v));
  res.send(other(v));
  store.exec(v);
  wipe.sync('/tmp/fixed');
});
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-78"), [10, 11, 12, 13]);
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-22"), [14, 15]);
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-79"), [0u64; 0]);
    assert!(!safe_lines(PolyLang::JavaScript, js, CWE_MASK_XSS).contains(&17));
}

#[test]
fn js_angular_and_dom_url_sinks() {
    let js = r#"
function f($scope, $sce, $compile) {
  const q = window.location.search.substr(1);
  $scope.$eval(q);
  $scope.$watch(() => q);
  $compile(q);
  $sce.trustAsHtml(q);
  const link = document.createElement('a');
  link.href = q;
  link.href = '/search?' + q;
  const pic = document.createElement('img');
  pic.src = q;
  $('#go').attr('href', q);
  $('#go').attr('title', q);
  link.setAttribute('href', q);
  link.setAttribute('width', q);
}
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-94"), [4, 6]);
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-79"), [7, 9, 13, 15]);
}

#[test]
fn js_messages_from_other_windows_are_input() {
    let js = r#"
window.addEventListener('message', (ev) => {
  const message = JSON.parse(ev.data);
  window[message.name](message.payload);
  window['on' + message.name](message.payload);
});
window.addEventListener('message', function (ev) {
  if (ev.origin !== 'https://app.example.com') return;
  document.write(ev.data);
});
window.addEventListener('message', function (ev) {
  document.write(ev.data);
});
window.addEventListener('click', function (ev) {
  document.write(ev.data);
});
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-94"), [4]);
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-79"), [12]);
}

#[test]
fn js_query_text_in_an_options_object() {
    let js = r#"
const mysql = require('mysql');
app.get('/', (req, res) => {
  const v = req.query.v;
  pool.query({
    sql: 'SELECT * FROM t WHERE a = ' + v,
    values: [v],
  });
  pool.query({ sql: 'SELECT * FROM t WHERE a = ?', values: [v] });
});
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-89"), [6]);
    let other = js.replace("require('mysql')", "require('./views')");
    assert!(hits(PolyLang::JavaScript, &other, "CWE-89").is_empty());
}

#[test]
fn js_filters_that_leave_the_attack_behind() {
    let js = r#"
function a(s) { return s.replace(/<script[^>]*>.*<\/script>/gi, ""); }
function b(s) { return s.replace(/\.\.\//g, ""); }
function c(s) { while (/\.\.\//.test(s)) { s = s.replace(/\.\.\//g, ""); } return s; }
function d(s) { return s.replace(/'/g, "\\'"); }
function e(s) { return s.replace(/\\/g, "\\\\").replace(/'/g, "\\'"); }
function f(s) { return "'" + s.replace(/'/g, "'\\''") + "'"; }
function g(s) { return s.replace("<", "&lt;"); }
function h(s) { return s.replace(/</g, "&lt;"); }
function i(s) { return s.replace('"', ''); }
function j(s) { return s.replaceAll("<", "&lt;").replaceAll('"', '&quot;'); }
function k(s) { return s.replaceAll("'", "\\'"); }
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-79"), [2]);
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-22"), [3]);
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-116"), [5, 8, 12]);
}

#[test]
fn js_elements_that_follow_a_url() {
    let js = r#"
function f() {
  const q = window.location.search.substr(1);
  var el = document.createElement('img');
  el.src = q;
  var el = document.createElement('iframe');
  el.src = q;
  $('<a>', { href: q }).appendTo('body');
  $('<img>', { src: q }).appendTo('body');
  $('#go').attr({ href: q });
  store.save('x', { href: q });
  new Worker(q);
  new Worker('/w.js?' + q);
  const a = <a href={q}>go</a>;
  const b = <a href={window.location.hash}>go</a>;
  const c = <a href={'/x?' + q}>go</a>;
  const d = <img src={q}/>;
}
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-79"), [7, 8, 10, 12, 14]);
}

#[test]
fn js_names_of_uploaded_parts_are_input() {
    let js = "const multiparty = require('multiparty');\nconst cp = require('child_process');\nform.on('part', (part) => {\n  cp.exec('touch ' + part.filename);\n  cp.exec('touch ' + part.byteCount);\n});\n";
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-78"), [4]);
    let other = js.replace("multiparty", "parts");
    assert!(hits(PolyLang::JavaScript, &other, "CWE-78").is_empty());
}

#[test]
fn js_names_inside_archives_are_input() {
    let js = r#"
const unzipper = require('unzipper');
fs.createReadStream('a.zip').pipe(unzipper.Parse()).on('entry', function (entry) {
  entry.pipe(fs.createWriteStream('out/' + entry.path));
});
fs.createReadStream('a.zip').pipe(unzipper.Parse()).on('entry', function (entry) {
  if (/\/$/.test(entry.path)) return;
  entry.pipe(fs.createWriteStream('out/' + entry.path));
});
fs.createReadStream('a.zip').pipe(unzipper.Parse()).on('entry', function (entry) {
  const name = entry.path;
  if (!inside('out', name)) return;
  entry.pipe(fs.createWriteStream('out/' + name));
});
fs.createReadStream('a.zip').pipe(unzipper.Parse()).on('entry', function (entry) {
  entry.pipe(fs.createWriteStream(path.join('out', path.basename(entry.path))));
});
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-22"), [4, 8]);
    let other = js.replace("require('unzipper')", "require('./tree')");
    assert!(hits(PolyLang::JavaScript, &other, "CWE-22").is_empty());
}

#[test]
fn js_upload_parsers_hand_over_input() {
    let js = r#"
const multer = require('multer');
const Busboy = require('busboy');
const cp = require('child_process');
app.post('/a', upload.array('p'), (req, res) => {
  req.files.forEach((file) => {
    cp.exec('touch ' + file.originalname);
    cp.exec('touch ' + file.path);
  });
  form.parse(req, (err, fields, files) => {
    cp.exec('touch ' + fields.name);
  });
  config.parse(text, (err, fields, files) => {
    cp.exec('touch ' + fields.name);
  });
  const busboy = new Busboy({ headers: req.headers });
  busboy.on('file', (field, file, filename) => {
    cp.exec('touch ' + filename);
  });
  busboy.on('close', (field, file, filename) => {
    cp.exec('touch ' + filename);
  });
});
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-78"), [7, 11, 18]);
}

#[test]
fn js_pasted_html_is_input() {
    let js = "el.addEventListener('paste', (e) => {\n  box.innerHTML = e.clipboardData.getData('text/html');\n  box.innerHTML = store.getData('text/html');\n  box.textContent = e.clipboardData.getData('text/html');\n});\n";
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-79"), [2]);
}

#[test]
fn js_templates_that_choose_the_program() {
    let js = "import { $ } from 'execa';\napp.get('/', async (req, res) => {\n  const v = req.query.v;\n  await $`${v} --version`;\n  await $`ssh ${v}`;\n  await $({ shell: false })`${v} x`;\n});\n";
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-78"), [4, 6]);
    let other = js.replace("'execa'", "'./dom'");
    assert!(hits(PolyLang::JavaScript, &other, "CWE-78").is_empty());
}

#[test]
fn js_option_objects_are_read_where_they_are_built() {
    let js = r#"
const cp = require('child_process');
const yaml = require('js-yaml');
app.get('/', (req, res) => {
  const v = req.query.v;
  const plain = { cwd: '/tmp' };
  cp.spawn('ls', [v], plain);
  const shell = { shell: true };
  cp.spawn('ls', [v], shell);
  const later = { cwd: '/tmp' };
  later.shell = true;
  cp.spawn('ls', [v], later);
  const full = { schema: yaml.DEFAULT_FULL_SCHEMA };
  yaml.load(v, full);
  yaml.load(v, plain);
});
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-78"), [9, 12]);
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-502"), [14]);
}

#[test]
fn js_constant_arguments_run_nothing_foreign() {
    let js = "const cp = require('child_process');\nfunction f(name) {\n  cp.spawn('echo', ['hello'], { shell: true });\n  cp.spawn('echo', [name], { shell: true });\n  cp.spawn('echo', ['hello'], { shell: name });\n  cp.spawn('echo', ['hello', `${name}`], { shell: true });\n}\n";
    assert_eq!(safe_lines(PolyLang::JavaScript, js, CWE_MASK_CMDI), [3]);
}

#[test]
fn js_local_html_escapers() {
    let js = r#"
function full(s) {
  return s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;').replace(/'/g, '&#39;');
}
const MAP = { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' };
function mapped(s) { return String(s).replace(/[&<>"']/g, (c) => MAP[c]); }
function once(s) { return s.replace('<', '&lt;').replace(/"/g, '&quot;').replace(/'/g, '&#39;'); }
function undone(s) { return full(s).replace(/&lt;/g, '<'); }
app.get('/', (req, res) => {
  const v = req.query.v;
  res.send('<p>' + full(v));
  res.send('<p>' + mapped(v));
  res.send('<p>' + once(v));
  res.send('<p>' + undone(v));
  res.send('<p>' + v);
});
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-79"), [13, 14, 15]);
}

#[test]
fn js_sql_and_ldap_text_of_more_clients() {
    let js = r#"
const hana = require('@sap/hana-client');
const ldap = require('ldapjs');
const pgp = require('pg-promise')();
app.get('/', (req, res) => {
  const v = req.query.v;
  conn.exec('SELECT * FROM t WHERE a = ' + v, done);
  const stmt = conn.prepare('SELECT * FROM t WHERE a = ' + v);
  stmt.exec([v], done);
  db.one({ text: 'SELECT * FROM t WHERE a = ' + v });
  db.one({ text: 'SELECT * FROM t WHERE a = $1', values: [v] });
  mail.send({ text: 'Hello ' + v });
  client.search('o=example', { filter: '(name=' + v + ')' }, done);
});
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-89"), [7, 8, 10]);
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-90"), [13]);
}

#[test]
fn js_jquery_builds_elements_from_input() {
    let js = r#"
function f() {
  const hash = window.location.hash;
  const name = window.name;
  $(hash);
  $(hash.substring(1));
  $(name);
  $('#' + name);
  $('<b>' + name + '</b>');
  $(window.location.search);
  angular.element(name);
  range.createContextualFragment(name);
  store.element(name);
}
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-79"), [6, 7, 9, 11, 12]);
    let server = format!("const $ = require('cheerio').load(page);\n{js}");
    assert_eq!(hits(PolyLang::JavaScript, &server, "CWE-79"), [12, 13]);
}

#[test]
fn js_handlers_may_unpack_the_request() {
    let js = "app.get('/', ({ query, app, body: sent }, res) => {\n  res.redirect(query.to);\n  res.redirect(sent.to);\n  res.redirect(app.home);\n});\nrun(({ query }, done) => {\n  res.redirect(query.to);\n});\n";
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-601"), [2, 3]);
}

#[test]
fn js_options_that_name_files_and_hosts() {
    let js = r#"
const cp = require('child_process');
app.get('/', async (req, res) => {
  const v = req.query.v;
  await page.pdf({ path: v });
  res.sendFile('a.txt', { root: v });
  cp.execFileSync('ls', ['-l'], { cwd: v });
  save({ path: v });
  axios({ method: 'get', url: v });
  axios({ method: 'get', url: 'https://api.example.com/?q=' + v });
  track({ url: v });
  mail.sendMail({ to: 'a@example.com', html: '<p>' + v });
  mail.sendMail({ to: 'a@example.com', text: 'Hi ' + v });
  users.find({ $where: 'this.a == ' + v });
});
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-22"), [5, 6, 7]);
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-918"), [9]);
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-79"), [12]);
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-94"), [14]);
}

#[test]
fn js_objects_from_the_request_change_a_mongo_filter() {
    let js = r#"
const User = require('./models/user');
app.post('/', async (req, res) => {
  const { email } = req.body;
  const filter = {};
  filter.name = req.body.name;
  await User.findOne({ email });
  await User.findOne({ email: req.body.email });
  await User.findOne(filter); // by name
  await User.findOne({ email: String(req.body.email) });
  await User.findOne({ email: { $eq: req.body.email } });
  await User.findOne({ id: req.params.id });
  await User.findOne({ where: { email: req.body.email } });
  await User.findOne({ email: `${req.body.email}` });
  await User.findOne({ email: { $in: req.body.emails } });
  await User.findOne({ $or: [{ email: req.body.email }] });
  names.find((n) => n === req.body.name);
});
app.post('/b', async (req, res) => {
  const email = req.body.email;
  if (typeof email !== 'string') return res.end();
  await User.findOne({ email });
});
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-943"), [7, 8, 9, 16]);
    let clean = format!("const s = require('express-mongo-sanitize');\n{js}");
    assert!(hits(PolyLang::JavaScript, &clean, "CWE-943").is_empty());
    let other = js.replace("./models/user", "./cache");
    assert!(hits(PolyLang::JavaScript, &other, "CWE-943").is_empty());
}

#[test]
fn js_template_locals_from_the_request() {
    let js = r#"
app.post('/', (req, res) => {
  const all = req.body; // the form
  res.render('page', req.body);
  res.render('page', all);
  res.render('page', { profile: req.body });
  res.render('page', String(req.query.x));
});
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-73"), [4, 5]);
}

#[test]
fn js_more_filters_that_leave_the_attack_behind() {
    let js = r#"
const TAGS = /<script[^>]*>.*<\/script>/gi;
function a(s) { return s.replace(TAGS, ''); }
function b(s) { return s.replace(/ on\w+="[^"]*"/g, ''); }
function c(s) { return s.replace(/&amp;/g, '&').replace(/&lt;/g, '<'); }
function d(s) { return s.replace(/&lt;/g, '<').replace(/&amp;/g, '&'); }
function e(s) { return s.replace("'", ''); }
function f(s) { return s.replace("'", '').replace("'", ''); }
function g(s) { return s.replace(' ', ''); }
const LT = /</g;
function h(s) { return s.replace(LT, '&lt;'); }
function i(s) { return s.replace(/'/g, '\'\''); }
const Q = /"/g, AMP = /&/g;
function j(s) { return s.replace(AMP, '&amp;').replace(Q, '&quot;'); }
function k(s) { return s.replace(Q, '&quot;').replace(AMP, '&amp;'); }
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-79"), [3, 4]);
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-116"), [5, 7, 15]);
}

#[test]
fn js_more_browser_and_workflow_input() {
    let js = r#"
import { useRouter } from 'next/router';
import * as github from '@actions/github';
import * as actions from '@actions/exec';
import { JSDOM } from 'jsdom';
import { exec } from 'child_process';
class Box extends HTMLElement {
  draw() { this.innerHTML = window.name; }
}
function go() {
  const router = useRouter();
  router.push(window.location.hash.substr(1));
  router.push('/x?' + window.location.hash.substr(1));
  new JSDOM(window.name, { runScripts: 'dangerously' });
  new JSDOM(window.name);
}
function run() {
  const pull = github.context.payload.pull_request;
  exec('echo ' + github.context.payload.pull_request.title);
  exec('echo ' + github.context.payload.pull_request.number);
  actions.exec('echo ' + github.context.payload.issue.body);
}
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-79"), [8, 12, 14]);
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-78"), [19, 21]);
}

#[test]
fn js_own_functions_are_not_framework_input() {
    let js = "function getHeaders(h) { return { a: h }; }\napp.get('/', async (c) => {\n  const h = getHeaders(base);\n  const q = new Request('https://api.example.com/', h);\n  fetch(h.url);\n  fetch(new Request('https://api.example.com/', { headers: req.headers }));\n  fetch(new Request(req.query.u));\n});\n";
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-918"), [7]);
}

#[test]
fn js_items_of_input_are_input() {
    let js = r#"
const cp = require('child_process');
app.post('/', (req, res) => {
  req.body.items.forEach((item) => { cp.exec('ls ' + item.name); });
  names.forEach((item) => { cp.exec('ls ' + item.name); });
  const ids = req.body.ids;
  ids.filter(Boolean).map((id, at) => cp.exec('rm ' + id));
  ids.map((id, at) => cp.exec('rm ' + at));
  req.json().then((data) => cp.exec('rm ' + data.x));
  other().then((data) => cp.exec('rm ' + data.x));
  require(req.query.plugin);
  require('./plugins/fixed');
});
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-78"), [4, 7, 9]);
    // Loading a module runs it.
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-94"), [11]);
}

#[test]
fn js_web_views_and_typed_responses() {
    let js = r#"
app.get('/', (req, res) => {
  const v = req.query.v;
  const a = <WebView html={v} />;
  const b = <WebView source={{ html: v }} />;
  const c = <WebView source={{ uri: v }} />;
  const d = <WebView injectedJavaScript={v} />;
  const e = <Card source={{ html: v }} html={v} />;
  const page = new Headers();
  page.set('Content-Type', 'text/html');
  const plain = new Headers();
  plain.set('Content-Type', 'text/plain');
  new Response(v, { headers: page });
  new Response(v, { headers: plain });
  const headers = new Headers({ 'Content-Type': 'text/html' });
  new Response(v, { headers });
  const other = new Headers();
  other.set('x-kind', 'text/html');
  new Response(v, { headers: other });
  $('body').append(location);
  list.append(location);
});
"#;
    assert_eq!(
        hits(PolyLang::JavaScript, js, "CWE-79"),
        [4, 5, 6, 13, 16, 20]
    );
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-94"), [7]);
}

#[test]
fn go_log_entries_and_records_are_not_responses() {
    let go = r#"package main
func h(w http.ResponseWriter, r *http.Request) {
	name := r.URL.Path
	if c := logger.Check(zapcore.DebugLevel, "opening"); c != nil {
		c.Write(zap.String("filename", name), zap.Int("n", 1))
	}
	if c := logger.Check(zapcore.DebugLevel, "opening"); c != nil {
		c.Write(zap.String("filename", name))
	}
	wr.Write([]string{name})
	w.Write([]byte(name))
	client.Get(name, r.Body, contentLength)
	client.Get(name)
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-79"), [11]);
    assert_eq!(hits(PolyLang::Go, go, "CWE-918"), [13]);
}

#[test]
fn go_results_of_local_functions_follow_their_body() {
    let go = r#"package main
func h(w http.ResponseWriter, r *http.Request) {
	f, _, _ := r.FormFile("f")
	os.Remove(s.save(f))
	os.Remove(save(f))
	os.Remove(same(r.FormValue("p")))
	os.Remove(built(r.FormValue("p")))
	os.Remove(named(r.FormValue("p")))
	http.Redirect(w, r, utils.SanitizeURI(r.FormValue("p")), 302)
	http.Redirect(w, r, utils.Trim(r.FormValue("p")), 302)
}
func save(r io.Reader) (string, error) {
	tmp, err := os.CreateTemp("", "x")
	if _, err = io.Copy(tmp, r); err != nil {
		return "", err
	}
	return tmp.Name(), nil
}
func same(p string) string {
	return "/srv/" + p
}
func built(p string) string {
	var b strings.Builder
	b.WriteString(p)
	return b.String()
}
func named(p string) (out string) {
	out = p
	return
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-22"), [4, 6, 7, 8]);
    // What another file's function makes of the text is not known, in either direction.
    assert_eq!(hits(PolyLang::Go, go, "CWE-601"), [0u64; 0]);
    assert!(!safe_lines(PolyLang::Go, go, CWE_MASK_REDIRECT).contains(&10));
    assert!(!safe_lines(PolyLang::Go, go, CWE_MASK_PATH).contains(&5));
}

#[test]
fn go_http_clients_are_told_from_other_clients() {
    let go = r#"package main
func a(r *http.Request) {
	client := client{conn: c}
	client.Head(r.FormValue("u"))
}
func b(r *http.Request) {
	client := http.Client{Timeout: 3}
	client.Head(r.FormValue("u"))
}
func c(r *http.Request) {
	client := &http.Client{}
	client.Get(r.FormValue("u"))
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-918"), [8, 12]);
}

#[test]
fn go_map_entries_and_upload_sizes_keep_their_own_values() {
    let go = r#"package main
func h(w http.ResponseWriter, r *http.Request) {
	m := map[string]string{"q": "SELECT 1"}
	m["n"] = r.FormValue("n")
	db.Query(m["q"])
	db.Query(m["n"])
	list := make([]string, 2)
	list[1] = r.FormValue("n")
	db.Query(strings.Join(list, " "))
	m["n"] = "x"
	db.Query(m["n"])
	m = map[string]string{}
	m[name] = r.FormValue("n")
	db.Query(m["n"])
	_, up, _ := r.FormFile("f")
	db.Query(fmt.Sprintf("SELECT %v", up.Size))
	db.Query("SELECT " + up.Filename)
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-89"), [6, 9, 17]);
    // One entry is input, so the map as a whole is not safe.
    let go = "package main\nfunc h(w http.ResponseWriter, r *http.Request) {\n\tm := map[string]string{\"q\": \"a\"}\n\tm[\"n\"] = r.FormValue(\"n\")\n\tfmt.Fprint(w, m)\n}\n";
    assert!(!safe_lines(PolyLang::Go, go, CWE_MASK_XSS).contains(&5));
}

#[test]
fn go_archive_names_only_count_as_paths() {
    let go = r#"package main
func a(w http.ResponseWriter, name string) {
	r, _ := zip.OpenReader(name)
	for _, f := range r.File {
		fmt.Fprintf(w, "<b>%s</b>", f.Name)
		os.Create(filepath.Join("/tmp/x", f.Name))
	}
}
func b(r *http.Request) {
	var in Form
	json.NewDecoder(r.Body).Decode(&in)
	p, err := resolveTemplate(in.Name)
	os.Open(in.Name)
}
func c(f io.Reader, dir string) {
	tarReader := tar.NewReader(f)
	h, _ := tarReader.Next()
	if !strings.HasPrefix(h.Name, dir) {
		return
	}
	os.Create(h.Name)
}
func e(h *tar.Header, f *zip.File) {
	os.Create(filepath.Join("/tmp/x", h.Name))
	os.Create(filepath.Join("/tmp/x", f.Name))
}
func g(h *tar.Header) error {
	if err := validateLink("/tmp/x", h.Linkname); err != nil {
		return err
	}
	return os.Symlink(h.Linkname, "/tmp/x/a")
}
func d(f io.Reader, dir string) {
	tarReader := tar.NewReader(f)
	h, _ := tarReader.Next()
	if !strings.HasPrefix(filepath.Join(dir, h.Name), dir) {
		return
	}
	os.Create(filepath.Join(dir, h.Name))
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-22"), [6, 13, 21, 24, 25]);
    assert!(hits(PolyLang::Go, go, "CWE-79").is_empty());
    // Not reported, but not proven safe either.
    assert!(!safe_lines(PolyLang::Go, go, CWE_MASK_XSS).contains(&5));
}

#[test]
fn go_location_and_element_names_need_their_context() {
    let go = |import: &str, status: &str| {
        format!("package main\nimport \"{import}\"\nfunc h(w http.ResponseWriter, r *http.Request) {{\n\tu := r.FormValue(\"u\")\n\tw.Header().Set(\"Location\", u)\n\tw.WriteHeader({status})\n\tdoc.SelectElement(u)\n}}\n")
    };
    for redirect in ["302", "http.StatusSeeOther", "http.StatusFound"] {
        let src = go("github.com/antchfx/xmlquery", redirect);
        assert_eq!(hits(PolyLang::Go, &src, "CWE-601"), [5], "{redirect}");
        assert_eq!(hits(PolyLang::Go, &src, "CWE-643"), [7]);
    }
    for other in ["http.StatusCreated", "201", "code"] {
        let src = go("github.com/beevik/etree", other);
        assert!(hits(PolyLang::Go, &src, "CWE-601").is_empty(), "{other}");
        assert!(hits(PolyLang::Go, &src, "CWE-643").is_empty());
    }
}

#[test]
fn go_aliases_do_not_hide_known_packages() {
    let go = |import: &str| {
        format!("package main\nimport exec \"{import}\"\nfunc h(r *http.Request) {{\n\texec.Command(\"sh\", \"-c\", r.FormValue(\"c\"))\n}}\n")
    };
    for import in ["os/exec", "golang.org/x/sys/execabs"] {
        assert_eq!(hits(PolyLang::Go, &go(import), "CWE-78"), [4], "{import}");
    }
    // An option without input says nothing about what is rendered.
    let go = "package main\nimport gmhtml \"github.com/yuin/goldmark/renderer/html\"\nfunc h() {\n\tgmhtml.WithUnsafe()\n}\n";
    assert!(hits(PolyLang::Go, go, "CWE-79").is_empty());
}

#[test]
fn go_redirect_checks_need_input_or_a_validator() {
    let go = r#"package main
func callback(w http.ResponseWriter, r *http.Request) {
	next := r.FormValue("next")
	if !strings.HasPrefix(next, "/") {
		next = "/"
	}
	http.Redirect(w, r, next, 302)
}
func register(redirect string) {
	if !strings.HasPrefix(redirect, "/") {
		panic("bad route")
	}
	routes.Add(redirect)
}
func load(r *http.Request) {
	name := r.FormValue("name")
	if !strings.HasPrefix(name, "/") {
		return
	}
	log.Print(name)
}
"#;
    // The redirect itself is the report; the check is not a second one.
    assert_eq!(hits(PolyLang::Go, go, "CWE-601"), [7]);
}

#[test]
fn go_archive_names_resolved_by_a_check_are_not_input() {
    let go = |line: &str| {
        format!(
                "package main\nfunc x(r io.Reader) error {{\n\ttr := tar.NewReader(r)\n\tfor {{\n\t\theader, err := tr.Next()\n\t\t{line}\n\t\tif err != nil {{\n\t\t\treturn err\n\t\t}}\n\t\tos.MkdirAll(filepath.Join(dir, p), 0755)\n\t}}\n}}\n"
            )
    };
    for (line, unsafe_name) in [
        ("p, err := resolveRelToBase(dir, base, header.Name)", false),
        ("p, err := securejoin.SecureJoin(dir, header.Name)", false),
        ("p, err := url.PathUnescape(header.Name)", true),
        ("p := header.Name", true),
        ("p, err := filepath.Abs(header.Name)", true),
        ("p := path.Dir(header.Name) // folder", true),
        ("p := strings.TrimPrefix(header.Name, root)", true),
    ] {
        let found = hits(PolyLang::Go, &go(line), "CWE-22");
        assert_eq!(!found.is_empty(), unsafe_name, "{line}");
    }
}

#[test]
fn js_redirects_to_the_same_host_stay_there() {
    let js = r#"
app.use((req, res) => {
  const url = `https://${req.hostname}${req.url}`;
  res.redirect(301, url);
  res.redirect('https://' + req.headers.host + req.originalUrl);
  res.redirect(`https://${req.hostname}/login`);
  res.redirect(`https://${req.hostname}${req.query.next}`);
  res.redirect('https://' + req.query.host + req.url);
  res.redirect(`https://${req.query.x}${req.hostname}${req.url}`);
  res.redirect(req.url);
});
"#;
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-601"), [7, 8, 9, 10]);
}

#[test]
fn go_values_without_parent_steps_below_a_folder_are_safe() {
    let src = "package main\nfunc f(w http.ResponseWriter, r *http.Request) {\n\tt := r.FormValue(\"t\")\n\tif strings.Contains(t, \"..\") {\n\t\treturn\n\t}\n\tos.Open(\"/srv/\" + t)\n\tos.Open(filepath.Join(\"/srv\", t))\n\tos.Open(t)\n}\n";
    assert_eq!(hits(PolyLang::Go, src, "CWE-22"), [9]);
}

#[test]
fn go_uploaded_and_base_names_stay_in_their_folder() {
    let go = r#"package main
func h(w http.ResponseWriter, r *http.Request) {
	t := r.FormValue("t")
	_, up, _ := r.FormFile("f")
	os.Create(filepath.Join("/up", up.Filename))
	os.Open(filepath.Join("/up", filepath.Base(t)))
	os.RemoveAll(filepath.Join("/up", filepath.Base(t)))
	os.Open(filepath.Join("/up", filepath.Base(t), "x"))
	os.Open(filepath.Join(t, filepath.Base(t)))
	id := mux.Vars(r)["id"]
	os.Open(filepath.Join("/srv", id))
	os.Open(id)
	c, _ := r.Cookie("next")
	http.Redirect(w, r, c.Value, 302)
	http.Redirect(w, r, base()+("?x="+t), 302)
	http.Redirect(w, r, base()+("x"+t), 302)
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-22"), [7, 8, 9, 12]);
    assert_eq!(hits(PolyLang::Go, go, "CWE-601"), [16]);
    let raw = "package main\nfunc h(w http.ResponseWriter, r *http.Request) {\n\tm := mux.NewRouter().SkipClean(true)\n\tid := mux.Vars(r)[\"id\"]\n\tos.Open(filepath.Join(\"/srv\", id))\n}\n";
    assert_eq!(hits(PolyLang::Go, raw, "CWE-22"), [5]);
}

#[test]
fn a_check_on_a_request_field_covers_the_same_field() {
    let js = "const validator = require('validator');
app.get('/a', (req, res) => {
  if (validator.isAlphanumeric(req.query.t)) { axios.get('http://' + req.query.t); }
  if (validNumber(req.query.t)) { axios.get('http://' + req.query.t); }
  if (/^[0-9a-z]+$/.test(req.query.t)) { axios.get('http://' + req.query.t); }
  if (req.query.t.match(/^[0-9a-z]+$/)) { axios.get('http://' + req.query.t); }
  if (validator.isAlphanumeric(req.query.u)) { axios.get('http://' + req.query.t); }
  if (anything(req.query.t)) { axios.get('http://' + req.query.t); }
  if (either(req.query.t)) { axios.get('http://' + req.query.t); }
  if (validNumber(req.query.t)) { req.query.t = req.body.x; axios.get('http://' + req.query.t); }
  if (validator.isByteLength(req.query.t, { min: 1 })) { axios.get('http://' + req.query.t); }
  axios.get('http://' + req.query.t);
});
const validNumber = v => validator.isNumeric(v);
const anything = v => true;
const either = v => validator.isAlpha(v) || v.length > 3;
";
    assert_eq!(
        hits(PolyLang::JavaScript, js, "CWE-918"),
        [7, 8, 9, 10, 11, 12]
    );
}

#[test]
fn go_paths_without_parent_steps_stay_in_their_folder() {
    let go = "package main
func h(w http.ResponseWriter, r *http.Request) {
	t := r.FormValue(\"t\")
	os.Open(filepath.Join(\"/srv\", strings.ReplaceAll(t, \"..\", \"\")))
	os.Open(filepath.Join(\"/srv\", strings.ReplaceAll(t, \"../\", \"\")))
	os.Open(strings.ReplaceAll(t, \"..\", \"\"))
	bad, _ := regexp.MatchString(\"\\\\.\\\\.\", t)
	if !bad {
		os.Open(filepath.Join(\"/srv\", t))
	}
	if bad {
		os.Open(filepath.Join(\"/srv\", t))
	}
}
";
    assert_eq!(hits(PolyLang::Go, go, "CWE-22"), [5, 6, 12]);
}

#[test]
fn js_names_without_separators_stay_in_their_folder() {
    let js = r"const path = require('path');
const fs = require('fs');
app.get('/', (req, res) => {
  const t = req.query.t;
  fs.readFileSync(path.join(DIR, path.basename(t)));
  fs.rmSync(path.join(DIR, path.basename(t)), { recursive: true });
  fs.readFileSync(path.join(DIR, t.replace(/[\/\\]/g, '')));
  fs.readFileSync(path.join(DIR, t.replace(/[\/\\]/, '')));
  fs.readFileSync(path.join(DIR, t.replace(/[\\]/g, '')));
  fs.readFileSync(path.join(DIR, t.replace(/[^\/\\]/g, '')));
  fs.readFileSync(path.join(DIR, path.basename(t), 'x'));
  const p = path.normalize(t);
  if (!path.isAbsolute(p) && !p.startsWith('..')) fs.readFileSync(p);
  if (!p.startsWith('..')) fs.readFileSync(p);
  if (!path.isAbsolute(p)) fs.readFileSync(p);
  if (!path.isAbsolute(t) && !t.startsWith('..')) fs.readFileSync(t);
});
";
    assert_eq!(
        hits(PolyLang::JavaScript, js, "CWE-22"),
        [6, 8, 9, 10, 11, 14, 15, 16]
    );
}

#[test]
fn a_check_inside_an_assignment_and_a_page_address_in_a_variable_count() {
    let js = "function f() {\n  const v = location.hash;\n  let m;\n  if ((m = /^\\d+$/.exec(v))) document.write(v);\n  if ((m = /\\d+/.exec(v))) document.write(v);\n  const href = window.location.href;\n  window.location = href.substring(0, href.lastIndexOf('/'));\n  const parts = document.location.href.split('?');\n  window.location = parts[0] + '?' + box.value;\n  const all = location.hash.split('?');\n  window.location = all[1];\n  window.location = href.substring(0, 10).substring(from());\n  window.location = href.substring(0, href.indexOf('/', 10)) + '/x';\n}\n";
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-79"), [5]);
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-601"), [11, 12]);
}

#[test]
fn a_partial_check_does_not_hide_a_value_passed_through_a_call() {
    let js = "app.get('/', (req, res) => {\n  const t = req.query.t;\n  if (t.includes('..')) return;\n  const u = decorate(t);\n  cp.exec('ls ' + u);\n});\n";
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-78"), [5]);
}

#[test]
fn a_rejected_character_class_clears_the_value() {
    let js = "app.get('/', (req, res) => {\n  const t = req.query.t;\n  if (/[^\\w-]/.test(t)) return;\n  cp.exec('ls ' + t);\n});\napp.get('/b', (req, res) => {\n  const t = req.query.t;\n  if (/[;|]/.test(t)) return;\n  cp.exec('ls ' + t);\n});\napp.get('/c', (req, res) => {\n  const t = req.query.t;\n  if (!/[\"'&<>]/.exec(t)) {\n    res.send(t);\n  }\n  res.send(t);\n});\n";
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-78"), [9]);
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-79"), [16]);
}

#[test]
fn redirects_built_from_the_current_page_stay_on_the_site() {
    let js = "function a(q) {\n  window.location = window.location.href.split('?')[0] + '?' + q;\n  window.location.href = location.href.split('url=')[1];\n  location.href = document.location.href.substring(0, 20);\n  location.href = location.hash.slice(1);\n}\n";
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-601"), [3, 5]);
}

#[test]
fn go_byte_slices_do_not_stop_refutation() {
    for decl in [
        "buf := make([]byte, 100)",
        "var buf []byte",
        "buf := []byte(nil)",
        "x := 1",
    ] {
        let src = format!("package main\nfunc a(w http.ResponseWriter, r *http.Request) {{\n\t{decl}\n\thttp.Redirect(w, r, r.UserAgent(), 302)\n}}\n");
        let found = analyze_poly_source(PolyLang::Go, &src, None, false).expect("parse");
        let a = &found[0].1;
        assert!(!a.incomplete, "{decl}");
        assert!(!a.line_sink_args.is_empty(), "{decl}");
        assert!(
            a.line_sink_args
                .iter()
                .all(|((_, mask), args)| args.iter().all(|v| !v.is_tainted_for(*mask))),
            "{decl}"
        );
    }
}

#[test]
fn csharp_interpolated_strings_carry_taint() {
    let src = "class A {\n  void F(HttpRequest Request, SqlConnection conn) {\n    var id = Request.Query[\"id\"];\n    var cmd = new SqlCommand($\"SELECT * FROM t WHERE id = '{id}'\", conn);\n    var ok = new SqlCommand($\"SELECT * FROM t WHERE id = {5}\", conn);\n  }\n}\n";
    assert_eq!(hits(PolyLang::CSharp, src, "CWE-89"), [4]);
}

#[test]
fn go_inline_handlers_are_analyzed() {
    let src = "package main\nfunc routes(app *fiber.App, db *sql.DB) {\n\tapp.Get(\"/u\", func(c *fiber.Ctx) error {\n\t\tid := c.Query(\"id\")\n\t\tdb.Query(\"SELECT * FROM u WHERE id = '\" + id + \"'\")\n\t\tdb.Query(\"SELECT * FROM u WHERE id = ?\", id)\n\t\treturn nil\n\t})\n}\n";
    assert_eq!(hits(PolyLang::Go, src, "CWE-89"), [5]);
}

#[test]
fn go_request_body_binding_taints_string_fields_only() {
    let src = "package main\ntype Login struct {\n\tName string\n\tAge int\n}\nfunc h(c *fiber.Ctx) error {\n\tvar in Login\n\tif err := c.BodyParser(&in); err != nil {\n\t\treturn err\n\t}\n\tdb.Query(\"SELECT * FROM u WHERE name = '\" + in.Name + \"'\")\n\tdb.Query(fmt.Sprintf(\"SELECT * FROM u WHERE age = %d\", in.Age))\n\treturn nil\n}\nfunc j(w http.ResponseWriter, r *http.Request) {\n\tvar in Login\n\tjson.NewDecoder(r.Body).Decode(&in)\n\tdb.Query(\"SELECT * FROM u WHERE name = '\" + in.Name + \"'\")\n}\nfunc k(cfg []byte) {\n\tvar in Login\n\tjson.Unmarshal(cfg, &in)\n\tdb.Query(\"SELECT * FROM u WHERE name = '\" + in.Name + \"'\")\n}\n";
    assert_eq!(hits(PolyLang::Go, src, "CWE-89"), [11, 18]);
}

#[test]
fn go_request_context_is_recognized_by_its_type() {
    let src = "package main\nfunc h(webCtx *gin.Context) {\n\tid := webCtx.Query(\"id\")\n\tdb.Query(\"SELECT * FROM u WHERE id = '\" + id + \"'\")\n}\nfunc g(store *cache.Store) {\n\tid := store.Query(\"id\")\n\tdb.Query(\"SELECT * FROM u WHERE id = '\" + id + \"'\")\n}\n";
    assert_eq!(hits(PolyLang::Go, src, "CWE-89"), [4]);
}

#[test]
fn go_switch_arms_run_as_statements() {
    let src = "package main\nfunc h(w http.ResponseWriter, r *http.Request) {\n\tswitch r.Method {\n\tcase \"GET\":\n\t\tid := r.FormValue(\"id\")\n\t\tdb.Query(\"SELECT * FROM u WHERE id = '\" + id + \"'\")\n\tcase \"POST\":\n\t\tid := \"1\"\n\t\tdb.Query(\"SELECT * FROM u WHERE id = '\" + id + \"'\")\n\t}\n}\n";
    assert_eq!(hits(PolyLang::Go, src, "CWE-89"), [6]);
}

#[test]
fn sinks_inside_a_field_read_on_a_call_result_are_seen() {
    let src = "package main\nfunc h(w http.ResponseWriter, r *http.Request) {\n\terr := db.Raw(\"SELECT * FROM u WHERE id = '\" + r.FormValue(\"id\") + \"'\").Error\n\t_ = err\n}\n";
    assert_eq!(hits(PolyLang::Go, src, "CWE-89"), [3]);
}

#[test]
fn loop_variables_inherit_taint_from_the_iterable() {
    let js = "function h(req, res) {\n  for (const id of req.query.ids) {\n    db.query(\"SELECT * FROM u WHERE id = '\" + id + \"'\");\n  }\n  for (const id of ['a', 'b']) {\n    db.query(\"SELECT * FROM u WHERE id = '\" + id + \"'\");\n  }\n}\n";
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-89"), [3]);
    let go = "package main\nfunc h(w http.ResponseWriter, r *http.Request) {\n\tfor i, id := range r.Form[\"id\"] {\n\t\tdb.Query(\"SELECT * FROM u WHERE id = '\" + id + \"'\")\n\t\tdb.Query(fmt.Sprintf(\"SELECT * FROM u LIMIT %d\", i))\n\t}\n}\n";
    assert_eq!(hits(PolyLang::Go, go, "CWE-89"), [4]);
    let cs = "class A {\n  void F(HttpRequest Request, SqlConnection conn) {\n    foreach (var id in Request.Query[\"id\"]) {\n      var cmd = new SqlCommand(\"SELECT * FROM t WHERE id = '\" + id + \"'\", conn);\n    }\n  }\n}\n";
    assert_eq!(hits(PolyLang::CSharp, cs, "CWE-89"), [4]);
}

#[test]
fn values_compared_equal_to_a_literal_are_constant_there() {
    let go = "package main\nfunc h(w http.ResponseWriter, r *http.Request) {\n\tt := r.FormValue(\"t\")\n\tif t == \"/home\" {\n\t\thttp.Redirect(w, r, t, 302)\n\t} else {\n\t\thttp.Redirect(w, r, t, 302)\n\t}\n\tif t != \"/home\" {\n\t\treturn\n\t}\n\thttp.Redirect(w, r, t, 302)\n}\n";
    assert_eq!(hits(PolyLang::Go, go, "CWE-601"), [7]);
    let js = "function h(req, res) {\n  const t = req.query.t;\n  if (t === 'a' || t === 'b') res.send('<p>' + t);\n  if (t === 'a') res.send('<p>' + t);\n}\n";
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-79"), [3]);
}

#[test]
fn a_fixed_host_or_checked_host_is_not_ssrf_or_redirect() {
    let go = "package main\nfunc h(w http.ResponseWriter, r *http.Request) {\n\tt := r.FormValue(\"t\")\n\ta := \"https://api.example.com/u/\" + t\n\thttp.Get(a)\n\tb := fmt.Sprintf(\"https://api.example.com/%s\", t)\n\thttp.Get(b)\n\tc := fmt.Sprintf(\"https://%s/x\", t)\n\thttp.Get(c)\n\thttp.Redirect(w, r, base()+\"?t=\"+t, 302)\n\thttp.Redirect(w, r, \"/\"+t, 302)\n\thttp.Redirect(w, r, scheme()+\"://\"+t, 302)\n\tu, _ := url.Parse(t)\n\tif u.Hostname() == \"\" {\n\t\thttp.Redirect(w, r, u.String(), 302)\n\t}\n\tif isValidRedirect(t) {\n\t\thttp.Redirect(w, r, t, 302)\n\t} else {\n\t\thttp.Redirect(w, r, t, 302)\n\t}\n}\n";
    assert_eq!(hits(PolyLang::Go, go, "CWE-918"), [9]);
    assert_eq!(hits(PolyLang::Go, go, "CWE-601"), [11, 12, 15, 20]);
    let js = "function h(req, res) {\n  const t = req.query.t;\n  const a = `https://api.example.com/u/${t}`;\n  fetch(a);\n  const b = 'https://' + t;\n  fetch(b);\n  res.redirect('/login?next=' + t);\n  res.redirect('/' + t);\n}\n";
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-918"), [6]);
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-601"), [8]);
}

#[test]
fn non_html_responses_and_strict_patterns_are_not_xss() {
    let go = "package main\nvar idRe = regexp.MustCompile(`^[a-z0-9]+$`)\nfunc h(w http.ResponseWriter, r *http.Request) {\n\tt := r.FormValue(\"t\")\n\tw.Write([]byte(t))\n\tif idRe.MatchString(t) {\n\t\tw.Write([]byte(t))\n\t}\n\tw.Header().Set(\"Content-Type\", \"text/html\")\n\tw.Write([]byte(t))\n\tw.Header().Set(\"Content-Type\", \"text/plain\")\n\tw.Write([]byte(t))\n}\n";
    assert_eq!(hits(PolyLang::Go, go, "CWE-79"), [5, 10]);
    let js = "app.get('/', (req, res) => {\n  const t = req.query.t;\n  if (/^\\d+$/.test(t)) res.send(t);\n  if (/\\d+/.test(t)) res.send(t);\n  if (t.match(/^[a-z]+$/)) { res.send(t); }\n  if (req.query.x) {\n    res.writeHead(200, {'Content-Type': 'application/json'});\n    res.send(t);\n    return;\n  }\n  res.send(t);\n});\n";
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-79"), [4, 11]);
}

#[test]
fn a_fixed_go_program_does_not_run_its_arguments() {
    let go = "package main\nfunc h(w http.ResponseWriter, r *http.Request) {\n\tt := r.FormValue(\"t\")\n\texec.Command(\"convert\", t)\n\texec.Command(\"git\", \"add\", t)\n\texec.Command(\"git\", \"clone\", t)\n\texec.Command(\"git\", t)\n\texec.Command(\"sh\", \"-c\", t)\n\texec.Command(t)\n\texec.CommandContext(ctx, \"convert\", t)\n\texec.CommandContext(ctx, \"bash\", \"-c\", t)\n}\n";
    assert_eq!(hits(PolyLang::Go, go, "CWE-78"), [6, 7, 8, 9, 11]);
}

#[test]
fn go_checks_that_stop_the_program_and_redirects_nobody_can_forge() {
    let go = "package main\nfunc h(w http.ResponseWriter, r *http.Request) {\n\tt := r.FormValue(\"t\")\n\tre := regexp.MustCompile(\"^[\\\\w.-]+$\")\n\tif !re.MatchString(t) {\n\t\tlog.Fatal(\"bad\")\n\t}\n\texec.Command(\"sh\", \"-c\", \"x \"+t)\n\thttp.Redirect(w, r, t, 302)\n\thttp.Redirect(w, r, r.UserAgent(), 302)\n\thttp.Redirect(w, r, r.Header.Get(\"X\"), 302)\n\thttp.Redirect(w, r, r.FormValue(\"u\"), 302)\n}\n";
    assert_eq!(hits(PolyLang::Go, go, "CWE-78"), [0u64; 0]);
    assert_eq!(hits(PolyLang::Go, go, "CWE-601"), [9, 12]);
    let json = "package main\nfunc h(w http.ResponseWriter, r *http.Request) {\n\tt := r.FormValue(\"t\")\n\tb, _ := json.Marshal(t)\n\tw.Write(b)\n\tvar s string\n\tjson.Unmarshal(b, &s)\n\tw.Write([]byte(s))\n}\n";
    assert_eq!(hits(PolyLang::Go, json, "CWE-79"), [8]);
}

#[test]
fn module_constants_and_url_prefix_checks_fix_the_host() {
    let go = "package main\nconst api = \"https://a.com/\"\nfunc h(w http.ResponseWriter, r *http.Request) {\n\tt := r.FormValue(\"t\")\n\thttp.Get(api + t)\n\thttp.Get(base + t)\n\tif strings.HasPrefix(t, \"https://a.com/\") {\n\t\thttp.Redirect(w, r, t, 302)\n\t}\n\tif strings.HasPrefix(t, \"https://a.com\") {\n\t\thttp.Redirect(w, r, t, 302)\n\t}\n}\nfunc g(w http.ResponseWriter, r *http.Request, api string) {\n\thttp.Get(api + r.FormValue(\"t\"))\n}\n";
    assert_eq!(hits(PolyLang::Go, go, "CWE-918"), [6, 15]);
    assert_eq!(hits(PolyLang::Go, go, "CWE-601"), [11]);
    let js = "const HOME = 'https://a.com/';\nlet other = 'https://a.com/';\napp.get('/', (req, res) => {\n  const t = req.query.t;\n  res.redirect(HOME + t);\n  res.redirect(other + t);\n  if (t.startsWith('https://a.com/')) res.redirect(t);\n  if (HOME === t) res.redirect(t);\n});\n";
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-601"), [6]);
}

#[test]
fn a_literal_shell_script_does_not_run_its_parameters() {
    let js = "const cp = require('child_process');\napp.get('/', (req, res) => {\n  const t = req.query.t;\n  cp.spawn('sh', ['-c', 'wc -l \"$1\"', 'sh', t]);\n  cp.spawn('sh', ['-ec', 'wc -l \"$1\"', 'sh', t]);\n  cp.spawn('sh', ['-c', t]);\n  cp.spawn('sh', ['-c', 'wc ' + t, 'sh']);\n  cp.spawn('sh', ['-c', 'eval \"$1\"', 'sh', t]);\n  cp.spawn('node', ['-c', 'x', t]);\n});\n";
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-78"), [6, 7, 8, 9]);
    let go = "package main\nfunc h(w http.ResponseWriter, r *http.Request) {\n\tt := r.FormValue(\"t\")\n\texec.Command(\"sh\", \"-c\", \"wc -l $1\", \"sh\", t)\n\texec.Command(\"sh\", \"-c\", \"wc \"+t)\n}\n";
    assert_eq!(hits(PolyLang::Go, go, "CWE-78"), [5]);
}

#[test]
fn go_path_checks_that_block_traversal() {
    let go = "package main\nfunc h(w http.ResponseWriter, r *http.Request) {\n\tt := r.FormValue(\"t\")\n\tos.ReadFile(filepath.Join(base, filepath.Clean(\"/\"+t)))\n\tos.ReadFile(filepath.Join(base, filepath.Clean(t)))\n\tif filepath.IsLocal(t) {\n\t\tos.ReadFile(t)\n\t}\n}\n";
    assert_eq!(hits(PolyLang::Go, go, "CWE-22"), [5]);
}

#[test]
fn js_expression_bodied_arrows_are_checked() {
    let src = "const h = (req, res) =>\n  res.send('<p>' + req.query.name + '</p>');\nconst ok = (req, res) => res.send('<p>hi</p>');\n";
    assert_eq!(hits(PolyLang::JavaScript, src, "CWE-79"), [2]);
}

#[test]
fn callbacks_see_captured_taint_but_parameters_shadow_it() {
    let src = "function h(req, res) {\n  const q = req.query.q;\n  db.get('SELECT 1', (err, row) => {\n    res.send('<p>' + q + '</p>');\n  });\n  db.get('SELECT 1', (err, q) => {\n    res.send('<p>' + q + '</p>');\n  });\n  items.forEach(q => {\n    res.send('<p>' + q + '</p>');\n  });\n}\n";
    assert_eq!(hits(PolyLang::JavaScript, src, "CWE-79"), [4]);
}

#[test]
fn js_default_value_operators_keep_taint() {
    let src = "function h(req, res) {\n  const a = req.query.a || 'x';\n  res.send('<p>' + a + '</p>');\n  const b = req.query.b ?? 'x';\n  res.send('<p>' + b + '</p>');\n  const c = 'y' || 'x';\n  res.send('<p>' + c + '</p>');\n}\n";
    assert_eq!(hits(PolyLang::JavaScript, src, "CWE-79"), [3, 5]);
}

#[test]
fn csharp_lambda_and_rust_closure_bodies_are_analyzed() {
    let cs = "class A {\n  void F(WebApplication app, SqlConnection conn) {\n    app.MapGet(\"/u\", (HttpRequest request) => {\n      var cmd = new SqlCommand(\"SELECT * FROM t WHERE id = '\" + request.Query[\"id\"] + \"'\", conn);\n    });\n  }\n}\n";
    assert_eq!(hits(PolyLang::CSharp, cs, "CWE-89"), [4]);
    let rs = "fn routes(client: Client) {\n    let f = |Query(q): Query<Params>| {\n        reqwest::get(&q.url)\n    };\n}\n";
    assert_eq!(hits(PolyLang::Rust, rs, "CWE-918"), [3]);
}

#[test]
fn b4_local_sanitizer_and_missing_import_never_refute() {
    // Local `function escapeHtml(s) { return s; }` must NEVER count as an XSS sanitizer.
    let local_def = r#"
    function escapeHtml(s) { return s; }
    function handle(req, res) {
    res.send("<a href='" + escapeHtml(req.query.u) + "'>");
    }
"#;
    let analyses = analyze_poly_source(PolyLang::JavaScript, local_def, None, false).unwrap();
    let handle = analyses
        .iter()
        .find(|((s, e), _)| *s <= 4 && 4 <= *e && (*e - *s) < 4)
        .map(|(_, a)| a)
        .expect("handle analysis");
    assert!(!line_all_safe(handle, 4, CWE_MASK_XSS));

    // Bare `escapeHtml` WITHOUT library import must NOT refute either.
    let no_import = r#"
    function handle(req, res) {
    res.send(escapeHtml(req.query.u));
    }
"#;
    let a = analyze_single(PolyLang::JavaScript, no_import);
    assert!(!line_all_safe(&a, 3, CWE_MASK_XSS));

    // With `import escapeHtml from 'escape-html'` and no local override, it DOES sanitize XSS.
    let imported = r#"
    import escapeHtml from 'escape-html';
    function handle(req, res) {
    res.send(escapeHtml(req.query.u));
    }
"#;
    let analyses = analyze_poly_source(PolyLang::JavaScript, imported, None, false).unwrap();
    let handle = analyses
        .iter()
        .find(|((s, e), _)| *s <= 4 && 4 <= *e && (*e - *s) < 4)
        .map(|(_, a)| a)
        .expect("handle analysis");
    assert!(line_all_safe(handle, 4, CWE_MASK_XSS));
}

#[test]
fn b1_b2_strict_equality_and_short_circuit_ternary_soundness() {
    // `const mode = 0; if (mode === 0) { exec(req.query.c) }` must NOT prune the branch!
    let eq_src = r#"
    function h(req) {
    const mode = 0;
    if (mode === 0) {
        exec(req.query.c);
    }
    }
"#;
    let a = analyze_single(PolyLang::JavaScript, eq_src);
    assert!(
        a.pruned_ranges.iter().all(|&(s, e)| !(s <= 5 && 5 <= e)),
        "mode === 0 branch must not be pruned: {:?}",
        a.pruned_ranges
    );
    assert!(a
        .detected_sinks
        .iter()
        .any(|s| s.line == 5 && s.cwe == "CWE-78"));

    // `let cmd = req.query.c; c && (cmd = "ls"); exec(cmd)` must NOT refute cmd!
    let sc_src = r#"
    function h(req, c) {
    let cmd = req.query.c;
    c && (cmd = "ls");
    exec(cmd);
    }
"#;
    let a = analyze_single(PolyLang::JavaScript, sc_src);
    assert!(!line_all_safe(&a, 5, CWE_MASK_CMDI));

    // Ternary conditional assignment must NOT strong-update both arms!
    let tern_src = r#"
    function h(req, c) {
    let cmd = req.query.c;
    c ? 1 : (cmd = "ls");
    exec(cmd);
    }
"#;
    let a = analyze_single(PolyLang::JavaScript, tern_src);
    assert!(!line_all_safe(&a, 5, CWE_MASK_CMDI));
}

#[test]
fn b3_nested_function_and_iife_mark_incomplete() {
    let nested_js = r#"
    function h(req) {
    let cmd = "ls";
    function pick() { cmd = req.query.c; }
    if (req.query.x) pick();
    exec(cmd);
    }
"#;
    let analyses = analyze_poly_source(PolyLang::JavaScript, nested_js, None, false).unwrap();
    let outer = analyses
        .iter()
        .find(|((s, e), _)| *s == 2 && *e == 7)
        .map(|(_, a)| a)
        .expect("outer h");
    assert!(outer.incomplete);
    assert!(!line_all_safe(outer, 6, CWE_MASK_CMDI));

    let iife_js = r#"
    function h(req) {
    let cmd = "ls";
    (function() { cmd = req.query.c; })();
    exec(cmd);
    }
"#;
    let analyses = analyze_poly_source(PolyLang::JavaScript, iife_js, None, false).unwrap();
    let outer = analyses
        .iter()
        .find(|((s, e), _)| *s == 2 && *e == 6)
        .map(|(_, a)| a)
        .expect("outer h");
    assert!(outer.incomplete);
    assert!(!line_all_safe(outer, 5, CWE_MASK_CMDI));

    let iife_go = r#"
    package main
    func h(r *http.Request) {
    cmd := "ls"
    func() { cmd = r.FormValue("c") }()
    exec.Command("sh", "-c", cmd)
    }
"#;
    let a = analyze_single(PolyLang::Go, iife_go);
    assert!(a.incomplete);
    assert!(!line_all_safe(&a, 6, CWE_MASK_CMDI));
}

#[test]
fn b4_cpp_ref_out_params_and_stream_extraction() {
    let getline_src = r#"
    void run() {
    string cmd = "ls";
    getline(cin, cmd);
    bp::system(cmd);
    }
"#;
    let a = analyze_single(PolyLang::Cpp, getline_src);
    assert!(a.incomplete);
    assert!(!line_all_safe(&a, 5, CWE_MASK_CMDI));

    let stream_src = r#"
    void run() {
    string cmd = "ls";
    cin >> cmd;
    bp::system(cmd);
    }
"#;
    let a = analyze_single(PolyLang::Cpp, stream_src);
    assert!(a.incomplete);
    assert!(!line_all_safe(&a, 5, CWE_MASK_CMDI));
}

#[test]
fn b5_b6_b7_patterns_loops_arrays_and_index_side_effects() {
    let destruct_assign = r#"
    function h(req) {
    let cmd = "ls";
    ({cmd} = req.query);
    exec(cmd);
    }
"#;
    let a = analyze_single(PolyLang::JavaScript, destruct_assign);
    assert!(a.incomplete);
    assert!(!line_all_safe(&a, 5, CWE_MASK_CMDI));

    let for_of = r#"
    function h(req) {
    let f = "a";
    for (f of req.body.fs) fs.readFileSync(f);
    }
"#;
    let a = analyze_single(PolyLang::JavaScript, for_of);
    assert!(!line_all_safe(&a, 4, CWE_MASK_PATH));

    // Array literal + element write / push must never stay constant.
    let arr_rs = r#"
    fn h(user: &str) {
    let mut a = ["log", ""];
    a[1] = user;
    Command::new("git").args(a);
    }
"#;
    let a = analyze_single(PolyLang::Rust, arr_rs);
    assert!(!line_all_safe(&a, 5, CWE_MASK_CMDI));

    let arr_push = r#"
    function h(req) {
    const arr = ["ls"];
    arr.push(req.query.c);
    Bun.spawn(arr);
    }
"#;
    let a = analyze_single(PolyLang::JavaScript, arr_push);
    assert!(!line_all_safe(&a, 5, CWE_MASK_CMDI));
    assert!(a
        .detected_sinks
        .iter()
        .any(|s| s.line == 5 && s.cwe == "CWE-78"));

    // Index side effect `buf[n++] = c` havocs `n` so `if (n == 0)` is NOT pruned!
    let idx_side = r#"
    function h(buf, c) {
    let n = 0;
    buf[n++] = c;
    if (n === 0) {
        exec(c);
    }
    }
"#;
    let a = analyze_single(PolyLang::JavaScript, idx_side);
    assert!(
        a.pruned_ranges.is_empty(),
        "n++ inside buf[n++] must havoc n: {:?}",
        a.pruned_ranges
    );
}

#[test]
fn n7_go_bare_block_shadowing_preserves_outer_taint() {
    let go_src = r#"
    package main
    func h(r *http.Request) {
    cmd := r.FormValue("c")
    {
        cmd := "ls"
        _ = cmd
    }
    exec.Command("sh", "-c", cmd)
    }
"#;
    let a = analyze_single(PolyLang::Go, go_src);
    assert!(!line_all_safe(&a, 9, CWE_MASK_CMDI));
    assert!(a
        .detected_sinks
        .iter()
        .any(|s| s.line == 9 && s.cwe == "CWE-78"));
}

#[test]
fn csharp_initializer_and_generic_calls() {
    let init_src = r#"
    class C {
    void Run(HttpRequest Request) {
        var psi = new ProcessStartInfo("/bin/sh") { Arguments = "-c " + Request.Query["c"] };
    }
    }
"#;
    let a = analyze_single(PolyLang::CSharp, init_src);
    assert!(a.incomplete);
    assert!(!line_all_safe(&a, 4, CWE_MASK_CMDI));

    // C# generic method name extraction (`conn.Query<User>(sql)` -> `"Query"`).
    assert_eq!(extract_method_name("conn.Query<User>"), "Query");
    assert_eq!(
        extract_method_name("db.Select<Dictionary<string, int>>"),
        "Select"
    );
    assert_eq!(extract_method_name("sqlx::query_as::<_, User>"), "query_as");
    assert_eq!(extract_method_name("ptr->exec"), "exec");

    let generic_src = r#"
    class C {
    void Run(IDbConnection conn, HttpRequest Request) {
        var q = Request.Query["q"];
        conn.Query<User>("SELECT * FROM u WHERE n = '" + q + "'");
    }
    }
"#;
    let a = analyze_single(PolyLang::CSharp, generic_src);
    assert!(a
        .detected_sinks
        .iter()
        .any(|s| s.line == 5 && s.cwe == "CWE-89"));
}

#[test]
fn svelte_balanced_braces_and_sibling_dynamic_attr() {
    // Balanced braces inside `{@html DOMPurify.sanitize(x, {ADD_ATTR:['target']})}` must be
    // parsed as safe (no FP augmentation).
    let svelte_opts = r#"<script>
  export let x;
    </script>
    <div>{@html DOMPurify.sanitize(x, {ADD_ATTR:['target']})}</div>
"#;
    let analyses = analyze_poly_source(PolyLang::Svelte, svelte_opts, None, false).unwrap();
    let tmpl = &analyses.last().unwrap().1;
    assert!(
        tmpl.detected_sinks.is_empty(),
        "DOMPurify with options object must not FP: {:?}",
        tmpl.detected_sinks
    );
    assert!(line_all_safe(tmpl, 4, CWE_MASK_XSS));

    // A sibling dynamic attribute (`href={url}`) on the same line must prevent refutation!
    let svelte_sibling = r#"<script>
  export let x;
  export let url;
    </script>
    <a href={url}>{@html DOMPurify.sanitize(x)}</a>
"#;
    let analyses = analyze_poly_source(PolyLang::Svelte, svelte_sibling, None, false).unwrap();
    let tmpl = &analyses.last().unwrap().1;
    assert!(tmpl.detected_sinks.is_empty());
    assert!(!line_all_safe(tmpl, 5, CWE_MASK_XSS));
}

#[test]
fn length_member_is_unknown_not_tainted() {
    let src = r#"
    function h(req, db) {
    db.query("SELECT * FROM t LIMIT " + req.body.items.length);
    }
"#;
    let a = analyze_single(PolyLang::JavaScript, src);
    assert!(
        a.detected_sinks.is_empty(),
        "`.length` must not FP as SQLi: {:?}",
        a.detected_sinks
    );
    assert!(!line_all_safe(&a, 3, CWE_MASK_SQLI));
}

#[test]
fn step_budget_exhaustion_never_suppresses_standalone_ast_detectors_js_and_rust() {
    // Build a giant JS function that exceeds MAX_POLY_STEPS before reaching
    // standalone security detectors (ReDoS, JWT alg:'none', hardcoded JWT secret, jwt.decode).
    let mut js = String::from("function giantHandler(token, payload) {\n  let acc = 0;\n");
    for i in 0..MAX_POLY_STEPS / 2 {
        js.push_str(&format!("  acc = acc + {i} + 1;\n"));
    }
    js.push_str(
        r#"
  const evilRe = /(a+)+$/;
  jwt.verify(token, key, { algorithms: ['none'] });
  jwt.sign(payload, "super-hardcoded-jwt-secret-key-12345");
  return acc;
}
"#,
    );
    let js_a = analyze_single(PolyLang::JavaScript, &js);
    assert!(
        js_a.incomplete,
        "giant JS function should exhaust MAX_POLY_STEPS and set incomplete=true"
    );
    assert!(
        js_a.detected_sinks
            .iter()
            .any(|s| s.rule_id == "otto.verifier.js.redos"),
        "ReDoS must still fire after step budget exhaustion: {:?}",
        js_a.detected_sinks
    );
    assert!(
        js_a.detected_sinks
            .iter()
            .any(|s| s.rule_id == "otto.verifier.js.jwt-alg-none"),
        "JWT alg:none must still fire after step budget exhaustion: {:?}",
        js_a.detected_sinks
    );
    assert!(
        js_a.detected_sinks
            .iter()
            .any(|s| s.rule_id == "otto.verifier.js.jwt-hardcoded-secret"),
        "Hardcoded JWT secret must still fire after step budget exhaustion: {:?}",
        js_a.detected_sinks
    );

    // Giant Rust function exceeding MAX_POLY_STEPS before `danger_accept_invalid_certs(true)`.
    let mut rs = String::from("fn giant_client() {\n    let mut n = 0;\n");
    for i in 0..MAX_POLY_STEPS / 2 {
        rs.push_str(&format!("    n = n + {i} + 1;\n"));
    }
    rs.push_str(
        r#"
    let _safe = reqwest::Client::builder().danger_accept_invalid_certs(false).build();
    let _unsafe = reqwest::Client::builder().danger_accept_invalid_certs(true).build();
}
"#,
    );
    let rs_a = analyze_single(PolyLang::Rust, &rs);
    assert!(
        rs_a.incomplete,
        "giant Rust function should exhaust MAX_POLY_STEPS"
    );
    let tls_hits: Vec<&SinkObservation> = rs_a
        .detected_sinks
        .iter()
        .filter(|s| s.cwe == "CWE-295")
        .collect();
    assert_eq!(
        tls_hits.len(),
        1,
        "danger_accept_invalid_certs(true) must fire (and (false) must stay TN): {:?}",
        rs_a.detected_sinks
    );
}

#[test]
fn a_check_that_a_path_is_inside_a_folder_clears_it() {
    let cs = r#"class A : Controller {
  public IActionResult Get(string name) {
    if (!IsPathWithinDirectory(root, name)) return BadRequest();
    var path = Path.Join(root, name);
    return PhysicalFile(path, "image/png");
  }
  public IActionResult Raw(string name) {
    if (!IsLongEnough(root, name)) return BadRequest();
    var path = Path.Join(root, name);
    return PhysicalFile(path, "image/png");
  }
}
"#;
    assert_eq!(hits(PolyLang::CSharp, cs, "CWE-22"), [10]);
    let js = "app.get('/', (req, res) => {\n  const p = path.join(ROOT, req.query.f);\n  if (!isPathInside(p, ROOT)) return res.end();\n  fs.readFile(p, cb);\n});\napp.get('/b', (req, res) => {\n  const p = path.join(ROOT, req.query.f);\n  if (isPathInside(p, ROOT)) return res.end();\n  fs.readFile(p, cb);\n});\n";
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-22"), [9]);
}

#[test]
fn what_an_unknown_function_returns_is_not_known_to_be_a_page_or_a_link() {
    let js = "app.get('/', (req, res) => {\n  const t = req.query.t;\n  if (a) return res.redirect(safeCallback(t));\n  if (b) return res.redirect(t.trim());\n  if (c) return res.send(lib.render(t));\n  if (d) return res.send('<p>' + t);\n  db.query('SELECT ' + find(t));\n  fs.readFile(DIR + '/' + find(t), cb);\n  res.redirect(String(t));\n});\n";
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-601"), [4, 9]);
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-79"), [6]);
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-89"), [7]);
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-22"), [8]);
    assert_eq!(
        safe_lines(PolyLang::JavaScript, js, CWE_MASK_REDIRECT),
        [0u64; 0]
    );
    let go = "package main\nfunc h(w http.ResponseWriter, r *http.Request) {\n\tt := r.FormValue(\"t\")\n\thttp.Redirect(w, r, clean(t), 302)\n\thttp.Redirect(w, r, t, 302)\n\tdb.Query(\"SELECT \" + clean(t))\n}\n";
    assert_eq!(hits(PolyLang::Go, go, "CWE-601"), [5]);
    assert_eq!(hits(PolyLang::Go, go, "CWE-89"), [6]);
}

#[test]
fn the_path_of_the_current_page_leads_to_no_other_site() {
    let js = "document.location = document.location.pathname + '/timeslider';\nwindow.location.href = location.pathname;\nwindow.location.href = location.hash.slice(1);\nlink.href = location.pathname + '/x';\nel.innerHTML = location.pathname;\n";
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-601"), [3]);
}

#[test]
fn js_libraries_that_put_the_text_in_their_result_are_known() {
    let js = "import names from 'classnames/dedupe';\nimport * as dates from 'date-fns';\nimport other from 'some-lib';\nimport qs from 'query-string';\nfunction f() {\n  const t = window.name;\n  document.body.innerHTML = names(t);\n  document.body.innerHTML = dates.format(now, t);\n  document.body.innerHTML = DateTime.now().toFormat(t);\n  document.body.innerHTML = '<b>'.concat(t);\n  document.body.innerHTML = other(t);\n  location.href = qs.parse(location.search).to;\n}\n";
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-79"), [7, 8, 9, 10]);
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-601"), [12]);
}

#[test]
fn a_file_function_from_another_module_is_not_the_file_system() {
    let run = |import: &str| {
        hits(PolyLang::TypeScript, &format!("{import}\nexport default async function h(req, res) {{\n  const f = await readFile(req.query.p);\n}}\n"), "CWE-22")
    };
    assert_eq!(run("import { readFile } from '@acme/storage';"), [0u64; 0]);
    assert_eq!(
        run("import { writeFile,\n  readFile } from './storage';"),
        [0u64; 0]
    );
    assert_eq!(run("import { readFile } from 'node:fs/promises';"), [3]);
    assert_eq!(run("import { other } from '@acme/storage';"), [3]);
    let made = "import { makeDirectory } from 'make-dir';\nfunction h(req) {\n  makeDirectory(req.query.p);\n}\n";
    assert_eq!(hits(PolyLang::JavaScript, made, "CWE-22"), [3]);
}

#[test]
fn text_added_to_the_current_address_stays_on_the_site() {
    let js = "function f(n) {\n  location.href = window.location.href + 'p/' + encodeURIComponent(n);\n  location.href = location.href.split('=')[1];\n  a.href = location.href + '/x';\n  location.href = `${window.location.href}p/${encodeURIComponent(n)}`;\n  a.href = `${window.location.href}p/${n}`;\n  location.href = `${location.href.split('=')[1]}p`;\n}\n";
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-601"), [3, 7]);
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-79"), [0u64; 0]);
}

#[test]
fn go_redirects_to_https_on_the_same_host() {
    let go = "package main\nfunc h(c *gin.Context) {\n\thost := c.Request.Host\n\tif i := strings.LastIndex(host, \":\"); i != -1 {\n\t\thost = host[:i]\n\t}\n\tc.Redirect(302, fmt.Sprintf(\"https://%s%s\", host, c.Request.RequestURI))\n\tc.Redirect(302, fmt.Sprintf(\"https://%s%s\", c.Query(\"h\"), c.Request.RequestURI))\n\tc.Redirect(302, fmt.Sprintf(\"https://%s%s\", host, c.Query(\"p\")))\n}\n";
    assert_eq!(hits(PolyLang::Go, go, "CWE-601"), [8, 9]);
}

#[test]
fn cs_archive_entries_checked_among_other_conditions_are_safe() {
    let cs = r#"class A {
  void Restore(ZipArchive zip, string target) {
    var root = Path.GetFullPath(target) + Path.DirectorySeparatorChar;
    foreach (var item in zip.Entries) {
      var to = Path.GetFullPath(Path.Combine(target, Path.GetRelativePath("data", item.FullName)));
      if (!item.FullName.EndsWith("x") || !to.StartsWith(root, StringComparison.Ordinal) || Path.EndsInDirectorySeparator(item.FullName)) {
        continue;
      }
      Directory.CreateDirectory(Path.GetDirectoryName(to)!);
      item.ExtractToFile(to, true);
    }
    foreach (var item in zip.Entries) {
      var to = Path.GetFullPath(Path.Combine(target, item.FullName));
      if (!item.FullName.EndsWith("x") && !to.StartsWith(root, StringComparison.Ordinal)) {
        continue;
      }
      Directory.CreateDirectory(Path.GetDirectoryName(to)!);
    }
  }
}
"#;
    assert_eq!(hits(PolyLang::CSharp, cs, "CWE-22"), [17]);
}

#[test]
fn what_skips_a_round_of_the_loop_is_not_there_after_the_check() {
    let js = "function f(req) {\n  for (const p of req.query.names) {\n    if (!/^[a-z]+$/.test(p)) continue;\n    fs.readFile('/d/' + p);\n  }\n  let last = 'a';\n  for (const p of req.query.names) {\n    if (!/^[a-z]+$/.test(p)) { last = p; break; }\n  }\n  fs.readFile('/d/' + last);\n  for (const p of req.query.names) {\n    let q = 'a';\n    switch (k) { case 1: if (z) { q = p; break; } }\n    fs.readFile('/d/' + q);\n  }\n}\n";
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-22"), [10, 14]);
    let go = "package main\nfunc h(w http.ResponseWriter, r *http.Request) {\n\tfor _, p := range r.URL.Query()[\"p\"] {\n\t\tif strings.Contains(p, \"..\") {\n\t\t\tcontinue\n\t\t}\n\t\tos.ReadFile(\"/d/\" + p)\n\t}\n\tfor _, p := range r.URL.Query()[\"p\"] {\n\t\tif strings.Contains(p, \"..\") {\n\t\t\tlog.Print(p)\n\t\t}\n\t\tos.ReadFile(\"/d/\" + p)\n\t}\n}\n";
    assert_eq!(hits(PolyLang::Go, go, "CWE-22"), [13]);
}

#[test]
fn what_a_cs_service_returns_is_not_known_to_be_a_link() {
    let cs = r#"class C : Controller {
  public async Task<IActionResult> A(string id, string q, string fileName) {
    var app = await apps.GetApp(id, null);
    var res = await apps.ViewLink(app);
    if (a) return Redirect(res);
    if (b) return Redirect(await _files.GetFileUrl(Request.Root(), id));
    if (c) return Redirect(QueryHelpers.AddQueryString(Url.Checkout(id), Request.Query));
    if (d) return Redirect(QueryHelpers.AddQueryString(id, "a", "b"));
    if (e) return Redirect(id.Trim());
    if (f) return Redirect(string.Format("{0}", id));
    if (g) return Redirect(Uri.UnescapeDataString(id));
    if (h) return Redirect(Own(id));
    return File.ReadAllText(await _files.GetPath(fileName));
  }
  string Own(string x) { return x + "/"; }
}
"#;
    assert_eq!(hits(PolyLang::CSharp, cs, "CWE-601"), [8, 9, 10, 11, 12]);
    assert_eq!(hits(PolyLang::CSharp, cs, "CWE-22"), [13]);
}

#[test]
fn js_switch_cases_are_followed() {
    let js = "function f(req) {\n  let q = 'a';\n  switch (k) {\n    case 1:\n      q = req.query.q;\n      break;\n    default:\n      fs.readFile('/d/' + req.query.p);\n  }\n  fs.readFile('/d/' + q);\n}\n";
    assert_eq!(hits(PolyLang::JavaScript, js, "CWE-22"), [8, 10]);
    let go = "package main\nfunc h(w http.ResponseWriter, r *http.Request) {\n\tvar q string\n\tb := \"b\"\n\tswitch k {\n\tcase 1:\n\t\tq = r.FormValue(\"q\")\n\tcase 2:\n\t\tb = r.FormValue(\"q\")\n\t\treturn\n\tdefault:\n\t\tq = \"a\"\n\t}\n\tos.ReadFile(\"/d/\" + q)\n\tos.ReadFile(\"/d/\" + b)\n}\n";
    assert_eq!(hits(PolyLang::Go, go, "CWE-22"), [14]);
}

#[test]
fn go_session_cookies_need_the_secure_flag() {
    let go = r#"package main

import "net/http"

const cookieName = "app_session"

func direct(w http.ResponseWriter, token string) {
	http.SetCookie(w, &http.Cookie{Name: "auth", Value: token, Path: "/"})
	http.SetCookie(w, &http.Cookie{Name: "auth", Value: token, Secure: true})
	http.SetCookie(w, &http.Cookie{Name: "auth", Value: token, Secure: isHTTPS})
}

func variable(w http.ResponseWriter, token string) {
	c := http.Cookie{Name: "sid", Value: token}
	c.HttpOnly = true
	http.SetCookie(w, &c)
}

func setLater(w http.ResponseWriter, token string) {
	c := &http.Cookie{Name: "sid", Value: token}
	if !devMode {
		c.Secure = true
	}
	http.SetCookie(w, c)
}

func changedElsewhere(w http.ResponseWriter, token string) {
	c := &http.Cookie{Name: "sid", Value: token}
	harden(c)
	http.SetCookie(w, c)
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-614"), [8, 14]);
    let returned = r#"package main

import "net/http"

const cookieName = "app_session"

func returned(s *Session) (*http.Cookie, error) {
	return &http.Cookie{
		Name:     cookieName,
		Value:    hex.EncodeToString(s.Data[:]),
		HttpOnly: true,
	}, nil
}
"#;
    assert_eq!(hits(PolyLang::Go, returned, "CWE-614"), [8]);
    // The flag may be set by the caller.
    let set_by_caller =
        format!("{returned}\nfunc send(c *http.Cookie) {{\n\tc.Secure = true\n}}\n");
    assert!(hits(PolyLang::Go, &set_by_caller, "CWE-614").is_empty());
}

#[test]
fn go_cookies_that_hold_no_login_or_are_removed_are_fine() {
    let go = r#"package main

import "net/http"

func removed(w http.ResponseWriter, token string) string {
	http.SetCookie(w, &http.Cookie{Name: "session", Value: token, MaxAge: -1})
	http.SetCookie(w, &http.Cookie{Name: "session", Value: "", Path: "/"})
	http.SetCookie(w, &http.Cookie{Name: "session", Value: token, Expires: time.Unix(0, 0)})
	http.SetCookie(w, &http.Cookie{Name: "session", Value: token, Expires: time.Now().Add(-time.Hour)})
	c := &http.Cookie{Name: "session", Value: token}
	c.MaxAge = -1
	http.SetCookie(w, c)
	return ""
}

func harmless(w http.ResponseWriter, theme string, token string) {
	http.SetCookie(w, &http.Cookie{Name: "theme", Value: theme})
	http.SetCookie(w, &http.Cookie{Name: "lang", Value: theme})
	http.SetCookie(w, &http.Cookie{Name: "csrf_token", Value: token})
	http.SetCookie(w, &http.Cookie{Name: "page", Value: strconv.Itoa(n)})
	http.SetCookie(w, &other.Cookie{Name: "session", Value: token})
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-614"), [0u64; 0]);
}

#[test]
fn go_cookies_a_client_sends_need_no_secure_flag() {
    let go = r#"package main

import "net/http"

func fetch(token string) {
	req, _ := http.NewRequest("GET", "https://example.com", nil)
	req.AddCookie(&http.Cookie{Name: "session", Value: token})
	c := &http.Cookie{Name: "session", Value: token}
	req.AddCookie(c)
	client.SetCookie(&http.Cookie{Name: "session", Value: token})
	jar.SetCookies(u, []*http.Cookie{{Name: "session", Value: token}})
}

func build(token string) *http.Cookie {
	return &http.Cookie{Name: "session", Value: token}
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-614"), [0u64; 0]);
}

#[test]
fn gin_session_cookies_with_secure_false() {
    let go = r#"package main

func login(c *gin.Context, token string, theme string) {
	c.SetCookie("session", token, 3600, "/", "", false, true)
	c.SetCookie("session", token, 3600, "/", "", true, true)
	c.SetCookie("session", token, 3600, "/", "", secure, true)
	c.SetCookie("session", token, -1, "/", "", false, true)
	c.SetCookie("session", "", 3600, "/", "", false, true)
	c.SetCookie("theme", theme, 3600, "/", "", false, true)
	c.SetCookie("csrf_token", token, 3600, "/", "", false, false)
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-614"), [4]);
}

#[test]
fn go_input_written_into_html() {
    let go = r#"package main

func bad(c *gin.Context) {
	name := c.Query("name")
	page := fmt.Sprintf("<p>%s</p>", name)
	c.Data(200, "text/html; charset=utf-8", []byte(page))
	c.Header("Content-Type", "text/html")
	c.Writer.Write([]byte("<b>" + name + "</b>"))
}

func badPlainHTTP(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("Content-Type", "text/html")
	name := r.URL.Query().Get("name")
	w.Write([]byte("<b>" + name + "</b>"))
	fmt.Fprint(w, fmt.Sprintf("<b>%s</b>", name))
}

func good(c *gin.Context) {
	name := c.Query("name")
	c.Data(200, "text/html", []byte(fmt.Sprintf("<p>%s</p>", html.EscapeString(name))))
	c.Data(200, "text/html", []byte("<p>"+template.HTMLEscapeString(name)+"</p>"))
	n, _ := strconv.Atoi(name)
	c.Data(200, "text/html", []byte(fmt.Sprintf("<p>%d</p>", n)))
	body, _ := json.Marshal(name)
	c.Data(200, "application/json", body)
	c.Data(200, gin.MIMEJSON, []byte(name))
	c.Data(200, "text/plain", []byte(name))
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-79"), [6, 8, 14, 15]);
}

#[test]
fn go_token_claims_written_into_html() {
    let go = r#"package main

import "github.com/coreos/go-oidc/v3/oidc"

func parseJWT(p string) ([]byte, error) {
	parts := strings.Split(p, ".")
	payload, err := base64.RawURLEncoding.DecodeString(parts[1])
	return payload, err
}

func callback(c *gin.Context) {
	tok, _ := conf.Exchange(c, c.Query("code"))
	raw, ok := tok.Extra("id_token").(string)
	if !ok {
		return
	}
	payload, err := parseJWT(raw)
	if err != nil {
		return
	}
	user := utils.Json.Get(payload, "sub").ToString()
	page := fmt.Sprintf("<script>login('%s', '%s')</script>", user, newToken())
	c.Data(200, "text/html; charset=utf-8", []byte(page))
	safe := fmt.Sprintf("<p>%s</p>", html.EscapeString(user))
	c.Data(200, "text/html; charset=utf-8", []byte(safe))
	own := fmt.Sprintf("<p>%s</p>", newToken())
	c.Data(200, "text/html; charset=utf-8", []byte(own))
}

func verified(w http.ResponseWriter, r *http.Request) {
	idToken, err := verifier.Verify(r.Context(), stored)
	var claims struct{ Email string }
	if err := idToken.Claims(&claims); err != nil {
		return
	}
	w.Header().Set("Content-Type", "text/html")
	fmt.Fprint(w, "<p>"+claims.Email+"</p>")
	fmt.Fprint(w, "<p>"+html.EscapeString(claims.Email)+"</p>")
	os.ReadFile("/users/" + claims.Email)
	http.Redirect(w, r, claims.Email, 302)
}

func signed(w http.ResponseWriter, r *http.Request) {
	claims := &Claims{}
	jwt.ParseWithClaims(r.Header.Get("Authorization"), claims, key)
	w.Header().Set("Content-Type", "text/html")
	w.Write([]byte("<p>" + claims.Name + "</p>"))
	w.Write([]byte("<p>" + template.HTMLEscapeString(claims.Name) + "</p>"))
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-79"), [23, 37, 47]);
    // The service that signed the token chose the shape of the value.
    assert_eq!(hits(PolyLang::Go, go, "CWE-22"), [0u64; 0]);
    assert_eq!(hits(PolyLang::Go, go, "CWE-601"), [0u64; 0]);
}

#[test]
fn go_values_that_cannot_change_a_query_or_an_address() {
    let go = r#"package main

func list(c *gin.Context) {
	u := query.User
	q := db.Where(u.Name.Eq(c.Query("name")))
	q = q.Or("name LIKE ?", c.Query("q"))
	db.Where(q).Find(&users)
	db.Where("name = '" + c.Query("name") + "'").Find(&users)
	db.Where("id = " + strconv.Itoa(cast.ToInt(c.Query("id")))).Find(&users)
}

func login(w http.ResponseWriter, r *http.Request) {
	state := r.URL.Query().Get("state")
	http.Redirect(w, r, conf.AuthCodeURL(state), http.StatusFound)
	params := url.Values{}
	params.Set("state", state)
	http.Redirect(w, r, params.Encode(), http.StatusFound)
	http.Redirect(w, r, state, http.StatusFound)
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-89"), [8]);
    assert_eq!(hits(PolyLang::Go, go, "CWE-601"), [18]);
}

#[test]
fn go_path_checks_by_pattern_and_by_name() {
    let go = r#"package main

var fileRe = regexp.MustCompile(`^\d{6}_full\.json$`)
var looseRe = regexp.MustCompile(`\d{6}_full\.json$`)

func isManagedPath(path string) bool {
	configured := filepath.Clean(settings.KeyPath())
	return path == settings.DefaultPath || path == configured
}

func isKnownPath(path string) bool {
	return path == settings.DefaultPath || path != ""
}

func pattern(w http.ResponseWriter, r *http.Request) {
	name := r.FormValue("name")
	if !fileRe.MatchString(name) {
		return
	}
	os.ReadFile("/data/" + name)
}

func loose(w http.ResponseWriter, r *http.Request) {
	name := r.FormValue("name")
	if !looseRe.MatchString(name) {
		return
	}
	os.ReadFile("/data/" + name)
}

func managed(w http.ResponseWriter, r *http.Request) {
	path := r.FormValue("path")
	if !isManagedPath(path) {
		return
	}
	os.ReadFile(path)
}

func read(w http.ResponseWriter, r *http.Request) {
	path := r.FormValue("path")
	if !isKnownPath(path) {
		return
	}
	os.ReadFile(path)
}

func unread(w http.ResponseWriter, r *http.Request) {
	path := r.FormValue("path")
	if !store.IsRegisteredPath(path) {
		return
	}
	os.ReadFile(path)
}

func other(w http.ResponseWriter, r *http.Request) {
	path := r.FormValue("path")
	if !store.IsLongPath(path) {
		return
	}
	os.ReadFile(path)
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-22"), [28, 44, 60]);
    // Proven by a check that was read, not by the name of one that was not.
    let safe = safe_lines(PolyLang::Go, go, CWE_MASK_PATH);
    assert!(safe.contains(&36) && !safe.contains(&52));
}

#[test]
fn go_passwords_in_logs_and_defaults() {
    let go = r#"package main

func reset(user *User, passwordHash string) {
	pwd := randomText(12)
	log.Printf("new password for %s: %s", user.Name, pwd)
	logger.Info("reset", zap.String("password", user.Password))
	log.Printf("reset the password of %s", user.Name)
	log.Printf("hash %s", passwordHash)
	fmt.Println(pwd)
}

func folder(c Config) {
	pwd, _ := os.Getwd()
	log.Printf("started in %s, %v", pwd, c.FallbackToPassword)
}

func defaults() Config {
	return Config{
		AdminPassword: "abc123",
		DBPassword:    os.Getenv("DB_PASSWORD"),
		RootPassword:  "",
		AdminPasswd:   "ADMIN_PASSWORD",
		UserPassword:  "label",
	}
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-532"), [5, 6]);
    assert_eq!(hits(PolyLang::Go, go, "CWE-798"), [19]);
}

#[test]
fn go_accounts_every_installation_starts_with() {
    let go = r#"package main

func setUp(store Store) error {
	if store.Count() == 0 {
		return store.Create(model.AccountDTO{
			Username: "owner",
			Password: "gopher",
		})
	}
	return nil
}

func defaults() Config {
	return Config{DefaultUser: DefaultUser{Name: "admin", Pass: "admin"}}
}

func safe(name, password string) {
	create(User{Name: "admin", Password: randomText(16)})
	create(User{Name: name, Password: "gopher"})
	create(User{Name: "admin", Password: ""})
	create(User{Name: "admin", Password: "<your password>"})
	connect(BasicAuth{Username: "root", Password: "gopher"})
}

func initDevData() {
	create(User{Name: "admin", Password: "gopher"})
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-798"), [7, 14]);
    let helper = go.replace("package main", "package testutil");
    assert_eq!(hits(PolyLang::Go, &helper, "CWE-798"), [0u64; 0]);
}

#[test]
fn go_encryption_keys_fixed_in_the_source() {
    let go = r#"package main

var fileKey = []byte("0123456789abcdef")

const textKey = "0123456789abcdef"

func direct(key []byte) {
	aes.NewCipher(fileKey)
	aes.NewCipher([]byte(textKey))
	aes.NewCipher(key)
	local := []byte("0123456789abcdef")
	des.NewCipher(local)
	random := make([]byte, 16)
	rand.Read(random)
	aes.NewCipher(random)
	aes.NewCipher([]byte(os.Getenv("KEY")))
}

func seal(data, key []byte) []byte {
	block, _ := aes.NewCipher(pad(key))
	return run(block, data)
}

func callers(data []byte, conf Config) {
	seal(data, fileKey)
	seal(data, conf.Key)
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-321"), [8, 9, 12, 25]);
}

#[test]
fn go_checks_for_the_own_site_guard_redirects() {
    let run = |check: &str, helper: &str| {
        let go = format!(
            "package main\nfunc a(w http.ResponseWriter, r *http.Request) {{\n\tto := r.FormValue(\"to\")\n\tif {check} {{\n\t\tto = \"/\"\n\t}}\n\thttp.Redirect(w, r, to, 302)\n}}\n{helper}"
        );
        hits(PolyLang::Go, &go, "CWE-601")
    };
    let none = [0u64; 0];
    assert_eq!(run("!urls.IsSameSite(to)", ""), none);
    assert_eq!(run("!web.IsCurrentSiteURL(r.Context(), to)", ""), none);
    assert_eq!(run("!urls.IsLong(to)", ""), [7]);
    assert_eq!(run("urls.IsNotSameSite(to)", ""), [7]);
    // A check in this file has to look at the host.
    let good = "func isSameSite(to string) bool {\n\treturn !strings.HasPrefix(to, \"//\") && to[0] == '/'\n}\n";
    assert_eq!(run("!isSameSite(to)", good), none);
    let bad = "func isSameSite(to string) bool {\n\treturn len(to) > 0\n}\n";
    assert_eq!(run("!isSameSite(to)", bad), [7]);
}

#[test]
fn go_cleaned_escaped_paths_stay_on_the_host() {
    let go = r#"package main
func a(w http.ResponseWriter, r *http.Request) {
	http.Redirect(w, r, path.Clean(r.URL.EscapedPath()), 302)
}
func b(w http.ResponseWriter, r *http.Request) {
	http.Redirect(w, r, path.Clean(r.FormValue("to")), 302)
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-601"), [6]);
}

#[test]
fn go_records_found_by_an_id_are_no_input() {
    let go = r#"package main
func a(w http.ResponseWriter, r *http.Request) {
	file, err := db.Files().GetByUUID(r.Context(), r.FormValue("id"))
	os.Open(file.LocalPath())
}
func b(w http.ResponseWriter, r *http.Request) {
	os.Open(r.FormValue("id"))
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-22"), [7]);
}

#[test]
fn go_archive_checks_count_whatever_the_entry_is_called() {
    let go = r#"package main
func a(zipFile *zip.File, dir string) error {
	path := filepath.Join(dir, zipFile.Name)
	if !strings.HasPrefix(path, dir) {
		return errBad
	}
	_, err := os.Create(path)
	return err
}
func b(zipFile *zip.File, dir string) error {
	path := filepath.Join(dir, zipFile.Name)
	_, err := os.Create(path)
	return err
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-22"), [12]);
}

#[test]
fn go_servers_need_a_time_limit() {
    let go = r#"package main
func a() {
	s := &http.Server{Addr: ":80", Handler: h, ReadHeaderTimeout: time.Second}
	s.ListenAndServe()
}
func b() {
	s := &http.Server{Addr: ":80", Handler: h}
	s.ListenAndServe()
}
func c() {
	s := &http.Server{Addr: ":81", Handler: h}
	s.ListenAndServe()
}
"#;
    // One finding a file.
    assert_eq!(hits(PolyLang::Go, go, "CWE-400"), [7]);
    let later = go.replace("func b() {", "func b() {\n\tt.ReadTimeout = time.Second");
    assert_eq!(hits(PolyLang::Go, &later, "CWE-400"), [0u64; 0]);
}

#[test]
fn go_passwords_compared_or_hashed_without_care() {
    let go = r#"package main
func login(name, password string) bool {
	u := find(name)
	if u.Password != password {
		return false
	}
	return decodePassword(pass) == u.Password
}
func other(u *User, password, oldPassword string, form Form) {
	if u.Password == "" || form.Password != password || u.Password != oldPassword {
		return
	}
	if bcrypt.CompareHashAndPassword(u.PasswordHash, []byte(password)) != nil {
		return
	}
}
func change(u *User, password string) {
	if u.Password != password {
		u.Password = password
	}
}
func stored(u *User, page string) {
	save(utils.MD5(u.Password), utils.GetMd5("salt:"+u.Password))
	save(utils.MD5(page), utils.MD5(u.Name+u.Password))
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-208"), [4, 7]);
    assert_eq!(hits(PolyLang::Go, go, "CWE-328"), [23]);
    let double = go.replace("package main", "package mailtest");
    assert_eq!(hits(PolyLang::Go, &double, "CWE-208"), [0u64; 0]);
}

#[test]
fn go_secrets_compared_as_text() {
    let go = r#"package main
func check(key *Key, accessSecret string, s *Service, c Config, apiKey string) error {
	if key.AccessSecret != accessSecret {
		return fmt.Errorf("incorrect access secret for key %s", key.Name)
	}
	if apiKey == "" || c.GetAPIKey() != apiKey {
		return ErrUnauthorized
	}
	if app.Secret != s.ClientSecret {
		return errors.New("invalid client secret")
	}
	return nil
}
func quiet(key *Key, secret, newSecret, token, claimToken string, form Form) error {
	if subtle.ConstantTimeCompare([]byte(key.Secret), []byte(secret)) != 1 {
		return errors.New("invalid secret")
	}
	if key.Secret != secret {
		key.Secret = secret
	}
	if key.Secret != newSecret || job.ClaimToken != claimToken {
		return errors.New("invalid state")
	}
	if form.Secret != "" && form.Secret != secret {
		return errors.New("invalid: two secrets given")
	}
	if c.ClientSecret != other.ClientSecret {
		return errors.New("mismatch")
	}
	if token.Type != tokenType || lexer.Token != ident {
		return errors.New("invalid token")
	}
	return nil
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-208"), [3, 6, 9]);
}

#[test]
fn go_names_with_password_that_hold_a_kind() {
    let go = r#"package main
func a(password string) {
	log.Infof("used %s", auth.TypePassword)
	log.Infof("used %s", password)
	log.Infof("up to %d characters", text.ClipPassword)
}
"#;
    assert_eq!(hits(PolyLang::Go, go, "CWE-532"), [4]);
}

#[test]
fn go_address_checks_and_opened_files_end_the_input() {
    let none = [0u64; 0];
    let run = |check: &str, more: &str| {
        let go = format!("package main\nfunc h(w http.ResponseWriter, r *http.Request) {{\n\tto := r.FormValue(\"to\")\n\tif {check} {{\n\t\treturn\n\t}}\n\thttp.Get(to)\n}}\n{more}");
        hits(PolyLang::Go, &go, "CWE-918")
    };
    assert_eq!(run("!sites.IsTargetAllowed(app, to)", ""), none);
    assert_eq!(run("!sites.IsPluginAllowed(app, to)", ""), [7]);
    let asks = "func isTargetAllowed(app, to string) bool {\n\treturn sites.CheckLogin(app, to) == nil\n}\n";
    assert_eq!(run("!isTargetAllowed(app, to)", asks), none);
    let bad = "func isTargetAllowed(app, to string) bool {\n\treturn app != \"\"\n}\n";
    assert_eq!(run("!isTargetAllowed(app, to)", bad), [7]);

    let made = |check: &str| {
        let go = format!("package main\nfunc h(w http.ResponseWriter, r *http.Request) {{\n\tto, ok := returnURL(r.FormValue(\"to\"))\n\tif !ok {{\n\t\treturn\n\t}}\n\thttp.Redirect(w, r, to, 302)\n}}\nfunc returnURL(next string) (string, bool) {{\n\tu, err := url.Parse(next)\n\tif {check} {{\n\t\treturn \"\", false\n\t}}\n\treturn next, true\n}}\n");
        hits(PolyLang::Go, &go, "CWE-601")
    };
    assert_eq!(made("err != nil || !slices.Contains(hosts, u.Host)"), none);
    assert_eq!(made("err != nil || u.Host == \"\""), [7]);

    let go = "package main\nfunc h(w http.ResponseWriter, r *http.Request) {\n\tname := r.FormValue(\"name\")\n\tfile, err := assets.Open(name)\n\tdata, err := io.ReadAll(file)\n\tw.Write(data)\n\tw.Write([]byte(name))\n}\n";
    assert_eq!(hits(PolyLang::Go, go, "CWE-79"), [7]);
}

#[test]
fn go_values_compared_with_two_texts_are_one_of_them() {
    let run = |check: &str| {
        let go = format!("package main\nfunc h(w http.ResponseWriter, r *http.Request) {{\n\tto := r.FormValue(\"to\")\n\tif {check} {{\n\t\thttp.Redirect(w, r, to, 302)\n\t}}\n}}\n");
        hits(PolyLang::Go, &go, "CWE-601")
    };
    assert_eq!(run("to == \"/a\" || to == \"/b\""), [0u64; 0]);
    assert_eq!(run("(to == \"/a\" || to == \"/b\") && ok"), [0u64; 0]);
    assert_eq!(run("to == \"/a\" || mode == \"b\""), [5]);
}

#[test]
fn a_query_after_a_checked_address_changes_no_host() {
    let run = |text: &str| {
        let go = format!("package main\nfunc h(w http.ResponseWriter, r *http.Request) {{\n\tto := r.FormValue(\"to\")\n\tif !sites.IsValidRedirectURL(to, r.Host) {{\n\t\treturn\n\t}}\n\thttp.Redirect(w, r, fmt.Sprintf(\"{text}\", to, r.FormValue(\"s\")), 302)\n}}\n");
        hits(PolyLang::Go, &go, "CWE-601")
    };
    assert_eq!(run("%s?state=%s"), [0u64; 0]);
    assert_eq!(run("%s%s"), [7]);
}
