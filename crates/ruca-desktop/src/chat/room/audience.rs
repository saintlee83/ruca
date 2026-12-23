//! Who a room's message reaches: the bots it mentions, else the group's Replies choice.
use regex::Regex;
use ruca_sessions::Uuid;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, sync::LazyLock};

/// Orca's Replies choice, kept per group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Replies {
    All,
    Mentions,
    Bot(Uuid),
}

const EVERYONE: &str = "everyone";
pub(super) const CORRECT: &str = "Correct the unavailable or ambiguous bot mention before sending.";

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Audience {
    pub ids: BTreeSet<Uuid>,
    /// The message itself names who it is for.
    pub addressed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Named {
    Member(Uuid),
    Everyone,
    Ambiguous,
    Nobody,
}

/// Code, quotes and file references are data, never an address. Blanked in place.
fn prose(text: &str) -> String {
    static DATA: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?m)@(?:[\\/~]|[A-Za-z]:[\\/])\S*|```[\s\S]*?(?:```|\z)|~~~[\s\S]*?(?:~~~|\z)",
            r#"|`[^`\n]*`|^[ \t]*>.*$|“[^”]*”|"[^"\n]*""#
        ))
        .expect("fixed quoted prose pattern")
    });
    DATA.replace_all(text, |found: &regex::Captures| " ".repeat(found[0].len()))
        .into_owned()
}

fn separated(after: &str) -> bool {
    let mut rest = after.chars();
    match rest.next() {
        None => true,
        Some('.') => rest.next().is_none_or(char::is_whitespace),
        Some(c) => c.is_whitespace() || ",:;!?)".contains(c),
    }
}

/// Korean, Japanese and Chinese run the next word straight onto a name.
fn glued(after: &str) -> bool {
    static CJK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^[\p{Han}\p{Hiragana}\p{Katakana}\p{Hangul}，、。：；！？）]")
            .expect("fixed CJK pattern")
    });
    CJK.is_match(after)
}

/// What follows `name` in `text`, when `text` starts with it in any case.
fn after<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let end = text
        .char_indices()
        .nth(name.chars().count())
        .map_or(text.len(), |(at, _)| at);
    (!name.is_empty() && text[..end].to_lowercase() == name.to_lowercase()).then(|| &text[end..])
}

/// The longest member name spelled after an `@`, and how many bytes it takes.
fn named(rest: &str, members: &[(Uuid, String)]) -> (Named, usize) {
    let spelled: Vec<_> = members
        .iter()
        .filter_map(|(id, name)| after(rest, name).map(|after| (*id, after)))
        .collect();
    let size = |after: &str| rest.len() - after.len();
    let longest = spelled.iter().map(|(_, a)| size(a)).max().unwrap_or(0);
    // A glued ending counts only for the longest name spelled here, so that a shorter one
    // never cuts into it.
    let ends = |after: &str| separated(after) || (size(after) >= longest && glued(after));
    let best = spelled
        .iter()
        .filter(|(_, a)| ends(a))
        .map(|(_, a)| size(a))
        .max();
    let all = after(rest, EVERYONE).filter(|after| ends(after));
    match (best, all) {
        (None, Some(_)) => (Named::Everyone, EVERYONE.len()),
        (None, None) => (
            Named::Nobody,
            rest.find(|c: char| c.is_whitespace() || c == '@')
                .unwrap_or(rest.len()),
        ),
        (Some(best), all) => {
            let mut ids = spelled.iter().filter(|(_, a)| size(a) == best);
            let id = ids.next().expect("the best is one of those spelled").0;
            let one = ids.next().is_none() && !(all.is_some() && best == EVERYONE.len());
            (
                if one {
                    Named::Member(id)
                } else {
                    Named::Ambiguous
                },
                best,
            )
        }
    }
}

/// Who `text` reaches in a room of `members`. A name still being typed at its end does not count
/// as wrong while `drafting`.
pub(super) fn of(
    text: &str,
    members: &[(Uuid, String)],
    replies: Replies,
    drafting: bool,
) -> Result<Audience, &'static str> {
    let text = prose(text);
    let everyone = || members.iter().map(|(id, _)| *id);
    let mut ids = BTreeSet::new();
    let mut end = 0;
    let mut leading = true;
    for (at, _) in text.match_indices('@') {
        let before = text[..at].chars().next_back();
        if at < end || before.is_some_and(|c| c.is_alphanumeric() || "_.@".contains(c)) {
            continue;
        }
        leading &= text[end..at]
            .chars()
            .all(|c| c.is_whitespace() || ",:!?，、：！？".contains(c));
        let (found, size) = named(&text[at + 1..], members);
        end = at + 1 + size;
        match found {
            Named::Member(id) => {
                ids.insert(id);
            }
            Named::Everyone => ids.extend(everyone()),
            Named::Ambiguous => return Err(CORRECT),
            Named::Nobody if leading && !(drafting && end == text.len()) => return Err(CORRECT),
            Named::Nobody => {}
        }
    }
    if !ids.is_empty() {
        return Ok(Audience {
            ids,
            addressed: true,
        });
    }
    ids.extend(everyone().filter(|id| match replies {
        Replies::All => true,
        Replies::Mentions => false,
        Replies::Bot(bot) => *id == bot,
    }));
    Ok(Audience {
        ids,
        addressed: false,
    })
}

/// The Replies control's words.
pub(super) fn label(
    audience: &Result<Audience, &'static str>,
    members: &[(Uuid, String)],
    replies: Replies,
) -> String {
    let Ok(audience) = audience else {
        return "Correct mention".to_owned();
    };
    if !audience.addressed && replies == Replies::All {
        return "All bots".to_owned();
    }
    match audience.ids.len() {
        0 => "Only when mentioned".to_owned(),
        1 => members
            .iter()
            .find(|(id, _)| audience.ids.contains(id))
            .map_or_else(|| "Unavailable bot".to_owned(), |(_, name)| name.clone()),
        count if count == members.len() => format!("All bots · {count}"),
        count => format!("{count} mentioned"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn members(names: &[&str]) -> Vec<(Uuid, String)> {
        names
            .iter()
            .enumerate()
            .map(|(at, name)| (Uuid::from_u128(at as u128 + 1), (*name).to_owned()))
            .collect()
    }

    /// The names a message reaches, or `!` when it must be corrected first.
    fn sent(text: &str, names: &[&str], replies: Replies) -> Vec<String> {
        let members = members(names);
        match of(text, &members, replies, false) {
            Err(_) => vec!["!".to_owned()],
            Ok(audience) => members
                .into_iter()
                .filter(|(id, _)| audience.ids.contains(id))
                .map(|(_, name)| name)
                .collect(),
        }
    }

    #[test]
    fn mentions_win_over_the_replies_choice_and_quoted_text_addresses_nobody() {
        let names = ["Sage", "Sage Bot", "Bob"];
        let to = |text: &str| sent(text, &names, Replies::Bot(Uuid::from_u128(3)));
        assert_eq!(to("status?"), ["Bob"]);
        assert_eq!(to("@sage look"), ["Sage"]);
        assert_eq!(to("@Sage Bot look, then @Bob."), ["Sage Bot", "Bob"]);
        assert_eq!(to("@everyone report"), names);
        for quoted in [
            "`@Sage`",
            "> @Sage",
            "\"@Sage\"",
            "me@Sage",
            "see @/a/@Sage",
        ] {
            assert_eq!(to(quoted), ["Bob"], "{quoted}");
        }
        assert_eq!(to("@Nobody look"), ["!"]);
        assert_eq!(to("look at @Nobody"), ["Bob"]);
        assert!(sent("note", &names, Replies::Mentions).is_empty());
        // The chosen bot has left: nobody else is asked in its place.
        let gone = Replies::Bot(Uuid::from_u128(9));
        assert!(sent("note", &names, gone).is_empty());
        assert_eq!(sent("note", &names, Replies::All), names);
    }

    #[test]
    fn a_name_glued_to_korean_text_and_a_shared_name_are_told_apart() {
        let all = Replies::All;
        assert_eq!(sent("@Sage에게", &["Sage", "Bob"], all), ["Sage"]);
        assert_eq!(sent("@Sage봇에게", &["Sage", "Sage봇"], all), ["Sage봇"]);
        assert_eq!(sent("@리뷰어님", &["리뷰어", "Bob"], all), ["리뷰어"]);
        assert_eq!(sent("@Sage봇x", &["Sage", "Sage봇"], all), ["!"]);
        assert_eq!(sent("@Sagebrush", &["Sage"], all), ["!"]);
        assert_eq!(sent("@sage hi", &["Sage", "sage"], all), ["!"]);
        assert_eq!(sent("@everyone hi", &["Everyone", "Bob"], all), ["!"]);
    }

    #[test]
    fn a_name_being_typed_is_not_wrong_yet_and_the_label_says_who_answers() {
        let members = members(&["Sage", "Bob", "Ivy"]);
        let label = |text: &str, replies| {
            super::label(&of(text, &members, replies, true), &members, replies)
        };
        assert_eq!(label("@Sa", Replies::All), "All bots");
        assert_eq!(label("@Sa ", Replies::All), "Correct mention");
        assert_eq!(label("@Sage hi", Replies::All), "Sage");
        assert_eq!(label("@Sage @Bob hi", Replies::Mentions), "2 mentioned");
        assert_eq!(label("@everyone hi", Replies::Mentions), "All bots · 3");
        assert_eq!(label("hi", Replies::Mentions), "Only when mentioned");
    }
}
