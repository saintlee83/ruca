//! Optional text-only link cards. A chat never opens a browser to draw a card.
use crate::job::Job;
use eframe::egui::{self, Ui};
use html5ever::tokenizer::{
    BufferQueue, CharacterTokens, StartTag, TagToken, Token, TokenSink, TokenSinkResult, Tokenizer,
    states::RawKind,
};
use std::{
    cell::RefCell,
    collections::VecDeque,
    io,
    sync::{Arc, Mutex},
};
use url::Url;

#[derive(Clone, Default)]
struct Card {
    title: String,
    description: String,
}

#[derive(Default)]
struct Head {
    card: Card,
    title: bool,
    done: bool,
}

#[derive(Default)]
struct Sink(RefCell<Head>);

impl TokenSink for Sink {
    type Handle = ();
    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        let mut h = self.0.borrow_mut();
        if !h.done {
            match token {
                CharacterTokens(text) if h.title => h.card.title.push_str(&text),
                TagToken(tag) => {
                    let start = tag.kind == StartTag;
                    match tag.name.as_ref() {
                        "title" => {
                            h.title = start && h.card.title.is_empty();
                            if start {
                                return TokenSinkResult::RawData(RawKind::Rcdata);
                            }
                        }
                        "script" if start => return TokenSinkResult::RawData(RawKind::ScriptData),
                        "style" | "noscript" if start => {
                            return TokenSinkResult::RawData(RawKind::Rawtext);
                        }
                        "head" if !start => h.done = true,
                        "body" if start => h.done = true,
                        "meta" if start => {
                            let attr = |key: &str| {
                                tag.attrs
                                    .iter()
                                    .find(|a| &*a.name.local == key)
                                    .map_or("", |a| a.value.as_ref())
                            };
                            let value = attr("content");
                            if h.card.description.is_empty()
                                && (attr("name").eq_ignore_ascii_case("description")
                                    || attr("property") == "og:description")
                            {
                                h.card.description = value.into();
                            } else if h.card.title.is_empty() && attr("property") == "og:title" {
                                h.card.title = value.into();
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        TokenSinkResult::Continue
    }
}

fn read(bytes: &[u8]) -> io::Result<Card> {
    let tidy = |text: &str, limit| {
        let clean: String = text
            .chars()
            .filter(|&c| !super::hidden::invisible(c) && (!c.is_control() || c.is_whitespace()))
            .collect();
        clean
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(limit)
            .collect::<String>()
    };
    let input = BufferQueue::default();
    input.push_back(String::from_utf8_lossy(bytes).as_ref().into());
    let parser = Tokenizer::new(Sink::default(), Default::default());
    let _ = parser.feed(&input);
    parser.end();
    let head = parser.sink.0.into_inner();
    let title = tidy(&head.card.title, 140);
    if title.is_empty() {
        return Err(io::Error::other("No title on this page."));
    }
    Ok(Card {
        title,
        description: tidy(&head.card.description, 320),
    })
}

fn address(href: &str) -> Option<Url> {
    if href.len() > 2048
        || href
            .chars()
            .any(|c| c.is_control() || super::hidden::invisible(c))
    {
        return None;
    }
    let mut url = Url::parse(href).ok()?;
    let domain = url.domain()?.trim_end_matches('.');
    if url.scheme() != "https"
        || url.port().is_some()
        || url.query().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !domain.contains('.')
        || [
            "github.com",
            "localhost",
            "local",
            "internal",
            "home.arpa",
            "lan",
        ]
        .iter()
        .any(|suffix| domain == *suffix || domain.ends_with(&format!(".{suffix}")))
    {
        return None;
    }
    url.set_fragment(None);
    Some(url)
}

enum Entry {
    Waiting(Job<Card>),
    Done(Option<Card>),
}

#[derive(Default)]
struct Cache(VecDeque<(Url, Entry)>);

impl Cache {
    fn lookup(&mut self, ctx: &egui::Context, url: Url) -> Option<Card> {
        let mut active = 0;
        for (address, entry) in &mut self.0 {
            if let Entry::Waiting(job) = entry {
                match job.poll() {
                    Some(done) => *entry = Entry::Done(done.ok()),
                    None => active += 1,
                }
            }
            if *address == url {
                return match entry {
                    Entry::Done(found) => found.clone(),
                    Entry::Waiting(_) => None,
                };
            }
        }
        if active < 2 {
            if self.0.len() >= 48
                && let Some(at) = self.0.iter().position(|(_, e)| matches!(e, Entry::Done(_)))
            {
                self.0.remove(at);
            }
            let to = url.clone();
            let job = Job::start(ctx, move || {
                read(&ruca_workspace::web_picture::page_head(to.as_str())?)
            });
            self.0.push_back((url, Entry::Waiting(job)));
        }
        None
    }
}

pub(super) fn peek(ui: &Ui, response: &egui::Response, href: &str) -> bool {
    if !ui.is_enabled()
        || !super::behavior::current(ui).web_previews
        || !egui::Tooltip::should_show_tooltip(response)
    {
        return false;
    }
    let Some(url) = address(href) else {
        return false;
    };
    type Shared = Arc<Mutex<Cache>>;
    let shared = ui.data_mut(|d| {
        d.get_temp_mut_or_default::<Shared>(egui::Id::new("public-link-cards"))
            .clone()
    });
    let result = shared.lock().unwrap().lookup(ui.ctx(), url);
    let Some(card) = result else { return false };
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_description(format!("{} · {href}", card.title))
    });
    egui::Tooltip::for_widget(response).width(360.0).show(|ui| {
        ui.strong(card.title);
        if !card.description.is_empty() {
            ui.label(card.description);
        }
        ui.weak(href);
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_address_with_a_login_query_local_name_or_github_session() {
        for value in [
            "http://example.com",
            "https://user:pass@example.com/",
            "https://example.com/a?token=q",
            "https://example.com:9443",
            "https://router/",
            "https://machine.local",
            "https://192.168.0.1/",
            "https://api.github.com/",
            "https://github.com./a/b",
        ] {
            assert!(address(value).is_none(), "{value}");
        }
        assert_eq!(
            address("https://docs.example.com/a#secret")
                .unwrap()
                .as_str(),
            "https://docs.example.com/a"
        );
    }

    #[test]
    fn only_text_from_the_head_is_displayed() {
        let html = r#"<head><script>let t="<title>spoof</title>"</script>
        <title>Hello &amp;  안녕&#x202E;</title>
        <meta name="description" content="Say &quot;hi&quot;"></head>
        <body><title>other</title></body>"#;
        let card = read(html.as_bytes()).unwrap();
        assert_eq!(card.title, "Hello & 안녕");
        assert_eq!(card.description, "Say \"hi\"");
        assert!(read(b"<body>No title</body>").is_err());
    }
}
