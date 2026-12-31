//! Read-only views of a paired runtime. Only display values leave the
//! decoder. Account handles, slot IDs and diagnostic messages stay out.
use eframe::egui::{self, RichText};
use ruca_sessions::Uuid;
use serde_json::Value;

const BAD_LIST: &str = "The host returned an invalid account list.";
const BAD_STATUS: &str = "The host returned an invalid memory tidy-up status.";
const HIDDEN: &str = "Account name hidden";

#[derive(Debug)]
pub(super) struct Accounts(Vec<Account>);

#[derive(Debug)]
struct Account {
    name: String,
    provider: &'static str,
    slots: usize,
}

// A shared label might actually be an email address, path or credential.
// Check the whole field before retaining any text, including a prefix.
fn name(raw: &str) -> String {
    if raw.is_empty()
        || raw.len() > 128
        || !raw.chars().any(char::is_alphabetic)
        || !raw
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '(' | ')'))
        || raw.chars().filter(|c| c.is_numeric()).count() >= 7
        || raw
            .split_whitespace()
            .any(|word| Uuid::parse_str(word).is_ok())
        || ruca_workspace::redact::shown(raw) != raw
    {
        return HIDDEN.to_owned();
    }
    raw.to_owned()
}

impl Accounts {
    pub(super) fn decode(reply: &Value) -> Result<Self, &'static str> {
        if reply["ok"] != true {
            return Err("The host did not share its account list with this connection.");
        }
        let rows = reply["result"]["accounts"]
            .as_array()
            .filter(|rows| rows.len() <= 128)
            .ok_or(BAD_LIST)?;
        let mut accounts = Vec::with_capacity(rows.len());
        for row in rows {
            let provider = match row["provider"].as_str() {
                Some("codex") => "Codex",
                Some("claude") => "Claude",
                _ => return Err(BAD_LIST),
            };
            let slots = row["slots"]
                .as_array()
                .filter(|slots| slots.len() <= 128)
                .ok_or(BAD_LIST)?;
            if slots.iter().any(|id| {
                id.as_str()
                    .and_then(|s| Uuid::parse_str(s).ok())
                    .is_none_or(|id| id.is_nil())
            }) {
                return Err(BAD_LIST);
            }
            accounts.push(Account {
                name: name(row["name"].as_str().ok_or(BAD_LIST)?),
                provider,
                slots: slots.len(),
            });
        }
        Ok(Self(accounts))
    }

    pub(super) fn show(&self, ui: &mut egui::Ui) {
        ui.separator();
        ui.heading("Shared accounts");
        if self.0.is_empty() {
            ui.weak("No accounts are currently shared.");
            return;
        }
        let muted = crate::theme::palette(ui.ctx()).muted_foreground;
        for (i, account) in self.0.iter().enumerate() {
            if i > 0 {
                ui.separator();
            }
            ui.add(egui::Label::new(RichText::new(&account.name).strong()).wrap());
            let slots = match account.slots {
                0 => "No approved chat slots".to_owned(),
                1 => "1 approved chat slot".to_owned(),
                n => format!("{n} approved chat slots"),
            };
            let detail = format!("{} · {slots}", account.provider);
            ui.add(egui::Label::new(RichText::new(detail).color(muted)).wrap());
        }
    }
}

#[derive(Debug)]
pub(super) struct Tidy {
    on: bool,
    running: bool,
    paused: bool,
    review: bool,
    last: Option<Changes>,
}

#[derive(Debug)]
struct Changes {
    undone: bool,
    added: u32,
    revised: u32,
    removed: u32,
}

impl Tidy {
    pub(super) fn decode(reply: &Value, bot: Uuid) -> Result<Self, &'static str> {
        if reply["ok"] != true {
            return Err("Check that the host shares memory for the selected bot.");
        }
        let result = &reply["result"];
        let status = &result["tidyUp"];
        // Current hosts correlate by RPC request. Never accept a conflicting
        // identity if a host also supplies a bot ID in its result.
        if bot.is_nil()
            || [result, status].iter().any(|v| {
                v.get("botId").is_some_and(|id| {
                    id.as_str().and_then(|s| Uuid::parse_str(s).ok()) != Some(bot)
                })
            })
        {
            return Err(BAD_STATUS);
        }
        let flag = |key: &str| match status.get(key) {
            Some(Value::Null) => Ok(false),
            Some(Value::String(_)) => Ok(true),
            _ => Err(BAD_STATUS),
        };
        let last = match status.get("last") {
            Some(Value::Null) => None,
            Some(row) => {
                let count = |key: &str| {
                    row["retainedChanges"][key]
                        .as_u64()
                        .and_then(|n| u32::try_from(n).ok())
                        .ok_or(BAD_STATUS)
                };
                Some(Changes {
                    undone: row["undone"].as_bool().ok_or(BAD_STATUS)?,
                    added: count("added")?,
                    revised: count("revised")?,
                    removed: count("removed")?,
                })
            }
            None => return Err(BAD_STATUS),
        };
        Ok(Self {
            on: status["setting"]["on"].as_bool().ok_or(BAD_STATUS)?,
            running: status["running"].as_bool().ok_or(BAD_STATUS)?,
            paused: flag("turnedOff")?,
            review: flag("error")?,
            last,
        })
    }

    pub(super) fn show(&self, ui: &mut egui::Ui) {
        let p = crate::theme::palette(ui.ctx());
        ui.separator();
        ui.heading("Memory tidy-up");
        let (text, ink) = if self.paused {
            ("Nightly tidy-up is paused", p.status_warning)
        } else if self.on {
            ("Nightly tidy-up is on", p.status_success)
        } else {
            ("Nightly tidy-up is off", p.muted_foreground)
        };
        ui.add(egui::Label::new(RichText::new(text).strong().color(ink)).wrap());
        if self.running {
            ui.label("Tidy-up in progress");
        }
        if self.review {
            ui.colored_label(p.status_warning, "Review the last tidy-up on the host.");
        }
        if let Some(last) = &self.last {
            ui.add_space(6.);
            ui.strong(if last.undone {
                "Last changes · Undone"
            } else {
                "Last changes"
            });
            let counts = format!(
                "{} added · {} revised · {} removed",
                last.added, last.revised, last.removed
            );
            ui.add(egui::Label::new(counts).wrap());
        } else {
            ui.weak("No previous memory changes reported.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn accounts_retain_only_short_safe_labels_provider_and_slot_count() {
        let id = Uuid::new_v4();
        let list = json!({"ok":true,"result":{"accounts":[
            {"accountId":id,"name":"리뷰 팀","provider":"claude","slots":[id],"rename":true,"revoke":false,"home":"/private"},
            {"accountId":Uuid::new_v4(),"name":"hidden@example.invalid","provider":"codex","slots":[]}
        ]}});
        let accounts = Accounts::decode(&list).unwrap();
        assert_eq!(accounts.0[0].name, "리뷰 팀");
        assert_eq!(accounts.0[0].provider, "Claude");
        assert_eq!(accounts.0[0].slots, 1);
        assert_eq!(accounts.0[1].name, HIDDEN);
        assert_eq!(accounts.0[1].slots, 0);
        let display = format!("{accounts:?}");
        assert!(!display.contains("/private") && !display.contains(&id.to_string()));
        for unsafe_name in [
            "<b>test</b>",
            "/private/dir",
            "A\u{202e}B",
            "ghp_private_value",
            &id.to_string(),
            &"x".repeat(129),
        ] {
            assert_eq!(name(unsafe_name), HIDDEN);
        }
        assert!(
            Accounts::decode(&json!({"ok":true,"result":{"accounts":[]}}))
                .unwrap()
                .0
                .is_empty()
        );
        assert!(
            Accounts::decode(&json!({"ok":true,"result":{"accounts":[{"provider":"unexpected"}]}}))
                .is_err()
        );
    }

    #[test]
    fn remote_errors_never_become_display_text() {
        let refused = json!({"ok":false,"error":{"message":"private host log"}});
        for error in [
            Accounts::decode(&refused).unwrap_err(),
            Tidy::decode(&refused, Uuid::new_v4()).unwrap_err(),
        ] {
            assert!(!error.contains("private"));
        }
    }

    #[test]
    fn tidy_reads_only_status_and_retained_counts_for_the_requested_bot() {
        let bot = Uuid::new_v4();
        let mut reply = json!({"ok":true,"result":{"tidyUp":{
            "setting":{"on":false,"every":"night","at":"03:00"},"running":false,
            "turnedOff":null,"error":null,"last":null
        }}});
        let empty = Tidy::decode(&reply, bot).unwrap();
        assert!(!empty.on && !empty.running && !empty.review && empty.last.is_none());
        let data = &mut reply["result"]["tidyUp"];
        data["turnedOff"] = json!("private reason");
        data["error"] = json!("/private/log");
        data["last"] = json!({"at":100,"rowId":"private","undone":true,
            "retainedChanges":{"added":2,"revised":1,"removed":0}});
        let status = Tidy::decode(&reply, bot).unwrap();
        assert!(status.paused && status.review);
        assert!(!format!("{status:?}").contains("private"));
        let last = status.last.unwrap();
        assert!(last.undone);
        assert_eq!((last.added, last.revised, last.removed), (2, 1, 0));
        reply["result"]["botId"] = json!(Uuid::new_v4());
        assert!(Tidy::decode(&reply, bot).is_err());
        reply["result"]["botId"] = json!(bot);
        reply["result"]["tidyUp"]["last"]["retainedChanges"]["added"] = json!(-1);
        assert!(Tidy::decode(&reply, bot).is_err());
    }
}
