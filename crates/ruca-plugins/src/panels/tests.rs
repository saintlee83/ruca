use super::*;
use crate::{Action, install_folder, overview, run};
use ruca_workspace::Store;
use std::fs;

const COMPONENTS: &str = r#"import { h, Stack, List, ListItem, Text, Badge, Heading, Progress } from 'orca';
export default function Panel() {
    return h(Stack, null,
        h(Heading, null, "Review"),
        h(Text, {}, "Finish the checks"),
        h(Badge, {tone:'success'}, 'Checked'),
        h(List, {"label":"Remaining"},
            h(ListItem, {title:'Tests',description:'Local'}),
            h(ListItem, {title:'Notes'})),
        h(Progress, {label:"Complete",value:80})
    );
}"#;

fn component(body: &str) -> String {
    format!("import {{h}} from \"orca\"; export default () => {body};")
}

#[test]
fn only_the_static_component_tree_reaches_the_display() {
    let parsed = literal::parse(COMPONENTS).unwrap();
    assert_eq!(
        json!(parsed),
        json!({"type":"Stack","children":[
            {"type":"Heading","text":"Review"},
            {"type":"Text","text":"Finish the checks"},
            {"type":"Badge","tone":"success","text":"Checked"},
            {"type":"List","label":"Remaining","items":[{"title":"Tests","description":"Local"},{"title":"Notes","description":null}]},
            {"type":"Progress","label":"Complete","value":80}
        ]})
    );
    let card = component(r#"h("Card", {title:"Local"}, h("Text", null, "안녕하세요 🙂"))"#);
    assert_eq!(
        json!(literal::parse(&card).unwrap())["children"][0]["text"],
        "안녕하세요 🙂"
    );
}

#[test]
fn dynamic_or_unsafe_content_rejects_the_entire_preview() {
    assert!(literal::parse(&component(r#"h("Text",null,"Done 3/4")"#)).is_some());
    for body in [
        r#"h("Stack",null,h("Text",null,"safe"),h("Button",{onPress:"action"},"Go"))"#,
        r#"h("Text",null,settings.get("secret"))"#,
        r#"h("Text",null,"value" + secret)"#,
        r#"h("Text",null,"<img src=x>")"#,
        r#"h("Text",null,"https://example.invalid")"#,
        r#"h("Text",null,"/private/file")"#,
        r#"h("Text",null,"(C:/scratch/report)")"#,
        r#"h("Text",null,"file=/tmp/report")"#,
        r#"h("Text",null,"token=never-display")"#,
        r#"h("Text",null,"hidden\u202e")"#,
        r#"h("Heading",null,"hidden\u001b")"#,
        r#"h("Link",{href:"https://example.invalid"},"Visit")"#,
        r#"h("Text",{url:"hidden"},"Plain")"#,
        r#"h("List",null,h("ListItem",{title:"row",onPress:()=>null}))"#,
        r#"h("List",null,h("Text",null,"wrong child"))"#,
        r#"h("Card",{title:"one",title:"two"})"#,
        r#"h("Badge",{tone:"mystery"},"Unknown")"#,
        r#"h("Progress",{label:"Unbounded",value:101})"#,
        r#"h("Progress",{value:12})"#,
        r#"h(Text, null, "tag not imported")"#,
        r#"h("Text",null,"first"); main()"#,
    ] {
        assert!(literal::parse(&component(body)).is_none(), "{body}");
    }
    for source in [
        COMPONENTS.replace("'orca'", "'./elsewhere.js'"),
        COMPONENTS.replace("return h", "return\nh"),
        COMPONENTS.replace("export default", "run(); export default"),
        COMPONENTS.replace("import { h,", "import { h, settings,"),
        format!("{COMPONENTS}\nexport function setup() {{}}"),
    ] {
        assert!(literal::parse(&source).is_none());
    }
}

#[test]
fn text_depth_and_total_node_limits_are_enforced_before_rendering() {
    let text = |n| component(&format!("h('Text',null,'{}')", "a".repeat(n)));
    assert!(literal::parse(&text(2048)).is_some());
    assert!(literal::parse(&text(2049)).is_none());
    let nest = |n| {
        component(&format!(
            "{}h('Text',null,'content'){}",
            "h('Stack',null,".repeat(n),
            ")".repeat(n)
        ))
    };
    assert!(literal::parse(&nest(7)).is_some());
    assert!(literal::parse(&nest(8)).is_none());
    let many = |n| {
        component(&format!(
            "h('List',null{})",
            ",h('ListItem',{title:'row'})".repeat(n)
        ))
    };
    assert!(literal::parse(&many(127)).is_some());
    assert!(literal::parse(&many(128)).is_none());
}

#[test]
fn declarations_and_expanded_display_bounds_are_checked_separately_from_source_length() {
    let mut sources = package::Sources::from([("p.js".into(), COMPONENTS.into())]);
    let valid = json!({"id":"summary","title":"Checks","ui":"components","entry":"p.js"});
    assert!(preview(&valid, "main.js", &sources).is_some());
    assert!(preview(&valid, "p.js", &sources).is_none());
    for (key, value) in [
        ("id", "constructor"),
        ("id", "bad--key"),
        ("whenHidden", "keep"),
        ("entry", "../p.js"),
        ("entry", "https://example.invalid"),
        ("title", "\u{202e}"),
        ("action", "run"),
    ] {
        let mut bad = valid.clone();
        bad[key] = json!(value);
        assert!(preview(&bad, "main.js", &sources).is_none());
    }
    // Unescaped double quotes in a single-quoted string cost two bytes
    // each in a JSON reply. Keep both sides of that boundary bounded.
    let block = format!(",h('Text',null,'{}')", "\"".repeat(2048));
    let expands = component(&format!("h('Stack',null{})", block.repeat(9)));
    assert!(expands.len() < MAX_BYTES);
    assert!(literal::parse(&expands).is_some());
    sources.insert("p.js".into(), expands);
    assert!(preview(&valid, "main.js", &sources).is_none());
}

#[test]
fn preview_uses_the_verified_installed_copy_even_when_the_source_changes() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let folder = temp.path().join("package");
    fs::create_dir(&folder)?;
    let store = Store::new(temp.path().join("profile"));
    let declaration =
        |id: &str, path: &str| json!({"id":id,"title":"Checklist","ui":"components","entry":path});
    let manifest = json!({"manifestVersion":2,"execution":"trusted-worker","pluginApi":1,
    "id":"demo","name":"Demo","version":"1.0","main":"main.js",
    "contributes":{"panels":[
        declaration("check","./panel.mjs"),declaration("duplicate","panel.mjs"),
        declaration("duplicate","none.js"),declaration("dynamic","dynamic.js"),
        declaration("escape","../panel.mjs"),declaration("too-big","large.js"),
        {"id":"html","title":"Page","entry":"panel.html"}
    ]}});
    fs::write(folder.join("orca-plugin.json"), manifest.to_string())?;
    fs::write(
        folder.join("main.js"),
        "throw Error('unexpected worker run'); export default () => {}",
    )?;
    fs::write(folder.join("panel.mjs"), COMPONENTS)?;
    fs::write(folder.join("dynamic.js"), format!("run();{COMPONENTS}"))?;
    fs::write(
        folder.join("large.js"),
        format!("{COMPONENTS}{}", " ".repeat(MAX_BYTES)),
    )?;
    let installed = install_folder(&store, &folder)?;
    fs::write(folder.join("panel.mjs"), "throw Error('changed')")?;
    let list = run(
        &store,
        Action::Panels {
            plugin: "demo".into(),
        },
    )?;
    assert_eq!(list["approvalFingerprint"], installed["snapshotId"]);
    assert_eq!(
        list["panels"],
        json!([{"panelId":"check","title":"Checklist"}])
    );
    assert_eq!(list["unsupported"], 6);
    let read = |id: &str| {
        run(
            &store,
            Action::Panel {
                plugin: "demo".into(),
                panel_id: id.into(),
            },
        )
    };
    let panel = read("check")?;
    let info = overview(&store)?.remove(0);
    assert!(!info.enabled);
    assert_eq!(info.panels.len(), 1);
    assert_eq!(info.unsupported["panels"].len(), 6);
    assert_eq!(panel, json!(info.panels[0]));
    for denied in [
        "duplicate",
        "escape",
        "html",
        "dynamic",
        "too-big",
        "main.js",
        "unknown",
    ] {
        assert!(read(denied).is_err(), "{denied}");
    }
    let db = Connection::open(store.profile_dir().join("plugin-workers.sqlite3")).unwrap();
    db.execute("UPDATE worker_packages SET dependencies='{}'", [])
        .unwrap();
    assert!(read("check").is_err());
    assert!(overview(&store)?.remove(0).panels.is_empty());
    Ok(())
}
