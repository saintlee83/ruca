//! The pull requests a turn's own commands opened, as Orca decides it: from a shell command that
//! runs `gh pr create` and the address it printed, never from a link in someone's text.
use ruca_workspace::github::preview::Link;
use std::str::Chars;

/// How deep substitutions in double quotes are followed.
const DEPTH: usize = 16;

/// One simple command of a script.
struct Command {
    words: Vec<String>,
    /// It ran only because the one before it succeeded, or it reads that one's output.
    follows: bool,
}

/// The commands a script runs. Quoted text, comments and escaped characters are words that a
/// command carries, not commands.
fn commands(script: &str) -> Vec<Command> {
    parse(&mut script.chars(), None, DEPTH, false)
}

fn next_if(chars: &mut Chars<'_>, wanted: impl Fn(char) -> bool) -> Option<char> {
    let mut rest = chars.clone();
    let c = rest.next().filter(|c| wanted(*c))?;
    *chars = rest;
    Some(c)
}

/// Reads up to `end`, which closes a substitution, or everything without one. The first
/// command found `follows` the one before it as told.
fn parse(
    chars: &mut Chars<'_>,
    end: Option<char>,
    depth: usize,
    mut follows: bool,
) -> Vec<Command> {
    let mut found = vec![];
    let mut words = vec![];
    let mut word: Option<String> = None;
    let mut last = ' ';
    let mut open = 0_usize;
    while let Some(c) = chars.next() {
        if open == 0 && Some(c) == end {
            break;
        }
        match c {
            '\\' => match chars.next() {
                Some('\n') | None => {}
                Some(c) => word.get_or_insert_default().push(c),
            },
            '\'' => word
                .get_or_insert_default()
                .extend(chars.by_ref().take_while(|c| *c != '\'')),
            '"' => {
                let word = word.get_or_insert_default();
                while let Some(c) = chars.next().filter(|c| *c != '"') {
                    match (c, chars.clone().next()) {
                        ('\\', Some('"' | '\\' | '$' | '`')) => word.extend(chars.next()),
                        ('\\', Some('\n')) => _ = chars.next(),
                        ('$', Some('(')) | ('`', _) if depth > 0 => {
                            let end = if c == '`' { c } else { ')' };
                            if c == '$' {
                                chars.next();
                            }
                            let inner = parse(chars, Some(end), depth - 1, follows);
                            // Its output is what the command around it is given.
                            if inner.iter().any(is_create) {
                                found.extend(inner);
                                follows = true;
                            }
                            word.push(c);
                        }
                        _ => word.push(c),
                    }
                }
            }
            '#' if word.is_none() => while next_if(chars, |c| c != '\n').is_some() {},
            // A copied descriptor, as in `2>&1`.
            '&' if matches!(last, '>' | '<') => word.get_or_insert_default().push(c),
            ';' | '|' | '&' | '(' | ')' | '`' | '\n' => {
                match c {
                    '(' => open += 1,
                    ')' => open = open.saturating_sub(1),
                    _ => {}
                }
                words.extend(word.take());
                let doubled = matches!(c, '|' | '&') && next_if(chars, |next| next == c).is_some();
                if !words.is_empty() {
                    let words = std::mem::take(&mut words);
                    found.push(Command { words, follows });
                } else if c == '\n' {
                    // A line may end after `&&`.
                    continue;
                }
                follows = matches!((c, doubled), ('&', true) | ('|', false));
            }
            c if c.is_whitespace() => words.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
        last = c;
    }
    words.extend(word);
    if !words.is_empty() {
        found.push(Command { words, follows });
    }
    found
}

/// Codex reports a command as the shell it ran it in: `/bin/zsh -lc '…'`.
fn script(command: &str) -> String {
    // What the shell is given is one word, whatever it holds.
    if let [only] = &parse(&mut command.chars(), None, 0, false)[..]
        && let [shell, flag, script] = &only.words[..]
        && ["bash", "zsh", "sh"].contains(&shell.rsplit('/').next().unwrap_or(shell))
        && ["-c", "-lc"].contains(&flag.as_str())
    {
        return script.clone();
    }
    command.to_owned()
}

/// The script without the text its here-documents carry, which can hold quotes of its own.
fn without_heredocs(script: &str) -> String {
    let mut kept = String::new();
    let mut lines = script.lines();
    while let Some(line) = lines.next() {
        kept.push_str(line);
        kept.push('\n');
        for (at, _) in line.match_indices("<<") {
            let rest = &line[at + 2..];
            if rest.starts_with('<') || line[..at].ends_with('<') {
                continue;
            }
            let rest = rest.trim_start_matches('-').trim_start();
            let rest = rest.trim_start_matches(['\'', '"', '\\']);
            let name = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-');
            let end = &rest[..rest.find(|c| !name(c)).unwrap_or(rest.len())];
            // Without its last line it is a shift, or text that only looks like one.
            let mut after = lines.clone();
            if !end.is_empty() && after.any(|line| line.trim() == end) {
                lines = after;
            }
        }
    }
    kept
}

/// The arguments of a command that runs `gh`, past `NAME=value` and words like `then` or `env`.
fn gh(words: &[String]) -> Option<Vec<&str>> {
    let mut words = words.iter().map(String::as_str).peekable();
    loop {
        match words.next()? {
            "timeout" => _ = words.next(),
            "env" | "time" | "nohup" | "command" | "exec" | "if" | "do" | "then" | "else" | "{"
            | "!" => {}
            word if word.rsplit('/').next() == Some("gh") => return Some(words.collect()),
            word if word.contains('=') => {}
            _ => return None,
        }
    }
}

fn is_create(command: &Command) -> bool {
    matches!(
        gh(&command.words).as_deref(),
        Some(["pr", "create" | "new", ..])
    )
}

/// Whether a command runs `gh pr create`.
pub(super) fn creates(command: &str) -> bool {
    command.contains("gh")
        && commands(&without_heredocs(&script(command)))
            .iter()
            .any(is_create)
}

/// The addresses of the pull requests a finished command opened. When something else in it could
/// have printed an address, none are taken.
pub(super) fn opened(command: &str, output: &str, failed: bool) -> Vec<String> {
    let script = script(command);
    let commands = commands(&without_heredocs(&script));
    let creates = commands.iter().filter(|c| is_create(c)).count();
    // The create itself failed, or `gh` named the pull request the branch already had.
    if creates == 0
        || (failed && commands.last().is_some_and(is_create))
        || (output.contains("a pull request for branch") && output.contains("already exists"))
    {
        return vec![];
    }
    // `gh pr view` and the like print a pull request that was there before, unless they ran only
    // because the create before them succeeded.
    let mut sure = false;
    for command in &commands {
        sure = is_create(command) || (sure && command.follows);
        let args = gh(&command.words);
        if !sure && matches!(args.as_deref(), Some(["pr" | "search" | "api", ..])) {
            return vec![];
        }
    }
    let mut links: Vec<Link> = vec![];
    for line in output.lines().map(str::trim) {
        if let Some(link) = Link::parse(line)
            && link.pull
            && link.url() == line
            && !links.contains(&link)
        {
            links.push(link);
        }
    }
    if links.len() > creates {
        return vec![];
    }
    // One the command names was there before it, as in `echo …/pull/12`.
    links.retain(|link| {
        let name = format!("/pull/{}", link.number);
        !script
            .match_indices(&name)
            .any(|(at, _)| !script[at + name.len()..].starts_with(|c: char| c.is_ascii_digit()))
    });
    links.iter().map(Link::url).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEW: &str = "https://github.com/acme/app/pull/42";
    const OLD: &str = "https://github.com/acme/app/pull/12";

    #[test]
    fn the_address_gh_pr_create_prints_is_an_opened_pull_request() {
        let body = "gh pr create --title \"Fix\" --body \"$(cat <<'EOF'\n- 6\" screens; `gh pr list` && (x\nEOF\n)\"";
        let codex = format!(
            "/bin/zsh -lc \"{}\"",
            body.replace(['\\', '`'], "").replace('"', "\\\"")
        );
        for command in [
            "gh pr create --fill",
            "git push -u origin HEAD 2>&1 && gh pr create --fill 2>&1 | tail -1",
            "cd /w && GH_PAGER= timeout 60 /opt/homebrew/bin/gh pr new --fill",
            "URL=$(gh pr create --fill)\necho \"$URL\"",
            "URL=\"$(gh pr create --fill)\"; echo \"$URL\"",
            "URL=\"$(git push && gh pr create --title \"A) b\" --fill)\" && gh pr view \"$URL\"",
            "echo \"Opened:\n`gh pr create --fill`\"",
            "/bin/zsh -lc 'URL=\"$(cd app && (gh pr create --fill))\"; echo \"$URL\"'",
            "gh pr create --title \"$(gh pr view 5 --json title -q .title)\" --fill",
            "gh pr create \\\n  --fill &&\n  gh pr view --json url -q .url",
            "n=$((1 << 2)) # gh pr list <<EOF\ngh pr create --fill",
            "cat > b.md <<'PR-BODY'\nIt doesn't run gh pr list\nPR-BODY\ngh pr create -F b.md",
            "/bin/bash -lc 'git push && gh pr create --title '\"'\"'A; b'\"'\"''",
            body,
            &codex,
        ] {
            assert!(creates(command), "{command}");
            let output = format!("Creating pull request for x into main in acme/app\n\n{NEW}\n");
            assert_eq!(opened(command, &output, false), [NEW], "{command}");
        }
        // A later command's failure does not undo it.
        let watch = "gh pr create --fill && gh pr checks --watch";
        assert_eq!(opened(watch, NEW, true), [NEW]);
    }

    #[test]
    fn text_and_pull_requests_that_were_there_before_are_not_taken() {
        for command in [
            "echo 'gh pr create'",
            "echo \"gh pr create\"",
            "echo \"Run \\$(gh pr create) or \\`gh pr create\\`\"",
            "echo '\"$(gh pr create)\"'",
            "printf x \\; gh pr create",
            "# gh pr create",
            "cat > notes <<EOF\ngh pr create --fill\nEOF",
            "gh pr view 42",
            "curl -s https://example.invalid/gh/pr/create",
        ] {
            assert!(!creates(command), "{command}");
            assert_eq!(opened(command, NEW, false), [""; 0], "{command}");
        }
        for command in [
            "gh pr view --json url -q .url || gh pr create --fill",
            "gh pr create --fill 2>/dev/null || gh pr view --json url -q .url",
            "gh pr create --fill 2>/dev/null; gh pr view --json url -q .url",
            "echo \"$(gh pr create --fill 2>/dev/null || gh pr view --json url -q .url)\"",
            "gh pr list --json url -q '.[].url'; gh pr create --fill",
            "gh api repos/acme/app/pulls -q '.[0].html_url'\ngh pr create --fill",
            "echo https://github.com/acme/app/pull/12; gh pr create --fill",
            "cat <<EOF\nhttps://github.com/acme/app/pull/12\nEOF\ngh pr create --fill",
        ] {
            assert!(creates(command), "{command}");
            assert_eq!(opened(command, OLD, false), [""; 0], "{command}");
        }
        let create = "gh pr create --fill";
        let exists =
            format!("a pull request for branch \"x\" into branch \"main\" already exists:\n{OLD}");
        assert_eq!(opened(&format!("{create}; true"), &exists, false), [""; 0]);
        assert_eq!(opened(create, OLD, true), [""; 0]);
        // More addresses than creates: something else printed one.
        assert_eq!(opened(create, &format!("{OLD}\n{NEW}"), false), [""; 0]);
        // An address inside a line, or of a comment, is not what the command prints.
        for output in [format!("see {NEW}"), format!("{NEW}#issuecomment-1")] {
            assert_eq!(opened(create, &output, false), [""; 0]);
        }
        // However deep it is nested, it is read without running out of stack.
        assert!(!creates(&format!("gh {}", "\"$(".repeat(100_000))));
    }
}
