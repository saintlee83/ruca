//! What a message says of the other chats and terminals it mentions. Orca ends it with a line for
//! each, with an address for `orca orchestration send`. Ruca's line has the command that reads it.
//! Nothing here writes: a message sent to a chat would start its next turn, and what is typed into
//! a terminal can answer a permission question.

use super::{Chats, Uuid, files, invalid};
use crate::State;
use std::io;

const CHAT: &str = "[Ruca chat \"";
const TERMINAL: &str = "[Ruca terminal \"";
const READ: &str = "\": read it with `";
const END: &str = "`, newest last. Read only: do not send anything to it.]";
const NAME_LIMIT: usize = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Chat(Uuid),
    Terminal(Uuid),
}

impl Target {
    /// Its command, before and after its ID.
    fn command(self) -> (Uuid, &'static str, &'static str) {
        match self {
            Self::Chat(id) => (id, " chat history ", " --limit 5"),
            Self::Terminal(id) => (id, " read ", ""),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mention {
    name: String,
    pub target: Target,
    /// `ruca-session` as a shell takes it.
    tool: String,
}

impl Mention {
    /// None when no visible name is left. A name can come from any program or reply, so it stays
    /// on one line and cannot end its quotes.
    pub fn new(name: &str, target: Target, tool: &str) -> Option<Self> {
        let clean = name.replace(|c: char| c.is_control() || matches!(c, '"' | '`'), " ");
        let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut short: String = clean.chars().take(NAME_LIMIT).collect();
        if short.len() < clean.len() {
            short.push('…');
        }
        (!short.is_empty()).then(|| Self {
            name: short,
            target,
            tool: tool.to_owned(),
        })
    }

    /// Tells it from another one of the same name.
    pub fn numbered(&self, number: usize) -> Self {
        Self {
            name: format!("{} ({number})", self.name),
            ..self.clone()
        }
    }

    /// How the message itself names it.
    pub fn token(&self) -> String {
        format!("@\"{}\"", self.name)
    }

    fn note(&self) -> String {
        let kind = match self.target {
            Target::Chat(_) => CHAT,
            Target::Terminal(_) => TERMINAL,
        };
        let (id, before, after) = self.target.command();
        format!(
            "{kind}{}{READ}{}{before}{id}{after}{END}",
            self.name, self.tool
        )
    }

    fn parse(line: &str) -> Option<Self> {
        let (chat, rest) = match line.strip_prefix(CHAT) {
            Some(rest) => (true, rest),
            None => (false, line.strip_prefix(TERMINAL)?),
        };
        let (name, command) = rest.strip_suffix(END)?.split_once(READ)?;
        let words = if chat {
            command.strip_suffix(" --limit 5")?
        } else {
            command
        };
        let (words, id) = words.rsplit_once(' ')?;
        let id = id.parse().ok()?;
        let (target, verb) = if chat {
            (Target::Chat(id), " chat history")
        } else {
            (Target::Terminal(id), " read")
        };
        Some(Self {
            name: name.to_owned(),
            target,
            tool: words.strip_suffix(verb)?.to_owned(),
        })
    }
}

/// The end of a message that names `mentions`: nothing for none.
pub fn notes(mentions: &[Mention]) -> String {
    let lines: Vec<_> = mentions.iter().map(Mention::note).collect();
    if lines.is_empty() {
        return String::new();
    }
    format!("\n\n{}", lines.join("\n"))
}

/// A message without the lines above, as its author sees it, and what they are about.
pub fn split(text: &str) -> (&str, Vec<Mention>) {
    // Those about its files stand after them.
    let (text, _) = files::split(text);
    let found = text.rsplit_once("\n\n").and_then(|(body, last)| {
        let found: Vec<_> = last.lines().map(Mention::parse).collect::<Option<_>>()?;
        let named = |mention: &Mention| body.contains(&mention.token());
        found.iter().all(named).then_some((body, found))
    });
    found.unwrap_or((text, vec![]))
}

/// The same for the start of a message, which can end within those lines. One that is nothing but
/// its files goes by the name of the first.
pub(super) fn authored(text: &str) -> &str {
    let at = [CHAT, TERMINAL, files::START]
        .into_iter()
        .filter_map(|kind| text.find(&format!("\n\n{kind}")))
        .min();
    let said = at.map_or(text, |at| &text[..at]);
    if said.trim().is_empty() || said.starts_with(files::START) {
        return files::first_name(text).unwrap_or(said);
    }
    said
}

impl Chats {
    /// The end of a message sent now from `workspace`. It refuses one that can no longer be read.
    pub fn mention_notes(
        &self,
        workspace: &std::path::Path,
        mentions: &[Mention],
    ) -> io::Result<String> {
        for mention in mentions {
            let gone = match mention.target {
                Target::Chat(id) => match self.info(id) {
                    Ok(chat) if chat.cwd == workspace.canonicalize()? => None,
                    Ok(_) => Some("is a chat of another workspace"),
                    Err(_) => Some("is a chat that is gone"),
                },
                // An ended one can be read by an agent only where its sandbox lets it write.
                Target::Terminal(id) => match self.store.open(id).and_then(|s| s.info()) {
                    Ok(info) if info.state == State::Running => None,
                    _ => Some("is a terminal that has ended"),
                },
            };
            if let Some(why) = gone {
                let token = mention.token();
                return Err(invalid(&format!(
                    "Nothing was sent: {token} {why}. Take it out of your message."
                )));
            }
        }
        Ok(notes(mentions))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_is_told_apart_from_the_lines_about_what_it_mentions() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let tool = "\"/Applications/My Ruca/ruca-session\"";
        let chat = Mention::new("Fix `the`\n\"tests\"", Target::Chat(a), tool).unwrap();
        let terminal = Mention::new("Claude", Target::Terminal(b), "ruca-session").unwrap();
        assert_eq!(chat.token(), "@\"Fix the tests\"");
        let body =
            "> Replying to my earlier message:\n> a\n\nSee @\"Fix the tests\" and @\"Claude\"";
        let both = [chat, terminal];
        let sent = format!("{body}{}", notes(&both));
        assert_eq!(
            &sent[body.len()..],
            format!(
                "\n\n[Ruca chat \"Fix the tests\": read it with `{tool} chat history {a} --limit 5`, newest last. Read only: do not send anything to it.]\
                 \n[Ruca terminal \"Claude\": read it with `ruca-session read {b}`, newest last. Read only: do not send anything to it.]"
            )
        );
        assert_eq!(split(&sent), (body, both.to_vec()));
        // Cut within the lines, as a chat's title is made from the start of its first message.
        assert_eq!(authored(&sent[..sent.len() - 30]), body);
        assert_eq!(authored(body), body);
        assert_eq!(notes(&[]), "");

        // What looks like one stays in the message when nothing in the message names it.
        let quoted = sent.replacen("@\"Claude\"", "Claude", 1);
        let more = format!("{sent}\nAnd this");
        let other = sent.replace("--limit 5", "--limit 6");
        for text in [body, &quoted, &more, &other] {
            assert_eq!(split(text), (text, vec![]));
        }
    }

    #[test]
    fn a_name_is_one_short_line() {
        let named = |name: &str| Mention::new(name, Target::Chat(Uuid::nil()), "t");
        assert_eq!(named(" \n\"` "), None);
        let long = named(&"가".repeat(61)).unwrap();
        assert_eq!(long.token(), format!("@\"{}…\"", "가".repeat(60)));
        // It reads back as it was written, with a number too.
        let long = long.numbered(2);
        let sent = format!("{}{}", long.token(), notes(std::slice::from_ref(&long)));
        assert_eq!(split(&sent).1, [long]);
    }

    #[test]
    fn what_is_gone_or_belongs_elsewhere_is_refused() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (here, there) = (root.path().join("here"), root.path().join("there"));
        std::fs::create_dir(&here)?;
        std::fs::create_dir(&there)?;
        let chats = crate::Store::at(&root.path().join("profile"))?.chats()?;
        let provider = super::super::Provider::Claude;
        let own = chats.create(&here, provider)?;
        let other = chats.create(&there, provider)?;
        let ask = |target| {
            let mention = Mention::new("X", target, "ruca-session").unwrap();
            chats.mention_notes(&here, &[mention])
        };
        assert!(ask(Target::Chat(own))?.contains(&own.to_string()));
        for (target, why) in [
            (Target::Chat(other), "another workspace"),
            (Target::Chat(Uuid::new_v4()), "is gone"),
            (Target::Terminal(Uuid::new_v4()), "has ended"),
        ] {
            let said = ask(target).unwrap_err().to_string();
            assert!(said.starts_with("Nothing was sent: @\"X\""), "{said}");
            assert!(said.contains(why), "{said}");
        }
        Ok(())
    }
}
