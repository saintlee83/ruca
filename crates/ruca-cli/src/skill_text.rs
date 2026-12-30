//! Compares every command and option in Ruca's skill with what this program knows.
use crate::Cli;
use clap::{CommandFactory, Parser};

/// The words of an example, as a POSIX shell splits them.
fn words(line: &str) -> Vec<String> {
    let mut words = vec![];
    for (at, part) in line.split('"').enumerate() {
        match at % 2 {
            0 => words.extend(part.split_whitespace().map(str::to_owned)),
            _ => words.push(part.to_owned()),
        }
    }
    words
}

/// Goes from command to command and says what is unknown on the way.
fn check(words: &[String]) -> Result<(), String> {
    let mut command = Cli::command();
    command.build();
    let mut open = true;
    for word in words[1..].iter().take_while(|word| *word != "--") {
        if let Some(option) = word.strip_prefix("--") {
            let known = command
                .get_arguments()
                .any(|a| a.get_long() == Some(option));
            if !known {
                return Err(format!("{words:?}: no --{option}"));
            }
            open = false;
        } else if open && command.has_subcommands() {
            command = command
                .find_subcommand(word)
                .cloned()
                .ok_or(format!("{words:?}: no {word}"))?;
        }
    }
    Ok(())
}

#[test]
fn the_skill_names_only_what_the_command_knows() {
    let text = ruca_workspace::own_skill::text();
    let blocks: Vec<&str> = text.split("```").collect();
    assert!(blocks.len() > 6 && blocks.len() % 2 == 1);
    let mut examples = 0;
    for block in blocks.iter().skip(1).step_by(2) {
        for line in block.strip_prefix("sh\n").expect("shell").lines() {
            let line = line.strip_prefix("server=$(").unwrap_or(line);
            let line = line.trim_end_matches(')').replace("$server", NOBODY);
            let words = words(&line);
            assert_eq!(words[0], "ruca", "{line}");
            Cli::try_parse_from(&words).unwrap_or_else(|e| panic!("{line}: {e}"));
            examples += 1;
        }
    }
    assert!(examples > 15, "{examples}");
    // What stands in a sentence can be a part of a command.
    let prose = blocks.iter().step_by(2).copied().collect::<String>();
    let mut named = 0;
    for span in prose.split('`').skip(1).step_by(2) {
        let words = words(span);
        if words[0] == "ruca" {
            check(&words).unwrap();
            named += 1;
        } else {
            let general = ["--worktree", "--json", "--focus", "--timeout", "--"].contains(&span);
            assert!(
                general || !span.starts_with('-'),
                "{span}: of which command?"
            );
        }
    }
    assert!(named > 15, "{named}");
    for known in [
        "ruca file open --focus",
        "ruca terminal split --terminal --direction",
        "ruca terminal switch --terminal",
        "ruca terminal read --terminal --lines --after",
        "ruca git status --worktree --json",
    ] {
        check(&words(known)).unwrap();
    }
    for gone in [
        "ruca terminal list --tab",
        "ruca terminal split --tab",
        "ruca git --force",
    ] {
        assert!(check(&words(gone)).is_err(), "{gone}");
    }
}

const NOBODY: &str = "00000000-0000-0000-0000-000000000000";
