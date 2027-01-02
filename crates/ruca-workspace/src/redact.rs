//! Takes credentials out of what Git, a server, a hook or a credential helper printed, before it
//! is shown, copied or handed to an agent.
use regex_automata::meta::Regex;
use std::{ops::Range, sync::LazyLock};

const REMOVED: &str = "[removed]";
/// How many line breaks one value is followed over.
const LINES: usize = 64;

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a fixed pattern")
}

/// Where an address starts, also one that is percent-encoded in another.
static ADDRESS: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)[a-z][a-z0-9+.-]*(?:://|:%2F%2F|%3A%2F%2F)"));
/// The user of `user@host:path`. A version as in `package@1.2.3:` is no host.
static USER: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)[\w.+%-]+(?::[^\s@/]+)?@(?:[a-z0-9-]*[a-z][a-z0-9-]*(?:\.[a-z0-9-]+)*|(?:\d{1,3}\.){3}\d{1,3}|\[[0-9a-f:.]+\]):",
    )
});
/// What stands before a value that is a secret up to the end of its line.
static HEADER: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r#"(?ix)
        authorization \\?["']? (?:\s|%20)* (?: [:=] | %3[AD] )
        | cookie \s* :
        | (?:could\ not\ read\s+)? (?:username|password|passphrase|token) \s+ for \s+
            [^\n]+? \s* : (?:[\ \t]|(?m:$))
        | (?m:^) (?:remote:|export\s|[\s+$"'])* (?: username
            | [a-z0-9_-]* (?:password|passwd|passphrase|secret|token|credential) [a-z0-9_-]* )
            \\?["']? [\ \t]* [:=]
        "#,
    )
});
/// What stands before a value that is a secret up to the next space.
static NAME: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r#"(?ix)
        (?: passw(?:or)?d | passphrase | passcode | pwd | secret | token | credential
            | (?:api|access|account|private|signing|encryption)[_-]?key
            | (?-i: [A-Z0-9]_KEY) ) [a-z0-9_-]*
            \\?["']? (?:[\ \t]|%20)* (?: ={1,3} | :=? | %3[AD] ) >?
        | (?-u:\b|_) (?: pass | pw | auth | sig | signature ) =
        | \s -- [a-z0-9_-]* (?: password | passwd | passphrase | secret | token | api-key ) \s
        | \s login \s+ \S+ \s+ password \s
        | \s auth \s using \s \w+ \s with \s user \s
        "#,
    )
});
/// What is a secret by itself.
static SECRET: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?x)
        (?-u:\b) (?: gh[pousr]_[[:word:].-]* | github_pat_[[:word:]]*
            | gl(?:pat|ptt|dt|rt|cbt|oas|ft|imt|agent|soat|ffct)-[[:word:].-]*
            | xox[a-z]-[[:word:]-]* | xapp-[[:word:]-]* | [rs]k_(?:live|test)_[[:word:]]*
            | sk-(?:ant|proj)-[[:word:]-]* | sk-[[:word:]-]{16,} | npm_[A-Za-z0-9]{20,}
            | hf_[A-Za-z0-9]{20,} | AIza[[:word:]-]{30,} | ya29\.[[:word:].-]*
            | (?:AKIA|ASIA)[A-Z0-9]{16} | ATATT[[:word:]=-]{16,} | ATBB[[:word:]]{16,}
            | eyJ[[:word:]-]{8,}\.[[:word:].-]+ )
        | (?i: bearer \s+ [[:word:]+/.~=-]{16,} )
        | \s (?: -u | --user ) [\ =]? [^\s:/]+ : \S+
        ",
    )
});
static KEY_BEGINS: LazyLock<Regex> = LazyLock::new(|| regex("-----BEGIN [A-Z ]*PRIVATE KEY"));
static KEY_ENDS: LazyLock<Regex> =
    LazyLock::new(|| regex("-----END [A-Z ]*PRIVATE KEY[A-Z ]*(?:-----)?"));

/// What a program printed, as it can be shown: without credentials, and without what hides or
/// reorders text.
pub fn shown(raw: &str) -> String {
    redact_from(&tidy(raw), 0).trim().to_owned()
}

/// Mask the whole message before pagination. Preserve initial indentation,
/// blank lines and the final line break, including at later page edges.
pub fn message(raw: &str) -> String {
    redact_from(&lines(raw), 0)
}

/// `raw` in lines without escape sequences, hidden characters and blanks at their ends.
pub(crate) fn tidy(raw: &str) -> String {
    lines(raw).trim_matches('\n').to_owned()
}

fn lines(raw: &str) -> String {
    let lines = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines = crate::github::checks::details::excerpt::clean(&lines);
    // Emoji and some scripts need the joiners that are left. After a plain letter they only hide.
    let mut last = ' ';
    lines.retain(|c| {
        let hidden = last.is_ascii() && matches!(c, '\u{200c}' | '\u{200d}');
        last = if hidden { last } else { c };
        !hidden
    });
    let mut cleaned = String::with_capacity(lines.len());
    for line in lines.split_inclusive('\n') {
        cleaned.push_str(line.trim_end());
        if line.ends_with('\n') {
            cleaned.push('\n');
        }
    }
    cleaned
}

/// What is left of `text` from `start` on. One that begins before `start` is not left in part.
pub(crate) fn redact_from(text: &str, start: usize) -> String {
    let mut out = String::new();
    let mut at = start;
    let mut told = usize::MAX;
    for (range, tell) in found(text) {
        if range.end <= at {
            continue;
        }
        if range.start > at {
            out.push_str(&text[at..range.start]);
        }
        // Parts of one secret can be found by more than one rule.
        if tell && told != at.max(range.start) {
            out.push_str(REMOVED);
        }
        at = range.end;
        told = if tell { at } else { told };
    }
    out.push_str(&text[at..]);
    out
}

/// The credentials in `text` in order, and whether a mark takes their place. The user and
/// password of an address go without one, as in Git's own messages.
fn found(text: &str) -> Vec<(Range<usize>, bool)> {
    let mut found = Vec::new();
    for at in ADDRESS.find_iter(text) {
        if let Some(end) = user_ends(text, at.end(), text[at.range()].ends_with("//")) {
            found.push((at.end()..end, false));
        }
    }
    for at in USER.find_iter(text) {
        let user = text[at.range()].find('@').unwrap_or_default();
        found.push((at.start()..at.start() + user + 1, false));
    }
    // A word can be full of names, and is only read to its end once.
    let mut read = 0..0;
    for (names, whole_line) in [(&HEADER, true), (&NAME, false)] {
        for at in names.find_iter(text) {
            let name = &text[at.range()];
            // Git says there why it has no answer, and `Token::new` is a name.
            let none = name.starts_with("could not read")
                || name.ends_with(':') && text[at.end()..].starts_with(':');
            if !none {
                found.push((value(text, at.end(), whole_line, &mut read), true));
            }
        }
    }
    for at in SECRET.find_iter(text) {
        let start = at.end() - text[at.range()].trim_start().len();
        found.push((start..runs_on(text, at.end()), true));
    }
    let mut from = 0;
    while let Some(ends) = KEY_ENDS.find(&text[from..]) {
        // What was cut off before `text` can have held the beginning.
        let begins = KEY_BEGINS.find(&text[from..from + ends.start()]);
        let start = begins.map_or(from, |begins| from + begins.start());
        found.push((start..from + ends.end(), true));
        from += ends.end();
    }
    if let Some(begins) = KEY_BEGINS.find(&text[from..]) {
        found.push((from + begins.start()..text.len(), true));
    }
    found.retain(|(range, _)| !range.is_empty());
    found.sort_by_key(|(range, _)| (range.start, range.end));
    found
}

/// The end of the line that `at` is in.
fn line_end(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |end| at + end)
}

/// Where the text of the line after the one ending at `end` begins.
fn next_line(text: &str, end: usize) -> usize {
    let blank = |at: usize| {
        let rest = &text[at..];
        at + rest.len() - rest.trim_start_matches([' ', '\t']).len()
    };
    let at = blank((end + 1).min(text.len()));
    match text[at..].strip_prefix("remote:") {
        Some(_) => blank(at + "remote:".len()),
        None => at,
    }
}

/// Where the user and password of an address end that begin at `start`. A password can hold what
/// had to be encoded, and be broken over lines.
fn user_ends(text: &str, start: usize, plain: bool) -> Option<usize> {
    let word = |from: usize| {
        // The next address in the same word is looked at by itself.
        let end = text[from..]
            .find("://")
            .map_or(text.len(), |end| from + end);
        let blank = text[from..end].find(char::is_whitespace);
        blank.map_or(end, |blank| from + blank)
    };
    let last_at = |word: &str| {
        let raw = word.rfind('@').map(|at| at + 1);
        let coded = word.rfind("%40").map(|at| at + 3);
        raw.max(coded)
    };
    // Only in an address that is encoded as a whole is this the slash after the host.
    let host = |word: &str| {
        let end = word.find(['/', '?', '#']).unwrap_or(word.len());
        let coded = word.to_ascii_uppercase().find("%2F");
        coded.filter(|_| !plain).map_or(end, |coded| end.min(coded))
    };
    let mut end = word(start);
    let first = &text[start..end];
    let named = host(first);
    if let Some(at) = last_at(&first[..named]) {
        return Some(start + at);
    }
    if named < first.len() {
        // With a slash in it that had to be encoded, what stands before is no host.
        let broken = named > 0
            && !first.starts_with('[')
            && (first[..named].contains(':') || !first[..named].contains('.'));
        if !broken {
            return None;
        }
        if let Some(at) = first.rfind('@') {
            return (!first[..at].ends_with('/')).then_some(start + at + 1);
        }
    }
    for _ in 0..LINES {
        if !text[end..].starts_with('\n') {
            return None;
        }
        let next = next_line(text, end);
        end = word(next);
        let part = &text[next..end];
        let host = host(part);
        if let Some(at) = last_at(&part[..host]) {
            return Some(next + at);
        }
        if part.is_empty() || host < part.len() {
            return None;
        }
    }
    None
}

/// The value that starts after `at`, on the next line if there is none on this one.
fn value(text: &str, mut at: usize, whole_line: bool, read: &mut Range<usize>) -> Range<usize> {
    const SCHEMES: [&str; 8] = [
        "basic",
        "bearer",
        "token",
        "digest",
        "negotiate",
        "ntlm",
        "apikey",
        "oauth",
    ];
    let begin = |at: usize| {
        let line = &text[at..line_end(text, at)];
        let blank = line.len() - line.trim_start().len();
        match line.trim().is_empty() && at + line.len() < text.len() {
            true => next_line(text, at + line.len()),
            false => at + blank,
        }
    };
    at = begin(at);
    let start = at;
    let mut word = |at: usize| {
        if !read.contains(&at) {
            let rest = &text[at..];
            *read = at..at + rest.find(char::is_whitespace).unwrap_or(rest.len());
        }
        read.end
    };
    // The name of the scheme stands before the secret.
    let bare = text[at..].trim_start_matches(['"', '\'', '\\']);
    let named = SCHEMES.iter().find(|scheme| {
        bare.get(..scheme.len())
            .is_some_and(|name| name.eq_ignore_ascii_case(scheme))
            && bare[scheme.len()..].starts_with(char::is_whitespace)
    });
    if let Some(scheme) = named {
        at = begin(text.len() - bare.len() + scheme.len());
    }
    let end = line_end(text, at);
    let quote = text[start..end].trim_start_matches('\\').chars().next();
    let ends = match quote.filter(|quote| matches!(quote, '"' | '\'')) {
        Some(quote) => {
            let from = start + text[start..end].find(quote).unwrap_or_default() + 1;
            let from = from.max(at);
            // It can close on the next line.
            let last = line_end(text, (end + 1).min(text.len()));
            text[from..last]
                .find(quote)
                .map_or(end, |quote| from + quote + 1)
        }
        None if whole_line => end,
        None => word(at),
    };
    start..runs_on(text, ends)
}

/// Where a secret ends that was broken over lines: what follows is a line of nothing else, or
/// begins with letters and digits in one.
fn runs_on(text: &str, mut end: usize) -> usize {
    for _ in 0..LINES {
        if !text[end..].starts_with('\n') {
            break;
        }
        let next = next_line(text, end);
        let rest = &text[next..line_end(text, next)];
        let solid = |c: char| c.is_ascii_alphanumeric() || "+/_.~%-".contains(c);
        let run = rest.len() - rest.trim_start_matches(solid).len();
        let run = run + (rest[run..].len() - rest[run..].trim_start_matches('=').len());
        let (part, after) = rest.split_at(run);
        let mixed = part.contains(|c: char| c.is_ascii_digit())
            && part.contains(|c: char| c.is_ascii_alphabetic());
        if part.is_empty()
            || !(after.trim().is_empty() || mixed && after.starts_with(char::is_whitespace))
        {
            break;
        }
        end = next + run;
    }
    end
}

#[cfg(test)]
mod tests;
