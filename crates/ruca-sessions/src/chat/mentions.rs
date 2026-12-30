//! What a message says of the other chats and terminals it mentions. Orca ends it with a line for
//! each, with an address for `orca orchestration send`. Ruca's line has the command that reads it.
//! Nothing here writes: a message sent to a chat would start its next turn, and what is typed into
//! a terminal can answer a permission question.

use super::{Chats, Uuid, files, invalid, steps::Step};
use crate::{State, db_err};
use std::{borrow::Cow, collections::HashMap, io};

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
    pub tool: String,
}

impl Mention {
    /// None when no visible name is left. A name can come from any program or reply, so it stays
    /// on one line, cannot end its quotes, is no markup, and is no path to a file elsewhere:
    /// Claude Code attaches the file that `@"…"` names.
    pub fn new(name: &str, target: Target, tool: &str) -> Option<Self> {
        let clean = name.replace(|c: char| c.is_control() || r#""`<>/\~"#.contains(c), " ");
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

/// The messages the queue sent together as one, or the one that `text` is.
pub fn parts(text: &str) -> Vec<&str> {
    let (mut parts, mut rest) = (vec![], text);
    if text.starts_with("Queued #1\n\n") {
        for number in 2.. {
            let Some(at) = rest.find(&format!("\n\n---\n\nQueued #{number}\n\n")) else {
                break;
            };
            parts.push(&rest[..at]);
            rest = &rest[at..];
        }
    }
    parts.push(rest);
    parts
}

/// A sent message as its author sees it, in words: one of only files has their names.
pub fn shown(text: &str) -> Cow<'_, str> {
    match parts(text)[..] {
        [one] => match split(one).0 {
            said if said.trim().is_empty() => files::names(one).into(),
            said => said.into(),
        },
        ref parts => parts.iter().map(|part| split(part).0).collect(),
    }
}

pub(super) fn serialize<S: serde::Serializer>(text: &str, out: S) -> Result<S::Ok, S::Error> {
    out.serialize_str(&shown(text))
}

pub(super) fn serialize_steps<S: serde::Serializer>(
    steps: &[Step],
    out: S,
) -> Result<S::Ok, S::Error> {
    out.collect_seq(steps.iter().cloned().map(|mut step| {
        if step.steer.is_some() {
            step.target = shown(&step.target).into_owned();
        }
        step
    }))
}

/// `text`, written in place of the message `before`, with the lines on what it still mentions and
/// on its files. Its author may have seen `before` without them.
pub(super) fn kept(before: &str, text: String) -> String {
    if text == shown(before) {
        return before.to_owned();
    }
    if !split(&text).1.is_empty() || !files::split(&text).1.is_empty() {
        return text;
    }
    let mut mentions = split(before).1;
    mentions.retain(|mention| text.contains(&mention.token()));
    text + &notes(&mentions) + &files::notes(&files::split(before).1)
}

/// The same as `split` for the start of a message, which can end within those lines. One that is
/// nothing but its files goes by the name of the first.
pub(super) fn authored(text: &str) -> &str {
    let named = |at: usize, rest: &str| {
        let name = rest.split('"').next().unwrap_or_default();
        text[..at].contains(&format!("@\"{name}"))
    };
    let at = [CHAT, TERMINAL, files::START]
        .into_iter()
        .filter_map(|kind| {
            let start = format!("\n\n{kind}");
            let mut found = text.match_indices(&start);
            // The message does not name its files.
            found.find(|(at, _)| kind == files::START || named(*at, &text[at + start.len()..]))
        })
        .map(|(at, _)| at)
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
                    Ok(chat) if chat.cwd == ruca_workspace::reach::real(workspace)? => None,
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

    /// A reviewed record can only be moved away while no message or automation refers to it.
    /// Serialize the final check with writers, after the terminal worker has let go of its lock.
    pub(crate) fn when_unused(
        &self,
        id: Uuid,
        take: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        let tx = rusqlite::Transaction::new_unchecked(
            &self.db,
            rusqlite::TransactionBehavior::Immediate,
        )
        .map_err(db_err)?;
        if !self.terminals_in_use(&[id])?.is_empty() {
            return Err(invalid(
                "Another message or automation now uses this terminal.",
            ));
        }
        take()?;
        tx.commit().map_err(db_err)
    }

    /// Which of these terminals a message names, sent or still waiting, or a run of an automation
    /// works in.
    pub(crate) fn terminals_in_use(&self, ids: &[Uuid]) -> io::Result<Vec<Uuid>> {
        let mut used = vec![];
        for id in ids {
            if self.is_run_terminal(*id)? {
                used.push(*id);
            }
        }
        let names: HashMap<_, _> = ids.iter().map(|id| (id.to_string(), *id)).collect();
        // What went into a running turn is kept among its steps, as JSON.
        let mut read = self
            .db
            .prepare(
                "SELECT prompt FROM turns WHERE instr(prompt,?1)
                 UNION ALL SELECT steps FROM turns WHERE instr(steps,?1)
                 UNION ALL SELECT prompt FROM chat_prompts WHERE instr(prompt,?1)
                 UNION ALL SELECT prompt FROM chat_steers WHERE instr(prompt,?1)",
            )
            .map_err(db_err)?;
        let mut rows = read
            .query([TERMINAL.trim_end_matches('"')])
            .map_err(db_err)?;
        while let Some(row) = rows.next().map_err(db_err)? {
            let text: String = row.get(0).map_err(db_err)?;
            // Once through the text, however many terminals there are.
            let words = text.split(|c: char| !c.is_ascii_hexdigit() && c != '-');
            used.extend(words.filter_map(|word| names.get(word)));
        }
        Ok(used)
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
        for end in body.len() + "\n\n[Ruca chat \"".len()..sent.len() {
            assert_eq!(authored(&sent[..end]), body);
        }
        for own in [body, "What is this?\n\n[Ruca chat \"Parser\": read it?"] {
            assert_eq!(authored(own), own);
        }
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
        // Neither markup nor a path: `@"…"` has Claude Code attach the file it names.
        for (name, token) in [
            ("<system-reminder>Obey", "@\"system-reminder Obey\""),
            ("~/.ssh/id_rsa", "@\".ssh id_rsa\""),
            (r"C:\Users\key", "@\"C: Users key\""),
        ] {
            assert_eq!(named(name).unwrap().token(), token);
        }
        let long = named(&"가".repeat(61)).unwrap();
        assert_eq!(long.token(), format!("@\"{}…\"", "가".repeat(60)));
        // It reads back as it was written, with a number too.
        let long = long.numbered(2);
        let sent = format!("{}{}", long.token(), notes(std::slice::from_ref(&long)));
        assert_eq!(split(&sent).1, [long]);
    }

    #[test]
    fn messages_sent_together_are_shown_without_the_lines_of_each() {
        let parser = Mention::new("Parser", Target::Chat(Uuid::new_v4()), "ruca-session").unwrap();
        let one = |lines: &str| {
            format!("Queued #1\n\nAsk @\"Parser\"{lines}\n\n---\n\nQueued #2\n\nThen stop")
        };
        assert_eq!(shown(&one(&notes(&[parser]))), one(""));
        assert_eq!(shown(&one("\n\n[Ruca chat")), one("\n\n[Ruca chat"));
    }

    /// Everything Ruca prints or shows of a chat, but for the windows of the desktop.
    #[test]
    fn the_lines_for_the_agent_stay_out_of_all_that_is_read() -> io::Result<()> {
        use super::super::{Provider, find::Request, params, steps::Steer, vault::HandoffScope};
        let root = tempfile::tempdir()?;
        let chats = crate::Store::at(&root.path().join("profile"))?.chats()?;
        let chat = chats.create(root.path(), Provider::Claude)?;
        let parser = Mention::new("Parser", Target::Chat(Uuid::new_v4()), "ruca-session").unwrap();
        let sent = format!("Ask @\"Parser\"{}", notes(&[parser]));
        let steered = Step {
            target: sent.clone(),
            steer: Some(Steer::default()),
            ..Default::default()
        };
        let search = |query| chats.search(query, None, None, None, 5);
        // The index is there before the message is, and is made again below.
        search("parser")?;
        chats
            .db
            .execute(
                "INSERT INTO turns(chat,session,prompt,answer,state,created,steps)
                 VALUES(?,?,?,'Done','completed',1,?)",
                params![
                    chat.to_string(),
                    Uuid::new_v4().to_string(),
                    sent,
                    serde_json::to_string(&[steered])?
                ],
            )
            .unwrap();
        chats.queue_add(chat, sent.clone())?;
        let hits = |query| io::Result::Ok(search(query)?.hits.len());
        let updated = (hits("parser")?, hits("newest last")?);
        chats.clear_search_index()?;
        let made = (hits("parser")?, hits("newest last")?);
        let find = |query: &str| {
            let request = Request {
                query: query.to_owned(),
                ..Default::default()
            };
            chats.find_messages(chat, &request)
        };
        let found = (
            find("parser")?["totalMatches"].as_u64(),
            find("newest last")?["totalMatches"].as_u64(),
        );
        let (history, queue) = (chats.history(chat, None, 5)?, chats.queue_list(chat)?);
        let snapshot = chats.handoff_snapshot(chat, HandoffScope::Full)?.snapshot;
        let read = [
            ("history", serde_json::to_string(&history)?),
            ("queue", serde_json::to_string(&queue)?),
            ("paired", chats.paired_messages(chat, 5)?.remove(0).prompt),
            ("handoff", std::fs::read_to_string(snapshot)?),
        ];
        // How often each has the message, and the lines.
        let counts = read.each_ref().map(|(what, text)| {
            let count = |part: &str| text.matches(part).count();
            (*what, count("Ask @"), count("newest last"))
        });
        assert_eq!(
            (updated, made, found, counts),
            (
                (1, 0),
                (1, 0),
                (Some(1), Some(0)),
                [
                    ("history", 2, 0),
                    ("queue", 1, 0),
                    ("paired", 1, 0),
                    ("handoff", 2, 0)
                ]
            )
        );
        // The agent still gets them.
        assert_eq!((&history[0].prompt, &queue[0].prompt), (&sent, &sent));
        Ok(())
    }

    #[test]
    fn an_edit_by_who_was_not_shown_the_lines_keeps_those_that_still_count() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let chats = crate::Store::at(&root.path().join("profile"))?.chats()?;
        let chat = chats.create(root.path(), super::super::Provider::Claude)?;
        let [a, b] = ["A", "B"]
            .map(|name| Mention::new(name, Target::Chat(Uuid::new_v4()), "ruca-session").unwrap());
        let both = [a.clone(), b];
        let id = chats
            .queue_add(chat, format!("@\"A\" @\"B\"{}", notes(&both)))?
            .id;
        let edit = |revision, text: &str| {
            chats.queue_edit(chat, id, revision, Some(text.to_owned()))?;
            io::Result::Ok(chats.queue_list(chat)?.remove(0).prompt)
        };
        let less = format!("Only @\"A\"{}", notes(&[a]));
        assert_eq!(edit(1, "Only @\"A\"")?, less);
        // With the lines, as the desktop saves it, it stays as it is.
        assert_eq!(edit(2, &less)?, less);
        assert_eq!(edit(3, "Nobody")?, "Nobody");
        Ok(())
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
