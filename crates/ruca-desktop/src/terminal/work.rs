//! The first prompt an agent got in this pane, for the window to name an unnamed workspace after.
use super::{Screen, Terminal};
use std::ffi::OsString;

/// Enough of a prompt to tell the work, as long as the one a chat is named from.
const LONGEST: usize = 4000;
/// Languages without spaces: longer than their greetings, such as `こんにちは`.
const UNSPACED: usize = 6;

/// Whether a prompt can say what the work is. Not a command alone, and no single word either:
/// that can be a greeting, an answer or a key given to sign in.
pub(crate) fn tells_work(prompt: &str) -> bool {
    let prompt = prompt.trim();
    let said = match prompt.strip_prefix('/') {
        Some(command) => command
            .split_once(char::is_whitespace)
            .map_or("", |(_, rest)| rest.trim()),
        None => prompt,
    };
    // Thai to Lao, Burmese, Khmer, Japanese and Chinese. Korean has spaces.
    let unspaced = |c: &char| {
        matches!(c, '\u{e00}'..='\u{eff}' | '\u{1000}'..='\u{109f}' | '\u{1780}'..='\u{17ff}'
            | '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{20000}'..='\u{3ffff}')
    };
    !prompt.starts_with('!')
        && (said.contains(char::is_whitespace) || said.chars().filter(unspaced).count() >= UNSPACED)
}

/// A prompt that tells the work, and whether the user gave it rather than another program.
pub(crate) type Work = (String, bool);

fn work(prompt: &str) -> Option<Work> {
    tells_work(prompt).then(|| (prompt.chars().take(LONGEST).collect(), true))
}

/// What a pane's agent was sent, until the first of it that tells the work.
pub(super) enum Asked {
    /// The agent had that before, or nobody wants it.
    Over,
    Nothing,
    /// It is a prompt if the agent sets to work next, and else a search in a menu, an answer or
    /// the like. None when it was typed while the agent did not have its prompt open: a setup
    /// script runs before it and can ask for a password.
    Line(Option<Work>),
    Told(Work),
}

impl Terminal {
    /// Keeps the prompt a launch command carries. Behind a setup script the agent gets it later,
    /// or never.
    pub(super) fn launched_for(&mut self, argv: &[OsString]) {
        let prompt = |argv| ruca_terminal::agents::prompt(argv).and_then(work);
        self.asked = match (prompt(argv), prompt(crate::without_setup(argv))) {
            (Some(work), _) => Asked::Told(work),
            (_, Some(work)) => Asked::Line(Some(work)),
            _ => Asked::Nothing,
        };
    }

    /// Keeps a line sent to the pane's agent. `sure` is whether it got the line as it was typed.
    pub(super) fn typed_work(&mut self, line: &str, sure: bool) {
        let ready = self.at_prompt();
        match self.asked {
            Asked::Nothing | Asked::Line(_) if ready => {
                self.asked = match work(line) {
                    Some(work) => Asked::Line(Some(work).filter(|_| sure)),
                    None => Asked::Nothing,
                };
            }
            Asked::Nothing if tells_work(line) => self.asked = Asked::Line(None),
            _ => {}
        }
    }

    /// The agent began a turn, so that what it was sent last was its prompt.
    pub(super) fn set_to_work(&mut self) {
        if let Asked::Line(line) = &mut self.asked {
            self.asked = line.take().map_or(Asked::Over, Asked::Told);
        }
    }

    /// Lets go of the chosen comments that the prompt of its launch command quotes. Behind a setup
    /// script the agent gets that later, or never if the script fails.
    pub(crate) fn quotes(&mut self, taken: crate::pulls::Taken) {
        let argv = self.argv.as_deref().unwrap_or_default();
        if crate::without_setup(argv) == argv {
            taken.done();
        } else {
            self.quoted = Some(taken);
        }
    }

    /// shortcut: an agent that neither reports a turn nor has pastes framed is not noticed, and
    /// the comments stay chosen. Have the shell say when the script is over to lift it.
    pub(super) fn let_go(&mut self, began: bool) {
        let ready = |pane: &Self| began || pane.session.with_screen(Screen::bracketed_paste);
        if self.quoted.is_some()
            && ready(self)
            && let Some(taken) = self.quoted.take()
        {
            taken.done();
        }
    }

    /// Another program sent what came last.
    pub(super) fn work_is_not_the_user_s(&mut self) {
        if let Asked::Line(Some((_, own))) = &mut self.asked {
            *own = false;
        }
    }

    pub(crate) fn take_work(&mut self) -> Option<Work> {
        let Asked::Told(work) = &mut self.asked else {
            return None;
        };
        let work = std::mem::take(work);
        self.asked = Asked::Over;
        Some(work)
    }

    /// Nobody wants it: nothing of what is typed here is kept any more.
    pub(crate) fn forget_work(&mut self) {
        self.asked = Asked::Over;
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
            "ログインを直して",
            "https://example.com/issues/7 please",
        ] {
            assert!(tells_work(prompt), "{prompt}");
        }
        for prompt in [
            "",
            " \n",
            "hi",
            "안녕하세요",
            "계속",
            "こんにちは",
            "谢谢",
            "pässwörter",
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
