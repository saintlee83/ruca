//! A proposed message is inert text in the CLI chat view. No PTY input,
//! simulated key, approval or provider command is involved.
use super::*;
use crate::cli_requests::contact::{BUSY, STALE, TerminalKey};
use ruca_sessions::agent_report::Reports;

/// Status can change while the user edits the draft. Process, provider
/// and conversation identify the recipient and must still match.
fn recipient(mut report: Report) -> Report {
    report.state = State::Idle;
    report.failed = false;
    report
}

impl LinkedChat {
    pub(super) fn changed_recipient(&mut self, agent: Option<&Report>) -> Option<Report> {
        if self.draft.is_empty() && self.sent.is_none() {
            self.recipient = None;
        }
        if self.read_only || self.terminal_input || self.sent.is_some() || self.draft.is_empty() {
            return None;
        }
        let before = self.recipient.as_ref()?;
        let now = recipient(agent?.clone());
        (before != &now).then_some(now)
    }

    pub(super) fn review_recipient(&mut self, ui: &mut Ui, id: egui::Id, changed: Option<Report>) {
        let (Some(now), Some(previous)) = (changed, self.recipient.as_ref()) else {
            self.reviewing = None;
            return;
        };
        if self.draft.is_empty() {
            self.reviewing = None;
            return;
        }
        if self
            .reviewing
            .as_ref()
            .is_some_and(|(target, text)| target != &now || text != &self.draft)
        {
            self.reviewing = None;
        }
        if ui.button("Review draft destination…").clicked() {
            self.reviewing = Some((now, self.draft.clone()));
        }
        ui.weak("This draft was approved for another conversation or process. Return to it or review the new destination.");
        let Some((next, text)) = &self.reviewing else {
            return;
        };
        let describe = |report: &Report| {
            format!(
                "{} · {}",
                report.agent,
                report.conversation.as_deref().unwrap_or_default()
            )
        };
        let body = format!(
            "Approved for {}\nNow open {}\n\nMoving the draft does not send it.\n\n{text}",
            describe(previous),
            describe(next)
        );
        let key = format!("terminal-draft-destination-{id:?}");
        if let Some(answer) = controls::confirm_always(
            ui.ctx(),
            &key,
            "Use this draft in the new conversation?",
            &body,
            "Use draft here",
        ) {
            if matches!(answer, controls::Answer::Confirm { .. }) {
                self.recipient = Some(next.clone());
            }
            self.reviewing = None;
            ui.ctx().request_repaint();
        }
    }
}

impl Terminal {
    pub(crate) fn contact_key(&self) -> Option<TerminalKey> {
        if self.ended {
            return None;
        }
        let source = self.chat_source();
        let told = self.told_chat();
        let (provider, thread) = match source {
            Some(source) => (source.provider(), source.thread().to_string()),
            None => {
                let (provider, thread, _) = told.as_ref()?;
                if !self.takes_messages || matches!(provider, Provider::Gemini | Provider::Codex) {
                    return None;
                }
                (*provider, thread.clone())
            }
        };
        if told
            .as_ref()
            .is_some_and(|(p, id, _)| (*p, id) != (provider, &thread))
            || self.linked_chat.as_ref().is_some_and(|view| {
                view.read_only || view.provider != provider || view.thread != thread
            })
        {
            return None;
        }
        Some(TerminalKey {
            created: self.created_ms,
            provider,
            thread,
            source,
            report: told.map(|(_, _, report)| report),
        })
    }

    fn contact_empty(&self) -> bool {
        !self.ended
            && self.preedit.is_empty()
            && self.may_take_a_prompt()
            && !self.told_chat().is_some_and(|(_, _, report)| {
                matches!(report.state, State::Waiting | State::Working)
            })
            && !self.pasted.as_ref().is_some_and(|images| images.waiting())
            && self.linked_chat.as_ref().is_none_or(|view| {
                !view.blocked
                    && !view.waits
                    && !view.works
                    && !view.read_only
                    && !view.terminal_input
                    && !view.composing
                    && view.sent.is_none()
                    && view.draft.is_empty()
            })
    }

    pub(crate) fn check_contact(&self, workspace: &Path, key: &TerminalKey) -> Result<(), String> {
        if !self.contact_empty() {
            return Err(BUSY.into());
        }
        if key.source.is_some() {
            self.verify_live_chat(workspace).map_err(|_| STALE)?;
            self.check_not_left().map_err(|_| STALE)?;
        }
        let ready = self
            .session
            .with(|session| {
                let info = session.info()?;
                if info.id != self.id()
                    || info.created_ms != key.created
                    || info.state != ruca_sessions::State::Running
                {
                    return Ok(false);
                }
                if let Some(expected) = &key.report {
                    let mut now = Reports::default();
                    now.poll_with_codex_threads(session, key.provider == Provider::Codex);
                    if now.current().as_ref() != Some(expected)
                        || matches!(expected.state, State::Waiting | State::Working)
                    {
                        return Ok(false);
                    }
                }
                if key.source.is_some() {
                    Ok(!session.terminal_chat_input_pending()?)
                } else {
                    Ok(session.typed_line()? == Some(TypedLine::Empty))
                }
            })
            .map_err(|_| STALE)?;
        if !ready {
            return Err(STALE.into());
        }
        Ok(())
    }

    pub(crate) fn insert_contact(&mut self, text: String) -> Result<(), String> {
        if !self.contact_empty() {
            return Err(BUSY.into());
        }
        let key = self.contact_key().ok_or(STALE)?;
        let view = self
            .linked_chat
            .get_or_insert_with(|| LinkedChat::of(None, key.provider, key.thread));
        if key.source.is_none() {
            view.recipient = key.report.map(recipient);
        }
        view.draft = text;
        view.visible = true;
        view.revision = None;
        Ok(())
    }
}
