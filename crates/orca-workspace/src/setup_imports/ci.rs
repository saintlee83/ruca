use super::*;

fn safe_arg(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b"_@%+=:,./-".contains(&c)
}
fn workspace_vars(text: &str) -> Option<String> {
    let mut result = String::new();
    let mut rest = text;
    while let Some((before, tail)) = rest.split_once("${") {
        result.push_str(before);
        let vars = [
            (
                "containerWorkspaceFolderBasename}",
                "${ORCA_WORKSPACE_NAME}",
            ),
            ("localWorkspaceFolderBasename}", "${ORCA_WORKSPACE_NAME}"),
            ("containerWorkspaceFolder}", "${ORCA_WORKTREE_PATH}"),
            ("localWorkspaceFolder}", "${ORCA_WORKTREE_PATH}"),
        ];
        if let Some((key, replacement)) = vars.iter().find(|(key, _)| tail.starts_with(key)) {
            result.push_str(replacement);
            rest = &tail[key.len()..];
        } else if let Some(env) = tail
            .strip_prefix("localEnv:")
            .or_else(|| tail.strip_prefix("containerEnv:"))
        {
            let (name, after) = env.split_once('}')?;
            let mut it = name.bytes();
            let first = it.next()?;
            if !(first.is_ascii_alphabetic() || first == b'_')
                || !it.all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                return None;
            }
            result.push_str("${");
            result.push_str(name);
            result.push('}');
            rest = after;
        } else {
            if [
                "devcontainerId}",
                "localWorkspaceFolder",
                "containerWorkspaceFolder",
            ]
            .iter()
            .any(|k| tail.starts_with(k))
            {
                return None;
            }
            result.push_str("${");
            rest = tail;
        }
    }
    result.push_str(rest);
    field(&result)
}
fn shell(v: &Node) -> Option<String> {
    if let Some(s) = v.as_str() {
        return workspace_vars(s);
    }
    let args = v
        .as_sequence()
        .filter(|a| !a.is_empty() && a.len() <= PARTS)?;
    let args = args
        .iter()
        .map(|arg| {
            arg.as_str()
                .filter(|s| !s.is_empty() && s.bytes().all(safe_arg))
        })
        .collect::<Option<Vec<_>>>()?;
    field(&args.join(" "))
}
pub(super) fn container(src: &Source) -> Option<Value> {
    let (path, doc) = [".devcontainer/devcontainer.json", ".devcontainer.json"]
        .into_iter()
        .find_map(|p| src.json(p, true).map(|d| (p, d)))?;
    let mut notes = skipped(
        &doc,
        &[
            "initializeCommand",
            "postStartCommand",
            "postAttachCommand",
            "features",
        ],
        "",
    );
    let mut commands = Vec::new();
    for key in [
        "onCreateCommand",
        "updateContentCommand",
        "postCreateCommand",
    ] {
        let Some(v) = doc.get(key) else { continue };
        if let Some(named) = v.as_mapping() {
            if named.len() > PARTS {
                mark(&mut notes, key.into());
                continue;
            }
            for (name, cmd) in named {
                if let Some(cmd) = shell(cmd) {
                    commands.push(cmd);
                } else if let Some(name) = name.as_str() {
                    mark(&mut notes, format!("{key}.{name}"));
                }
            }
        } else if let Some(cmd) = shell(v) {
            commands.push(cmd);
        } else {
            mark(&mut notes, key.into());
        }
    }
    Some(candidate(
        "devcontainer",
        "Dev Container",
        &[path],
        join(commands)?,
        None,
        notes,
    ))
}

fn word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}
fn runner_command(text: &str) -> Option<String> {
    let text = text.replace("${GITHUB_WORKSPACE}", "${ORCA_WORKTREE_PATH}");
    let mut result = String::new();
    let mut rest = text.as_str();
    while let Some((before, after)) = rest.split_once("$GITHUB_WORKSPACE") {
        result.push_str(before);
        result.push_str(if after.bytes().next().is_some_and(word) {
            "$GITHUB_WORKSPACE"
        } else {
            "${ORCA_WORKTREE_PATH}"
        });
        rest = after;
    }
    result.push_str(rest);
    let bytes = result.as_bytes();
    let sudo = result.match_indices("sudo").any(|(i, _)| {
        (i == 0 || !word(bytes[i - 1])) && bytes.get(i + 4).is_none_or(|b| !word(*b))
    });
    let variable = result.match_indices('$').any(|(i, _)| {
        let tail = result[i + 1..].trim_start_matches('{');
        ["GITHUB_", "RUNNER_"].iter().any(|p| {
            tail.strip_prefix(p).is_some_and(|s| {
                s.bytes()
                    .next()
                    .is_some_and(|b| b.is_ascii_uppercase() || b == b'_')
            })
        })
    });
    (!sudo && !variable && !result.contains("${{")).then_some(result)
}
pub(super) fn copilot(src: &Source) -> Option<Value> {
    let path = ".github/workflows/copilot-setup-steps.yml";
    let doc = formats::bounded_yaml(&src.text(path)?)?;
    let job = &doc["jobs"]["copilot-setup-steps"];
    let rows = job["steps"].as_sequence().filter(|r| r.len() <= PARTS)?;
    let mut notes = skipped(job, &["services", "env", "container"], "");
    let mut steps = Vec::new();
    for (i, step) in rows.iter().enumerate() {
        let mut skip = |key: &str| mark(&mut notes, format!("steps.{i}.{key}"));
        if let Some(action) = step["uses"].as_str() {
            let action = action.trim();
            if action != "actions/checkout" && !action.starts_with("actions/checkout@") {
                skip("uses");
            }
            continue;
        }
        let Some(run) = command(&step["run"]) else {
            continue;
        };
        let effective = |field: &str| {
            step.get(field)
                .filter(|v| !v.is_null())
                .or_else(|| job["defaults"]["run"].get(field).filter(|v| !v.is_null()))
                .or_else(|| doc["defaults"]["run"].get(field).filter(|v| !v.is_null()))
        };
        if effective("shell")
            .is_some_and(|v| !matches!(v.as_str().map(str::trim), Some("sh" | "bash")))
        {
            skip("shell");
            continue;
        }
        if let Some(key) = ["if", "env"].into_iter().find(|k| step.get(*k).is_some()) {
            skip(key);
            continue;
        }
        let Some(run) = runner_command(&run) else {
            skip("run");
            continue;
        };
        let cwd = if let Some(v) = effective("working-directory") {
            let Some(dir) = v.as_str().filter(|s| {
                !s.is_empty()
                    && !s.starts_with('-')
                    && s.bytes().all(safe_arg)
                    && !Path::new(s).is_absolute()
                    && !s.split('/').any(|p| p == "..")
                    && !s.contains(':')
            }) else {
                skip("working-directory");
                continue;
            };
            Some(dir)
        } else {
            None
        };
        steps.push((cwd, run));
    }
    let single = steps.len() == 1;
    let setup = join(steps.into_iter().map(|(dir, run)| match dir {
        Some(d) => format!("(\ncd {d} || exit 1\n{run}\n)"),
        None if single => run,
        None => format!("(\n{run}\n)"),
    }))?;
    Some(candidate(
        "copilot",
        "GitHub Copilot",
        &[path],
        setup,
        None,
        notes,
    ))
}
