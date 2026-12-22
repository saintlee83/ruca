//! Orca's extra agent arguments. An allowlist, so they can change neither what the agent may
//! do nor an option Ruca sets itself: its output format, prompt, session or resume.
use super::*;

const MAX_BYTES: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::chat) enum Kind {
    Model,
    Effort,
    Directory,
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::chat) struct Extra {
    pub kind: Kind,
    /// The option and its value, each passed as one argument.
    pub argv: [String; 2],
}

const CODEX_EFFORT: &str = "model_reasoning_effort=";

/// Orca's choices: each kind with its names, the one shown first.
fn allowed(provider: Provider) -> &'static [(Kind, &'static [&'static str])] {
    match provider {
        Provider::Claude => &[
            (Kind::Model, &["--model"]),
            (Kind::Effort, &["--effort"]),
            (Kind::Directory, &["--add-dir"]),
        ],
        Provider::Codex => &[
            (Kind::Model, &["--model", "-m"]),
            (Kind::Effort, &["-c", "--config"]),
        ],
        _ => &[],
    }
}

/// Whether a run of `provider` can start with `text` as its extra arguments.
pub fn check(provider: Provider, text: &str) -> io::Result<()> {
    parse(provider, text).map(drop)
}

/// Groups quoted text as a POSIX shell does. Nothing is expanded, so syntax a shell would act
/// on is refused instead of reaching the agent as literal text.
fn words(text: &str) -> io::Result<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let expands = c == '`' || (c == '$' && matches!(chars.peek(), Some('(' | '{')));
        let refused = match quote {
            Some('\'') => false,
            Some(_) => expands,
            None => expands || ";&|<>".contains(c) || (c == '#' && word.is_none()),
        };
        if refused {
            return Err(invalid(&format!(
                "\"{c}\" is shell syntax that extra arguments don't allow."
            )));
        }
        match (quote, c) {
            (Some(open), _) if c == open => quote = None,
            (None, '\'' | '"') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None | Some('"'), '\\') => {
                let next = chars.next().ok_or_else(|| {
                    invalid("Extra arguments are invalid: nothing follows \"\\\".")
                })?;
                word.get_or_insert_default().push(next);
            }
            (None, _) if c.is_whitespace() => words.extend(word.take()),
            _ => word.get_or_insert_default().push(c),
        }
    }
    if quote.is_some() {
        return Err(invalid(
            "Extra arguments are invalid: a quote is not closed.",
        ));
    }
    words.extend(word);
    Ok(words)
}

pub(in crate::chat) fn parse(provider: Provider, text: &str) -> io::Result<Vec<Extra>> {
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    let options = allowed(provider);
    if options.is_empty() {
        return Err(invalid(
            "Extra arguments aren't supported for this agent yet.",
        ));
    }
    if text.len() > MAX_BYTES {
        return Err(invalid("Extra arguments must be 4 KB or less."));
    }
    if text
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err(invalid(
            "Extra arguments cannot contain control characters or line breaks.",
        ));
    }
    let list = options
        .iter()
        .map(|(kind, names)| match (provider, kind) {
            (Provider::Codex, Kind::Effort) => format!("{} {CODEX_EFFORT}…", names[0]),
            _ => names[0].to_owned(),
        })
        .collect::<Vec<_>>()
        .join(", ");
    let mut found: Vec<Extra> = Vec::new();
    let mut words = words(text)?.into_iter().peekable();
    while let Some(word) = words.next() {
        if word == "--" {
            return Err(invalid("\"--\" isn't allowed in extra arguments."));
        }
        if !word.starts_with('-') {
            return Err(invalid(&format!(
                "\"{word}\" isn't an option. Extra arguments for {provider:?} accept only: {list}."
            )));
        }
        let (name, joined) = match word.split_once('=') {
            Some((name, value)) => (name, Some(value.to_owned())),
            None => (word.as_str(), None),
        };
        let Some(&(kind, _)) = options.iter().find(|(_, names)| names.contains(&name)) else {
            return Err(invalid(&format!(
                "\"{name}\" isn't allowed in extra arguments for {provider:?}. Allowed: {list}."
            )));
        };
        let value = joined
            .or_else(|| words.next_if(|next| !next.starts_with('-')))
            // A value that looks like an option would be read as one.
            .filter(|value| !value.is_empty() && !value.starts_with('-'))
            .ok_or_else(|| invalid(&format!("\"{name}\" needs a value.")))?;
        if provider == Provider::Codex
            && kind == Kind::Effort
            && value
                .strip_prefix(CODEX_EFFORT)
                .is_none_or(|level| level.is_empty())
        {
            return Err(invalid(&format!(
                "\"{name} {value}\" isn't allowed. Codex extra arguments accept only \"{name} {CODEX_EFFORT}<level>\"."
            )));
        }
        if kind != Kind::Directory && found.iter().any(|extra| extra.kind == kind) {
            return Err(invalid(if kind == Kind::Model {
                "Extra arguments set the model more than once."
            } else {
                "Extra arguments set the effort more than once."
            }));
        }
        found.push(Extra {
            kind,
            argv: [name.to_owned(), value],
        });
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(provider: Provider, text: &str) -> Vec<String> {
        let parsed = parse(provider, text).unwrap();
        parsed.into_iter().flat_map(|extra| extra.argv).collect()
    }

    #[test]
    fn allowed_options_become_separate_arguments() {
        assert_eq!(
            argv(
                Provider::Claude,
                r#"--model=opus --effort high --add-dir "my docs" --add-dir a\ b"#
            ),
            [
                "--model",
                "opus",
                "--effort",
                "high",
                "--add-dir",
                "my docs",
                "--add-dir",
                "a b"
            ]
        );
        assert_eq!(
            argv(Provider::Codex, "-m gpt-6 -c model_reasoning_effort=high"),
            ["-m", "gpt-6", "-c", "model_reasoning_effort=high"]
        );
        // Quoted shell syntax is only text.
        assert_eq!(
            argv(Provider::Claude, "--add-dir '$(x);y'"),
            ["--add-dir", "$(x);y"]
        );
        assert!(argv(Provider::Gemini, "  ").is_empty());
    }

    #[test]
    fn what_ruca_sets_and_what_widens_permissions_is_refused() {
        let refused = |provider, text: &str| parse(provider, text).unwrap_err().to_string();
        for text in [
            "--dangerously-skip-permissions",
            "--permission-mode bypassPermissions",
            "--output-format text",
            "--resume 1",
            "--print",
            "--mcp-config x",
        ] {
            let error = refused(Provider::Claude, text);
            assert!(error.contains("isn't allowed"), "{text}: {error}");
            assert!(error.contains("--model, --effort, --add-dir"), "{error}");
        }
        for text in [
            "--sandbox danger-full-access",
            "-c sandbox_mode=danger-full-access",
            "-c model_reasoning_effort=",
            "--json",
        ] {
            let error = refused(Provider::Codex, text);
            assert!(error.contains("isn't allowed"), "{text}: {error}");
        }
        for (text, why) in [
            ("--model", "needs a value"),
            ("--model --effort high", "needs a value"),
            ("--model=--print", "needs a value"),
            ("--model a --model b", "more than once"),
            ("resume", "isn't an option"),
            ("-- x", "\"--\""),
            ("--model a; rm x", "shell syntax"),
            ("--model \"$(x)\"", "shell syntax"),
            ("--model 'a", "not closed"),
            ("--model a\nb", "line breaks"),
        ] {
            let error = refused(Provider::Claude, text);
            assert!(error.contains(why), "{text}: {error}");
        }
        assert!(refused(Provider::Gemini, "--model x").contains("aren't supported"));
        assert!(refused(Provider::Claude, &"x".repeat(5000)).contains("4 KB"));
    }
}
