//! The first prompt an agent got in this pane, for the window to name an unnamed workspace after.
use super::Terminal;
use std::ffi::OsString;

/// Enough of a prompt to tell the work, as long as the one a chat is named from.
const LONGEST: usize = 4000;

/// Whether a prompt can say what the work is. Not a command alone, and no single word either:
/// that can be a greeting, an answer or a key given to sign in. Some languages write no spaces.
pub(crate) fn tells_work(prompt: &str) -> bool {
    let prompt = prompt.trim();
    let said = match prompt.strip_prefix('/') {
        Some(command) => command
            .split_once(char::is_whitespace)
            .map_or("", |(_, rest)| rest.trim()),
        None => prompt,
    };
    !prompt.starts_with('!') && (said.contains(char::is_whitespace) || !said.is_ascii())
}

/// A prompt that tells the work, and whether the user gave it rather than another program.
pub(crate) type Work = (String, bool);

fn work(prompt: &str) -> Option<Work> {
    tells_work(prompt).then(|| (prompt.chars().take(LONGEST).collect(), true))
}

impl Terminal {
    /// Keeps the prompt a launch command carries.
    pub(super) fn launched_for(&mut self, argv: &[OsString]) {
        self.work = ruca_terminal::agents::prompt(argv).and_then(work);
    }

    /// Keeps a line sent to the pane's agent as its conversation's first prompt. One kept from
    /// an earlier run had its first prompt then. Before an agent starts, a setup script runs in
    /// its place, which can ask for a password: there it counts once the agent has said a word.
    pub(super) fn typed_work(&mut self, line: &str) {
        let Some(argv) = &self.argv else { return };
        let runs = ruca_terminal::agents::program(argv)
            .is_some_and(ruca_terminal::agents::is_agent_program);
        if (runs || self.has_reported())
            && let Some(work) = work(line)
        {
            self.work = Some(work);
        }
    }

    /// Another program sent what came last.
    pub(super) fn work_is_not_the_user_s(&mut self) {
        if let Some((_, own)) = &mut self.work {
            *own = false;
        }
    }

    pub(crate) fn take_work(&mut self) -> Option<Work> {
        self.work.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_or_a_word_alone_does_not_tell_the_work() {
        for prompt in [
            "Fix the login page",
            "  /plan fix the login page ",
            "수정해줘 로그인",
            "修复登录错误",
            "/review 修复登录错误",
            "https://example.com/issues/7 please",
        ] {
            assert!(tells_work(prompt), "{prompt}");
        }
        for prompt in [
            "",
            " \n",
            "hi",
            "/init",
            "/model opus",
            "/ ",
            "!git status -sb",
            "sk-not-a-prompt",
        ] {
            assert!(!tells_work(prompt), "{prompt}");
        }
        assert_eq!(work(&"가 ".repeat(4000)).unwrap().0.chars().count(), 4000);
    }
}
