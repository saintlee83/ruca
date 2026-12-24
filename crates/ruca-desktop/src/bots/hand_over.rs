//! Hand to bot…: gives a workspace to a bot, in a new chat of that bot. Unlike Orca, the
//! workspace stays where it is, and agents already in it are not told.
use super::{Bot, Desktop, Uuid, Visit, catalog::Listed, controls, egui, theme};
use crate::job::Job;
use egui::RichText;
use ruca_sessions::chat::{Chats, Provider};
use std::{collections::HashMap, io, path::PathBuf, sync::Arc};

const GOAL_LIMIT: usize = 4000;

/// Sends the first message of a chat, which starts the bot's agent.
type Send = Arc<dyn Fn(&Chats, Uuid, &str) -> io::Result<u64> + std::marker::Send + Sync>;

pub(super) struct HandOver {
    path: PathBuf,
    name: String,
    goal: String,
    picked: Option<Uuid>,
    /// Each tried bot's request for a chat, kept so that trying again never starts two.
    requests: HashMap<Uuid, Uuid>,
    job: Option<(Bot, Job<Uuid>)>,
    error: Option<String>,
    send: Send,
}

/// What the bot is told, after Orca's own words.
fn message(path: &str, name: &str, goal: &str) -> io::Result<String> {
    if path.chars().any(char::is_control) {
        return Err(io::Error::other(
            "This workspace’s folder name cannot be passed on to a bot.",
        ));
    }
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let lead = format!(
        "[Your owner handed you the workspace {name}. Its path is {path}; use full paths under it when pointing at its files (relative paths resolve against your home folder).]"
    );
    let goal = goal.trim();
    Ok(if goal.is_empty() {
        format!(
            "{lead}\n\nYour owner gave no goal for it yet. Run no commands. Reply with exactly this one line and nothing else, then wait: \"I've taken over {name}. What should I do with it?\""
        )
    } else {
        format!(
            "{lead}\n\nRead its commits and changes to see where things stand. Then tell your owner in a few lines where things stand, and start on what they asked.\n\nYour owner's words:\n{goal}"
        )
    })
}

/// Opens the chat of `request` and sends the message once. A second try with the same request
/// finds the message already there and leaves it alone.
fn deliver(
    chats: &Chats,
    bot: &Bot,
    request: Uuid,
    message: &str,
    permission: Option<&str>,
    send: &Send,
) -> io::Result<Uuid> {
    let current = chats.bot(bot.id)?;
    if current.cwd != bot.cwd {
        return Err(io::Error::other("This bot’s folder has moved."));
    }
    // Named, as an unnamed blank chat can be given to another request before this one sends.
    let chat = chats.open_bot_thread(bot.id, &format!("Hand-over {request}"))?;
    if !chats.history(chat, None, 1)?.is_empty() {
        return Ok(chat);
    }
    let provider = chats.info(chat)?.provider;
    if provider != Provider::OpenCode
        && let Some(mode) = current.settings.permission.as_deref().or(permission)
        && ruca_sessions::chat::options::permissions(provider).contains(&mode)
    {
        chats.set_permission(chat, Some(mode))?;
    }
    send(chats, chat, message)?;
    Ok(chat)
}

impl HandOver {
    fn new(path: PathBuf, name: String, send: Send) -> Self {
        Self {
            path,
            name,
            goal: String::new(),
            picked: None,
            requests: HashMap::new(),
            job: None,
            error: None,
            send,
        }
    }

    /// The dialog; the bot picked when Hand over is clicked, and whether to close.
    fn show(&mut self, ctx: &egui::Context, bots: &[&Listed]) -> (Option<Bot>, bool) {
        let p = theme::palette(ctx);
        let busy = self.job.is_some();
        let mut chosen = None;
        let modal = egui::Modal::new(egui::Id::new("hand-to-bot"))
            .frame(controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width((ctx.screen_rect().width() - 68.).clamp(286., 420.));
                let title = format!("Hand {} to a bot", self.name);
                ui.label(RichText::new(title).size(16.).strong());
                ui.weak("The bot works on it from a new chat in the bot’s own folder. Agents already open here keep running on their own.");
                ui.add_space(4.);
                if bots.is_empty() {
                    ui.label("There are no bots yet. Create one under Bots first.");
                }
                egui::ScrollArea::vertical()
                    .id_salt("hand-to-bot-list")
                    .max_height((ctx.screen_rect().height() - 320.).clamp(90., 280.))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        for row in bots {
                            let on = self.picked == Some(row.bot.id);
                            let name = &row.bot.role.name;
                            let pick = ui
                                .add_enabled(!busy, egui::RadioButton::new(on, name))
                                .on_hover_text(&row.bot.role.purpose);
                            if pick.clicked() {
                                self.picked = Some(row.bot.id);
                            }
                            ui.indent(row.bot.id, |ui| {
                                let detail = RichText::new(row.description()).weak().size(12.);
                                ui.add(egui::Label::new(detail).truncate());
                            });
                        }
                    });
                let caption = "What should it do with this? (optional)";
                let caption = ui.label(RichText::new(caption).weak().size(12.5));
                ui.add_enabled(
                    !busy,
                    egui::TextEdit::singleline(&mut self.goal)
                        .hint_text("e.g. get it merged by Friday")
                        .char_limit(GOAL_LIMIT)
                        .desired_width(f32::INFINITY),
                )
                .labelled_by(caption.id);
                if let Some(error) = &self.error {
                    ui.colored_label(p.destructive, error);
                }
                ui.add_space(7.);
                ui.horizontal(|ui| {
                    let bot = bots.iter().find(|row| Some(row.bot.id) == self.picked);
                    let label = if busy { "Handing over…" } else { "Hand over" };
                    if controls::primary_button(ui, !busy && bot.is_some(), label).clicked() {
                        chosen = bot.map(|row| row.bot.clone());
                    }
                    if controls::ghost_button(ui, !busy, "Cancel").clicked() {
                        ui.close();
                    }
                });
            });
        (chosen, !busy && modal.should_close())
    }
}

impl Desktop {
    pub(crate) fn open_hand_over(&mut self, path: PathBuf, name: String) {
        #[cfg(not(test))]
        let send: Send =
            Arc::new(|chats, chat, text| chats.send(chat, text, &std::env::current_exe()?));
        #[cfg(test)]
        let send: Send = Arc::new(|_, _, _| Err(io::Error::other("a test sends nothing")));
        self.bot_list.hand_over = Some(HandOver::new(path, name, send));
    }

    pub(super) fn hand_over_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.bot_list.hand_over.take() else {
            return;
        };
        if let Some((bot, job)) = &dialog.job
            && let Some(result) = job.poll()
        {
            match result {
                Ok(chat) => {
                    let title = format!("{} Chat", bot.role.name);
                    let visit = Visit::recorded(bot.id, bot.cwd.clone(), chat, title);
                    self.bot_list.invalidate();
                    self.request_bot(visit);
                    return;
                }
                Err(error) => {
                    dialog.error = Some(error.to_string());
                    dialog.job = None;
                }
            }
        }
        let bots: Vec<_> = self.bot_list.visible(&self.settings).collect();
        let (chosen, close) = dialog.show(ctx, &bots);
        if close {
            return;
        }
        if let Some(bot) = chosen {
            dialog.error = None;
            // Its chat opens afterwards, so its folder has to be one Ruca can show.
            let ready = self.bot_owner(&bot.cwd).and_then(|_| {
                let path = dialog.path.to_str().unwrap_or("\0");
                message(path, &dialog.name, &dialog.goal)
            });
            match ready {
                Ok(message) => {
                    let request = *dialog.requests.entry(bot.id).or_insert_with(Uuid::new_v4);
                    let (sessions, send) = (self.sessions.clone(), dialog.send.clone());
                    let permission = self.settings.bots.permission.mode();
                    let to = bot.clone();
                    let job = Job::start(ctx, move || {
                        let chats = sessions.chats()?;
                        deliver(&chats, &to, request, &message, permission, &send)
                    });
                    dialog.job = Some((bot, job));
                }
                Err(error) => dialog.error = Some(error.to_string()),
            }
        }
        self.bot_list.hand_over = Some(dialog);
    }
}

#[cfg(test)]
mod tests;
