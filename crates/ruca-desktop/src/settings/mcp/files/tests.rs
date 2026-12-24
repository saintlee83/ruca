use super::*;
use std::fs;

const SECRET: &str = "s3cr3t";

#[test]
fn servers_are_listed_without_what_can_hold_a_secret() {
    let found = servers(
        &r#"{"mcpServers": {
            "a": {"command": "/opt/bin/tool", "args": ["--token", "SECRET"], "env": {"API_KEY": "SECRET"}},
            "b": {"url": "https://user:SECRET@mcp.example.com:8443/SECRET?key=SECRET", "headers": {"Authorization": "SECRET"}},
            "c": {"command": "npx tool --key SECRET", "disabled": true},
            "d": {"command": "KEY=SECRET"},
            "e": {"httpUrl": "SECRET not a url"},
            "f": {"type": "http"},
            "g": "SECRET",
            "h": {"command": ["node", "SECRET"], "enabled": false},
            "i": {}
        }}"#
            .replace("SECRET", SECRET),
    )
    .unwrap();
    assert!(!format!("{found:?}").contains(SECRET));
    let told: Vec<_> = found
        .iter()
        .map(|s| (&*s.name, s.transport, s.status, &*s.detail))
        .collect();
    assert_eq!(
        told,
        [
            ("a", "stdio", "enabled", "/opt/bin/tool"),
            ("b", "http", "enabled", "mcp.example.com:8443"),
            (
                "c",
                "stdio",
                "disabled",
                "Command with arguments, not shown"
            ),
            ("d", "stdio", "enabled", "Command with arguments, not shown"),
            ("e", "http", "enabled", "HTTP server"),
            ("f", "http", "invalid", "Missing URL."),
            ("g", "unknown", "invalid", "Server entry must be an object."),
            ("h", "stdio", "disabled", "node"),
            ("i", "unknown", "invalid", "Missing command or URL."),
        ]
    );
    assert_eq!(found[0].env, "API_KEY");
    assert_eq!(found[1].headers, "Authorization");
    // A mistake is told by its place.
    let error = servers(&format!("{{\"mcpServers\": {SECRET}")).unwrap_err();
    assert!(
        error.contains("line 1") && !error.contains(SECRET),
        "{error}"
    );
}

#[test]
fn a_file_that_cannot_be_listed_says_why() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let name = "x\n".repeat(500);
    let long = serde_json::json!({"mcpServers": {name: {"command": "y"}}});
    fs::write(root.path().join(".mcp.json"), format!("\u{feff}{long}"))?;
    fs::write(root.path().join(".claude.json"), "[1]")?;
    fs::create_dir_all(root.path().join(".claude/mcp.json"))?;
    fs::create_dir(root.path().join(".cursor"))?;
    let big = vec![b' '; FILE as usize + 1];
    fs::write(root.path().join(".cursor/mcp.json"), big)?;
    let found = inspect(root.path())?;
    assert!(found.iter().all(|config| config.exists));
    assert_eq!(found[0].error, None);
    let shown = &found[0].servers[0].name;
    assert_eq!(shown.chars().count(), NAME + 1);
    assert!(!shown.contains('\n'));
    for (config, why) in found[1..]
        .iter()
        .zip(["size limit", "an object", "not a file"])
    {
        let error = config.error.as_deref().unwrap();
        assert!(error.contains(why), "{}: {error}", config.path);
    }
    assert!(inspect(&root.path().join("gone")).is_err());
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_link_is_reported_and_not_followed() -> io::Result<()> {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let config = r#"{"mcpServers":{"outside":{"command":"x"}}}"#;
    fs::write(outside.path().join("mcp.json"), config)?;
    symlink(
        outside.path().join("mcp.json"),
        root.path().join(".mcp.json"),
    )?;
    symlink(outside.path(), root.path().join(".cursor"))?;
    symlink(
        outside.path().join("gone"),
        root.path().join(".claude.json"),
    )?;
    let found = inspect(root.path())?;
    for config in &found[..3] {
        assert!(
            config.exists && config.servers.is_empty(),
            "{}",
            config.path
        );
        assert!(config.error.as_deref().unwrap().contains("is a link"));
    }
    assert!(create(root.path()).is_err());
    assert_eq!(fs::read_to_string(outside.path().join("mcp.json"))?, config);
    Ok(())
}

#[test]
fn the_starter_replaces_nothing() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let path = create(root.path())?;
    assert_eq!(fs::read_to_string(&path)?, STARTER);
    let found = inspect(root.path())?;
    assert!(found[0].exists && found[0].error.is_none());
    fs::write(&path, "mine")?;
    let error = create(root.path()).unwrap_err().to_string();
    assert!(error.contains("exists already"), "{error}");
    assert_eq!(fs::read_to_string(&path)?, "mine");
    Ok(())
}
