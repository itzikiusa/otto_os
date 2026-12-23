use super::super::polyglot::{analyze_poly_in, PolyLang};
use super::*;

/// The Go module `example.com/app` with these files.
fn project(files: &[(&str, &str)]) -> Arc<GoProject> {
    let mut all: HashMap<PathBuf, String> = files
        .iter()
        .map(|(path, text)| (PathBuf::from(path), (*text).to_owned()))
        .collect();
    all.insert(
        "go.mod".into(),
        "module example.com/app\n\ngo 1.24\n".into(),
    );
    GoProject::in_memory(all)
}

/// Lines of `api/api.go` with a detected sink for `cwe`, when `files` are around it.
fn hits(api: &str, files: &[(&str, &str)], cwe: &str) -> Vec<u64> {
    let home = GoHome::new(&project(files), "api/api.go", api);
    let mut lines: Vec<u64> = analyze_poly_in(PolyLang::Go, api, None, false, Some(home))
        .expect("parse")
        .iter()
        .flat_map(|(_, analysis)| &analysis.detected_sinks)
        .filter(|sink| sink.cwe == cwe)
        .map(|sink| sink.line)
        .collect();
    lines.sort_unstable();
    lines.dedup();
    lines
}

/// A handler that reads `name` from the request and then runs `lines`, the first of them on line 11.
fn handler(lines: &str) -> String {
    format!(
        "package api\n\nimport (\n\t\"net/http\"\n\n\t\"example.com/app/pkg/clean\"\n)\n\nfunc h(w http.ResponseWriter, r *http.Request) {{\n\tname := r.FormValue(\"name\")\n{lines}\n}}\n"
    )
}

/// Whether opening what `clean.Text(name)` returns is reported.
fn opens(helper: &str) -> bool {
    let api = handler("\tos.Open(clean.Text(name))");
    !hits(&api, &[("pkg/clean/text.go", helper)], "CWE-22").is_empty()
}

/// Whether opening `name` is reported after `clean.Check(name)` was asked in `test`.
fn opens_after(test: &str, helper: &str) -> bool {
    let api = handler(&format!("\t{test}\n\t\treturn\n\t}}\n\tos.Open(name)"));
    !hits(&api, &[("pkg/clean/check.go", helper)], "CWE-22").is_empty()
}

#[test]
fn functions_and_imports_are_found_in_formatted_files() {
    let source = "package p\n\nimport (\n\t\"os\"\n\tfp \"path/filepath\"\n\t\"example.com/x/v2\"\n\t_ \"embed\"\n)\n\nfunc a() {\n}\n\nfunc (s *Set[T]) b(x int) int { return x }\n\nfunc c[T any](x T) {\n\tif true {\n\t}\n}\n";
    let names: Vec<String> = functions(source)
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(names, ["a", "Set.b", "c"]);
    let (_, last) = functions(source).pop().expect("three functions");
    assert!(source[last].starts_with("func c[") && source.ends_with("}\n"));
    let mut known: Vec<_> = imported(&import_text(source)).into_iter().collect();
    known.sort();
    let want = [
        ("fp", "path/filepath"),
        ("os", "os"),
        ("x", "example.com/x/v2"),
    ];
    let known: Vec<(&str, &str)> = known
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    assert_eq!(known[known.len() - 3..], want);
}

#[test]
fn packages_outside_the_module_are_not_looked_for() {
    let project = project(&[]);
    let from = Path::new("api");
    assert_eq!(
        project.folder_of(from, "example.com/app/pkg/clean"),
        Some("pkg/clean".into())
    );
    for other in ["example.com/apple/x", "example.com/app/../x", "strings"] {
        assert_eq!(project.folder_of(from, other), None, "{other}");
    }
}

#[test]
fn a_loop_that_keeps_single_characters_cleans_the_text() {
    let filter = |test: &str| {
        format!(
            "package clean\n\nfunc Text(s string) string {{\n\tif s == \"\" || len(s) > 64 {{\n\t\treturn \"\"\n\t}}\n\tb := make([]byte, 0, len(s))\n\tfor i := 0; i < len(s); i++ {{\n\t\tc := s[i]\n\t\tif {test} {{\n\t\t\tb = append(b, c)\n\t\t}}\n\t}}\n\treturn string(b)\n}}\n\nfunc isWord(c byte) bool {{\n\treturn c >= 'a' && c <= 'z' || c >= '0' && c <= '9' || c == '-'\n}}\n\nfunc isPrintable(c byte) bool {{\n\treturn c >= ' ' && c <= '~'\n}}\n"
        )
    };
    assert!(!opens(&filter("isWord(c)")));
    assert!(!opens(&filter("c != '/' && c != '\\\\' && c != '.'")));
    assert!(opens(&filter("isPrintable(c)")));
    assert!(opens(&filter("c != ';'")));
}

#[test]
fn strings_map_cleans_the_text_when_it_drops_what_matters() {
    let mapped = |arm: &str| {
        format!(
            "package clean\n\nimport \"strings\"\n\nfunc Text(s string) string {{\n\treturn strings.Map(func(r rune) rune {{\n\t\tswitch r {{\n\t\tcase {arm}:\n\t\t\treturn -1\n\t\t}}\n\t\treturn r\n\t}}, s)\n}}\n"
        )
    };
    assert!(!opens(&mapped("'/', '\\\\', '.', ' '")));
    assert!(opens(&mapped("' ', '\"', ';'")));
}

#[test]
fn a_function_that_hands_the_text_back_leaves_it_input() {
    assert!(opens(
        "package clean\n\nfunc Text(s string) string {\n\treturn s\n}\n"
    ));
    assert!(opens(
        "package clean\n\nfunc Text(s string) string {\n\treturn \"/srv/\" + s\n}\n"
    ));
    // Only the first of several results is followed.
    let api = handler("\tfirst, rest := clean.Cut(name)\n\tos.Open(first)");
    let cut = |results: &str| {
        let text = format!(
            "package clean\n\nfunc Cut(s string) (string, string) {{\n\treturn {results}\n}}\n"
        );
        hits(&api, &[("pkg/clean/cut.go", &text)], "CWE-22")
    };
    assert_eq!(cut("s, \"all\""), [12]);
    assert_eq!(cut("\"all\", s"), [0u64; 0]);
}

#[test]
fn a_function_that_refuses_parent_steps_makes_the_joined_path_safe() {
    let api = handler("\tos.Open(filepath.Join(\"/srv\", clean.Text(name)))");
    let helper = |refused: &str| {
        format!(
            "package clean\n\nimport \"strings\"\n\nfunc Text(s string) string {{\n\tif strings.Contains(s, \"{refused}\") {{\n\t\treturn \"\"\n\t}}\n\treturn s\n}}\n"
        )
    };
    let found = |refused| hits(&api, &[("pkg/clean/text.go", &helper(refused))], "CWE-22");
    assert_eq!(found(".."), [0u64; 0]);
    assert_eq!(found("~"), [11]);
}

#[test]
fn a_check_in_another_package_proves_what_it_checks() {
    let yes_or_no = |bad: &str| {
        format!(
            "package clean\n\nfunc Check(s string) bool {{\n\tif len(s) != 16 {{\n\t\treturn false\n\t}}\n\tfor _, r := range s {{\n\t\tif {bad} {{\n\t\t\treturn false\n\t\t}}\n\t}}\n\treturn true\n}}\n"
        )
    };
    let strict = yes_or_no("(r < '0' || r > '9') && (r < 'a' || r > 'z')");
    let loose = yes_or_no("r == ' '");
    assert!(!opens_after("if !clean.Check(name) {", &strict));
    assert!(opens_after("if !clean.Check(name) {", &loose));
    // Only names that failed the check get to the file.
    assert!(opens_after("if clean.Check(name) {", &strict));
}

#[test]
fn a_check_that_returns_an_error_counts_when_there_was_none() {
    let check = |pattern: &str| {
        format!(
            "package clean\n\nimport (\n\t\"errors\"\n\t\"regexp\"\n)\n\nvar known = regexp.MustCompile(`{pattern}`)\n\nfunc Check(s string) error {{\n\tif !known.MatchString(s) {{\n\t\treturn errors.New(\"bad name\")\n\t}}\n\treturn nil\n}}\n"
        )
    };
    let test = "if err := clean.Check(name); err != nil {";
    assert!(!opens_after(test, &check("^[a-z0-9]+$")));
    assert!(opens_after(test, &check("[a-z0-9]+")));
    assert!(opens_after(
        "if err := clean.Check(name); err == nil {",
        &check("^[a-z0-9]+$")
    ));
}

#[test]
fn a_helper_that_compares_with_the_folder_returns_a_safe_path() {
    let api = handler(
        "\tfile, ok := clean.Inside(\"/srv\", name)\n\tif !ok {\n\t\treturn\n\t}\n\tos.Open(file)",
    );
    let helper = |test: &str| {
        format!(
            "package clean\n\nimport (\n\t\"path/filepath\"\n\t\"strings\"\n)\n\nfunc Inside(base, name string) (string, bool) {{\n\tfile := filepath.Join(base, name)\n\trel, err := filepath.Rel(base, file)\n\tif {test} {{\n\t\treturn \"\", false\n\t}}\n\treturn file, true\n}}\n"
        )
    };
    let found = |test| hits(&api, &[("pkg/clean/inside.go", &helper(test))], "CWE-22");
    let checked = "err != nil || strings.HasPrefix(rel, \"..\")";
    assert_eq!(found(checked), [0u64; 0]);
    assert_eq!(found("err != nil"), [15]);
}

#[test]
fn what_a_store_returns_for_a_key_is_not_a_path_the_request_wrote() {
    let quiet =
        handler("\tos.Open(cache.Find(name))\n\tfile := s.files.GetByID(name)\n\tos.Open(file)");
    assert_eq!(hits(&quiet, &[], "CWE-22"), [0u64; 0]);
    let open = handler("\tos.Open(s.GetPath(name))\n\tos.Open(s.resolve(name))\n\tos.Open(name)");
    assert_eq!(hits(&open, &[], "CWE-22"), [11, 12, 13]);
}

#[test]
fn cleaned_text_is_also_safe_in_addresses_and_pages() {
    let api = handler(
        "\thttp.Get(\"https://\" + clean.Text(name))\n\thttp.Redirect(w, r, clean.Text(name), 302)",
    );
    let strict = "package clean\n\nimport \"strings\"\n\nfunc Text(s string) string {\n\treturn strings.Map(func(r rune) rune {\n\t\tif r >= 'a' && r <= 'z' {\n\t\t\treturn r\n\t\t}\n\t\treturn -1\n\t}, s)\n}\n";
    let same = "package clean\n\nfunc Text(s string) string {\n\treturn s\n}\n";
    for cwe in ["CWE-918", "CWE-601"] {
        assert!(hits(&api, &[("pkg/clean/text.go", strict)], cwe).is_empty());
    }
    let open = hits(&api, &[("pkg/clean/text.go", same)], "CWE-918");
    assert_eq!(open, [11]);
}

#[test]
fn numbers_and_base_names_under_any_import_name_are_safe() {
    let api = |import: &str, line: &str| {
        format!(
            "package api\n\nimport (\n\t{import}\n)\n\nfunc h(w http.ResponseWriter, r *http.Request) {{\n\tvar in Form\n\tjson.NewDecoder(r.Body).Decode(&in)\n\tname := r.FormValue(\"name\")\n\t{line}\n}}\n"
        )
    };
    let alias = "fp \"path/filepath\"";
    for (line, reported) in [
        ("os.Open(fp.Join(root, strconv.Itoa(in.ID)))", false),
        ("os.Open(fp.Join(root, in.Name))", true),
        ("os.Open(fp.Join(root, fp.Base(name)))", false),
        ("os.Open(fp.Join(root, fp.Dir(name)))", true),
        ("os.Open(root + \"/\" + fp.Base(name))", false),
        ("os.Open(root + \"/\" + name)", true),
        (
            "os.Open(fmt.Sprintf(\"%s/avatar/%s\", root, fp.Base(name)))",
            false,
        ),
        ("os.Open(fmt.Sprintf(\"%s/avatar/%s\", root, name))", true),
    ] {
        let found = hits(&api(alias, line), &[], "CWE-22");
        assert_eq!(!found.is_empty(), reported, "{line}");
    }
}

#[test]
fn packages_are_read_from_the_folder_of_the_project() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("pkg/clean");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(dir.path().join("go.mod"), "module example.com/app\n").unwrap();
    let helper = "package clean\n\nimport \"path/filepath\"\n\nfunc Text(s string) string {\n\treturn filepath.Base(s)\n}\n\nfunc Same(s string) string {\n\treturn s\n}\n";
    std::fs::write(folder.join("text.go"), helper).unwrap();
    let project = GoProject::on_disk(dir.path());
    let api = handler("\tos.Open(filepath.Join(root, clean.Text(name)))\n\tos.Open(filepath.Join(root, clean.Same(name)))");
    let home = GoHome::new(&project, "api/api.go", &api);
    let found: Vec<u64> = analyze_poly_in(PolyLang::Go, &api, None, false, Some(home))
        .expect("parse")
        .iter()
        .flat_map(|(_, analysis)| &analysis.detected_sinks)
        .filter(|sink| sink.cwe == "CWE-22")
        .map(|sink| sink.line)
        .collect();
    assert_eq!(found, [12]);
}
