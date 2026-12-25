//! Orca's plain-text reply format. The quote travels with the prompt, including
//! when a queued message is edited or sent by another client. Existing history
//! and providers do not need a reply column or a native message ID.

use super::Provider;

const OWN: &str = "> Replying to my earlier message:";
const AGENT: &str = "> Replying to the earlier message from ";
const LIMIT: usize = 500;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Quote {
    agent: Option<String>,
    excerpt: String,
}

impl Quote {
    /// A user prompt has no agent. A reply to a reply quotes only its own
    /// words. Preserve line breaks and quoted code, dropping fence markers.
    pub fn from_message(text: &str, agent: Option<Provider>) -> Option<Self> {
        let (_, own) = Self::split(super::mentions::split(text).0);
        let normalized = own
            .replace("\r\n", "\n")
            .replace(['\r', '\u{2028}', '\u{2029}'], "\n");
        let mut excerpt = String::new();
        for line in normalized.lines() {
            let content = line.trim_start();
            if content.starts_with("```") || content.starts_with("~~~") {
                continue;
            }
            if !excerpt.is_empty() {
                excerpt.push('\n');
            }
            let mut words = line;
            if line.len() - content.len() <= 3 {
                let title = content.trim_start_matches('#');
                if let Some(quoted) = content.strip_prefix('>') {
                    words = quoted.strip_prefix(' ').unwrap_or(quoted);
                } else if (1..=6).contains(&(content.len() - title.len()))
                    && title.starts_with(char::is_whitespace)
                {
                    words = title.trim_start();
                } else if let Some(item) = content.strip_prefix(['-', '*', '+'])
                    && item.starts_with(char::is_whitespace)
                {
                    words = item.trim_start();
                }
            }
            excerpt.push_str(words);
        }
        let text = excerpt.trim();
        if text.is_empty() {
            return None;
        }
        let mut excerpt: String = text.chars().take(LIMIT).collect();
        if excerpt.len() < text.len() {
            excerpt.pop();
            excerpt.truncate(excerpt.trim_end().len());
            excerpt.push('…');
        }
        Some(Self {
            agent: agent.map(|p| format!("{p:?}")),
            excerpt,
        })
    }

    pub fn agent(&self) -> Option<&str> {
        self.agent.as_deref()
    }

    pub fn excerpt(&self) -> &str {
        &self.excerpt
    }

    /// The quote ends at a single blank separator. All user text after it,
    /// including leading spaces and line endings, stays exactly as written.
    pub fn wrap(&self, body: &str) -> String {
        let mut out = match &self.agent {
            Some(name) => format!("{AGENT}{name}:"),
            None => OWN.to_owned(),
        };
        for line in self.excerpt.split('\n') {
            out.push_str("\n>");
            if !line.trim().is_empty() {
                out.push(' ');
                out.push_str(line);
            }
        }
        if !body.trim().is_empty() {
            out.push_str("\n\n");
            out.push_str(body);
        }
        out
    }

    /// Recognize a complete quote only. A heading or an ordinary blockquote
    /// from an older conversation must remain readable as ordinary text.
    pub fn split(text: &str) -> (Option<Self>, &str) {
        let plain = (None, text);
        if !text.starts_with("> Replying to ") {
            return plain;
        }
        let Some((heading, mut rest)) = text.split_once('\n') else {
            return plain;
        };
        let heading = heading.trim_end_matches('\r');
        let agent = if heading == OWN {
            None
        } else if let Some(name) = heading
            .strip_prefix(AGENT)
            .and_then(|s| s.strip_suffix(':'))
            && !name.trim().is_empty()
            && name.len() <= 128
            && !name.contains(char::is_control)
        {
            Some(name.to_owned())
        } else {
            return plain;
        };
        let mut lines = Vec::new();
        while let Some(quoted) = rest.strip_prefix('>') {
            let (line, next) = quoted.split_once('\n').unwrap_or((quoted, ""));
            let line = line.trim_end_matches('\r');
            lines.push(line.strip_prefix(' ').unwrap_or(line));
            rest = next;
            if lines.len() > LIMIT {
                return plain;
            }
        }
        let excerpt = lines.join("\n");
        let excerpt = excerpt.trim();
        if excerpt.is_empty() || excerpt.chars().count() > LIMIT {
            return plain;
        }
        let body = if rest.is_empty() {
            rest
        } else if let Some(body) = rest
            .strip_prefix("\r\n")
            .or_else(|| rest.strip_prefix('\n'))
        {
            body
        } else {
            return plain;
        };
        (
            Some(Self {
                agent,
                excerpt: excerpt.to_owned(),
            }),
            body,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_prompts_round_trip_and_replying_again_does_not_nest_quotes() {
        let quote = Quote::from_message(
            "## Plan\r\n```ts\nconst a = 1\n```\n\n- done",
            Some(Provider::Codex),
        )
        .unwrap();
        let body = "  Why?\r\n> here\n";
        let sent = quote.wrap(body);
        assert_eq!(
            sent,
            format!(
                "> Replying to the earlier message from Codex:\n> Plan\n> const a = 1\n>\n> done\n\n{body}"
            )
        );
        assert_eq!(Quote::split(&sent), (Some(quote), body));
        let next = Quote::from_message(&sent, None).unwrap();
        assert_eq!(
            next.wrap("Yes."),
            "> Replying to my earlier message:\n> Why?\n> here\n\nYes."
        );
        let crlf = next.wrap("Yes.").replace('\n', "\r\n");
        assert_eq!(Quote::split(&crlf), (Some(next), "Yes."));
    }

    #[test]
    fn bounded_quotes_preserve_whole_characters_and_do_not_leak_lines() {
        let q = Quote::from_message(&"한🦀".repeat(300), None).unwrap();
        assert_eq!(q.excerpt().chars().count(), LIMIT);
        assert!(q.excerpt().ends_with("한…"));
        let q = Quote::from_message("first\rsecond\u{2028}third\u{2029}fourth", None).unwrap();
        assert_eq!(
            q.wrap("ok"),
            "> Replying to my earlier message:\n> first\n> second\n> third\n> fourth\n\nok"
        );
        assert!(Quote::from_message("  \n```\n```", None).is_none());
    }

    #[test]
    fn old_messages_and_incomplete_headers_are_not_rewritten() {
        for text in [
            "ordinary message",
            "> A quote\n\nwords",
            OWN,
            "> Replying to my earlier message:\nbody",
            "> Replying to my earlier message:\n> text\nno separator",
        ] {
            assert_eq!(Quote::split(text), (None, text));
        }
    }
}
