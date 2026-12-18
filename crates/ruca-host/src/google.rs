//! Runtime-only Google grants bound to one access token and explicit resources.
//! Provider pagination tokens and saved Gmail queries never cross the wire.
use crate::shares::{DENIED, Fault, INVALID};
use anyhow::{Result, ensure};
use ruca_remote::google::Command::{self, *};
use ruca_workspace::google::{
    Google, Page,
    paired::{Binding, check_calendar, check_id, check_range},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, VecDeque},
    io::{self, IsTerminal, Read},
    sync::Mutex,
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(Default, clap::Args)]
#[group(skip)]
pub(super) struct Options {
    /// Read a single OAuth access token from a noninteractive pipe ending at EOF.
    #[arg(long, conflicts_with = "ssh_foreground_owner_key")]
    google_token_stdin: bool,
    /// Allow listing calendar names, IDs and roles on this account.
    #[arg(long)]
    share_google_calendar_list: bool,
    /// Read events and times on one calendar.
    #[arg(long, value_name = "CALENDAR")]
    share_google_calendar: Vec<String>,
    /// Allow creation of all-day events on one calendar.
    #[arg(long, value_name = "CALENDAR")]
    create_google_events: Vec<String>,
    /// Allow reading and renaming this exact event with its ETag.
    #[arg(long,num_args=2,value_names=["CALENDAR","EVENT"],action=clap::ArgAction::Append)]
    edit_google_event: Vec<String>,
    /// List and search direct children of this Drive folder by metadata.
    #[arg(long, value_name = "ID")]
    share_google_folder: Vec<String>,
    /// Allow reading only the metadata of this Drive file.
    #[arg(long, value_name = "ID")]
    share_google_file: Vec<String>,
    /// Allow reading the title, body text and revision of this Google document.
    #[arg(long, value_name = "ID")]
    share_google_document: Vec<String>,
    /// Read, append and replace text in this document with a required revision.
    #[arg(long, value_name = "ID")]
    edit_google_document: Vec<String>,
    /// Read just this finite A1 range including its tab name.
    #[arg(long,num_args=2,value_names=["ID","A1"],action=clap::ArgAction::Append)]
    share_google_sheet: Vec<String>,
    /// Read and update raw cell values in this exact finite A1 range.
    #[arg(long,num_args=2,value_names=["ID","A1"],action=clap::ArgAction::Append)]
    edit_google_sheet: Vec<String>,
    /// Allow listing message IDs matching this exact saved search.
    #[arg(long,num_args=2,value_names=["ALIAS","QUERY"],action=clap::ArgAction::Append)]
    share_gmail_search: Vec<String>,
    /// Read From, To, Subject and Date headers of this message.
    #[arg(long, value_name = "MESSAGE")]
    share_gmail_message: Vec<String>,
    /// Read selected headers and UTF-8 plain-text body of this message.
    #[arg(long, value_name = "MESSAGE")]
    share_gmail_text: Vec<String>,
    /// Add or remove this label on this message. Excludes TRASH and SPAM.
    #[arg(long,num_args=2,value_names=["MESSAGE","LABEL"],action=clap::ArgAction::Append)]
    edit_gmail_label: Vec<String>,
    /// Search the account's contacts by name, email or phone.
    #[arg(long)]
    share_google_contacts: bool,
}
fn pair(rows: &[String], a: &str, b: &str) -> bool {
    rows.chunks_exact(2).any(|r| r[0] == a && r[1] == b)
}

impl Options {
    fn validate(&self) -> Result<bool> {
        let mut n =
            usize::from(self.share_google_contacts) + usize::from(self.share_google_calendar_list);
        for ids in [
            &self.share_google_folder,
            &self.share_google_file,
            &self.share_google_document,
            &self.edit_google_document,
            &self.share_gmail_message,
            &self.share_gmail_text,
        ] {
            n += ids.len();
            for id in ids {
                check_id(id)?;
                ensure!(id != "root", "Select a concrete resource ID");
            }
        }
        for cal in self
            .share_google_calendar
            .iter()
            .chain(&self.create_google_events)
        {
            check_calendar(cal)?;
            n += 1;
        }
        for (pairs, kind) in [
            (&self.edit_google_event, "event"),
            (&self.share_google_sheet, "sheet"),
            (&self.edit_google_sheet, "sheet"),
            (&self.edit_gmail_label, "label"),
            (&self.share_gmail_search, "search"),
        ] {
            ensure!(
                pairs.len().is_multiple_of(2),
                "Expected pairs of Google selectors"
            );
            let mut aliases = BTreeSet::new();
            for row in pairs.chunks_exact(2) {
                n += 1;
                let (first, second) = (&row[0], &row[1]);
                match kind {
                    "event" => {
                        check_calendar(first)?;
                        check_id(second)?;
                    }
                    "sheet" => {
                        check_id(first)?;
                        check_range(second)?;
                    }
                    "label" => {
                        check_id(first)?;
                        check_id(second)?;
                        ensure!(
                            matches!(
                                second.as_str(),
                                "INBOX" | "STARRED" | "IMPORTANT" | "UNREAD"
                            ) || second.strip_prefix("Label_").is_some_and(
                                |s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())
                            ),
                            "Choose a custom Gmail label ID, INBOX, STARRED, IMPORTANT or UNREAD"
                        );
                    }
                    "search" => {
                        ensure!(
                            first.len() <= 64
                                && !first.is_empty()
                                && first
                                    .bytes()
                                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
                                && aliases.insert(first)
                                && !second.trim().is_empty()
                                && second.len() <= 2048
                                && !second.chars().any(char::is_control),
                            "Choose a unique Gmail search alias and a nonempty fixed query"
                        );
                    }
                    _ => unreachable!(),
                }
            }
        }
        ensure!(n <= 256, "Choose at most 256 Google grants");
        ensure!(
            self.google_token_stdin == (n != 0),
            "Provide --google-token-stdin together with explicit Google grants"
        );
        Ok(n != 0)
    }
    fn status(&self) -> Value {
        json!({"configured":true,"calendarList":self.share_google_calendar_list,
            "calendars":self.share_google_calendar.len(),"createCalendars":self.create_google_events.len(),
            "editableEvents":self.edit_google_event.len()/2,"folders":self.share_google_folder.len(),
            "files":self.share_google_file.len(),"documents":self.share_google_document.len(),
            "editableDocuments":self.edit_google_document.len(),"ranges":self.share_google_sheet.len()/2,
            "editableRanges":self.edit_google_sheet.len()/2,"contacts":self.share_google_contacts,
            "mailHeaders":self.share_gmail_message.len(),"mailBodies":self.share_gmail_text.len(),
            "editableLabels":self.edit_gmail_label.len()/2,
            "searches":self.share_gmail_search.chunks_exact(2).map(|r| &r[0]).collect::<Vec<_>>()})
    }
    fn allows(&self, cmd: &Command) -> bool {
        match cmd {
            Status {} => true,
            Calendars { .. } => self.share_google_calendar_list,
            Events { calendar, .. } => self.share_google_calendar.contains(calendar),
            Event { calendar, id } => {
                self.share_google_calendar.contains(calendar)
                    || pair(&self.edit_google_event, calendar, id)
            }
            AddEvent { calendar, .. } => self.create_google_events.contains(calendar),
            RenameEvent { calendar, id, .. } => pair(&self.edit_google_event, calendar, id),
            Folder { folder, .. } | SearchFiles { folder, .. } => {
                self.share_google_folder.contains(folder)
            }
            File { id } => self.share_google_file.contains(id),
            Doc { id } => {
                self.share_google_document.contains(id) || self.edit_google_document.contains(id)
            }
            Append { id, .. } | Replace { id, .. } => self.edit_google_document.contains(id),
            Sheet { id, range } => {
                pair(&self.share_google_sheet, id, range)
                    || pair(&self.edit_google_sheet, id, range)
            }
            Write { id, range, .. } => pair(&self.edit_google_sheet, id, range),
            MailSearch { alias, .. } => self
                .share_gmail_search
                .chunks_exact(2)
                .any(|r| r[0] == *alias),
            Message { id, body } => {
                self.share_gmail_text.contains(id)
                    || !*body && self.share_gmail_message.contains(id)
            }
            Label { id, label, .. } => pair(&self.edit_gmail_label, id, label),
            Contacts { .. } => self.share_google_contacts,
        }
    }
}

pub(super) fn handles(method: &str) -> bool {
    matches!(
        method,
        "google.status"
            | "google.calendar.calendars"
            | "google.calendar.list"
            | "google.calendar.get"
            | "google.calendar.create"
            | "google.calendar.update"
            | "google.docs.read"
            | "google.docs.append"
            | "google.docs.replace"
            | "google.drive.list"
            | "google.drive.search"
            | "google.drive.read"
            | "google.sheets.read"
            | "google.sheets.write"
            | "google.contacts.find"
            | "google.gmail.search"
            | "google.gmail.read"
            | "google.gmail.modify"
    )
}

struct Entry {
    id: Uuid,
    scope: ring::digest::Digest,
    value: String,
    created: Instant,
}
#[derive(Default)]
struct Pages(Mutex<VecDeque<Entry>>);
impl Pages {
    fn resolve(
        &self,
        scope: ring::digest::Digest,
        id: Option<Uuid>,
    ) -> Result<Option<String>, Fault> {
        let Some(id) = id else { return Ok(None) };
        let rows = self.0.lock().map_err(|_| DENIED)?;
        let entry = rows
            .iter()
            .find(|it| {
                it.id == id
                    && it.scope.as_ref() == scope.as_ref()
                    && it.created.elapsed() < Duration::from_secs(600)
            })
            .ok_or(DENIED)?;
        Ok(Some(entry.value.clone()))
    }
    fn stash(&self, scope: ring::digest::Digest, v: &mut Value) -> Result<(), Fault> {
        if let Some(token) = v["next"].as_str() {
            let id = Uuid::new_v4();
            let mut rows = self.0.lock().map_err(|_| DENIED)?;
            if rows.len() >= 128 {
                rows.pop_front();
            }
            rows.push_back(Entry {
                id,
                scope,
                value: token.to_string(),
                created: Instant::now(),
            });
            v["next"] = json!(id);
        }
        Ok(())
    }
}

pub(super) struct Grants {
    options: Box<Options>,
    binding: Binding,
    pages: Pages,
    slots: tokio::sync::Semaphore,
    writes: Mutex<()>,
}

fn token(reader: impl Read) -> Result<Binding> {
    let mut buf = zeroize::Zeroizing::new(Vec::new());
    reader.take(16_387).read_to_end(&mut buf)?;
    let text =
        std::str::from_utf8(&buf).map_err(|_| anyhow::anyhow!("Expected a Google OAuth token"))?;
    let value = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text);
    Ok(Binding::capture(value)?)
}
impl Grants {
    pub(super) fn open(options: Box<Options>) -> Result<Option<Self>> {
        if !options.validate()? {
            return Ok(None);
        }
        ensure!(
            !io::stdin().is_terminal(),
            "Pipe a Google OAuth token on stdin"
        );
        Ok(Some(Self {
            options,
            binding: token(io::stdin().lock())?,
            pages: Pages::default(),
            slots: tokio::sync::Semaphore::new(3),
            writes: Mutex::new(()),
        }))
    }
    pub(super) fn large(&self, method: Option<&str>) -> bool {
        !self.options.edit_google_document.is_empty()
            && matches!(
                method,
                None | Some("google.docs.append" | "google.docs.replace")
            )
            || !self.options.edit_google_sheet.is_empty()
                && matches!(method, None | Some("google.sheets.write"))
    }
    pub(super) fn query(&self, method: &str, mut params: Value) -> Result<Value, Fault> {
        let cursor = if let Some(v) = params.as_object_mut().and_then(|m| m.remove("cursor")) {
            if !matches!(
                method,
                "google.calendar.calendars"
                    | "google.calendar.list"
                    | "google.drive.list"
                    | "google.drive.search"
                    | "google.gmail.search"
            ) {
                return Err(INVALID);
            }
            serde_json::from_value::<Option<Uuid>>(v).map_err(|_| INVALID)?
        } else {
            None
        };
        let key = serde_json::to_vec(&(method, &params)).map_err(|_| INVALID)?;
        let scope = ring::digest::digest(&ring::digest::SHA256, &key);
        let cmd: Command = serde_json::from_value(json!({(method):params})).map_err(|_| INVALID)?;
        if !self.options.allows(&cmd) {
            return Err(DENIED);
        }
        let cursor = self.pages.resolve(scope, cursor)?;
        let writing = matches!(
            cmd,
            AddEvent { .. }
                | RenameEvent { .. }
                | Append { .. }
                | Replace { .. }
                | Write { .. }
                | Label { .. }
        );
        let busy = (
            "google_busy",
            "Wait for the previous Google operation to finish",
        );
        let _slot = self.slots.try_acquire().map_err(|_| busy)?;
        let _lock = writing
            .then(|| self.writes.try_lock().map_err(|_| busy))
            .transpose()?;
        let mut result = self
            .binding
            .request(|api| self.execute(api, cmd, cursor.as_deref()))
            .map_err(|e| match e.kind() {
                io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound => DENIED,
                io::ErrorKind::InvalidInput => INVALID,
                io::ErrorKind::AlreadyExists => {
                    ("google_conflict", "Read the resource again before retrying")
                }
                io::ErrorKind::WouldBlock => busy,
                io::ErrorKind::FileTooLarge => (
                    "google_too_large",
                    "The Google result exceeds the sharing limit",
                ),
                _ if writing => (
                    "google_unconfirmed",
                    "Inspect the resource before retrying this change",
                ),
                _ => (
                    "google_failed",
                    "Could not read the requested Google resource",
                ),
            })?;
        self.pages.stash(scope, &mut result)?;
        Ok(result)
    }
    fn execute(&self, api: &Google, cmd: Command, cursor: Option<&str>) -> io::Result<Value> {
        let page = |limit| Page { limit, cursor };
        match cmd {
            Status {} => Ok(self.options.status()),
            Calendars { limit, .. } => api.paired_calendars(page(limit)),
            Events {
                calendar,
                from,
                to,
                limit,
                ..
            } => api.paired_events(&calendar, from.as_deref(), to.as_deref(), page(limit)),
            Event { calendar, id } => api.paired_event(&calendar, &id),
            AddEvent {
                calendar,
                request_id,
                title,
                start,
                end,
            } => api.paired_calendar_add(&calendar, request_id, &title, &start, &end),
            RenameEvent {
                calendar,
                id,
                etag,
                title,
            } => api.paired_calendar_edit(&calendar, &id, &etag, &title),
            Folder { folder, limit, .. } => api.paired_drive(&folder, None, page(limit)),
            SearchFiles {
                folder,
                query,
                limit,
                ..
            } => api.paired_drive(&folder, Some(&query), page(limit)),
            File { id } => api.paired_file(&id),
            Doc { id } => api.paired_document(&id),
            Append { id, revision, text } => api.paired_doc_edit(&id, &revision, &text, None),
            Replace {
                id,
                revision,
                find,
                text,
            } => api.paired_doc_edit(&id, &revision, &text, Some(&find)),
            Sheet { id, range } => api.paired_cells(&id, &range),
            Write {
                id,
                range,
                revision,
                values,
            } => api.update_paired_cells(&id, &range, &revision, &values),
            MailSearch { alias, limit, .. } => {
                let row = self
                    .options
                    .share_gmail_search
                    .chunks_exact(2)
                    .find(|r| r[0] == alias)
                    .ok_or(io::ErrorKind::PermissionDenied)?;
                api.paired_mail_search(&row[1], page(limit))
            }
            Message { id, body } => api.paired_message(&id, body),
            Label { id, label, add } => {
                let one = std::slice::from_ref(&label);
                if add {
                    api.gmail_modify(&id, one, &[])?;
                } else {
                    api.gmail_modify(&id, &[], one)?;
                }
                Ok(json!({"id":id,"label":label,"present":add}))
            }
            Contacts { query } => api.paired_contacts(&query),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn page_keys_pin_the_method_and_selector_and_expire() {
        let pages = Pages::default();
        let scope = |s: &str| ring::digest::digest(&ring::digest::SHA256, s.as_bytes());
        let a = scope("calendar A");
        let mut reply = json!({"items":[],"next":"google-private-page"});
        pages.stash(a, &mut reply).unwrap();
        assert!(!reply.to_string().contains("google-private-page"));
        let key = Some(serde_json::from_value(reply["next"].clone()).unwrap());
        assert_eq!(
            pages.resolve(a, key).unwrap().unwrap(),
            "google-private-page"
        );
        assert_eq!(pages.resolve(scope("calendar B"), key), Err(DENIED));
        pages.0.lock().unwrap()[0].created -= Duration::from_secs(601);
        assert_eq!(pages.resolve(a, key), Err(DENIED));
        for _ in 0..135 {
            pages.stash(a, &mut json!({"next":"token"})).unwrap();
        }
        assert_eq!(pages.0.lock().unwrap().len(), 128);
    }
    #[test]
    fn stdin_requires_one_token_and_at_least_one_resource() {
        assert!(token(&b""[..]).is_err());
        assert!(token(&b"token\nother"[..]).is_err());
        assert!(token(&b"token\r\n"[..]).is_ok());
        assert!(token(vec![b'a'; 16_385].as_slice()).is_err());
        let mut o = Options::default();
        assert!(!o.validate().unwrap());
        o.google_token_stdin = true;
        assert!(o.validate().is_err());
        o.edit_google_sheet = vec!["id".into(), "a!A:B".into()];
        assert!(o.validate().is_err());
        o.edit_google_sheet[1] = "a!A1:B1".into();
        assert!(o.validate().unwrap());
        o.edit_gmail_label = vec!["m".into(), "TRASH".into()];
        assert!(o.validate().is_err());
        o.edit_gmail_label[1] = "Label_123".into();
        assert!(o.validate().unwrap());
        o.share_gmail_search = vec!["a".into(), "q".into(), "a".into(), "other".into()];
        assert!(o.validate().is_err());
    }
}
