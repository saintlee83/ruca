//! Infer required developer tools from the files of a selected workspace.
use cap_std::fs::Dir;
use serde_json::{Value, json};
use std::io;

const LOCKFILES: [(&str, &str); 6] = [
    ("pnpm-lock.yaml", "pnpm"),
    ("bun.lock", "bun"),
    ("bun.lockb", "bun"),
    ("yarn.lock", "yarn"),
    ("package-lock.json", "npm"),
    ("npm-shrinkwrap.json", "npm"),
];

fn regular(dir: &Dir, path: &str) -> io::Result<bool> {
    match dir.symlink_metadata(path) {
        Ok(meta) => Ok(meta.is_file()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

#[derive(Clone, Copy)]
pub struct Requirement {
    pub command: &'static str,
    pub marker: &'static str,
}

pub fn package_manager(dir: &Dir) -> io::Result<Option<Requirement>> {
    if !regular(dir, "package.json")? {
        return Ok(None);
    }
    let Some(text) = crate::repo_hooks::read_config(dir, "package.json", 256 * 1024, true)? else {
        return Ok(None);
    };
    let Ok(Value::Object(manifest)) = serde_json::from_str(&text) else {
        return Ok(None);
    };
    if let Some(value) = manifest
        .get("packageManager")
        .and_then(Value::as_str)
        .and_then(|s| s.trim().split_once('@'))
        && let Some(command) = ["pnpm", "bun", "yarn", "npm"]
            .into_iter()
            .find(|cmd| cmd.eq_ignore_ascii_case(value.0))
    {
        return Ok(Some(Requirement {
            command,
            marker: "package.json",
        }));
    }
    let mut selected: Option<Requirement> = None;
    for (marker, command) in LOCKFILES {
        if regular(dir, marker)? {
            if selected.is_some_and(|r| r.command != command) {
                return Ok(None);
            }
            selected.get_or_insert(Requirement { command, marker });
        }
    }
    Ok(Some(selected.unwrap_or(Requirement {
        command: "npm",
        marker: "package.json",
    })))
}

impl Requirement {
    pub fn setup_candidate(&self) -> Value {
        json!({"provider":"package-manager","label":"package manager","files":[self.marker],"setup":format!("{} install",self.command),"unsupportedFields":[]})
    }
}

pub fn required(dir: &Dir) -> io::Result<Vec<Requirement>> {
    let mut tools = vec![Requirement {
        command: "git",
        marker: "workspace",
    }];
    if let Some(manager) = package_manager(dir)? {
        if manager.command != "bun" {
            tools.push(Requirement {
                command: "node",
                marker: "package.json",
            });
        }
        tools.push(manager);
    }
    for (marker, command) in [
        ("Cargo.toml", "cargo"),
        ("go.mod", "go"),
        ("Gemfile", "bundle"),
        ("uv.lock", "uv"),
    ] {
        if regular(dir, marker)? {
            tools.push(Requirement { command, marker });
        }
    }
    if !tools.iter().any(|r| r.command == "uv") {
        for marker in ["pyproject.toml", "requirements.txt"] {
            if regular(dir, marker)? {
                tools.push(Requirement {
                    command: if cfg!(windows) { "python" } else { "python3" },
                    marker,
                });
                break;
            }
        }
    }
    Ok(tools)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn manifest_precedence_and_mixed_managers_do_not_suggest_an_unintended_command()
    -> io::Result<()> {
        let t = tempfile::tempdir()?;
        let d = Dir::open_ambient_dir(t.path(), cap_std::ambient_authority())?;
        fs::write(t.path().join("package.json"), "{}")?;
        assert_eq!(package_manager(&d)?.unwrap().command, "npm");
        fs::write(t.path().join("bun.lock"), "")?;
        fs::write(t.path().join("bun.lockb"), "")?;
        assert_eq!(package_manager(&d)?.unwrap().marker, "bun.lock");
        fs::write(t.path().join("yarn.lock"), "")?;
        assert!(package_manager(&d)?.is_none());
        fs::write(
            t.path().join("package.json"),
            r#"{"packageManager":"pnpm@10"}"#,
        )?;
        fs::write(t.path().join("uv.lock"), "")?;
        fs::write(t.path().join("requirements.txt"), "")?;
        assert_eq!(
            required(&d)?
                .into_iter()
                .map(|r| r.command)
                .collect::<Vec<_>>(),
            ["git", "node", "pnpm", "uv"]
        );
        fs::write(t.path().join("package.json"), "invalid")?;
        assert!(package_manager(&d)?.is_none());
        Ok(())
    }
}
