use serde::Serialize;
use std::{env, ffi::OsString, path::PathBuf};

#[derive(Clone, Serialize)]
pub struct Agent {
    pub id: &'static str,
    pub executable: PathBuf,
    #[serde(skip)]
    prompt_flag: &'static str,
}

impl Agent {
    pub fn argv(&self, prompt: Option<&str>) -> Vec<OsString> {
        let mut argv = vec![self.executable.clone().into_os_string()];
        if let Some(text) = prompt {
            argv.push(self.prompt_flag.into());
            argv.push(text.into());
        }
        argv
    }
}

/// Discover launchable TUI agents once, with the same resolved executable used at launch.
pub fn installed() -> Vec<Agent> {
    let Some(path) = env::var_os("PATH") else {
        return Vec::new();
    };
    let directories = env::split_paths(&path).filter(|dir| dir.is_absolute());
    let Ok(search) = env::join_paths(directories) else {
        return Vec::new();
    };
    [
        ("claude", "--"),
        ("codex", "--"),
        ("gemini", "--prompt-interactive"),
        ("opencode", "--prompt"),
    ]
    .into_iter()
    .filter_map(|(id, prompt_flag)| {
        let binary = format!("{id}{}", env::consts::EXE_SUFFIX);
        let executable = which::which_in_global(binary, Some(&search)).ok()?.next()?;
        Some(Agent {
            id,
            executable,
            prompt_flag,
        })
    })
    .collect()
}
