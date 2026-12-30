//! The optional session ID hook. Codex still owns trust and its own permission decisions.
use super::{CODEX, Event, State, config, explain};
use std::{io, path::Path};

pub(super) const LABEL: &str = "Follow Codex conversation names";

const fn hook(name: &'static str, state: State) -> Event {
    Event {
        agent: CODEX,
        name,
        state,
        matcher: None,
        since: (0, 0, 0),
    }
}

const EVENTS: &[Event] = &[
    hook("SessionStart", State::Idle),
    hook("UserPromptSubmit", State::Working),
    hook("Stop", State::Done),
];

pub(super) fn apply(root: &Path, on: bool) -> io::Result<()> {
    let path = root.join("hooks.json");
    let changed = config::update(&path, |source| config::edit(source, EVENTS, |_| Some(on)));
    explain(changed, &path, on)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn only_the_optional_conversation_hooks_change() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let file = root.join("hooks.json");
        let own = serde_json::json!({"hooks":{"Stop":[{"hooks":[{"command":"finish","type":"command"}]}]}});
        fs::write(&file, own.to_string())?;
        apply(root, true)?;
        let once = fs::read(&file)?;
        apply(root, true)?;
        assert_eq!(fs::read(&file)?, once);
        let installed: serde_json::Value = serde_json::from_slice(&once)?;
        assert_eq!(installed["hooks"]["Stop"].as_array().unwrap().len(), 2);
        assert!(
            installed["hooks"]["SessionStart"][0]["hooks"][0]["command"]
                .as_str()
                .unwrap()
                .contains("codex idle")
        );
        assert!(!root.join("config.toml").exists());
        apply(root, false)?;
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&fs::read(file)?)?,
            own
        );
        Ok(())
    }
}
