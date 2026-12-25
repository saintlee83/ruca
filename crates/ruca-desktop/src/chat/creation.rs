//! Hand off a workspace's pre-checkout queue through the normal draft
//! promotion path. Keep the local copy until the whole queue is committed.
use super::*;
use ruca_sessions::chat::{Chats, codex::Selection};
use std::sync::{Arc, Mutex, PoisonError};

/// The chat the first message made, kept until that message is in: when its turn could not
/// start, a second try goes to the same chat. One that got no turn at all is removed.
#[derive(Clone, Default)]
pub(super) struct Made(Arc<Mutex<Option<Uuid>>>);

impl Made {
    pub fn chat(
        &self,
        chats: &Chats,
        cwd: &Path,
        provider: Provider,
        model: Option<String>,
        reasoning: Option<&Selection>,
        permission: Option<&str>,
    ) -> io::Result<Uuid> {
        let mut made = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let folder = cwd.canonicalize()?;
        let kept = made.filter(|id| {
            chats
                .info(*id)
                .is_ok_and(|chat| chat.cwd == folder && chat.provider == provider)
        });
        if let Some(id) = kept {
            // The composer may have been set otherwise since the first try.
            if provider != Provider::Codex {
                chats.options(id, Some(model.clone()), Some(None))?;
                if matches!(provider, Provider::Claude | Provider::Copilot) {
                    let none = Selection {
                        model,
                        ..Default::default()
                    };
                    chats.pick_effort(id, reasoning.unwrap_or(&none))?;
                }
            } else {
                // An untouched composer shows what the profile holds by now, as for a new chat.
                let pick = match reasoning {
                    Some(pick) => pick.clone(),
                    None => chats.interactive_codex(None)?,
                };
                chats.pick_codex(Some(id), &pick)?;
                chats.options(id, None, Some(None))?;
            }
            chats.set_permission(id, permission)?;
            return Ok(id);
        }
        if provider == Provider::Codex {
            let id = chats.create_interactive_codex(cwd, reasoning, permission)?;
            *made = Some(id);
            return Ok(id);
        }
        let id = chats.create(cwd, provider)?;
        *made = Some(id);
        if model.is_some() {
            chats.options(id, Some(model), None)?;
        }
        if let Some(pick) = reasoning.filter(|pick| pick.effort.is_some() || pick.fast) {
            chats.pick_effort(id, pick)?;
        }
        if permission.is_some() {
            chats.set_permission(id, permission)?;
        }
        Ok(id)
    }

    pub fn discard_unsent(&self, chats: &Chats) {
        if let Some(id) = *self.0.lock().unwrap_or_else(PoisonError::into_inner) {
            let _ = chats.discard_unsent(id);
        }
    }
}

impl Chat {
    pub(crate) fn accept_workspace_queue(
        &mut self,
        ctx: &egui::Context,
        sessions: Store,
        target: crate::creation::Target,
        queued: Vec<String>,
    ) {
        let provider = self.provider;
        let permission = self.permission.clone().unwrap_or_else(|| "ask".to_owned());
        self.creation_queue = queued.clone();
        self.pending = Some(Pending {
            conversation: None,
            typed: None,
            reply: None,
            request: Job::start(ctx, move || {
                let workspace = target.delivery_path()?;
                sessions
                    .chats()?
                    .create_queued_workspace(&workspace, provider, &permission, queued)
            }),
        });
    }

    pub(super) fn settle_workspace_queue(&mut self, accepted: bool) {
        let mut queued = std::mem::take(&mut self.creation_queue);
        if !accepted && !queued.is_empty() {
            if !self.prompt.is_empty() {
                queued.push(std::mem::take(&mut self.prompt));
            }
            self.prompt = queued.join("\n\n");
            self.recovery.injected();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_try_of_a_first_message_goes_to_the_chat_the_first_one_made() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let sessions = Store::at(&root.path().join("profile"))?;
        let chats = sessions.chats()?;
        for provider in [Provider::Claude, Provider::Codex, Provider::Copilot] {
            let made = Made::default();
            let open = |provider, model: &str, effort: Option<&str>, permission| {
                let model = Some(model.to_owned());
                let pick = Selection {
                    model: model.clone(),
                    effort: effort.map(str::to_owned),
                    fast: provider == Provider::Claude,
                };
                made.clone().chat(
                    &chats,
                    root.path(),
                    provider,
                    model,
                    Some(&pick),
                    permission,
                )
            };
            // These take a level for any model.
            let free = matches!(provider, Provider::Claude | Provider::Copilot);
            let level = |effort| Some(effort).filter(|_| free);
            let first = open(provider, "one", level("high"), None)?;
            chats.options(first, None, Some(Some("Old goal".into())))?;
            let before = chats.list()?.len();
            // What the composer shows by then counts, and nothing is left of the first try.
            assert_eq!(open(provider, "two", level("low"), Some("ask"))?, first);
            assert_eq!(chats.list()?.len(), before);
            let options = chats.options(first, None, None)?;
            assert_eq!(options.model.as_deref(), Some("two"));
            assert_eq!(options.permission.as_deref(), Some("ask"));
            assert_eq!(options.goal, None);
            assert_eq!(options.reasoning_effort.as_deref(), level("low"));
            assert_eq!(options.fast, provider == Provider::Claude);
            if free {
                // Nor of what was chosen for the same model before.
                let model = Some("two".to_owned());
                let retry = made.chat(&chats, root.path(), provider, model, None, None)?;
                assert_eq!(retry, first);
                let options = chats.options(first, None, None)?;
                assert_eq!((options.reasoning_effort, options.fast), (None, false));
            }
            if provider == Provider::Codex {
                let elsewhere = Selection {
                    model: Some("gpt-5.6-sol".into()),
                    ..Default::default()
                };
                chats.pick_codex(None, &elsewhere)?;
                let retry = made.chat(&chats, root.path(), provider, None, None, None)?;
                assert_eq!(retry, first);
                let options = chats.options(first, None, None)?;
                assert_eq!(options.model.as_deref(), Some("gpt-5.6-sol"));
            }
            // Another agent cannot go on in it.
            assert_ne!(open(Provider::Gemini, "two", None, None)?, first);
        }
        Ok(())
    }

    #[test]
    fn a_failed_send_keeps_its_chat_and_a_new_conversation_or_a_sent_one_lets_go_of_it()
    -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let chats = Store::at(&root.path().join("profile"))?.chats()?;
        let id = chats.create(root.path(), Provider::Claude)?;
        let kept = |chat: &Chat| *chat.made.0.lock().unwrap();
        let ctx = egui::Context::default();
        let mut chat = Chat::default();
        let settle = |chat: &mut Chat, fails: bool| {
            chat.pending = Some(Pending {
                conversation: None,
                typed: Some(String::new()),
                reply: None,
                request: Job::start(&ctx, move || {
                    if fails {
                        return Err(io::Error::other("no worker"));
                    }
                    Ok(id)
                }),
            });
            let until = Instant::now() + Duration::from_secs(20);
            while chat.pending.is_some() {
                assert!(Instant::now() < until);
                std::thread::sleep(Duration::from_millis(5));
                chat.poll_send(&ctx);
            }
        };
        *chat.made.0.lock().unwrap() = Some(id);
        settle(&mut chat, true);
        assert_eq!(kept(&chat), Some(id));
        chat.start_new(Provider::Claude);
        assert_eq!(kept(&chat), None);
        *chat.made.0.lock().unwrap() = Some(id);
        settle(&mut chat, false);
        assert_eq!(kept(&chat), None);
        Ok(())
    }
}
