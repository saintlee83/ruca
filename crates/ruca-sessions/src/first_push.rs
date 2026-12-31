//! A session-local Git default. Changing directory, a nested checkout, or switching
//! branches must not carry it to another checkout or branch.
use std::{env, fs::File, io::Write, path::Path, process::Command};

/// A terminal or agent with its own Git environment may see different settings from the
/// launcher. Leave its configuration and any existing command-scope overrides untouched.
fn overridden(command: &Command) -> bool {
    const OWN: &[&str] = &[
        "GIT_CONFIG",
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_KEY_0",
        "GIT_CONFIG_VALUE_0",
        "GIT_CONFIG_PARAMETERS",
        "GIT_DIR",
        "GIT_COMMON_DIR",
        "GIT_WORK_TREE",
    ];
    OWN.iter().any(|name| env::var_os(name).is_some())
        || command.get_envs().any(|(key, _)| {
            let key = key.to_string_lossy().to_ascii_uppercase();
            let name = key.strip_prefix("RUCA_CHAT_SHELL_").unwrap_or(&key);
            name.starts_with("GIT_CONFIG")
                || OWN.contains(&name)
                || matches!(name, "HOME" | "USERPROFILE" | "XDG_CONFIG_HOME")
        })
}

pub(super) fn offer(command: &mut Command, profile: &Path, session: &Path) {
    let Some(cwd) = command.get_current_dir() else {
        return;
    };
    if overridden(command) {
        return;
    }
    let store = ruca_workspace::Store::new(profile.to_owned());
    let Some((admin, branch)) = store.first_push(cwd) else {
        return;
    };
    // Both files are in this session's new private folder. No repository, system or user
    // config file is changed. Git evaluates both conditions itself on every invocation.
    let config = ruca_workspace::simplified_path(session).join("first-push");
    let on_branch = format!("[includeIf \"onbranch:{branch}\"]\n\tpath = first-push-default\n");
    let write = |file, text: &str| File::create_new(file)?.write_all(text.as_bytes());
    if write(
        session.join("first-push-default"),
        "[push]\n\tautoSetupRemote = true\n",
    )
    .is_ok()
        && write(config.clone(), &on_branch).is_ok()
    {
        command
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", format!("includeIf.gitdir:{admin}.path"))
            .env("GIT_CONFIG_VALUE_0", config);
    }
}

#[cfg(test)]
mod tests;
