//! `ruca://bot/<bot>` opens a bot's Home Chat, and `?session=<chat>` one of its chats. Any web
//! page can hold such a link, so it only shows what this computer already has.

use ruca_sessions::Uuid;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum Link {
    Bot {
        bot: Uuid,
        chat: Option<Uuid>,
    },
    Notification(Uuid),
    SharedSkill(String),
    BotTemplate(String),
    Plugin(String),
    Connector(Connector),
    Access {
        bot: Uuid,
        request: Uuid,
    },
    /// Any other link of Ruca's scheme. Its text goes no further.
    Refused,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Connector {
    GitHub,
    Linear,
}

impl Link {
    /// The link `text` is, or none if it has another scheme or is a path.
    pub(crate) fn of(text: &str) -> Option<Self> {
        let scheme = text.get(..5)?;
        scheme
            .eq_ignore_ascii_case("ruca:")
            .then(|| Self::bot(&text[5..]).unwrap_or(Self::Refused))
    }

    fn bot(rest: &str) -> Option<Self> {
        match rest {
            "//connector/github" => return Some(Self::Connector(Connector::GitHub)),
            "//connector/linear" => return Some(Self::Connector(Connector::Linear)),
            _ => {}
        }
        if let Some(ids) = rest.strip_prefix("//bot/access-request/") {
            let (bot, request) = ids.split_once('/')?;
            return Some(Self::Access {
                bot: id(bot)?,
                request: id(request)?,
            });
        }
        if let Some(key) = rest.strip_prefix("//plugins/") {
            if key.len() > 257 {
                return None;
            }
            let manifest = match key.split_once('.') {
                Some((publisher, id)) => serde_json::json!({"publisher":publisher,"id":id}),
                None => serde_json::json!({"id":key}),
            };
            return ruca_workspace::plugin::plugin_key(&manifest)
                .ok()
                .map(Self::Plugin);
        }
        if let Some(data) = rest
            .strip_prefix("//bot-template/")
            .filter(|s| !s.is_empty() && s.len() <= 8192)
        {
            return Some(Self::BotTemplate(data.to_owned()));
        }
        if let Some(data) = rest
            .strip_prefix("//skill/")
            .filter(|s| !s.is_empty() && s.len() <= 23_000)
        {
            return Some(Self::SharedSkill(data.to_owned()));
        }
        if let Some(key) = rest.strip_prefix("//notification/") {
            return Some(Self::Notification(id(key)?));
        }
        let rest = rest.strip_prefix("//bot/")?;
        let (bot, chat) = match rest.split_once("?session=") {
            Some((bot, chat)) => (bot, Some(id(chat)?)),
            None => (rest, None),
        };
        Some(Self::Bot {
            bot: id(bot)?,
            chat,
        })
    }
}

/// The link that opens a bot's Home Chat on this computer.
pub(crate) fn to_bot(bot: Uuid) -> String {
    format!("ruca://bot/{bot}")
}

/// Only the hyphenated form has this length, which also limits the whole link's.
fn id(text: &str) -> Option<Uuid> {
    (text.len() == 36)
        .then(|| Uuid::parse_str(text).ok())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::open_files::Open;
    use std::path::PathBuf;

    #[test]
    fn only_a_bot_and_its_chat_are_named_by_a_link() {
        let (bot, chat) = (Uuid::new_v4(), Uuid::new_v4());
        assert_eq!(
            Link::of(&format!("ruca://notification/{chat}")),
            Some(Link::Notification(chat))
        );
        assert_eq!(
            Link::of(&format!("ruca://notification/{chat}?command=x")),
            Some(Link::Refused)
        );
        assert_eq!(
            Link::of("ruca://plugins/acme.counter"),
            Some(Link::Plugin("acme.counter".into()))
        );
        assert_eq!(
            Link::of("ruca://connector/linear"),
            Some(Link::Connector(Connector::Linear))
        );
        assert_eq!(
            Link::of(&format!("ruca://bot/access-request/{bot}/{chat}")),
            Some(Link::Access { bot, request: chat })
        );
        let longest = "a".repeat(128);
        for key in ["my-skill", "acme.counter", longest.as_str()] {
            assert_eq!(
                Link::of(&format!("ruca://plugins/{key}")),
                Some(Link::Plugin(key.into()))
            );
        }
        for invalid in ["name_1", "-name", "name-", ".test", "name.thing-", "a.b.c"] {
            assert_eq!(
                Link::of(&format!("ruca://plugins/{invalid}")),
                Some(Link::Refused)
            );
        }
        let home = to_bot(bot);
        let named = |chat| Some(Link::Bot { bot, chat });
        assert_eq!(Link::of(&home), named(None));
        assert_eq!(Link::of(&home.replace("ruca", "RUCA")), named(None));
        assert_eq!(
            Link::of(&format!("{home}?session={chat}")),
            named(Some(chat))
        );
        for bad in [
            "ruca:".into(),
            "ruca://connector/github?token=anything".into(),
            "ruca://plugins/acme.counter?path=other".into(),
            "ruca://plugins/acme../dir".into(),
            format!("ruca://bot/access-request/{bot}/{chat}?approve=true"),
            "ruca://".into(),
            "ruca://bot/".into(),
            "ruca:///etc/passwd".into(),
            "ruca://pair?code=x".into(),
            format!("ruca://bots/{bot}"),
            format!("ruca://user@bot/{bot}"),
            format!("ruca://bot/{}", bot.simple()),
            format!("ruca://bot/{{{bot}}}"),
            format!("{home}/"),
            format!("{home}/../x"),
            format!("{home}#x"),
            format!("{home}?session="),
            format!("{home}?prompt=x"),
            format!("{home}?session={chat}&prompt=x"),
            format!("{home}{}", "x".repeat(100_000)),
            format!("{home}\u{202e}"),
        ] {
            assert_eq!(Link::of(&bad), Some(Link::Refused), "{bad:.80}");
        }
        for other in ["", "ruca", "https://ruca/", "/tmp/ruca:", "ééé"] {
            assert_eq!(Link::of(other), None, "{other}");
        }
    }

    #[test]
    fn an_argument_is_a_link_a_file_url_or_a_path() {
        let of = |text: &str| Open::argument(text.as_ref());
        assert_eq!(of("ruca://x"), Open::Link(Link::Refused));
        let file = std::env::temp_dir().join("a b.md");
        let url = url::Url::from_file_path(&file).unwrap();
        assert_eq!(of(url.as_str()), Open::Path(file));
        let relative = PathBuf::from("notes.md");
        assert_eq!(
            of("notes.md"),
            Open::Path(std::path::absolute(relative).unwrap())
        );
    }
}
