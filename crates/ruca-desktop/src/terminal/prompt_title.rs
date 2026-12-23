//! A pane title made from the prompt its agent was given, Orca's promptFirstClauseTitle.
use super::{session_title::clean, strip_spinner};
use regex::Regex;
use std::sync::LazyLock;
use unicode_segmentation::UnicodeSegmentation;

const SCAN: usize = 512;
const LENGTH: usize = 40;

/// Openers people do not type: an object, an array, an XML or HTML document.
static PASTED_DATA: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)^(?:\{\s*"[^"]*"\s*:|\[\s*\{\s*"|\[\s*"[^"]*"\s*,|<\?xml\s|<!doctype\s)"#)
        .unwrap()
});
static CLAUSE_END: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[.!?;](?:\s|$)|[\u{3002}\u{FF61}\u{FF01}\u{FF1F}\u{FF1B}\n\r\u{2028}\u{2029}]")
        .unwrap()
});

/// The prompt's first clause, on one line and cut at a word.
pub(super) fn derive(prompt: &str) -> Option<String> {
    let start: String = prompt.trim_start().chars().take(SCAN).collect();
    // A command of the agent, or of the shell it runs, is not what the conversation is about.
    if start.starts_with(['/', '!']) || PASTED_DATA.is_match(&start) {
        return None;
    }
    let start = start.trim_start_matches(|c: char| {
        c.is_whitespace() || ".!?;,\u{3002}\u{FF61}\u{FF01}\u{FF1F}\u{FF1B}".contains(c)
    });
    let clause = CLAUSE_END.splitn(start, 2).next()?;
    let line = clean(clause)?;
    let parts: Vec<&str> = line.graphemes(true).collect();
    if parts.len() <= LENGTH {
        return Some(line);
    }
    let room = &parts[..LENGTH - 1];
    let end = if parts[LENGTH - 1] == " " {
        room.len()
    } else {
        room.iter()
            .rposition(|part| *part == " ")
            .filter(|at| *at > LENGTH / 2)
            .unwrap_or(room.len())
    };
    let cut = room[..end].concat();
    let cut = cut.trim_end_matches([' ', ',', ';', ':', '-', '\u{2013}', '\u{2014}']);
    Some(format!("{cut}\u{2026}"))
}

/// A line typed in the agent. One word can be a menu's answer, or an API key given to sign in.
pub(super) fn typed(line: &str) -> Option<String> {
    line.trim()
        .contains(char::is_whitespace)
        .then(|| derive(line))?
}

/// Whether the title the program set is the conversation's own name. Claude Code and OpenCode
/// set one; other agents set their folder or what they are doing.
pub(super) fn program_names(agent: Option<&str>, title: &str) -> bool {
    let title = strip_spinner(title);
    match agent {
        Some("claude") => {
            !title.is_empty() && !["claude", "claude code"].contains(&title.to_lowercase().as_str())
        }
        Some("opencode" | "opencode2") => title
            .strip_prefix("OC | ")
            .is_some_and(|name| !name.trim().is_empty()),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_s_first_clause_is_its_title() {
        for (prompt, title) in [
            ("Fix the parser. Then test it", "Fix the parser"),
            ("  ... fix main.rs, please\nmore", "fix main.rs, please"),
            ("로그인 오류를 고쳐줘。 그리고", "로그인 오류를 고쳐줘"),
            (
                "Move the session title code into its own module",
                "Move the session title code into its\u{2026}",
            ),
            ("Fix\u{202e} it\u{200b}", "Fix it"),
        ] {
            assert_eq!(derive(prompt).as_deref(), Some(title), "{prompt}");
        }
        let long = derive(&"e\u{301}".repeat(90)).unwrap();
        assert_eq!(long, "e\u{301}".repeat(LENGTH - 1) + "\u{2026}");
        for prompt in [
            "",
            " \n",
            "?!",
            "/model opus",
            "!ls -l",
            "{\"a\": 1}",
            "[{\"a\": 1}]",
        ] {
            assert_eq!(derive(prompt), None, "{prompt}");
        }
        assert_eq!(typed("sk-not-a-prompt"), None);
        assert_eq!(typed(" 1 "), None);
    }

    #[test]
    fn only_a_title_that_names_the_conversation_outranks_the_prompt() {
        for (agent, title, names) in [
            ("claude", "\u{2733} Fix login", true),
            ("claude", "\u{2733} Claude Code", false),
            ("claude", "", false),
            ("opencode", "OC | Fix login", true),
            ("opencode", "OpenCode", false),
            ("codex", "\u{280b} ruca", false),
        ] {
            assert_eq!(program_names(Some(agent), title), names, "{title}");
        }
    }
}
