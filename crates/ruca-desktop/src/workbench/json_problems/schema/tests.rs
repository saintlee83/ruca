use super::*;
use std::fs;

fn check(root: &Path, text: &str) -> Report {
    read(
        text,
        true,
        Some(root),
        Path::new("src/data.jsonc"),
        Check::default(),
        None,
    )
}

#[test]
fn a_local_schema_finds_the_value_even_in_a_commented_array() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fs::create_dir(root.join("src"))?;
    fs::write(
        root.join("schema.json"),
        r##"{
        "$defs": {"port": {"type":"integer", "minimum":1}},
        "properties":{"a/한~":{"items":{"$ref":"#/$defs/port"}}}
    }"##,
    )?;
    let text = r#"{
       "$schema":"../schema.json", /* comment */
       "a/한~":[7, "wrong", 0,] // note
    }"#;
    let (errors, status) = check(root, text);
    assert!(status.error.is_none(), "{:?}", status.error);
    assert_eq!(
        errors
            .iter()
            .map(|p| &text[p.at.clone()])
            .collect::<Vec<_>>(),
        ["\"wrong\"", "0", ","]
    );
    assert!(errors[0].detail.as_ref().unwrap().contains("integer"));
    assert!(!errors[0].detail.as_ref().unwrap().contains("wrong"));
    assert!(errors[2].warning);

    fs::write(root.join("schema.json"), "{}")?;
    let (found, status) = check(root, text);
    assert!(status.error.is_none());
    assert_eq!(found.len(), 1);
    assert!(found[0].warning);
    Ok(())
}

#[test]
fn a_schema_cannot_read_another_workspace_or_request_a_file() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("project");
    fs::create_dir_all(root.join("src"))?;
    fs::write(temp.path().join("outside.json"), "{}")?;
    fs::write(root.join("secret.json"), "{}")?;
    fs::write(
        root.join("reference.json"),
        r#"{"$ref":"file:///etc/schema.json"}"#,
    )?;
    for name in [
        "../../outside.json",
        "../secret.json",
        "../reference.json",
        "file:///etc/schema.json",
        "https://example.invalid/schema.json",
    ] {
        let input = serde_json::json!({"$schema":name}).to_string();
        assert!(check(&root, &input).1.error.is_some(), "{name}");
    }
    Ok(())
}

#[test]
fn catalog_schemas_require_an_explicit_click_for_the_exact_address() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let package = Schema::named("package.json").unwrap();
    let ts = Schema::named("tsconfig.json").unwrap();
    let (_, suggested) = read(
        "{}",
        false,
        None,
        Path::new("package.json"),
        Check::default(),
        None,
    );
    assert_eq!(suggested.pending(), Some(package));
    let text = r#"{"$schema":"https://json.schemastore.org/tsconfig.json"}"#;
    let (_, changed) = read(
        text,
        false,
        Some(root.path()),
        Path::new("package.json"),
        suggested,
        Some(package),
    );
    assert_eq!(changed.pending(), Some(ts));
    assert!(changed.error.is_none());
    let cached = Check {
        cached: Some((ts, compile(br#"{"required":["version"]}"#)?)),
        ..Default::default()
    };
    let (errors, done) = read(text, false, None, Path::new("config.json"), cached, None);
    assert_eq!(done.pending(), None);
    assert_eq!(errors.len(), 1);
    assert!(errors[0].detail.as_ref().unwrap().contains("version"));
    Ok(())
}

#[test]
fn an_invalid_schema_itself_is_checked_offline() {
    let text = r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"NOT_A_TYPE"}"#;
    let (errors, done) = read(
        text,
        false,
        None,
        Path::new("schema.json"),
        Check::default(),
        None,
    );
    assert_eq!(done.source, Some(Source::BuiltIn));
    assert!(!errors.is_empty());
    assert_eq!(&text[errors[0].at.clone()], "\"NOT_A_TYPE\"");
}

#[test]
fn a_schema_document_over_the_parser_depth_limit_reports_the_problem() {
    let text = format!(
        r#"{{"$schema":"local.json","deep":{}0{}}}"#,
        "[".repeat(140),
        "]".repeat(140)
    );
    let (_, report) = check(Path::new("."), &text);
    assert!(report.error.is_some_and(|e| e.contains("nesting depth")));
}
