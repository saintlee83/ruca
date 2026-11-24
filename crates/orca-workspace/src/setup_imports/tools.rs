use super::*;

pub(super) fn superset(src: &Source) -> Option<Value> {
    let base_path = ".superset/config.json";
    let local_path = ".superset/config.local.json";
    let base = src.json(base_path, false)?;
    let local = src.json(local_path, false);
    let mut files = vec![base_path];
    let mut notes = Vec::new();
    for key in ["run", "cwd"] {
        if base.get(key).is_some() {
            mark(&mut notes, key.into());
        }
    }
    if let Some(l) = &local {
        files.push(local_path);
        for key in ["run", "cwd"] {
            if l.get(key).is_some() {
                mark(&mut notes, format!("config.local.{key}"));
            }
        }
    }
    let resolve = |key: &str, notes: &mut Vec<String>| -> Option<String> {
        let shared = command(&base[key]);
        match local.as_ref().and_then(|l| l.get(key)) {
            None => shared,
            Some(v @ (Node::Sequence(_) | Node::String(_))) => command(v),
            Some(Node::Mapping(m)) => {
                for extra in m
                    .keys()
                    .filter_map(Node::as_str)
                    .filter(|&k| k != "before" && k != "after")
                {
                    mark(notes, format!("config.local.{key}.{extra}"));
                }
                join(
                    [
                        m.get("before").and_then(command),
                        shared,
                        m.get("after").and_then(command),
                    ]
                    .into_iter()
                    .flatten(),
                )
            }
            Some(_) => {
                mark(notes, format!("config.local.{key}"));
                shared
            }
        }
    };
    let setup = resolve("setup", &mut notes)?;
    for key in ["setup", "teardown"] {
        for sub in ["before", "after"] {
            if base[key].get(sub).is_some() {
                mark(&mut notes, format!("{key}.{sub}"));
            }
        }
    }
    let archive = resolve("teardown", &mut notes);
    Some(candidate(
        "superset", "Superset", &files, setup, archive, notes,
    ))
}

pub(super) fn conductor(src: &Source) -> Option<Value> {
    let settings = ".conductor/settings.toml";
    let override_path = ".conductor/settings.local.toml";
    let base = src.toml(settings);
    let local = src.toml(override_path);
    let pick = |key: &str| {
        let local = local.as_ref().and_then(|v| command(&v["scripts"][key]));
        let used = local.is_some();
        (
            local.or_else(|| base.as_ref().and_then(|v| command(&v["scripts"][key]))),
            used,
        )
    };
    let (setup, local_setup) = pick("setup");
    if let Some(setup) = setup {
        let (archive, local_archive) = pick("archive");
        let mut files = Vec::new();
        if base.is_some() {
            files.push(settings);
        }
        if local.is_some() && (local_setup || local_archive || base.is_none()) {
            files.push(override_path);
        }
        let mut notes = Vec::new();
        for doc in [base.as_ref(), local.as_ref()].into_iter().flatten() {
            for f in skipped(
                &doc["scripts"],
                &["run", "run_mode", "auto_run_after_setup"],
                "scripts.",
            )
            .into_iter()
            .chain(skipped(
                doc,
                &["environment_variables", "file_include_globs"],
                "",
            )) {
                mark(&mut notes, f);
            }
        }
        return Some(candidate(
            "conductor",
            "Conductor",
            &files,
            setup,
            archive,
            notes,
        ));
    }
    if base.is_some() {
        return None;
    }
    let path = "conductor.json";
    let doc = src.json(path, false)?;
    let scripts = &doc["scripts"];
    let mut notes = skipped(&doc, &["enterpriseDataPrivacy", "runScriptMode"], "");
    for f in ["run", "teardown"] {
        if command(&scripts[f]).is_some() {
            mark(&mut notes, format!("scripts.{f}"));
        }
    }
    Some(candidate(
        "conductor",
        "Conductor",
        &[path],
        command(&scripts["setup"])?,
        command(&scripts["archive"]),
        notes,
    ))
}

pub(super) fn codex(src: &Source) -> Option<Value> {
    let path = ".codex/environments/environment.toml";
    let text = src.text(path)?;
    if text.bytes().filter(|&b| b == b'\n').count() >= 4096 {
        return None;
    }
    let doc = text.parse::<toml_edit::Document>().ok()?;
    let script = |section: &str| doc.get(section)?.get("script")?.as_str().and_then(field);
    let mut notes = Vec::new();
    if let Some(actions) = doc.get("actions") {
        if let Some(table) = actions.as_table() {
            fn sections(t: &toml_edit::Table, path: &str, notes: &mut Vec<String>) {
                if !t.is_implicit() {
                    mark(notes, format!("[{path}]"));
                }
                for (key, value) in t.iter() {
                    if notes.len() == SKIPPED || path.len() + key.len() > FIELD {
                        break;
                    }
                    if let Some(child) = value.as_table() {
                        sections(child, &format!("{path}.{key}"), notes);
                    }
                }
            }
            sections(table, "actions", &mut notes);
        } else {
            notes.push("actions".into());
        }
    }
    Some(candidate(
        "codex",
        "Codex environment",
        &[path],
        script("setup")?,
        script("cleanup"),
        notes,
    ))
}

fn match_text(v: &Node) -> String {
    v.as_str()
        .and_then(field)
        .unwrap_or_default()
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
pub(super) fn cmux(src: &Source) -> Option<Value> {
    for path in [".cmux/cmux.json", "cmux.json"] {
        let Some(doc) = src.json(path, false) else {
            continue;
        };
        let Some(rows) = doc["commands"].as_sequence().filter(|r| r.len() <= PARTS) else {
            continue;
        };
        for (i, row) in rows.iter().enumerate() {
            let Some(setup) = row["command"].as_str().and_then(field) else {
                continue;
            };
            let labels = [match_text(&row["name"]), match_text(&row["title"])];
            let named = labels.iter().any(|s| {
                matches!(
                    s.as_str(),
                    "setup" | "project setup" | "workspace setup" | "repository setup"
                )
            });
            let keyword = row["keywords"].as_sequence().is_some_and(|a| {
                a.len() <= 64
                    && a.iter().any(|s| {
                        matches!(
                            match_text(s).as_str(),
                            "setup" | "init" | "initialize" | "install"
                        )
                    })
            });
            let describes_setup = labels.iter().any(|s| s.contains("setup"))
                || setup
                    .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .any(|w| w.eq_ignore_ascii_case("setup"));
            if named || keyword && describes_setup {
                let mut notes = Vec::new();
                for k in row.as_mapping()?.keys().filter_map(Node::as_str) {
                    if !matches!(k, "name" | "title" | "description" | "keywords" | "command") {
                        mark(&mut notes, format!("commands.{i}.{k}"));
                    }
                }
                return Some(candidate("cmux", "cmux", &[path], setup, None, notes));
            }
        }
    }
    None
}
pub(super) fn cursor(src: &Source) -> Option<Value> {
    let path = ".cursor/environment.json";
    let doc = src.json(path, true)?;
    Some(candidate(
        "cursor",
        "Cursor",
        &[path],
        command(&doc["install"])?,
        None,
        skipped(
            &doc,
            &["start", "terminals", "build", "image", "snapshot"],
            "",
        ),
    ))
}
pub(super) fn capy(src: &Source) -> Option<Value> {
    let path = ".capy/setup.json";
    let doc = src.json(path, false)?;
    let scripts = &doc["scripts"];
    let mut notes = skipped(scripts, &["refresh"], "scripts.");
    notes.extend(skipped(&doc, &["startup", "commands"], ""));
    Some(candidate(
        "capy",
        "Capy",
        &[path],
        command(&scripts["initialize"])?,
        None,
        notes,
    ))
}
