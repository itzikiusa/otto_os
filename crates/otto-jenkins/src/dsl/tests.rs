use super::*;

const APP: &str = include_str!("../../../../dev/jenkins-sandbox/git/repos/app/Jenkinsfile");

fn names(nodes: &[OutlineNode]) -> Vec<String> {
    nodes
        .iter()
        .map(|n| format!("{}:{}", n.kind, n.name))
        .collect()
}

#[test]
fn declarative_model_of_the_harness_pipeline() {
    let p = parse(APP);
    assert!(p.errors.is_empty(), "{:?}", p.errors);
    assert_eq!(p.kind(), PipelineKind::Declarative);
    let lib: Vec<_> = p.annotations().map(|a| a.name.as_str()).collect();
    assert_eq!(lib, ["Library"]);
    let pl = p.pipeline().unwrap();
    let sections: Vec<_> = pl.sections.iter().map(|s| s.name).collect();
    assert_eq!(sections, ["agent", "options", "parameters", "stages"]);
    let stages: Vec<_> = pl.stages.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(stages, ["Build", "Test", "Archive"]);
    let test = &pl.stages[1];
    assert_eq!(test.nesting, Nesting::Parallel);
    let par: Vec<_> = test.children.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(par, ["Unit", "Lint"]);
    assert_eq!(
        test.children[0]
            .post
            .iter()
            .map(|s| s.name)
            .collect::<Vec<_>>(),
        ["always"]
    );
    // Build's steps: sayHello(params.GREETING) and the sh with its single-quoted script.
    let build = &pl.stages[0];
    let Stmt::Call(say) = &build.steps[0] else {
        panic!("{:?}", build.steps[0])
    };
    assert_eq!(say.name, "sayHello");
    let Stmt::Call(sh) = &build.steps[1] else {
        panic!()
    };
    assert_eq!(sh.name, "sh");
    let script = sh.first_string().unwrap();
    assert_eq!(script.quote, Quote::Single);
    assert!(
        script.interpolations.is_empty(),
        "single quotes never interpolate"
    );
    assert_eq!(p.line_col(sh.name_span.start), (21, 17));
    // options: timeout(time: 30, unit: 'MINUTES') with named arguments.
    let options = pl.section("options").unwrap().call;
    let Stmt::Call(timeout) = &options.body()[0] else {
        panic!()
    };
    assert_eq!(timeout.name, "timeout");
    assert!(matches!(timeout.named("time"), Some(Expr::Number(_))));
    assert!(matches!(timeout.named("unit"), Some(Expr::Str(s)) if s.value(p.text()) == "MINUTES"));
    let all: Vec<_> = pl.all_stages().iter().map(|s| s.name.clone()).collect();
    assert_eq!(all, ["Build", "Test", "Unit", "Lint", "Archive"]);
}

#[test]
fn outline_of_a_declarative_pipeline() {
    let p = parse(APP);
    let o = outline(&p);
    assert_eq!(names(&o), ["pipeline:pipeline"]);
    let root = &o[0];
    assert_eq!(
        names(&root.children),
        [
            "section:agent",
            "section:options",
            "section:parameters",
            "stage:Build",
            "stage:Test",
            "stage:Archive"
        ]
    );
    let build = &root.children[3];
    assert_eq!(names(&build.children), ["step:sayHello", "step:sh"]);
    assert_eq!(
        build.children[1].detail.as_deref(),
        Some("echo \"building for ${TARGET:-dev}\"; sleep \"${SLEEP_SECONDS:…")
    );
    let test = &root.children[4];
    assert_eq!(test.detail.as_deref(), Some("parallel"));
    assert_eq!(names(&test.children), ["stage:Unit", "stage:Lint"]);
    assert_eq!(names(&test.children[0].children), ["step:sh", "post:post"]);
    assert_eq!(
        names(&test.children[0].children[1].children),
        ["post:always"]
    );
    assert_eq!(
        root.children[5].children[0].detail.as_deref(),
        Some("out/*.txt")
    );
    // The selection of a stage is its name; the span covers the whole stage.
    assert_eq!(build.selection.of(p.text()), "'Build'");
    assert!(
        build.span.of(p.text()).starts_with("stage('Build') {")
            && build.span.of(p.text()).ends_with('}')
    );
}

const SCRIPTED: &str = r#"#!groovy
import groovy.json.JsonSlurper

def label = env.BRANCH_NAME == 'main' ? 'linux' : 'any'

node(label) {
    stage('Checkout') {
        checkout scm
    }
    stage("Build ${env.BUILD_NUMBER}") {
        def out = sh(script: 'make build', returnStdout: true)
            .trim()
        if (out =~ /error\/fatal/) {
            error 'build failed'
        } else {
            echo "built: $out"
        }
    }
    parallel unit: {
        sh './unit.sh'
    }, lint: {
        sh './lint.sh'
    }
    docker.image('node:20').inside('-u root') {
        sh 'npm ci'
    }
}

@NonCPS
def parse(String text) {
    return new JsonSlurper().parseText(text)
}

class Helper implements Serializable {
    def steps
    Helper(steps) { this.steps = steps }
    void greet(String who) {
        steps.echo "hi ${who}"
    }
}
"#;

#[test]
fn scripted_pipeline_tree_and_outline() {
    let p = parse(SCRIPTED);
    assert!(p.errors.is_empty(), "{:?}", p.errors);
    assert_eq!(p.kind(), PipelineKind::Scripted);
    assert!(matches!(&p.body[0], Stmt::Import { path, .. } if path == "groovy.json.JsonSlurper"));
    assert!(matches!(&p.body[1], Stmt::Assign { declared: true, .. }));
    let o = outline(&p);
    assert_eq!(names(&o), ["step:node", "function:parse", "class:Helper"]);
    assert_eq!(o[0].detail, None, "node(label) has no string to show");
    assert_eq!(
        names(&o[0].children),
        [
            "stage:Checkout",
            "stage:Build ${env.BUILD_NUMBER}",
            "parallel:parallel",
            "step:docker.image('node:20').inside"
        ]
    );
    assert_eq!(names(&o[0].children[0].children), ["step:checkout"]);
    // The if / else bodies are looked through.
    assert_eq!(
        names(&o[0].children[1].children),
        ["step:error", "step:echo"]
    );
    let par = &o[0].children[2];
    assert_eq!(names(&par.children), ["branch:unit", "branch:lint"]);
    assert_eq!(names(&par.children[1].children), ["step:sh"]);
    assert_eq!(
        par.children[1].children[0].detail.as_deref(),
        Some("./lint.sh")
    );
    assert_eq!(o[1].detail.as_deref(), Some("(String text)"));
    assert_eq!(names(&o[2].children), ["step:Helper", "method:greet"]);
    let Stmt::Def { annotations, .. } = &p.body[3] else {
        panic!("{:?}", p.body[3])
    };
    assert_eq!(annotations[0].name, "NonCPS");
    // Every call is visited: the chained .trim(), the sh under it, JsonSlurper's parseText.
    let mut calls = Vec::new();
    p.for_each_call(&mut |c| calls.push(c.name.as_str()));
    for want in [
        "node",
        "trim",
        "sh",
        "error",
        "echo",
        "parallel",
        "inside",
        "image",
        "parseText",
    ] {
        assert!(calls.contains(&want), "{want} missing from {calls:?}");
    }
}

#[test]
fn strings_quotes_and_interpolations() {
    let src = "x = 'a $b'\ny = \"c ${d.e} $f.g h\"\nz = '''t\n$u'''\nw = \"\"\"${v}\"\"\"\nr = s =~ /a\\/b$c/\nq = n / 2 / m\nd = $/x$y/$\n";
    let p = parse(src);
    assert!(p.errors.is_empty(), "{:?}", p.errors);
    let strs: Vec<&StrLit> = p
        .tokens
        .iter()
        .filter_map(|t| match &t.kind {
            TokenKind::Str(s) => Some(s),
            _ => None,
        })
        .collect();
    let quotes: Vec<_> = strs.iter().map(|s| s.quote).collect();
    assert_eq!(
        quotes,
        [
            Quote::Single,
            Quote::Double,
            Quote::TripleSingle,
            Quote::TripleDouble,
            Quote::Slashy,
            Quote::DollarSlashy
        ]
    );
    assert!(strs[0].interpolations.is_empty());
    let interps: Vec<_> = strs[1]
        .interpolations
        .iter()
        .map(|s| StrLit::interpolation_expr(*s, src))
        .collect();
    assert_eq!(interps, ["d.e", "f.g"]);
    assert!(strs[2].interpolations.is_empty());
    assert_eq!(strs[3].interpolations.len(), 1);
    assert_eq!(strs[4].value(src), "a\\/b$c");
    assert_eq!(
        StrLit::interpolation_expr(strs[4].interpolations[0], src),
        "c"
    );
    assert_eq!(strs[5].value(src), "x$y");
    // n / 2 / m is a division, not a slashy string.
    let divs = p
        .tokens
        .iter()
        .filter(|t| t.kind == TokenKind::Op && t.span.of(src) == "/")
        .count();
    assert_eq!(divs, 2);
}

#[test]
fn definite_syntax_errors_are_placed() {
    let p = parse("pipeline {\n  stages {\n    stage('A') {\n      steps { sh 'x' }\n  }\n}\n");
    assert_eq!(p.errors.len(), 1, "{:?}", p.errors);
    assert_eq!(p.line_col(p.errors[0].span.start), (1, 10));
    assert!(p.errors[0].message.contains("never closed"));
    let p = parse("steps {\n  sh 'unterminated\n}\n");
    assert_eq!(p.errors.len(), 1, "{:?}", p.errors);
    assert_eq!(p.line_col(p.errors[0].span.start), (2, 6));
    let p = parse("foo(a, [1, 2)\n");
    assert_eq!(p.errors.len(), 1, "{:?}", p.errors);
    assert_eq!(p.slice(p.errors[0].span), "[");
    let p = parse("a }\n");
    assert!(p.errors[0].message.starts_with("Unexpected"));
    let p = parse("/* open\nsh 'x'\n");
    assert!(p.errors[0].message.contains("comment"));
    // Brackets inside strings, GStrings and comments are not code.
    let p = parse("sh \"echo ${[a: '}'].a} {\" // (\n/* ] */ x = '('\n");
    assert!(p.errors.is_empty(), "{:?}", p.errors);
}

#[test]
fn positions_in_characters_and_utf16() {
    let src = "echo 'é😀'\nsh 'x'\n";
    let p = parse(src);
    let Stmt::Call(sh) = &p.body[1] else { panic!() };
    assert_eq!(p.line_col(sh.name_span.start), (2, 1));
    let close = src.find("'\n").unwrap();
    assert_eq!(p.line_col(close), (1, 9));
    // é is one UTF-16 unit, 😀 two.
    assert_eq!(p.lsp_position(close), (0, 9));
    assert_eq!(p.offset_of_lsp(0, 9), close);
    assert_eq!(p.offset_of_lsp(0, 7), close - 4);
    assert_eq!(p.offset_of_line_col(1, 9), close);
    assert_eq!(p.offset_of_line_col(2, 99), src.len() - 1);
    assert_eq!(p.offset_of_lsp(9, 0), src.len());
}

#[test]
fn command_calls_named_args_chains_and_closures() {
    let src = "withCredentials([string(credentialsId: 'tok', variable: 'TOKEN')]) {\n  sh \"curl -H ${TOKEN}\"\n  sh script: 'ls', returnStdout: true\n}\nenvironment {\n  FOO = 'x'\n  T = credentials('t')\n}\nagent { docker { image 'maven:3' } }\nparallel(\n  a: { echo 'a' },\n  b: { echo 'b' }\n)\n";
    let p = parse(src);
    assert!(p.errors.is_empty(), "{:?}", p.errors);
    let Stmt::Call(wc) = &p.body[0] else { panic!() };
    let Some(Expr::List { items, .. }) = wc.args.first().map(|a| &a.value) else {
        panic!("{:?}", wc.args)
    };
    let Expr::Call(binding) = &items[0] else {
        panic!()
    };
    assert!(matches!(binding.named("variable"), Some(Expr::Str(s)) if s.value(src) == "TOKEN"));
    let Stmt::Call(curl) = &wc.body()[0] else {
        panic!()
    };
    let lit = curl.first_string().unwrap();
    assert_eq!(
        StrLit::interpolation_expr(lit.interpolations[0], src),
        "TOKEN"
    );
    let Stmt::Call(ls) = &wc.body()[1] else {
        panic!()
    };
    assert!(!ls.parens);
    assert_eq!(
        ls.args
            .iter()
            .filter_map(|a| a.name.as_deref())
            .collect::<Vec<_>>(),
        ["script", "returnStdout"]
    );
    let Stmt::Call(env) = &p.body[1] else {
        panic!()
    };
    assert!(
        matches!(&env.body()[1], Stmt::Assign { declared: false, value: Expr::Call(c), .. } if c.name == "credentials")
    );
    let Stmt::Call(agent) = &p.body[2] else {
        panic!()
    };
    let Stmt::Call(docker) = &agent.body()[0] else {
        panic!()
    };
    let Stmt::Call(image) = &docker.body()[0] else {
        panic!()
    };
    assert_eq!(image.first_string().unwrap().value(src), "maven:3");
    let Stmt::Call(par) = &p.body[3] else {
        panic!()
    };
    assert_eq!(par.args.len(), 2);
    assert!(matches!(&par.args[1].value, Expr::Closure(b) if b.body.len() == 1));
}

#[test]
fn matrix_and_sequential_stages() {
    let src = "pipeline {\n agent none\n stages {\n  stage('M') {\n   matrix {\n    axes { axis { name 'OS'; values 'linux', 'mac' } }\n    stages { stage('Build') { steps { echo \"on ${OS}\" } } }\n   }\n  }\n  stage('Seq') { stages { stage('One') { steps { echo '1' } } } }\n }\n post { always { echo 'done' } failure { echo 'bad' } }\n}\n";
    let p = parse(src);
    assert!(p.errors.is_empty(), "{:?}", p.errors);
    let pl = p.pipeline().unwrap();
    assert_eq!(pl.stages[0].nesting, Nesting::Matrix);
    assert_eq!(pl.stages[0].children[0].name, "Build");
    assert_eq!(pl.stages[1].nesting, Nesting::Sequential);
    assert_eq!(pl.stages[1].children[0].name, "One");
    assert_eq!(
        pl.post.iter().map(|s| s.name).collect::<Vec<_>>(),
        ["always", "failure"]
    );
    let o = outline(&p);
    assert_eq!(
        names(&o[0].children),
        ["section:agent", "stage:M", "stage:Seq", "post:post"]
    );
    assert_eq!(o[0].children[0].detail.as_deref(), Some("none"));
}

#[test]
fn library_step_files_and_typed_methods() {
    let src =
        include_str!("../../../../dev/jenkins-sandbox/git/repos/demo-lib/vars/deployApp.groovy");
    let p = parse(src);
    assert!(p.errors.is_empty());
    let o = outline(&p);
    assert_eq!(names(&o), ["function:call"]);
    assert_eq!(o[0].detail.as_deref(), Some("(Map args = [:])"));
    assert_eq!(names(&o[0].children), ["step:echo"]);
    let p = parse("String greet(String who) {\n  return \"hi\"\n}\nMap<String, List<String>> m = [:]\necho msg\n");
    assert!(matches!(&p.body[0], Stmt::Def { name, .. } if name == "greet"));
    assert!(matches!(&p.body[1], Stmt::Assign { declared: true, .. }));
    assert!(
        matches!(&p.body[2], Stmt::Call(c) if c.name == "echo" && c.args.len() == 1),
        "{:?}",
        p.body[2]
    );
}

#[test]
fn any_prefix_and_deep_nesting_terminate() {
    for cut in (0..APP.len()).filter(|i| APP.is_char_boundary(*i)) {
        let p = parse(&APP[..cut]);
        let _ = outline(&p);
    }
    for cut in (0..SCRIPTED.len()).filter(|i| SCRIPTED.is_char_boundary(*i)) {
        let _ = outline(&parse(&SCRIPTED[..cut]));
    }
    let deep = format!("{}{}", "a(".repeat(5000), ")".repeat(5000));
    assert!(parse(&deep).errors.is_empty());
    let deep = "{".repeat(5000);
    assert_eq!(parse(&deep).errors.len(), 5000);
    let _ = parse("@ ( ) . ?. -> :: [ : ] = == \"\\");
}
