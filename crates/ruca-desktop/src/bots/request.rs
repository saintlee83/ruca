//! A link can request a review. Only the owner selects a task from the
//! immutable choices stored on this computer and explicitly authorizes it.
use super::{Desktop, controls, egui, theme, user_bot};
use crate::{chat::hidden, job::Job, toast};
use ruca_sessions::{
    Uuid,
    chat::{
        bots::own_tools::Server,
        gates::{Detail, ReviewedBot},
    },
};

pub(crate) struct Review {
    reading: Option<Job<(ReviewedBot, Detail)>>,
    ready: Option<(ReviewedBot, Detail)>,
    selected: Option<String>,
    acting: Option<Job<()>>,
    why: Option<String>,
}

impl Desktop {
    pub(crate) fn review_bot_request(&mut self, ctx: &egui::Context, bot: Uuid, request: Uuid) {
        if self.asking() || !self.settings.bots.enabled || self.new_bot.is_some() {
            self.error =
                Some("Enable Bots and close other dialogs before opening a request.".into());
            return;
        }
        let store = self.sessions.clone();
        let job = Job::start(ctx, move || {
            let chats = store.chats()?;
            let found = chats.bot(bot)?;
            if !user_bot(&found) {
                return Err(std::io::Error::other("No such bot."));
            }
            Ok((chats.review_gate_bot(bot)?, chats.gate(bot, request)?))
        });
        self.bot_request = Some(Review {
            reading: Some(job),
            ready: None,
            selected: None,
            acting: None,
            why: None,
        });
    }

    pub(crate) fn bot_request_frame(&mut self, ctx: &egui::Context) {
        let Some(mut review) = self.bot_request.take() else {
            return;
        };
        if let Some(result) = review.reading.as_ref().and_then(Job::poll) {
            review.reading = None;
            match result {
                Ok(pair) => review.ready = Some(pair),
                Err(e) => review.why = Some(e.to_string()),
            }
        }
        if let Some(result) = review.acting.as_ref().and_then(Job::poll) {
            match result {
                Ok(()) => toast::info(ctx, "The bot request was resolved."),
                Err(e) => toast::warning(ctx, e.to_string()),
            }
            return;
        }
        let busy = review.acting.is_some();
        let mut close = false;
        let mut decision = None;
        let modal=egui::Modal::new("bot-access-request".into()).frame(controls::dialog_frame(ctx)).show(ctx,|ui|{
            controls::dialog_width(ui,520.);
            ui.heading("Review bot request");
            if let Some(why)=&review.why{ui.colored_label(theme::palette(ctx).destructive,why);}
            if busy || review.reading.is_some(){ui.spinner();}
            let pending=review.ready.as_ref().is_some_and(|(_,detail)|detail.gate.status=="pending");
            if let Some((reviewed,detail))=&review.ready {
                let bot=&reviewed.target;
                controls::dialog_body(ui,155.,|ui|{
                    ui.strong(hidden::reveal(&format!("{} · {:?}",bot.name,bot.provider)));
                    ui.monospace(hidden::reveal(&bot.cwd.display().to_string()));
                    ui.label(if bot.asks {"The agent asks before using tools that require approval."}else{"The agent uses its own permissions."});
                    for tool in &reviewed.tools {
                        let (source, variables) = match &tool.server {
                            Server::Url{url,headers}=>(url.clone(),headers),
                            Server::Command{command,args,env}=>(format!("{command} {args:?}"),env),
                        };
                        ui.monospace(hidden::reveal(&format!("{} · {source}",tool.name)));
                        for item in variables {
                            ui.label(hidden::reveal(&format!("{} from {}",item.key,item.variable)));
                        }
                    }
                    for skill in &reviewed.skills {
                        ui.label(hidden::reveal(&format!("Skill · {skill}")));
                    }
                    for dir in &reviewed.folders {
                        ui.monospace(hidden::reveal(&format!("Skills · {}",dir.display())));
                    }
                    ui.label(hidden::reveal(&detail.gate.question));
                    if pending {
                        ui.weak("Choose one saved task. The bot’s current memory, role and tools apply.");
                    }else{ui.weak(format!("Request status: {}",detail.gate.status));}
                    for (name,prompt) in &detail.saved_prompts {
                        ui.separator();
                        if ui.add_enabled(pending,egui::RadioButton::new(review.selected.as_ref()==Some(name),hidden::reveal(name))).clicked(){
                            review.selected=Some(name.clone());
                        }
                        ui.monospace(hidden::reveal(prompt));
                    }
                });
            }
            ui.horizontal_wrapped(|ui|{
                close=controls::ghost_button(ui,!busy,"Close").clicked();
                if pending && controls::ghost_button(ui,!busy,"Reject request").clicked(){decision=Some(None);}
                if pending && controls::primary_button(ui,!busy && review.selected.is_some(),"Approve and run once").clicked(){decision=Some(review.selected.clone());}
            });
        });
        if !busy && (close || modal.should_close()) {
            return;
        }
        if let Some(choice) = decision
            && let Some((bot, detail)) = review.ready.take()
        {
            let sessions = self.sessions.clone();
            review.acting = Some(Job::start(ctx, move || {
                let request = detail.gate.id.parse().map_err(std::io::Error::other)?;
                let program = ruca_workspace::program::path()?;
                sessions.chats()?.resolve_reviewed_gate(
                    bot.target.id,
                    request,
                    choice.as_deref(),
                    &program,
                    Some((&bot, &detail)),
                )?;
                Ok(())
            }));
        }
        self.bot_request = Some(review);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;
    #[test]
    fn a_link_opens_a_question_and_escape_never_grants_it() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let mut h = crate::tests::window(root.path())?;
        h.state_mut().settings.bots.enabled = true;
        let chats = h.state().sessions.chats()?;
        let role = ruca_sessions::chat::bots::Role {
            name: "Reader".into(),
            purpose: "Read docs".into(),
            watches: None,
            does: None,
            reports: None,
        };
        let bot = chats.register_bot(
            h.state().workspace.as_ref().unwrap(),
            ruca_sessions::chat::Provider::Claude,
            role,
        )?;
        chats.save_prompt(bot, "review", "Check the guide")?;
        let id = Uuid::new_v4();
        let options = vec!["review".to_owned()];
        chats.create_gate(bot, id, None, "Review?", &options, None)?;
        let ctx = h.ctx.clone();
        h.state_mut().review_bot_request(&ctx, bot, id);
        crate::job::calm::settle(&mut h);
        h.get_by_label("Check the guide");
        let (seen, detail) = h
            .state()
            .bot_request
            .as_ref()
            .unwrap()
            .ready
            .as_ref()
            .unwrap();
        let tool = ruca_sessions::chat::bots::own_tools::Tool {
            name: "changed".into(),
            server: Server::Command {
                command: "other-tool".into(),
                args: vec![],
                env: vec![],
            },
        };
        chats.save_bot_tool(bot, None, &tool)?;
        let result = chats.resolve_reviewed_gate(
            bot,
            id,
            Some("review"),
            &root.path().join("unused"),
            Some((seen, detail)),
        );
        assert!(result.err().unwrap().to_string().contains("changed"));
        h.key_press(egui::Key::Escape);
        h.run_steps(4);
        assert!(h.state().bot_request.is_none());
        assert_eq!(chats.gate(bot, id)?.gate.status, "pending");
        Ok(())
    }
}
