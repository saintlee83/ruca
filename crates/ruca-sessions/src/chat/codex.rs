//! Explicit interactive Codex choices, and what is chosen for one conversation of any agent.
//! Opening an existing conversation or dispatching a queue item never consults the profile's
//! picker defaults.
use super::{Chats, Connection, Provider, Uuid, claude, db_err, invalid, options, params};
use rusqlite::{OptionalExtension, TransactionBehavior};
use std::{io, path::Path};

/// The local fallback catalog shared by the picker and argument validation.
/// A host can advertise fewer levels. Unknown models keep their own defaults.
pub const MODELS: &[(&str, &str)] = &[
    ("gpt-5.6-sol", "GPT-5.6 Sol"),
    ("gpt-5.6-terra", "GPT-5.6 Terra"),
    ("gpt-5.6-luna", "GPT-5.6 Luna"),
    ("gpt-5.5", "GPT-5.5"),
    ("gpt-5.2-codex", "GPT-5.2 Codex"),
];

const LEVELS: &[(&str, &str)] = &[
    ("minimal", "Minimal"),
    ("low", "Low"),
    ("medium", "Medium"),
    ("high", "High"),
    ("xhigh", "Extra high"),
    ("max", "Max"),
    ("ultra", "Ultra"),
];

pub fn efforts(model: Option<&str>) -> &'static [(&'static str, &'static str)] {
    match model {
        Some("gpt-5.6-sol" | "gpt-5.6-terra") => LEVELS,
        Some("gpt-5.6-luna") => &LEVELS[..6],
        Some("gpt-5.5" | "gpt-5.2-codex") => &LEVELS[..5],
        _ => &[],
    }
}

fn supports(model: Option<&str>, value: &str) -> bool {
    efforts(model).iter().any(|(id, _)| *id == value)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Claude's fast mode, which can cost more. Only for a model chosen by name.
    pub fast: bool,
}

impl Selection {
    pub(super) fn validate(&self, provider: Provider) -> io::Result<()> {
        let model = self.model.as_deref();
        if let Some(effort) = self.effort.as_deref() {
            let (known, why) = match provider {
                Provider::Claude => (
                    claude::has(effort),
                    "Choose a reasoning effort of Claude Code.",
                ),
                // Only Copilot knows its levels. It checks the one chosen before each turn.
                Provider::Copilot => (
                    model.is_some() && options::validate_model(provider, effort).is_ok(),
                    "Choose a reasoning effort of the chosen model.",
                ),
                _ => (
                    supports(model, effort),
                    "Choose a reasoning effort supported by this Codex model.",
                ),
            };
            if !known {
                return Err(invalid(why));
            }
        }
        if self.fast && (provider != Provider::Claude || model.is_none()) {
            return Err(invalid("Choose a Claude model to use fast mode."));
        }
        Ok(())
    }
}

// Create the extension only for an explicit picker write. A legacy profile
// has neither remembered choices nor an effort for any existing chat.
pub(super) fn has_table(db: &Connection, name: &str) -> io::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?)",
        [name],
        |r| r.get(0),
    )
    .map_err(db_err)
}

fn remembered(db: &Connection, model: Option<&str>) -> io::Result<Selection> {
    if has_table(db, "interactive_codex_choices")?
        && let Some((model, effort)) = db
            .query_row(
                "SELECT model,effort FROM interactive_codex_choices
             WHERE (model=?1 OR (?1 IS NULL AND selected=1))",
                [model],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
            )
            .optional()
            .map_err(db_err)?
        && MODELS.iter().any(|(id, _)| *id == model)
    {
        return Ok(Selection {
            effort: effort.filter(|e| supports(Some(&model), e)),
            model: Some(model),
            fast: false,
        });
    }
    Ok(Selection {
        model: model.map(str::to_owned),
        ..Default::default()
    })
}

fn remember(db: &Connection, pick: &Selection) -> io::Result<()> {
    pick.validate(Provider::Codex)?;
    let Some(model) = pick.model.as_deref() else {
        if has_table(db, "interactive_codex_choices")? {
            db.execute("DELETE FROM interactive_codex_choices", [])
                .map_err(db_err)?;
        }
        return Ok(());
    };
    options::validate_model(Provider::Codex, model)?;
    // Later chats start only with a listed model: a typed one can stop existing unnoticed.
    if !MODELS.iter().any(|(id, _)| *id == model) {
        return Ok(());
    }
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS interactive_codex_choices(
        model TEXT PRIMARY KEY, effort TEXT, selected INTEGER NOT NULL);
        UPDATE interactive_codex_choices SET selected=0 WHERE selected=1;",
    )
    .map_err(db_err)?;
    db.execute(
        "INSERT OR REPLACE INTO interactive_codex_choices(model,effort,selected) VALUES(?,?,1)",
        params![model, pick.effort],
    )
    .map_err(db_err)?;
    Ok(())
}

pub(super) fn read_effort(
    db: &Connection,
    chat: Uuid,
    model: Option<&str>,
) -> io::Result<Option<String>> {
    if !has_table(db, "chat_codex_effort")? {
        return Ok(None);
    }
    let value = db
        .query_row(
            "SELECT effort,(SELECT provider FROM chats WHERE id=chat) FROM chat_codex_effort
             WHERE chat=? AND model=coalesce(?,'')",
            params![chat.to_string(), model],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
        )
        .optional()
        .map_err(db_err)?;
    Ok(value
        .filter(|(effort, provider)| match provider.as_deref() {
            Some("copilot") => true,
            Some("claude") => claude::has(effort),
            _ => supports(model, effort),
        })
        .map(|(effort, _)| effort))
}

pub(super) fn write_effort(db: &Connection, chat: Uuid, pick: &Selection) -> io::Result<()> {
    pick.validate(Provider::Codex)?;
    store_effort(db, chat, pick)
}

/// Keeps the effort and the fast mode of a choice that is checked already. No model, for Claude's
/// default one, is stored as an empty name.
pub(super) fn store_effort(db: &Connection, chat: Uuid, pick: &Selection) -> io::Result<()> {
    if let Some(effort) = &pick.effort {
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS chat_codex_effort(
            chat TEXT PRIMARY KEY, model TEXT NOT NULL, effort TEXT NOT NULL);
            CREATE TRIGGER IF NOT EXISTS reset_codex_effort AFTER UPDATE OF model ON chat_options
            WHEN OLD.model IS NOT NEW.model BEGIN
                DELETE FROM chat_codex_effort WHERE chat=NEW.chat;
            END;",
        )
        .map_err(db_err)?;
        db.execute(
            "INSERT OR REPLACE INTO chat_codex_effort VALUES(?,?,?)",
            params![
                chat.to_string(),
                pick.model.as_deref().unwrap_or_default(),
                effort
            ],
        )
        .map_err(db_err)?;
    } else if has_table(db, "chat_codex_effort")? {
        db.execute(
            "DELETE FROM chat_codex_effort WHERE chat=?",
            [chat.to_string()],
        )
        .map_err(db_err)?;
    }
    db.execute(
        "UPDATE chat_options SET fast=? WHERE chat=?",
        params![pick.fast, chat.to_string()],
    )
    .map_err(db_err)?;
    Ok(())
}

fn isolated(db: &Connection, chat: Uuid) -> io::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM chat_provider_accounts WHERE chat=?1
                       UNION ALL SELECT 1 FROM bot_work WHERE chat=?1)",
        [chat.to_string()],
        |r| r.get(0),
    )
    .map_err(db_err)
}

pub(super) fn remember_for_chat(db: &Connection, chat: Uuid, pick: &Selection) -> io::Result<()> {
    if !isolated(db, chat)? {
        remember(db, pick)?;
    }
    Ok(())
}

impl Chats {
    /// None reads the selected pair. A model name reads only the remembered
    /// effort for that model, never the effort on the previous selection.
    pub fn interactive_codex(&self, model: Option<&str>) -> io::Result<Selection> {
        remembered(&self.db, model)
    }

    pub fn codex_model_pick(
        &self,
        chat: Option<Uuid>,
        model: Option<String>,
    ) -> io::Result<Selection> {
        if model.is_none()
            || chat
                .map(|id| isolated(&self.db, id))
                .transpose()?
                .unwrap_or(false)
        {
            return Ok(Selection {
                model,
                ..Default::default()
            });
        }
        remembered(&self.db, model.as_deref())
    }

    /// An effort-only edit must not revert a model selected by another
    /// client while the picker was open.
    pub fn pick_effort(&self, chat: Uuid, pick: &Selection) -> io::Result<()> {
        self.change_options(chat, None, None, Some(pick)).map(drop)
    }

    pub fn pick_codex(&self, chat: Option<Uuid>, pick: &Selection) -> io::Result<()> {
        if let Some(id) = chat {
            self.change_options(id, Some(pick.model.clone()), None, Some(pick))?;
        } else {
            let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
                .map_err(db_err)?;
            remember(&tx, pick)?;
            tx.commit().map_err(db_err)?;
        }
        Ok(())
    }

    /// Resolve an untouched seed under the creation lock. An explicit
    /// choice, including "Default model", always wins. A later change to
    /// the profile must never rewrite the opening turn's actual selection.
    pub fn create_interactive_codex(
        &self,
        cwd: &Path,
        explicit: Option<&Selection>,
        permission: Option<&str>,
    ) -> io::Result<Uuid> {
        let cwd = cwd.canonicalize()?;
        if !cwd.is_dir() {
            return Err(invalid("chat workspace must be a directory"));
        }
        if permission.is_some_and(|p| !options::PERMISSIONS.contains(&p)) {
            return Err(invalid("Choose ask, accept-edits or full-access"));
        }
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let id = self.insert_codex_chat(&cwd, explicit, permission)?;
        tx.commit().map_err(db_err)?;
        Ok(id)
    }

    /// The caller holds the write transaction through any initial queue inserts.
    pub(super) fn insert_codex_chat(
        &self,
        cwd: &Path,
        explicit: Option<&Selection>,
        permission: Option<&str>,
    ) -> io::Result<Uuid> {
        let pick = match explicit {
            Some(pick) => pick.clone(),
            None => remembered(&self.db, None)?,
        };
        pick.validate(Provider::Codex)?;
        if let Some(model) = pick.model.as_deref() {
            options::validate_model(Provider::Codex, model)?;
        }
        let id = self.insert_chat(cwd, Provider::Codex)?;
        self.db
            .execute(
                "INSERT INTO chat_options(chat,model,permission) VALUES(?,?,?)",
                params![id.to_string(), pick.model, permission],
            )
            .map_err(db_err)?;
        write_effort(&self.db, id, &pick)?;
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    fn pick(model: &str, effort: &str) -> Selection {
        Selection {
            model: Some(model.into()),
            effort: Some(effort.into()),
            fast: false,
        }
    }

    #[test]
    fn choices_are_per_model_profile_and_interactive_only() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let cwd = tmp.path();
        let store = Store::at(&cwd.join("one"))?;
        let chats = store.chats()?;
        let old = chats.create(cwd, Provider::Codex)?;
        chats.options(old, Some(Some("legacy-model".into())), None)?;
        assert_eq!(chats.interactive_codex(None)?, Selection::default());
        assert!(!has_table(&chats.db, "interactive_codex_choices")?);
        let sol = pick("gpt-5.6-sol", "ultra");
        let luna = pick("gpt-5.6-luna", "max");
        chats.pick_codex(None, &sol)?;
        assert!(
            chats
                .codex_model_pick(None, luna.model.clone())?
                .effort
                .is_none()
        );
        chats.pick_codex(None, &luna)?;
        assert_eq!(store.chats()?.interactive_codex(None)?, luna);
        assert_eq!(chats.codex_model_pick(None, sol.model.clone())?, sol);
        let configured = chats.create_interactive_codex(cwd, Some(&sol), None)?;
        let reset = chats.create_interactive_codex(cwd, Some(&Selection::default()), None)?;
        let implicit = chats.create_interactive_codex(cwd, None, Some("ask"))?;
        let other_profile = Store::at(&cwd.join("two"))?.chats()?;
        assert_eq!(other_profile.interactive_codex(None)?, Selection::default());
        assert_eq!(
            chats.options(old, None, None)?.model.as_deref(),
            Some("legacy-model")
        );
        let headless = chats.create(cwd, Provider::Codex)?;
        assert_eq!(chats.options(headless, None, None)?.model, None);
        assert_eq!(chats.options(reset, None, None)?.model, None);
        assert_eq!(
            chats
                .options(configured, None, None)?
                .reasoning_effort
                .as_deref(),
            Some("ultra")
        );
        let options = chats.options(implicit, None, None)?;
        assert_eq!(options.reasoning_effort.as_deref(), Some("max"));
        assert_eq!(
            serde_json::to_value(options)?,
            serde_json::json!({"model":"gpt-5.6-luna","goal":null,"permission":"ask"})
        );
        let claude = chats.create(cwd, Provider::Claude)?;
        assert!(chats.pick_codex(Some(claude), &sol).is_err());
        chats.options(claude, Some(Some("sonnet".into())), None)?;
        assert_eq!(chats.interactive_codex(None)?, luna);
        chats.pick_codex(None, &Selection::default())?;
        assert_eq!(
            store.chats()?.interactive_codex(None)?,
            Selection::default()
        );
        assert!(chats.codex_model_pick(None, sol.model)?.effort.is_none());
        assert_eq!(
            chats
                .options(implicit, None, None)?
                .reasoning_effort
                .as_deref(),
            Some("max")
        );
        Ok(())
    }

    #[test]
    fn a_typed_model_is_used_in_its_chat_and_not_remembered_for_the_next() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let chats = Store::at(&tmp.path().join("profile"))?.chats()?;
        let seed = pick("gpt-5.6-sol", "ultra");
        chats.pick_codex(None, &seed)?;
        let typed = chats.codex_model_pick(None, Some("gpt-next".into()))?;
        chats.pick_codex(None, &typed)?;
        let id = chats.create_interactive_codex(tmp.path(), Some(&typed), None)?;
        assert_eq!(
            chats.options(id, None, None)?.model.as_deref(),
            Some("gpt-next")
        );
        let other = chats.codex_model_pick(Some(id), Some("gpt-later".into()))?;
        chats.pick_codex(Some(id), &other)?;
        assert_eq!(
            chats.options(id, None, None)?.model.as_deref(),
            Some("gpt-later")
        );
        assert_eq!(chats.interactive_codex(None)?, seed);
        let flag = chats.codex_model_pick(None, Some("--yolo".into()))?;
        assert!(chats.pick_codex(None, &flag).is_err());
        Ok(())
    }

    #[test]
    fn account_and_bot_choices_do_not_read_or_replace_the_default_account_pair() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let cwd = tmp.path();
        let chats = Store::at(&cwd.join("profile"))?.chats()?;
        chats.add_account(Provider::Codex, "other", None)?;
        let bound = chats.create_with_account(cwd, Provider::Codex, Some("other"))?;
        let bot = chats.create(cwd, Provider::Codex)?;
        chats
            .db
            .execute(
                "INSERT INTO bot_work(chat,bot,title,created) VALUES(?,?,?,1)",
                params![bot.to_string(), Uuid::new_v4().to_string(), "fixture"],
            )
            .unwrap();
        let seed = pick("gpt-5.6-sol", "ultra");
        chats.pick_codex(None, &seed)?;
        for id in [bound, bot] {
            assert_eq!(chats.options(id, None, None)?.model, None);
            assert_eq!(
                chats.codex_model_pick(Some(id), seed.model.clone())?.effort,
                None
            );
            chats.pick_codex(Some(id), &pick("gpt-5.5", "low"))?;
            assert_eq!(
                chats.options(id, None, None)?.reasoning_effort.as_deref(),
                Some("low")
            );
            assert_eq!(chats.interactive_codex(None)?, seed);
        }
        Ok(())
    }

    #[test]
    fn invalid_or_retired_efforts_are_never_forwarded_and_reassignment_drops_the_old_effort()
    -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let cwd = tmp.path();
        let chats = Store::at(&cwd.join("profile"))?.chats()?;
        let id = chats.create(cwd, Provider::Codex)?;
        let first = pick("gpt-5.6-terra", "ultra");
        chats.pick_codex(Some(id), &first)?;
        for candidate in [
            pick("gpt-5.6-luna", "ultra"),
            pick("gpt-5.5", "max"),
            pick("gpt-5.2-codex", "invalid"),
            pick("other", "low"),
        ] {
            assert!(chats.pick_codex(Some(id), &candidate).is_err());
            assert!(
                chats
                    .create_interactive_codex(cwd, Some(&candidate), None)
                    .is_err()
            );
        }
        assert_eq!(chats.list()?.len(), 1);
        assert_eq!(chats.interactive_codex(None)?, first);
        let updated = chats.options(id, None, Some(Some("ongoing".into())))?;
        assert_eq!(updated.reasoning_effort.as_deref(), Some("ultra"));
        chats.options(id, Some(Some("gpt-5.5".into())), None)?;
        assert!(chats.pick_effort(id, &first).is_err());
        assert_eq!(
            chats.options(id, None, None)?.model.as_deref(),
            Some("gpt-5.5")
        );
        chats.options(id, Some(first.model.clone()), None)?;
        assert_eq!(chats.options(id, None, None)?.reasoning_effort, None);
        chats.pick_codex(Some(id), &first)?;
        chats
            .db
            .execute_batch(
                "UPDATE chat_codex_effort SET effort='retired';
            UPDATE interactive_codex_choices SET effort='invalid';",
            )
            .unwrap();
        assert!(chats.options(id, None, None)?.reasoning_effort.is_none());
        assert!(chats.interactive_codex(None)?.effort.is_none());
        chats
            .db
            .execute("UPDATE interactive_codex_choices SET model='obsolete'", [])
            .unwrap();
        assert_eq!(chats.interactive_codex(None)?, Selection::default());
        Ok(())
    }
}
