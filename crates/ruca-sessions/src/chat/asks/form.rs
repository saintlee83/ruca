//! What an MCP server asks the user through its agent, which MCP calls an elicitation: a form of
//! a few plain fields, or a page to open. The server is not trusted. What this version cannot
//! show in full is refused, and an answer goes out only if it fits the form.
use super::*;
use std::net::IpAddr;
use url::{Host, Url};

const FIELDS: usize = 24;
const OPTIONS: usize = 64;
/// In characters: a message, any other text of the server, and what the user types in a field.
const MESSAGE_LIMIT: usize = 4_000;
const TEXT_LIMIT: usize = 1_000;
const TYPED_LIMIT: usize = 10_000;
/// The desktop's browser takes no longer one.
const ADDRESS_LIMIT: usize = 8_192;

const UNKNOWN: &str = "an MCP server's form has something Ruca does not know";
const LARGE: &str = "what an MCP server asks for is too large to show";

/// None of its texts is cleaned for display.
#[derive(Clone, Debug, PartialEq)]
pub struct Form {
    pub server: String,
    pub message: String,
    pub fields: Vec<Field>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    key: String,
    pub title: Option<String>,
    pub about: Option<String>,
    pub required: bool,
    pub kind: Kind,
    /// Its default, or nothing.
    pub start: Entry,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Text {
        format: Option<Format>,
        /// How many characters.
        least: Option<f64>,
        most: Option<f64>,
    },
    Number {
        whole: bool,
        least: Option<f64>,
        most: Option<f64>,
    },
    One(Vec<Pick>),
    Many {
        picks: Vec<Pick>,
        /// How many of them.
        least: Option<f64>,
        most: Option<f64>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Format {
    Email,
    Address,
    Date,
    Time,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pick {
    pub label: String,
    value: Value,
}

/// What the user put in a field: words, or the picks by their place.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Entry {
    Typed(String),
    Picked(Vec<usize>),
}

/// A page the server wants opened. [`Answer::Once`] says that the user went there.
#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub server: String,
    pub message: String,
    pub url: String,
    pub host: String,
    /// The server says it is done there, so it need not be opened. Only Claude tells.
    pub completed: bool,
}

/// Reads the `params` of MCP's `elicitation/create`, or says why it is refused.
pub(super) fn read(server: &Value, params: &Value) -> Result<Wants, &'static str> {
    let server = text(server).ok_or("it does not say which MCP server asks")?;
    let message = text(&params["message"]).ok_or("the MCP server does not say what it asks for")?;
    if message.chars().count() > MESSAGE_LIMIT || server.chars().count() > TEXT_LIMIT {
        return Err(LARGE);
    }
    match params["mode"].as_str() {
        Some("url") => page(server, message, params),
        Some("form") => form(server, message, params),
        None if params["mode"].is_null() => form(server, message, params),
        _ => Err("Ruca does not know this kind of request from an MCP server"),
    }
}

fn page(server: String, message: String, params: &Value) -> Result<Wants, &'static str> {
    let url = params["url"].as_str().and_then(|url| Url::parse(url).ok());
    let url = url.ok_or("the MCP server gave no address that can be opened")?;
    let here = match url.host() {
        Some(Host::Domain(name)) => name == "localhost",
        Some(Host::Ipv4(ip)) => IpAddr::V4(ip).is_loopback(),
        Some(Host::Ipv6(ip)) => IpAddr::V6(ip).is_loopback(),
        None => false,
    };
    if url.scheme() != "https" && !(url.scheme() == "http" && here) {
        return Err("the page an MCP server wants to open has no secure address (https)");
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(
            "the page an MCP server wants to open has a user name or password in its address",
        );
    }
    if url.as_str().len() > ADDRESS_LIMIT {
        return Err("the address an MCP server wants to open is too long to show");
    }
    Ok(Wants::Page(Page {
        server,
        message,
        host: url[url::Position::BeforeHost..url::Position::AfterPort].to_owned(),
        url: url.into(),
        completed: params["completed"] == true,
    }))
}

fn form(server: String, message: String, params: &Value) -> Result<Wants, &'static str> {
    let schema = &params["requestedSchema"];
    let known = [
        "$schema",
        "type",
        "properties",
        "required",
        "additionalProperties",
    ];
    let properties = schema["properties"].as_object().ok_or(UNKNOWN)?;
    if schema["type"] != "object" || !only(schema, &known) {
        return Err(UNKNOWN);
    }
    if properties.len() > FIELDS {
        return Err(LARGE);
    }
    let required = match &schema["required"] {
        Value::Null => vec![],
        keys => strings(keys)?,
    };
    if required.iter().any(|key| !properties.contains_key(key)) {
        return Err(UNKNOWN);
    }
    // The server's own order, where the agent tells it: a JSON object here has none.
    let order = params["propertyOrder"].as_array();
    let place = |key: &String| order.and_then(|all| all.iter().position(|one| one == key));
    let mut properties: Vec<_> = properties.iter().collect();
    // The window and the worker must also agree when the order is missing or partial.
    properties.sort_by_key(|(key, _)| (place(key).unwrap_or(usize::MAX), *key));
    let fields = properties
        .into_iter()
        .map(|(key, about)| field(key, about, required.contains(key)))
        .collect::<Result<_, _>>()?;
    Ok(Wants::Form(Form {
        server,
        message,
        fields,
    }))
}

fn field(key: &str, about: &Value, required: bool) -> Result<Field, &'static str> {
    let default = &about["default"];
    let start;
    let place = |picks: &[Pick], value: &Value| picks.iter().position(|pick| pick.value == *value);
    let (kind, own): (_, &[&str]) = match about["type"].as_str() {
        Some("string") if !about["enum"].is_null() || !about["oneOf"].is_null() => {
            let picks = picks(about, "oneOf")?;
            start = Entry::Picked(place(&picks, default).into_iter().collect());
            (Kind::One(picks), &["enum", "enumNames", "oneOf"])
        }
        Some("boolean") => {
            let pick = |label: &str, value: bool| Pick {
                label: label.to_owned(),
                value: value.into(),
            };
            let picks = vec![pick("Yes", true), pick("No", false)];
            start = Entry::Picked(place(&picks, default).into_iter().collect());
            (Kind::One(picks), &[])
        }
        Some("array") => {
            let items = &about["items"];
            let typed = items["type"].is_null() || items["type"] == "string";
            if !typed || !only(items, &["type", "enum", "anyOf"]) {
                return Err(UNKNOWN);
            }
            let picks = picks(items, "anyOf")?;
            let all = default.as_array().into_iter().flatten();
            start = Entry::Picked(all.filter_map(|value| place(&picks, value)).collect());
            let (least, most) = (count(&about["minItems"])?, count(&about["maxItems"])?);
            (
                Kind::Many { picks, least, most },
                &["items", "minItems", "maxItems"],
            )
        }
        Some("string") => {
            let format = match about["format"].as_str() {
                None if about["format"].is_null() => None,
                Some("email") => Some(Format::Email),
                Some("uri") => Some(Format::Address),
                Some("date") => Some(Format::Date),
                Some("date-time") => Some(Format::Time),
                _ => return Err(UNKNOWN),
            };
            start = Entry::Typed(default.as_str().unwrap_or_default().to_owned());
            let (least, most) = (count(&about["minLength"])?, count(&about["maxLength"])?);
            let kind = Kind::Text {
                format,
                least,
                most,
            };
            (kind, &["format", "minLength", "maxLength"])
        }
        Some(number @ ("number" | "integer")) => {
            let said = match (default.as_i64(), default.as_f64()) {
                (Some(whole), _) => whole.to_string(),
                (None, Some(number)) => number.to_string(),
                _ => String::new(),
            };
            start = Entry::Typed(said);
            let kind = Kind::Number {
                whole: number == "integer",
                least: limit(&about["minimum"])?,
                most: limit(&about["maximum"])?,
            };
            (kind, &["minimum", "maximum"])
        }
        _ => return Err(UNKNOWN),
    };
    let known = [&["type", "title", "description", "default"], own].concat();
    if !only(about, &known) {
        return Err(UNKNOWN);
    }
    let long = |text: &str, limit: usize| text.chars().count() > limit;
    let texts = [
        Some(key),
        about["title"].as_str(),
        about["description"].as_str(),
    ];
    if texts
        .into_iter()
        .flatten()
        .any(|text| long(text, TEXT_LIMIT))
        || matches!(&start, Entry::Typed(typed) if long(typed, TYPED_LIMIT))
    {
        return Err(LARGE);
    }
    Ok(Field {
        key: key.to_owned(),
        title: text(&about["title"]),
        about: text(&about["description"]),
        required,
        kind,
        start,
    })
}

/// Whether a schema says nothing besides what is known. A rule left unread would let an answer
/// through that the server does not take.
fn only(schema: &Value, known: &[&str]) -> bool {
    let said = schema.as_object().into_iter().flatten();
    said.filter(|(_, value)| !value.is_null())
        .all(|(key, _)| known.contains(&key.as_str()))
}

fn strings(all: &Value) -> Result<Vec<String>, &'static str> {
    let all = all.as_array().ok_or(UNKNOWN)?.iter();
    all.map(|one| one.as_str().map(str::to_owned))
        .collect::<Option<_>>()
        .ok_or(UNKNOWN)
}

fn limit(value: &Value) -> Result<Option<f64>, &'static str> {
    match value {
        Value::Null => Ok(None),
        value => value.as_f64().map(Some).ok_or(UNKNOWN),
    }
}

fn count(value: &Value) -> Result<Option<f64>, &'static str> {
    limit(value).and_then(|limit| match limit {
        Some(_) if !value.is_u64() => Err(UNKNOWN),
        limit => Ok(limit),
    })
}

/// The choices of an `enum`, with `enumNames` if it has them, or of a list with titles.
fn picks(about: &Value, titled: &str) -> Result<Vec<Pick>, &'static str> {
    let (values, labels) = match (&about["enum"], &about[titled]) {
        (Value::Null, all) => {
            let all = all.as_array().ok_or(UNKNOWN)?;
            if !all.iter().all(|one| only(one, &["const", "title"])) {
                return Err(UNKNOWN);
            }
            let column = |name: &str| all.iter().map(|one| one[name].clone()).collect();
            let values: Value = column("const");
            let titles = all.iter().zip(values.as_array().into_iter().flatten());
            let titles = titles.map(|(one, value)| match &one["title"] {
                Value::Null => value.clone(),
                title => title.clone(),
            });
            (strings(&values)?, strings(&titles.collect())?)
        }
        (values, Value::Null) => {
            let values = strings(values)?;
            let labels = match &about["enumNames"] {
                Value::Null => values.clone(),
                names => strings(names)?,
            };
            (values, labels)
        }
        _ => return Err(UNKNOWN),
    };
    let distinct: BTreeSet<_> = values.iter().collect();
    if values.is_empty() || distinct.len() != values.len() || labels.len() != values.len() {
        return Err(UNKNOWN);
    }
    if values.len() > OPTIONS
        || labels
            .iter()
            .any(|label| label.chars().count() > TEXT_LIMIT)
    {
        return Err(LARGE);
    }
    let picks = values.into_iter().zip(labels);
    Ok(picks
        .map(|(value, label)| Pick {
            // One without words could not be told from the next.
            label: if label.trim().is_empty() {
                format!("{value:?}")
            } else {
                label
            },
            value: value.into(),
        })
        .collect())
}

fn within(size: f64, least: Option<f64>, most: Option<f64>) -> bool {
    least.is_none_or(|least| size >= least) && most.is_none_or(|most| size <= most)
}

impl Field {
    pub fn name(&self) -> &str {
        self.title.as_ref().unwrap_or(&self.key)
    }

    /// What has to be in it, in words. None if anything will do.
    pub fn rule(&self) -> Option<String> {
        let span = |least: Option<f64>, most: Option<f64>, of: &str| match (least, most) {
            (Some(least), Some(most)) if least == most => Some(format!("{least}{of}")),
            (Some(least), Some(most)) => Some(format!("{least} to {most}{of}")),
            (Some(least), None) => Some(format!("at least {least}{of}")),
            (None, Some(most)) => Some(format!("at most {most}{of}")),
            (None, None) => None,
        };
        let one = |span: String| match span.strip_suffix("s") {
            Some(one) if span.starts_with("1 ") || span.contains(" 1 ") => one.to_owned(),
            _ => span,
        };
        let (what, span) = match &self.kind {
            Kind::Text {
                format,
                least,
                most,
            } => {
                let what = format.map(|format| match format {
                    Format::Email => "an email address",
                    Format::Address => "a full address, such as https://example.com",
                    Format::Date => "a date, such as 2026-01-31",
                    Format::Time => "a date and time, such as 2026-01-31T09:30:00Z",
                });
                (what, span(*least, *most, " characters"))
            }
            Kind::Number { whole, least, most } => {
                let what = if *whole { "a whole number" } else { "a number" };
                (Some(what), span(*least, *most, ""))
            }
            Kind::One(_) => (None, None),
            Kind::Many { least, most, .. } => (None, span(*least, *most, " choices")),
        };
        let parts: Vec<_> = what
            .map(str::to_owned)
            .into_iter()
            .chain(span.map(one))
            .collect();
        (!parts.is_empty()).then(|| parts.join(", "))
    }

    /// What the server gets for the field: None leaves it out. The error never repeats the entry.
    pub fn value(&self, entry: &Entry) -> Result<Option<Value>, String> {
        let empty = match entry {
            Entry::Typed(typed) => typed.trim().is_empty(),
            Entry::Picked(places) => places.is_empty(),
        };
        if empty {
            return match &self.kind {
                // None of them is an answer too, and not the same as the default.
                Kind::Many { least, .. }
                    if (self.required || *entry != self.start) && within(0., *least, None) =>
                {
                    Ok(Some(json!([])))
                }
                _ if self.required => Err("An answer is required".to_owned()),
                _ => Ok(None),
            };
        }
        let found = match (&self.kind, entry) {
            (
                Kind::Text {
                    format,
                    least,
                    most,
                },
                Entry::Typed(typed),
            ) => {
                let size = typed.chars().count();
                if size > TYPED_LIMIT {
                    return Err(format!("Use at most {TYPED_LIMIT} characters"));
                }
                let fits = within(size as f64, *least, *most)
                    && format.is_none_or(|format| format.fits(typed));
                fits.then(|| typed.as_str().into())
            }
            (Kind::Number { whole, least, most }, Entry::Typed(typed)) => {
                let typed = typed.trim();
                let number = match typed.parse::<i64>() {
                    Ok(number) => Some(number.into()),
                    Err(_) if *whole => None,
                    Err(_) => typed
                        .parse()
                        .ok()
                        .and_then(serde_json::Number::from_f64)
                        .map(Value::Number),
                };
                number.filter(|number| {
                    let number = number.as_f64();
                    number.is_some_and(|number| within(number, *least, *most))
                })
            }
            (Kind::One(picks), Entry::Picked(places)) => match places[..] {
                [place] => picks.get(place).map(|pick| pick.value.clone()),
                _ => None,
            },
            (Kind::Many { picks, least, most }, Entry::Picked(places)) => {
                let places: BTreeSet<_> = places.iter().collect();
                let fits = within(places.len() as f64, *least, *most);
                let values = places.into_iter().map(|&place| picks.get(place));
                let values = values.map(|pick| Some(pick?.value.clone()));
                values.collect::<Option<Value>>().filter(|_| fits)
            }
            _ => None,
        };
        found.map(Some).ok_or_else(|| match self.rule() {
            Some(rule) => format!("This has to be {rule}"),
            None => "Choose one of these".to_owned(),
        })
    }
}

impl Format {
    fn fits(self, typed: &str) -> bool {
        match self {
            Self::Email => typed.split_once('@').is_some_and(|(name, host)| {
                let plain = |part: &str| {
                    !part.is_empty() && !part.contains(|c: char| c == '@' || c.is_whitespace())
                };
                plain(name) && plain(host)
            }),
            Self::Address => !typed.contains(char::is_whitespace) && Url::parse(typed).is_ok(),
            Self::Date => typed.len() == 10 && typed.parse::<jiff::civil::Date>().is_ok(),
            Self::Time => {
                // `jiff` also reads shorter forms, which RFC 3339 does not have.
                let mark = |at: usize, marks: &[u8]| {
                    typed.as_bytes().get(at).is_some_and(|c| marks.contains(c))
                };
                let zoned = typed.ends_with(['Z', 'z'])
                    || typed
                        .len()
                        .checked_sub(6)
                        .is_some_and(|at| at >= 19 && mark(at, b"+-") && mark(at + 3, b":"));
                mark(10, b"Tt")
                    && mark(16, b":")
                    && zoned
                    && typed.parse::<jiff::Timestamp>().is_ok()
            }
        }
    }
}

impl Form {
    /// The whole answer, if every field fits.
    fn content(&self, entries: &[Entry]) -> Option<Map<String, Value>> {
        if entries.len() != self.fields.len() {
            return None;
        }
        let mut content = Map::new();
        for (field, entry) in self.fields.iter().zip(entries) {
            if let Some(value) = field.value(entry).ok()? {
                content.insert(field.key.clone(), value);
            }
        }
        Some(content)
    }
}

/// What the conversation says of an answer, never with what was typed.
pub(super) fn said(wants: &Wants, answer: &Answer) -> Option<String> {
    let server = match (wants, answer) {
        (Wants::Form(form), Answer::Filled(entries)) => {
            form.content(entries)?;
            return Some(format!(
                "You answered the form of the MCP server {}",
                form.server
            ));
        }
        (Wants::Page(page), Answer::Once) if page.completed => {
            return Some(format!(
                "You went on with the MCP server {}, which was done with {}",
                page.server, page.host
            ));
        }
        (Wants::Page(page), Answer::Once) => {
            return Some(format!(
                "You opened {} for the MCP server {}",
                page.host, page.server
            ));
        }
        (Wants::Form(form), _) => &form.server,
        (Wants::Page(page), _) => &page.server,
        _ => return None,
    };
    match answer {
        Answer::Deny(None) => Some(format!(
            "You declined what the MCP server {server} asked for"
        )),
        Answer::Dismiss => Some(format!(
            "You dismissed what the MCP server {server} asked for"
        )),
        _ => None,
    }
}

/// MCP's `ElicitResult`. Closing the card is no decision, which MCP calls `cancel`.
pub(super) fn reply(wants: &Wants, answer: &Answer) -> Value {
    let (action, content) = match (wants, answer) {
        (Wants::Form(form), Answer::Filled(entries)) => match form.content(entries) {
            Some(content) => ("accept", content.into()),
            None => ("decline", Value::Null),
        },
        (Wants::Page(_), Answer::Once) => ("accept", Value::Null),
        (_, Answer::Dismiss) => ("cancel", Value::Null),
        _ => ("decline", Value::Null),
    };
    json!({"action":action,"content":content})
}

#[cfg(test)]
mod tests;
