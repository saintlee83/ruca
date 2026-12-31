use super::*;
use std::fs;

fn scan(explorer: &Explorer, call: Option<Call>) -> io::Result<Index> {
    let (_keep, wanted) = Wanted::new();
    Scan::new(explorer, call).run(&wanted, Instant::now() + index::TIME)
}

fn types(index: &Index, file: &str) -> Vec<(String, &'static str)> {
    let mut symbols = index
        .symbols
        .iter()
        .filter(|symbol| symbol.path.as_path() == Path::new(file))
        .map(|symbol| (symbol.name.clone(), symbol.kind))
        .collect::<Vec<_>>();
    symbols.sort();
    symbols
}

#[test]
fn declarations_in_all_grammars_ignore_strings_comments_and_local_variables() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    type Fixture<'a> = (&'a str, &'a str, &'a [(&'a str, &'a str)]);
    let files: &[Fixture<'_>] = &[
        (
            "a.rs",
            r#"
// fn decoy() {}
pub struct Entry { name: String }
impl Entry { pub fn save(&self) { let key = "fn fake() {}"; } }
trait Reader { fn read(&self); }
pub enum Fruit { Pear }
macro_rules! make { () => { 0 }; }
const ANSWER: i32 = 42;
fn r#async() {}
"#,
            &[
                ("Entry", "struct"),
                ("name", "field"),
                ("save", "function"),
                ("Reader", "trait"),
                ("read", "function"),
                ("Fruit", "enum"),
                ("Pear", "variant"),
                ("make", "macro"),
                ("ANSWER", "constant"),
                ("async", "function"),
            ],
        ),
        (
            "a.ts",
            r#"
interface Task { run(): void; name: string }
export type Id = string;
export const schedule = async (task: Task) => { const x = 0; await task.run(); };
export class Worker { ready(): boolean { return true; } }
enum Weekday { Mon, Tue = 2 }
"#,
            &[
                ("Task", "interface"),
                ("run", "method"),
                ("name", "field"),
                ("Id", "type"),
                ("schedule", "function"),
                ("Worker", "class"),
                ("ready", "method"),
                ("Weekday", "enum"),
                ("Mon", "variant"),
                ("Tue", "variant"),
            ],
        ),
        (
            "a.tsx",
            "export function Card<T>(props: T) { return <span>{props}</span> }",
            &[("Card", "function")],
        ),
        (
            "a.jsx",
            "const Row = () => <p>function fake() {'{}'}</p>;",
            &[("Row", "function")],
        ),
        (
            "a.mjs",
            "export function $paint() {}\nclass List { #start() {} }",
            &[
                ("$paint", "function"),
                ("List", "class"),
                ("#start", "method"),
            ],
        ),
        (
            "a.py",
            r#"
# def decoy(): pass
class Source:
    @staticmethod
    async def 읽기(n: int):
        local = "def fake(): pass"
        return n
work = lambda n: n
"#,
            &[
                ("Source", "class"),
                ("읽기", "function"),
                ("work", "function"),
            ],
        ),
        (
            "a.go",
            r#"
package demo
type Point struct { X, Y int }
const A, B = 1, 2
func (p Point) Move(x int) { y := x; _ = y }
func Start() {}
"#,
            &[
                ("Point", "type"),
                ("X", "field"),
                ("Y", "field"),
                ("A", "constant"),
                ("B", "constant"),
                ("Move", "method"),
                ("Start", "function"),
            ],
        ),
    ];
    for (file, text, _) in files {
        fs::write(tmp.path().join(file), text)?;
    }
    let explorer = Explorer::open(tmp.path())?;
    let index = scan(&explorer, None)?;
    assert!(!index.partial);
    for (file, _, expected) in files {
        let mut names: Vec<_> = expected
            .iter()
            .map(|(name, kind)| (name.to_string(), *kind))
            .collect();
        names.sort();
        assert_eq!(types(&index, file), names, "{file}");
    }
    Ok(())
}

#[test]
fn definitions_use_the_buffer_exact_case_and_language_but_allow_js_from_ts() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    fs::write(root.join("caller.ts"), "old()")?;
    fs::write(root.join("helpers.cjs"), "function old() {}")?;
    fs::write(root.join("other.rs"), "fn 읽기() {}")?;
    fs::write(root.join("lib.tsx"), "const 읽기 = () => null;")?;
    fs::write(root.join("wrong.ts"), "function Foo() {}")?;
    let mut explorer = Explorer::open(root)?;
    explorer.preview("helpers.cjs".into())?;
    let open = "\n/* 한글 */ function 읽기() {}";
    explorer.documents[0].text = open.into();
    explorer.preview("caller.ts".into())?;
    let code = "// 읽기\nconst text = '읽기';\n읽기(); foo();";
    explorer.documents[1].text = code.into();
    let here = |byte, caret| {
        Some(Call {
            path: "caller.ts".into(),
            byte,
            caret,
        })
    };
    for byte in [code.find('읽').unwrap(), code.find("'읽").unwrap() + 1] {
        assert!(scan(&explorer, here(byte, true)).is_err());
    }
    let end = code.find('(').unwrap();
    assert!(scan(&explorer, here(end, false)).is_err());
    let index = scan(&explorer, here(end, true))?;
    assert_eq!(index.exact.as_deref(), Some("읽기"));
    assert_eq!(index.symbols.len(), 2, "{:?}", index.symbols);
    let symbol = index
        .symbols
        .iter()
        .find(|s| s.path.as_path() == Path::new("helpers.cjs"))
        .unwrap();
    let position = symbol.source().position.unwrap();
    assert_eq!(position.byte(open), open.find("읽기").unwrap());
    assert_eq!((symbol.line, symbol.column), (2, 19));
    let absent = scan(&explorer, here(code.find("foo").unwrap(), true))?;
    assert!(absent.symbols.is_empty());
    let all = scan(&explorer, None)?;
    assert!(all.symbols.iter().all(|symbol| symbol.name != "old"));
    assert_eq!(
        fs::read_to_string(root.join("helpers.cjs"))?,
        "function old() {}"
    );
    Ok(())
}

#[test]
fn variables_and_parameters_are_scoped_to_the_enclosing_function() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let cases = [
        (
            "a.rs",
            "fn other(x: i32) { let p = x; }\nfn add(x: i32) { let p = x; p + x; }",
        ),
        (
            "b.ts",
            "function other(x: number) { const p = x; }\nfunction add(x: number) { const p = x; return p + x; }",
        ),
        (
            "c.py",
            "def other(x):\n    p = x\ndef add(x):\n    p = x\n    return p + x\n",
        ),
        (
            "d.go",
            "package test\nfunc other(x int) { p := x }\nfunc add(x int) int { p := x; return p + x }",
        ),
    ];
    let mut explorer = Explorer::open(root)?;
    for (file, text) in cases {
        fs::write(root.join(file), text)?;
        explorer.preview(file.into())?;
        for name in ['x', 'p'] {
            let call = Call {
                path: file.into(),
                byte: text.rfind(name).unwrap(),
                caret: true,
            };
            let index = scan(&explorer, Some(call))?;
            assert_eq!(index.symbols.len(), 1, "{file} {name}: {:?}", index.symbols);
            let pos = index.symbols[0].source().position.unwrap();
            let expected = text.find("add(").unwrap();
            assert_eq!(
                pos.byte(text),
                expected + text[expected..].find(name).unwrap(),
                "{file}"
            );
        }
    }
    Ok(())
}

#[test]
fn only_bounded_regular_sources_in_the_workspace_contribute() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("workspace");
    fs::create_dir(&root)?;
    fs::write(root.join(".gitignore"), "skip.py\n")?;
    let hidden = "def forbidden(): pass";
    for file in [
        "skip.py",
        "credentials.py",
        "secrets.local.py",
        ".env.py",
        "id_rsa.py",
        ".ssh/a.py",
        "secrets/a.py",
        "nested/target/a.py",
        "vendor/a.py",
        "build/a.py",
        "dist/a.py",
        "nested/node_modules/a.py",
        "a.min.py",
        "venv/a.py",
        "other.txt",
    ] {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, hidden)?;
    }
    fs::write(root.join("ok.py"), "def visible(): pass")?;
    fs::write(
        root.join("too_big.py"),
        format!("{hidden}{}", " ".repeat(index::FILE)),
    )?;
    fs::write(root.join("binary.py"), b"def secret(): pass\x00")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        fs::write(tmp.path().join("outside.py"), hidden)?;
        symlink(tmp.path().join("outside.py"), root.join("link.py"))?;
        symlink(tmp.path(), root.join("other"))?;
    }
    let explorer = Explorer::open(&root)?;
    let index = scan(&explorer, None)?;
    assert!(index.partial);
    assert_eq!(index.symbols.len(), 1, "{:?}", index.symbols);
    assert_eq!(index.symbols[0].name, "visible");
    let (keep, wanted) = Wanted::new();
    drop(keep);
    let cancelled = Scan::new(&explorer, None).run(&wanted, Instant::now() + index::TIME)?;
    assert!(cancelled.partial && cancelled.symbols.is_empty());
    Ok(())
}

#[test]
fn symbol_ranking_prefers_exact_then_prefix_and_caps_the_palette() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let mut code = String::from("def run(): pass\ndef outrun(): pass\ndef readUpNext(): pass\n");
    for i in 0..60 {
        code.push_str(&format!("def running{i}(): pass\n"));
    }
    fs::write(root.join("symbols.py"), code)?;
    let index = scan(&Explorer::open(root)?, None)?;
    let (_keep, wanted) = Wanted::new();
    let found = index.best("RUN", None, &wanted);
    assert_eq!(found.rows.len(), ROWS);
    assert_eq!(found.more, 63 - ROWS);
    assert_eq!(found.rows[0].name, "run");
    assert_eq!(found.rows[1].name, "running0");
    let letters = index.best("rdnx", None, &wanted);
    assert_eq!(letters.rows[0].name, "readUpNext");
    Ok(())
}

#[test]
fn local_functions_do_not_resolve_from_an_unrelated_scope() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let examples = [
        (
            "local.ts",
            "function first() { const run = () => 1; run(); }\nfunction second() { run(); }",
        ),
        (
            "local.py",
            "def first():\n    run = lambda: 1\n    run()\ndef second():\n    run()",
        ),
        (
            "local.rs",
            "fn first() { fn run() {} run(); }\nfn second() { run(); }",
        ),
    ];
    let mut explorer = Explorer::open(root)?;
    for (file, text) in examples {
        fs::write(root.join(file), text)?;
        explorer.preview(file.into())?;
        let call = |byte| {
            Some(Call {
                path: file.into(),
                byte,
                caret: true,
            })
        };
        let mut occurrences = text.match_indices("run").map(|(byte, _)| byte);
        let declared = occurrences.next().unwrap();
        let inside = scan(&explorer, call(occurrences.next().unwrap()))?;
        assert_eq!(inside.symbols.len(), 1, "{file}");
        assert_eq!(
            inside.symbols[0].source().position.unwrap().byte(text),
            declared
        );
        let outside = scan(&explorer, call(occurrences.next().unwrap()))?;
        assert!(outside.symbols.is_empty(), "{file}: {:?}", outside.symbols);
    }
    Ok(())
}

#[test]
fn search_and_definition_honor_the_worktrees_own_ignore_rules() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let project = root.path().join("project");
    let folder = project.join(".ruca/worktrees");
    let worktree = folder.join("change");
    fs::create_dir_all(project.join(".git"))?;
    fs::create_dir_all(worktree.join("src"))?;
    fs::write(folder.join(".gitignore"), "*\n")?;
    fs::write(worktree.join(".git"), "gitdir: elsewhere\n")?;
    fs::write(worktree.join(".gitignore"), "skip.rs\n")?;
    fs::write(worktree.join("src/skip.rs"), "fn run() {}")?;
    fs::write(worktree.join("src/lib.rs"), "pub fn run() {}")?;
    fs::write(worktree.join("src/main.rs"), "fn main() { run(); }")?;
    let mut explorer = Explorer::open(&worktree)?;
    explorer.preview("src/main.rs".into())?;
    let call = Call {
        path: "src/main.rs".into(),
        byte: 13,
        caret: true,
    };
    for input in [None, Some(call)] {
        let index = scan(&explorer, input)?;
        let paths = index
            .symbols
            .iter()
            .filter(|s| s.name == "run")
            .map(|s| s.path.as_path())
            .collect::<Vec<_>>();
        assert_eq!(paths, [Path::new("src/lib.rs")]);
    }
    Ok(())
}
