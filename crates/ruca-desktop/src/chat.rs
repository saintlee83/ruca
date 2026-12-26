use crate::controls;
use crate::icons::{self, Icon};
use crate::job::Job;
use crate::theme;
use eframe::egui::{self, Align, Frame, Layout, Margin, RichText};
use ruca_sessions::{
    Store, TerminalChat, Uuid,
    chat::{
        Chats, Conversation, Provider, Turn,
        bots::Bot,
        context_usage::ContextUsage,
        options::{permissions, takes_model},
        queued::Queued,
        retries::Retry,
        steps,
    },
};
use std::{
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(crate) mod appearance;
mod asks;
pub(crate) mod attach;
mod automation_runs;
mod background;
pub(crate) use background::Queues;
pub(crate) mod behavior;
pub(crate) mod bot_cards;
pub(crate) mod cli;
mod commands;
mod composer;
mod context_usage;
mod continuation;
mod creation;
pub(crate) mod details;
pub(crate) mod documents;
pub(crate) mod drafts;
mod edit_cards;
mod files;
mod find;
mod fork;
mod github_links;
pub(crate) mod hidden;
mod looks;
mod mcp_tray;
pub(crate) mod mentions;
mod message;
pub(crate) use message::{
    FileAction, links::external as web_link, links::resolve_from as file_link_from, open_link,
};
pub(crate) mod claude_choice;
pub(crate) mod model_choice;
pub(crate) mod model_lists;
pub(crate) mod naming;
mod notices;
mod outputs;
mod pictures;
pub(crate) use pictures::pasted_picture;
#[cfg(target_os = "macos")]
pub(crate) use pictures::picked_picture;
mod plan;
mod queue;
mod reply;
pub(crate) mod rewind;
pub(crate) mod room;
mod sending;
pub(crate) mod shell_variables;
mod side;
mod steers;
mod steps_whole;
pub(crate) mod stopped;
mod subagents;
mod tabs;
mod timing;
mod transcript;
mod usage_limit;
mod walk;
use ruca_sessions::chat::{
    mentions::{shown as as_shown, split as split_mentions},
    reply::Quote,
};

/// `--chat-content-max-width`.
const CONTENT_WIDTH: f32 = 736.0;
const HISTORY_PAGE: u16 = 25;

/// The chat providers whose program is among the installed agents, by agent id.
fn available(installed: &[&str]) -> Vec<Provider> {
    let has = |id: &str| installed.contains(&id);
    [
        (Provider::Codex, has("codex")),
        (Provider::Claude, has("claude")),
        (Provider::Gemini, has("gemini")),
        (Provider::OpenCode, has("opencode") || has("opencode2")),
        (Provider::Copilot, has("copilot")),
    ]
    .into_iter()
    .filter_map(|(provider, found)| found.then_some(provider))
    .collect()
}

/// The chat provider an agent is held with, for those the chat can run.
pub(crate) fn provider_of(agent: &str) -> Option<Provider> {
    match agent {
        "claude" => Some(Provider::Claude),
        "codex" => Some(Provider::Codex),
        "gemini" => Some(Provider::Gemini),
        "opencode" | "opencode2" => Some(Provider::OpenCode),
        "copilot" => Some(Provider::Copilot),
        _ => None,
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Workspace<'a> {
    /// Only the selected surface may claim an unowned keyboard command.
    pub active: bool,
    pub drafts: Option<drafts::Host<'a>>,
    /// Whether a reply lists the files its turn changed.
    pub changed_files: bool,
    pub behavior: behavior::Behavior,
    pub cwd: &'a Path,
    pub files: Option<crate::terminal::LinkWorkspace<'a>>,
    /// The bots' pictures, for the greeting in a bot's empty chat.
    pub pictures: Option<&'a std::cell::RefCell<crate::bots::Pictures>>,
    /// The agents and chats a message can mention.
    pub peers: &'a [mentions::Peer],
}

struct Pending {
    conversation: Option<Uuid>,
    /// The draft that is sent, unless it is a message from the queue.
    typed: Option<String>,
    reply: Option<Uuid>,
    request: Job<Uuid>,
}

pub(super) struct Chat {
    /// The providers a new conversation can be held with, read when the pane first shows.
    pub(crate) providers: Option<Vec<Provider>>,
    provider: Provider,
    current: Option<Uuid>,
    bot: Option<Uuid>,
    bots: Vec<Bot>,
    list: Vec<Conversation>,
    turns: Vec<Turn>,
    /// The prompts written while a turn ran, oldest first: each is sent when its turn comes.
    queued: Vec<Queued>,
    queue_state: queue::State,
    /// A queued prompt could not be sent, so the rest wait for the user.
    stalled: bool,
    /// A link brought the chat on screen, so what is queued waits for the user's word.
    held: bool,
    prompt: String,
    pending: Option<Pending>,
    made: creation::Made,
    stopping: Option<(Uuid, Job<()>)>,
    /// The conversation whose message was just sent, for the window to name, and whether it was
    /// the user's from the composer or a new workspace rather than one that waited in the queue.
    sent: Option<(Uuid, bool)>,
    creation_queue: Vec<String>,
    continuation: continuation::Continuation,
    limit: usage_limit::Limit,
    commands: commands::State,
    /// `/resume` asked for the session history, with what to search it for.
    pub(crate) history: Option<String>,
    replies: reply::Replies,
    rewind: rewind::State,
    /// Only a live reply selection enables the composer on an older page.
    /// Check the latest turn separately before deciding to queue or send.
    older_active: Option<bool>,
    /// When the store was last looked at. None asks for a read on the next frame.
    updated: Option<Instant>,
    /// What the chats stood at, and the canonical workspace, before what is shown was read.
    seen: Option<(ruca_sessions::chat::kept::Stand, PathBuf)>,
    #[cfg(test)]
    reads: usize,
    loaded: bool,
    /// The workspace whose canonical directory matched the current chat list.
    loaded_workspace: Option<PathBuf>,
    /// The same as the agent tells it, also when the workspace was opened through a link.
    folder: PathBuf,
    before: Option<u64>,
    transcript: transcript::Transcript,
    walk: walk::Walk,
    appearance: Option<appearance::Resolved>,
    error: Option<String>,
    /// Why a send failed, until its conversation is on screen.
    failed: std::collections::HashMap<Option<Uuid>, String>,
    markdown: egui_commonmark::CommonMarkCache,
    pub(crate) file_action: Option<FileAction>,
    automation_runs: automation_runs::AutomationRuns,
    bot_cards: bot_cards::BotCards,
    asks: asks::Asks,
    /// The bot whose chat this is.
    owner: Option<Uuid>,
    /// The finished turns whose steps are unfolded.
    unfolded: std::collections::HashSet<u64>,
    edit_cards: edit_cards::EditCards,
    outputs: outputs::Outputs,
    /// What the agent of a running turn waits for before it asks its model again.
    retry: Option<(Uuid, Retry)>,
    subagents: subagents::Folds,
    /// The model the conversation runs on; none is the agent's own default.
    model: Option<String>,
    reasoning: model_choice::Reasoning,
    pictures: pictures::Pictures,
    documents: documents::Documents,
    /// What the agent may do without asking; none leaves it to the agent's settings.
    permission: Option<String>,
    /// A new conversation follows Permissions for new chats until a mode is picked for it.
    default_permission: bool,
    behavior: behavior::Behavior,
    /// Orca's transcript: the long prompts unfolded, Jump to latest asked, and the turn
    /// Scroll to top goes to.
    long_prompts: std::collections::HashSet<(u64, usize)>,
    jump_latest: bool,
    scroll_target: Option<u64>,
    find: find::Find,
    /// The Your messages rail and its filter.
    rail: bool,
    rail_filter: String,
    /// In a tab of its own: the conversation stays the one it opened with.
    pinned: bool,
    /// The conversation asked to open in a tab of its own, with its title.
    open_tab: Option<tabs::Open>,
    fork: fork::State,
    side: side::State,
    /// The new tab gets the keyboard as its launch menu closes.
    focus_composer: bool,
    /// A tab handoff is valid only for this paint. A pending send can
    /// finish before layout, or the composer can still be unavailable.
    activation_pass: Option<u64>,
    /// Keep this pane's selection, undo and focus independent of the split
    /// that currently hosts it. Two panes can display the same conversation.
    composer_scope: egui::Id,
    /// The currently editable input, for returning focus after a tab rename.
    pub(crate) composer_input: Option<egui::Id>,
    /// The composer: a failure's Details shown, the queued message being edited, the
    /// whether the options changed since the last
    /// message, and each conversation's draft.
    error_details: bool,
    editing: Option<reply::Edit>,
    restarts: bool,
    // A parked composer retains its own recovery revision and provenance.
    drafts: std::collections::HashMap<Option<Uuid>, (String, drafts::Slot)>,
    recovery: drafts::Slot,
    /// The conversation's goal, and whether the next message is sent as it.
    goal: Option<String>,
    goal_mode: bool,
    plan: plan::Plan,
    mcp: mcp_tray::Tray,
    /// The @ picker: whether a mention is being written, the file chosen in its list, and
    /// the workspace's files as Git lists them.
    mentioning: bool,
    dismissed_picker: Option<String>,
    mention_at: usize,
    files: Option<FileList>,
    mentions: mentions::Mentions,
    /// What the model picker is searched for.
    model_query: String,
    /// The skills the / picker offers, as last found for a workspace.
    skill_names: Option<(Instant, PathBuf, Vec<String>)>,
    skill_scan: Option<(PathBuf, Job<Vec<String>>)>,
    /// The provider's id for the conversation, and the CLI asked to resume it.
    thread: Option<String>,
    /// How full its context window is, while that is known.
    context: Option<ContextUsage>,
    pub(crate) continue_cli: Option<TerminalChat>,
    /// Orca's hidden-character warning: what was taken out of text added to the draft, and
    /// whether the draft has held text since, until dismissed or that draft empties.
    hidden: Option<(hidden::Removal, bool)>,
}

impl Chat {
    /// Text added to the composer, waiting to be sent.
    pub(crate) fn add_to_composer(&mut self, text: &str) {
        let text = self.strip_added(text, None, None);
        if !self.prompt.trim().is_empty() {
            self.prompt.push_str("\n\n");
        }
        self.prompt.push_str(&text);
        if !text.is_empty() {
            self.recovery.injected();
        }
    }

    /// The images the composer holds, and the most it takes.
    #[cfg(target_os = "macos")]
    pub(crate) fn pictures_held(&self) -> (usize, usize) {
        (self.pictures.count(), pictures::MAX)
    }

    /// Images for the composer, waiting to be sent.
    #[cfg(target_os = "macos")]
    pub(crate) fn add_pictures(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        self.attach_paths(ctx, None, paths);
    }

    /// Text from outside the composer without its hidden characters, the composer then saying
    /// what went. `before` and `after` are the draft's characters either side of it.
    fn strip_added(&mut self, text: &str, before: Option<char>, after: Option<char>) -> String {
        let (kept, removed) = hidden::strip(text, before, after);
        self.note_removed(removed);
        kept
    }

    /// Puts the attached pastes back into the draft, after what is typed.
    fn return_pasted(&mut self) {
        for text in self.documents.take_pasted() {
            self.add_to_composer(&text);
        }
    }

    fn note_removed(&mut self, removed: Option<hidden::Removal>) {
        match (&mut self.hidden, removed) {
            (Some((shown, _)), Some(removed)) => shown.add(removed),
            (None, Some(removed)) => self.hidden = Some((removed, !self.prompt.is_empty())),
            (_, None) => {}
        }
    }

    /// What the composer holds.
    #[cfg(test)]
    pub(crate) fn composer(&self) -> &str {
        &self.prompt
    }

    pub(crate) fn submitting(&self) -> bool {
        self.pending.is_some()
            || self.continuation.waiting()
            || self.limit.waiting()
            || self.commands.clearing()
            || self.rewind.waiting()
    }

    /// Keeps the queued messages until the user sends them.
    pub(crate) fn hold_queue(&mut self) {
        self.held = true;
    }

    #[cfg(test)]
    pub(crate) fn queue_held(&self) -> bool {
        self.held
    }

    pub(crate) fn focus_after_resume(&mut self) {
        self.focus_composer = true;
    }

    pub(crate) fn focus_on_activation(&mut self, ctx: &egui::Context) {
        self.activation_pass = Some(ctx.cumulative_pass_nr());
    }

    /// The automation a run's row asked to show.
    pub(crate) fn take_automation(&mut self) -> Option<Uuid> {
        self.automation_runs.open.take()
    }

    /// What a bot's row asked to show.
    pub(crate) fn take_bot_card(&mut self) -> Option<bot_cards::Target> {
        self.bot_cards.open.take()
    }

    /// Whether the newest turn it shows is still being answered.
    pub(crate) fn answering(&self) -> bool {
        self.turns.last().is_some_and(is_active)
    }

    /// The conversation shown, none for a new one.
    pub(crate) fn conversation(&self) -> Option<Uuid> {
        self.current
    }

    /// Orca's agent opened as a chat: a new conversation with `provider`, on the defaults.
    pub(crate) fn start_new(&mut self, provider: Provider) {
        self.start_with(provider, None, None, String::new());
        self.default_permission = true;
    }

    /// A new conversation with a bot: its home chat, the first message going to the bot.
    pub(crate) fn start_with_bot(&mut self, bot: Uuid) {
        if self.pending.is_some() {
            return;
        }
        self.find = Default::default();
        let previous = self.current.take();
        if previous.is_none() {
            self.pictures.renew_blank();
        }
        self.switch_draft(previous);
        self.before = None;
        self.turns.clear();
        self.updated = None;
        self.bot = Some(bot);
        self.made = Default::default();
        self.model = None;
        self.reasoning = Default::default();
        // A first read would otherwise open the newest conversation instead.
        self.loaded = true;
    }

    /// A new conversation with `provider`, the model and permission mode chosen, and a
    /// prompt waiting in the composer to be sent.
    pub(crate) fn start_with(
        &mut self,
        provider: Provider,
        model: Option<String>,
        permission: Option<String>,
        prompt: String,
    ) {
        if self.pending.is_some() {
            return;
        }
        self.find = Default::default();
        self.provider = provider;
        self.reasoning = model_choice::Reasoning::explicit(model.is_some());
        self.bot = None;
        self.made = Default::default();
        let previous = self.current.take();
        if previous.is_none() {
            self.pictures.renew_blank();
        }
        self.switch_draft(previous);
        // A first read would otherwise open the newest conversation instead.
        self.loaded = true;
        self.model = model;
        self.permission = permission;
        self.default_permission = false;
        if !prompt.is_empty() {
            self.prompt = prompt;
            self.recovery.injected();
        }
        self.stalled = false;
        self.held = false;
        self.before = None;
        self.updated = None;
        self.turns.clear();
        self.error = None;
    }
}

impl Chat {
    /// One conversation, in a tab of its own.
    pub(crate) fn of(id: Uuid) -> Self {
        Self {
            current: Some(id),
            pinned: true,
            loaded: true,
            ..Self::default()
        }
    }

    /// The workspace's files for the @ picker, read off the window's thread.
    fn files(&mut self, cwd: &Path, ctx: &egui::Context) -> &[String] {
        if self.files.as_ref().is_none_or(|(root, _, _)| root != cwd) {
            let root = cwd.to_owned();
            let job = Job::start(ctx, move || {
                let out = crate::explorer::sparse::command(&root)
                    .args([
                        "ls-files",
                        "-z",
                        "--cached",
                        "--others",
                        "--exclude-standard",
                    ])
                    .output()?;
                let names = out.stdout.split(|byte| *byte == 0);
                let names = names.filter_map(|name| std::str::from_utf8(name).ok());
                // A name can hold a line break or hidden text, and it goes into the prompt.
                let shown = names.filter(|name| {
                    !name.is_empty()
                        && !name.contains(char::is_control)
                        && hidden::strip(name, None, None).1.is_none()
                });
                Ok(shown.take(50_000).map(str::to_owned).collect())
            });
            self.files = Some((cwd.to_owned(), Some(job), vec![]));
        }
        let Some((_, job, list)) = self.files.as_mut() else {
            return &[];
        };
        if let Some(result) = job.as_ref().and_then(Job::poll) {
            *list = result.unwrap_or_default();
            *job = None;
        }
        list
    }

    /// The names of the skills found for the workspace, read again every so often off the
    /// window's thread.
    fn skills(&mut self, cwd: &Path, ctx: &egui::Context) -> &[String] {
        if let Some((place, job)) = &self.skill_scan
            && let Some(found) = job.poll()
        {
            let names = found.unwrap_or_default();
            self.skill_names = Some((Instant::now(), place.clone(), names));
            self.skill_scan = None;
        }
        let fresh = self
            .skill_names
            .as_ref()
            .is_some_and(|(at, place, _)| place == cwd && at.elapsed() < Duration::from_secs(10));
        let scanning = self.skill_scan.as_ref();
        if !fresh && scanning.is_none_or(|(place, _)| place != cwd) {
            let place = cwd.to_owned();
            let job = Job::start(ctx, move || {
                let home = crate::skills::home();
                let found = crate::skills::discover(home.as_deref(), Some(&place));
                let mut names: Vec<String> = found.skills.into_iter().map(|s| s.name).collect();
                names.dedup();
                Ok(names)
            });
            self.skill_scan = Some((cwd.to_owned(), job));
        }
        self.skill_names
            .as_ref()
            .filter(|(_, place, _)| place == cwd)
            .map_or(&[], |(.., names)| names)
    }

    /// The conversation's title, once the store has given it.
    pub(crate) fn title(&self) -> Option<String> {
        let shown = self.list.iter().find(|c| Some(c.id) == self.current)?;
        let title = shown.title.as_deref()?;
        Some(title.split_whitespace().collect::<Vec<_>>().join(" "))
    }
}

impl Default for Chat {
    fn default() -> Self {
        Self {
            providers: None,
            provider: Provider::Codex,
            current: None,
            bot: None,
            bots: vec![],
            list: vec![],
            turns: vec![],
            queued: vec![],
            queue_state: Default::default(),
            stalled: false,
            held: false,
            prompt: String::new(),
            pending: None,
            made: Default::default(),
            stopping: None,
            sent: None,
            creation_queue: Vec::new(),
            continuation: Default::default(),
            limit: Default::default(),
            commands: Default::default(),
            history: None,
            replies: Default::default(),
            rewind: Default::default(),
            older_active: None,
            updated: None,
            seen: None,
            #[cfg(test)]
            reads: 0,
            loaded: false,
            loaded_workspace: None,
            folder: PathBuf::new(),
            before: None,
            transcript: Default::default(),
            walk: Default::default(),
            appearance: None,
            error: None,
            failed: Default::default(),
            markdown: Default::default(),
            file_action: None,
            automation_runs: Default::default(),
            bot_cards: Default::default(),
            asks: Default::default(),
            owner: None,
            unfolded: Default::default(),
            edit_cards: Default::default(),
            outputs: Default::default(),
            retry: None,
            subagents: Default::default(),
            model: None,
            reasoning: Default::default(),
            // A new conversation starts in Full access, Orca's default.
            permission: None,
            default_permission: true,
            behavior: Default::default(),
            long_prompts: Default::default(),
            jump_latest: false,
            scroll_target: None,
            find: Default::default(),
            rail: false,
            rail_filter: String::new(),
            pictures: Default::default(),
            documents: Default::default(),
            pinned: false,
            open_tab: None,
            fork: Default::default(),
            side: Default::default(),
            focus_composer: false,
            activation_pass: None,
            composer_scope: egui::Id::new(Uuid::new_v4()),
            composer_input: None,
            error_details: false,
            editing: None,
            restarts: false,
            drafts: Default::default(),
            recovery: Default::default(),
            goal: None,
            goal_mode: false,
            plan: Default::default(),
            mcp: Default::default(),
            mentioning: false,
            dismissed_picker: None,
            mention_at: 0,
            files: None,
            mentions: Default::default(),
            model_query: String::new(),
            skill_names: None,
            skill_scan: None,
            thread: None,
            context: None,
            continue_cli: None,
            hidden: None,
        }
    }
}
impl Chat {
    pub(super) fn open_find(&mut self) {
        self.find.open();
    }

    /// Shows conversation `id` on the pane's next frame.
    pub(super) fn open(&mut self, id: Uuid) {
        self.find = Default::default();
        let previous = self.current.replace(id);
        self.switch_draft(previous);
        self.loaded = true;
        self.turns.clear();
        self.before = None;
        self.stalled = false;
        self.held = false;
        self.updated = None;
        self.error = None;
    }

    fn switch_draft(&mut self, previous: Option<Uuid>) {
        self.transcript.reset();
        if previous == self.current {
            return;
        }
        let draft = std::mem::take(&mut self.prompt);
        let slot = std::mem::take(&mut self.recovery);
        if !draft.trim().is_empty() {
            self.drafts.insert(previous, (draft, slot));
        }
        (self.prompt, self.recovery) = self.drafts.remove(&self.current).unwrap_or_default();
        self.pictures.switch(previous, self.current);
        self.documents.switch(previous, self.current);
        self.replies.leave();
        self.dismissed_picker = None;
        self.older_active = None;
        self.queued.clear();
        self.queue_state = Default::default();
        self.editing = None;
        self.hidden = None;
        self.context = None;
        self.bot_cards = Default::default();
        self.asks.switch(previous, self.current);
        self.outputs = Default::default();
        self.retry = None;
        self.owner = None;
        self.plan.chat = None;
        self.rewind.offered = false;
        self.mcp = Default::default();
    }

    fn pick_reply(&mut self, number: u64, agent: Option<Provider>) {
        let Some(id) = self.current else { return };
        let Some(turn) = self.turns.iter().find(|t| t.number == number) else {
            return;
        };
        let text = if agent.is_some() {
            steers::last_reply(turn).to_owned()
        } else {
            as_shown(&turn.prompt).into_owned()
        };
        let clean = self.strip_added(&text, None, None);
        if let Some(quote) = Quote::from_message(&clean, agent) {
            self.replies.select(id, number, quote);
            if self.before.is_some() {
                self.updated = None;
            }
        } else {
            self.error = Some("This message has no text to quote.".to_owned());
        }
    }

    #[cfg(test)]
    fn load(&mut self, sessions: &Store, cwd: &Path) -> io::Result<()> {
        self.read(&sessions.chats()?, cwd)
    }

    /// What this reads must be a matter of `chats` alone, or else keep `settled` false.
    fn read(&mut self, chats: &Chats, cwd: &Path) -> io::Result<()> {
        #[cfg(test)]
        {
            self.reads += 1;
        }
        self.older_active = None;
        self.loaded_workspace = None;
        let path = cwd.canonicalize()?;
        if !self.pinned || self.current.is_some() {
            self.list = chats.list_in(&path)?;
        }
        self.bots = chats
            .bots()?
            .into_iter()
            .filter(|b| b.cwd == path && crate::bots::user_bot(b))
            .collect();
        if !self.loaded {
            self.current = self.list.first().map(|c| c.id);
            self.loaded = true;
        }
        if let Some(id) = self.current {
            // Read before the turns: a message read by then stands in its turn as well.
            let steers = chats.steers(id)?;
            let fresh = chats.history(id, self.before, HISTORY_PAGE + 1)?;
            let recent = if self.before.is_some() {
                Some(chats.history(id, None, HISTORY_PAGE)?)
            } else {
                None
            };
            let latest = recent.as_deref().unwrap_or(&fresh);
            self.find.refresh(chats, id, latest.last())?;
            let active = latest.last().filter(|t| is_active(t)).map(|t| t.session);
            self.older_active = Some(active.is_some());
            self.transcript.observe(id, latest);
            self.transcript
                .refresh(id, self.before, &mut self.turns, fresh);
            let shown = self.turns.first().zip(self.turns.last());
            let shown = shown.map(|(first, last)| first.number..=last.number);
            self.automation_runs.runs = match &shown {
                Some(shown) => chats.chat_runs(id, shown.clone())?,
                None => Vec::new(),
            };
            let asked = self.asks.set(chats.asks(id, shown.clone())?);
            if self.bot_cards.set(chats.bot_record(id, shown)?) || asked {
                self.transcript.reflow();
            }
            self.owner = chats.bot_of_chat(id)?;
            self.queued = self.queue_state.update(chats.queue_review(id)?, active);
            self.queue_state.upcoming = chats.queue_upcoming(id, self.behavior.since)?;
            self.queue_state.steers = steers;
            self.queue_state.steerable = chats.steerable(id)?.filter(|t| Some(t.session) == active);
            self.queue_state.interruptible = chats
                .interruptible(id)?
                .filter(|turn| Some(*turn) == active);
            self.retry = match active {
                Some(turn) => chats.turn_retry(turn)?.map(|retry| (turn, retry)),
                None => None,
            };
            let stops = chats.subagent_stops(id)?;
            if self.subagents.stops != stops {
                self.subagents.stops = stops;
                self.transcript.reflow();
            }
            self.pictures.check_open_attachment(chats, id);
        } else {
            self.turns.clear();
            self.asks.set(vec![]);
            self.owner = None;
            self.queued.clear();
            self.queue_state = Default::default();
            self.transcript.reset();
        }
        if let Some(id) = self.current {
            let options = chats.options(id, None, None)?;
            self.model = options.model;
            self.reasoning = model_choice::Reasoning {
                effort: options.reasoning_effort,
                fast: options.fast,
                explicit: false,
            };
            self.permission = options.permission;
            self.goal = options.goal;
            self.plan.chat = chats.plan_mode(id)?;
            self.thread = chats.thread(id)?;
            self.rewind.offered = chats.rewinds(id)?;
            self.side.refusal = side::reply(chats, id)?.err();
            self.rewind.fork = chats.pending_fork(id)?.is_some();
            self.rewind.undo.offer(chats.rewind_undo(id)?);
            self.fork.from = chats.forked_from(id)?;
            self.context = chats.context_usage(id)?;
            self.limit.shown = chats.usage_limit(id)?;
            if self.mcp.open {
                self.mcp.servers = chats.mcp_servers(id)?;
            }
        } else {
            // A conversation not made yet has no goal, and no thread for its CLI to resume.
            (self.goal, self.thread) = (None, None);
            if self.bot.is_none() && self.provider == Provider::Codex && !self.reasoning.explicit {
                let seed = chats.interactive_codex(None)?;
                self.model = seed.model;
                self.reasoning.effort = seed.effort;
            }
        }
        self.loaded_workspace = Some(cwd.to_owned());
        self.folder = ruca_workspace::simplified_path(&path).to_owned();
        Ok(())
    }

    /// Orca's line across the top of a paused bot's chat.
    fn paused_banner(&mut self, ui: &mut egui::Ui, p: theme::Palette) {
        let frame = Frame::new()
            .fill(p.status_warning.gamma_multiply(0.12))
            .inner_margin(egui::Margin::symmetric(12, 6));
        egui::TopBottomPanel::top(ui.id().with("bot-paused"))
            .frame(frame)
            .show_inside(ui, |ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Resume").clicked() {
                        self.bot_cards.open = self.owner.map(bot_cards::Target::Resume);
                        self.updated = None;
                    }
                    let text = "Paused. Nothing runs for you until you turn it back on.";
                    // As tall as the button, so that both stand on one line.
                    let room = egui::vec2(ui.available_width(), ui.min_rect().height());
                    let line = egui::Layout::left_to_right(egui::Align::Center);
                    ui.allocate_ui_with_layout(room, line, |ui| {
                        let (icon, _) =
                            ui.allocate_exact_size(egui::Vec2::splat(16.), egui::Sense::hover());
                        icons::paint(ui.painter(), icon, Icon::named("Pause"), p.status_warning);
                        ui.add(egui::Label::new(text).wrap());
                    });
                });
            });
    }

    fn outgoing(&self) -> (String, Option<Uuid>) {
        // A reply belongs to a message. A goal or provider command must
        // still reach the agent verbatim and leave the selected reply ready.
        let provider = self
            .list
            .iter()
            .find(|c| Some(c.id) == self.current)
            .map_or(self.provider, |c| c.provider);
        let skills = self
            .skill_names
            .as_ref()
            .map_or(&[][..], |(_, _, names)| names.as_slice());
        if self.goal_mode || reply::command(provider, &self.prompt, skills) {
            (self.prompt.clone(), None)
        } else {
            let pasted = self.documents.has_pasted();
            self.replies.compose(self.current, &self.prompt, pasted)
        }
    }

    pub(crate) fn go_latest(&mut self) {
        self.before = None;
        self.updated = None;
        self.transcript.reset();
        self.jump_latest = true;
    }

    /// Keeps the composer's prompt for after the turn that is running, or puts it into the turn
    /// `steer`. The ID is the message's.
    fn enqueue(&mut self, sessions: &Store, steer: Option<Uuid>) -> io::Result<Uuid> {
        let chat = self
            .current
            .ok_or_else(|| io::Error::other("no conversation is open"))?;
        // Consume the draft and its quote only after the queue has accepted both.
        let (prompt, token) = self.outgoing();
        let chats = sessions.chats()?.attended();
        let mentions = self.mentions.named(self.current, &self.prompt);
        let notes = chats.mention_notes(&chats.info(chat)?.cwd, &mentions)?;
        // As the composer shows it: another window may have changed it since.
        if let Some(plan) = self.plan.chat {
            chats.set_plan_mode(chat, plan)?;
        }
        let queued = chats.queue_add(chat, prompt + &notes)?;
        let id = queued.id;
        // It stays queued if the turn cannot take it any more.
        if !steer.is_some_and(|turn| {
            let steered = chats.steer(chat, queued.id, queued.revision, turn);
            steered.unwrap_or(false)
        }) {
            self.queued.push(queued);
        }
        self.updated = None;
        self.replies.sent(token);
        self.recovery.clear();
        self.prompt.clear();
        self.mentions.keep(self.current, "");
        // An older page is always left: the composer takes no other message there.
        if self.before.is_some() || (self.behavior.scroll_on_send && !self.transcript.follows()) {
            self.go_latest();
        }
        self.stalled = false;
        Ok(id)
    }

    /// Takes the prompt at `index` out of the queue.
    fn unqueue(&mut self, ctx: &egui::Context, sessions: &Store, index: usize) -> io::Result<()> {
        let chat = self
            .current
            .ok_or_else(|| io::Error::other("no conversation is open"))?;
        let queued = self
            .queued
            .get(index)
            .ok_or_else(|| io::Error::other("Queue changed."))?;
        self.stalled = false;
        // The list is read again either way: a prompt already sent is no longer in it.
        self.updated = None;
        sessions
            .chats()?
            .queue_delete(chat, queued.id, queued.revision)?;
        let queued = self.queued.remove(index);
        queue::discard(ctx, sessions, chat, &[queued]);
        Ok(())
    }

    fn attach_paths(
        &mut self,
        ctx: &egui::Context,
        to: Option<documents::Destination<'_>>,
        paths: Vec<PathBuf>,
    ) {
        let taken = attach::paths(ctx, to, paths, &mut self.pictures, &mut self.documents);
        if let Err(e) = taken {
            self.error = Some(e.to_string());
        }
    }

    fn poll_send(&mut self, ctx: &egui::Context) {
        if let Some(result) = self.pending.as_ref().and_then(|p| p.request.poll()) {
            let sent = self.pending.take().unwrap();
            // What was queued while the workspace was made is the user's as well.
            let typed = sent.typed.is_some() || !self.creation_queue.is_empty();
            self.settle_workspace_queue(result.is_ok());
            self.updated = None;
            match result {
                Ok(id) => {
                    self.sent = Some((id, typed));
                    self.made = Default::default();
                    self.replies.sent(sent.reply);
                    if sent.typed.is_some() {
                        self.pictures
                            .sent(sent.conversation, self.current == sent.conversation);
                        self.documents
                            .sent(sent.conversation, self.current == sent.conversation);
                    }
                    if self.current == sent.conversation {
                        if self.current != Some(id) {
                            self.find = Default::default();
                        }
                        self.current = Some(id);
                        if sent.conversation.is_none() {
                            self.plan.new_chat = false;
                        }
                        self.restarts = false;
                        if let Some(typed) = &sent.typed {
                            self.goal_mode = false;
                            self.prompt = unsent(&self.prompt, typed);
                            self.recovery = Default::default();
                            if !self.prompt.is_empty() {
                                self.recovery.injected();
                            }
                            self.mentions.keep(sent.conversation, &self.prompt);
                        }
                        self.error = None;
                        if self.before.is_some()
                            || (sent.typed.is_some()
                                && self.behavior.scroll_on_send
                                && !self.transcript.follows())
                        {
                            self.go_latest();
                        }
                    } else if let Some(typed) = &sent.typed {
                        let (draft, _) = self.drafts.remove(&sent.conversation).unwrap_or_default();
                        let added = unsent(&draft, typed);
                        self.mentions.keep(sent.conversation, &added);
                        if !added.is_empty() {
                            let mut slot = drafts::Slot::default();
                            slot.injected();
                            self.drafts.insert(sent.conversation, (added, slot));
                        }
                    }
                }
                Err(e) => {
                    // A rejected send keeps its draft and its current reply selection.
                    self.send_failed(ctx, sent.conversation, e.to_string());
                }
            }
        }
        // Also of a send that failed while another chat was on screen.
        if let Some(error) = self.failed.remove(&self.current) {
            self.stalled = true;
            self.error = Some(error);
        }
    }

    #[cfg(test)]
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        sessions: &Store,
        cwd: &Path,
        width: &mut String,
        details: Option<&details::Details>,
    ) {
        self.show_styled(
            ui,
            sessions,
            Workspace {
                active: true,
                cwd,
                files: None,
                pictures: None,
                peers: &[],
                drafts: None,
                changed_files: true,
                behavior: Default::default(),
            },
            width,
            &mut appearance::Preferences::default(),
            details,
        );
    }

    pub(super) fn show_styled(
        &mut self,
        ui: &mut egui::Ui,
        sessions: &Store,
        workspace: Workspace<'_>,
        width: &mut String,
        preferences: &mut appearance::Preferences,
        details: Option<&details::Details>,
    ) {
        let cwd = workspace.cwd;
        let pane_height = ui.available_height();
        let style = preferences.resolve(ui.ctx(), width);
        let content_width = style.width;
        if self.appearance.as_ref() != Some(&style) {
            self.find.restyle();
            self.transcript.reflow();
            self.appearance = Some(style.clone());
        }
        self.behavior = workspace.behavior;
        self.poll_send(ui.ctx());
        self.poll_stop(ui.ctx());
        if self.current.is_none() && self.default_permission {
            self.permission = Some(self.behavior.permission.mode().to_owned());
        }
        if let Some(accepted) = self.continuation.poll(self.current) {
            self.updated = None;
            if accepted {
                self.restarts = false;
            }
        }
        if self.limit.poll() {
            self.updated = None;
        }
        self.poll_clear(ui.ctx());
        self.show_rewind(ui.ctx(), sessions);
        self.poll_fork(ui.ctx());
        self.poll_side(ui.ctx(), Duration::ZERO);
        let continuing = self.continuation.waiting()
            || self.limit.waiting()
            || self.commands.clearing()
            || self.rewind.waiting();
        let submitting = continuing || self.pending.is_some();
        if self.transcript.begin(ui, self.current)
            || self
                .loaded_workspace
                .as_ref()
                .is_some_and(|path| path != cwd)
        {
            self.updated = None;
        }
        let look = self.look(ui.ctx(), sessions, cwd);
        let folder = match self.loaded_workspace.as_deref() == Some(cwd) {
            true => self.folder.clone(),
            false => cwd.to_owned(),
        };
        self.subagents
            .refresh(ui.ctx(), sessions, self.current, look);
        // Neither a bot nor a goal takes attachments, nor does a chat that can no longer be
        // written to: a long paste goes back into the draft, unless it is being sent.
        if self.pending.is_none()
            && (self.bot.is_some() || self.goal_mode || self.documents.homeless())
        {
            self.return_pasted();
        }
        let removed = self.documents.removed.take();
        self.note_removed(removed);
        let replying_on_older_page = self.before.is_some() && self.replies.selected(self.current);
        let active = if replying_on_older_page || self.transcript.off_tail() {
            self.older_active.unwrap_or(false)
        } else {
            self.turns.last().is_some_and(is_active)
        };
        let selected = self.list.iter().find(|c| Some(c.id) == self.current);
        let replyable = selected
            .is_some_and(|c| c.imported.is_none() && c.account.as_ref().is_none_or(|a| a.active));
        let assets = selected
            .filter(|chat| chat.imported.is_none() && self.loaded_workspace.as_deref() == Some(cwd))
            .map(|chat| pictures::Scope {
                sessions,
                owner: chat.id,
                // load() already scoped this conversation by canonical cwd.
                // The explorer's Windows path may omit the verbatim prefix.
                files: workspace.files.filter(|files| files.path == cwd),
            });
        let label = |c: &Conversation| {
            let short = &c.id.to_string()[..8];
            match &c.title {
                Some(t) => format!(
                    "{:?} · {} · {short}",
                    c.provider,
                    t.split_whitespace().collect::<Vec<_>>().join(" ")
                ),
                None => format!("{:?} · {short}", c.provider),
            }
        };
        // Read once: looking the programs up walks the whole PATH.
        let providers = self
            .providers
            .get_or_insert_with(|| available(&ruca_terminal::agents::installed_ids()));
        // A new conversation starts with a provider that is there.
        if !providers.contains(&self.provider)
            && let Some(first) = providers.first()
        {
            self.provider = *first;
            if self.current.is_none() {
                self.model = None;
                self.reasoning = Default::default();
                self.updated = None;
            }
        }
        let agent = selected.map_or(self.provider, |c| c.provider);
        let bound = selected.filter(|c| c.account.is_some()).map(|c| c.id);
        let modes = permissions(agent);
        // A mode chosen for another agent falls back to the strictest one.
        if self
            .permission
            .as_deref()
            .is_some_and(|mode| !modes.contains(&mode))
        {
            self.permission = Some("ask".to_owned());
        }
        let supports_images = (self.current.is_none() && self.bot.is_none()) || replyable;
        // The request stays with the specific draft chip. Revalidation
        // also prevents a reused pane from attaching it to a different host.
        let paste_owner =
            (supports_images && self.loaded_workspace.as_deref() == Some(cwd)).then(|| {
                let account = selected
                    .and_then(|c| c.account.as_ref())
                    .map(|a| a.name.as_str());
                self.pictures.paste_scope(cwd, self.current, agent, account)
            });
        self.pictures.keep_pastes(paste_owner);
        let attached = self.recovery.attach(
            workspace
                .drafts
                .filter(|_| paste_owner.is_some() && self.bot.is_none()),
            cwd,
            self.current,
            selected
                .and_then(|c| c.account.as_ref())
                .map(|a| a.name.as_str()),
            &self.prompt,
        );
        // A command and another account start a new draft, which keeps the mode shown.
        if attached
            && self.current.is_none()
            && self.plan.new_chat
            && let Some(draft) = self.recovery.scope()
            && let Err(e) = sessions
                .chats()
                .and_then(|c| c.set_draft_plan_mode(&draft, true))
        {
            self.error = Some(e.to_string());
        }
        let documents =
            paste_owner
                .filter(|_| self.bot.is_none())
                .map(|id| documents::Destination {
                    id,
                    workspace,
                    chat: self.current,
                    identity: selected.map(documents::identity),
                    copies: agent != Provider::Unsupported,
                    sessions,
                });
        let reviewing = self.documents.begin(ui, documents);
        let viewing = reviewing
            || self.pictures.begin(
                ui,
                assets,
                &self.turns,
                replyable && !submitting && self.editing.is_none() && self.before.is_none(),
                documents.map(|_| &mut self.documents),
            );
        let previous = self.current;
        let p = theme::palette(ui.ctx());
        let mut open_tab = None;
        controls::toolbar(ui, p.card, |ui| {
            ui.add_enabled_ui(!submitting, |ui| {
                // An independent draft can choose a provider, but never adopt an older session.
                if !self.pinned || self.current.is_some() {
                    ui.add_enabled_ui(!self.pinned, |ui| {
                        let chooser = egui::ComboBox::from_id_salt("conversation")
                            .selected_text(
                                selected.map_or_else(|| "New conversation".into(), label),
                            )
                            .show_ui(ui, |ui| {
                                for c in &self.list {
                                    ui.selectable_value(&mut self.current, Some(c.id), label(c));
                                }
                            });
                        controls::name(&chooser.response, "Conversation");
                    });
                }
                if self.current.is_none() {
                    let chooser = egui::ComboBox::from_id_salt("chat-provider")
                        .selected_text(
                            self.bots
                                .iter()
                                .find(|b| Some(b.id) == self.bot)
                                .map_or_else(
                                    || format!("{:?}", self.provider),
                                    |b| b.role.name.clone(),
                                ),
                        )
                        .show_ui(ui, |ui| {
                            for provider in self.providers.iter().flatten().copied() {
                                if ui
                                    .selectable_label(
                                        self.bot.is_none() && self.provider == provider,
                                        format!("{provider:?}"),
                                    )
                                    .clicked()
                                {
                                    if self.provider != provider || self.bot.is_some() {
                                        self.model = None;
                                        self.reasoning = Default::default();
                                        self.model_query.clear();
                                        self.updated = None;
                                    }
                                    self.provider = provider;
                                    self.bot = None;
                                }
                            }
                            let show_bots = crate::bots::enabled(ui.ctx());
                            if show_bots && !self.bots.is_empty() {
                                ui.separator();
                            }
                            for b in self.bots.iter().filter(|_| show_bots) {
                                if ui
                                    .selectable_value(&mut self.bot, Some(b.id), &b.role.name)
                                    .on_hover_text(&b.role.purpose)
                                    .changed()
                                {
                                    self.model = None;
                                    self.reasoning = Default::default();
                                }
                            }
                        });
                    controls::name(&chooser.response, "Agent");
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                preferences.gear(ui, width);
                self.pictures.attachment_button(ui, assets);
                if controls::small_icon_button(ui, Icon::List, "Your messages").clicked() {
                    self.rail = !self.rail;
                }
                if controls::small_icon_button(ui, Icon::Search, "Find in chat").clicked() {
                    if self.find.open {
                        self.find.close();
                    } else {
                        self.find.open();
                    }
                }
                // Orca's Continue in CLI: the agent's own CLI, resumed on this conversation.
                if self.behavior.continue_button
                    && !submitting
                    && let Some(owner) = selected
                    && self.current == Some(owner.id)
                    && owner.account.is_none()
                    && owner.imported.is_none()
                    && let Some(resume) = self
                        .thread
                        .as_deref()
                        .and_then(|thread| TerminalChat::new(owner.id, agent, thread))
                    && controls::small_icon_button(ui, Icon::Terminal, "Continue in CLI").clicked()
                {
                    self.continue_cli = Some(resume);
                }
                if let Some(id) = self.current.filter(|_| !self.pinned && !submitting)
                    && controls::small_icon_button(ui, Icon::ExternalLink, "Open in new tab")
                        .clicked()
                {
                    open_tab = Some(id);
                }
                if self.current.is_some()
                    && !submitting
                    && !self.pinned
                    && controls::ghost_button(ui, true, "New conversation").clicked()
                {
                    self.open_tab = Some(tabs::Open::New);
                }
            });
        });
        if let Some(id) = open_tab {
            self.open_tab = Some(tabs::Open::Conversation(
                id,
                self.title().unwrap_or_default(),
            ));
        }
        if previous != self.current {
            self.find = Default::default();
            self.switch_draft(previous);
            self.restarts = false;
            // The next conversation's own settings are read with it; a new one starts on the
            // defaults, Permissions for new chats among them.
            self.model = None;
            self.reasoning = Default::default();
            self.permission = None;
            self.default_permission = true;
            self.stalled = false;
            self.held = false;
            self.before = None;
            self.updated = None;
            self.turns.clear();
            self.error = None;
            ui.ctx().request_repaint();
            return;
        }

        // While a turn runs the composer stays open: what is written waits in the queue.
        let queues = active && self.current.is_some();
        let editable = !viewing
            && self.pending.is_none()
            && !self.rewind.returns_to(self.current)
            && (!active || queues)
            && (self.before.is_none() || (replying_on_older_page && self.older_active.is_some()));
        // An older page cannot replace the identity of a failed attempt.
        let live = self.before.is_none() && !self.transcript.off_tail() && self.updated.is_some();
        let offer = if live {
            self.continuation
                .offer(selected, self.turns.last(), self.thread.as_deref())
                .filter(|_| editable && !active && self.queued.is_empty() && self.editing.is_none())
        } else {
            None
        };
        let mut send = false;
        let mut sendable = false;
        // Whether the turn can take what is written, and whether it is to.
        let steers = queues && !self.goal_mode && self.steerable().is_some();
        let mut steer = steers;
        // The same for stopping the turn to have it go next.
        let interrupts = queues && replyable && self.interrupts();
        let mut interrupt = false;
        let mut restored = false;
        let mut continue_turn = false;
        let mut open_find = false;
        let mut reply_to = None;
        let (mut rewind_to, mut undo_rewind) = (None, false);
        let (mut fork_from, mut open_original) = (None, false);
        let can_rewind = self.can_rewind(active);
        let mut jump_to_reply = None;
        let mut scroll_target = self.scroll_target;
        let mut queue_action = None;
        let field_id = self
            .composer_scope
            .with(("chat-prompt", cwd, self.pinned, self.current));
        self.composer_input = editable.then_some(field_id);
        let (mut stop, mut retry) = (false, false);
        let mut exit_goal = false;
        let paths = attach::dropped(ui, ui.max_rect());
        if !paths.is_empty()
            && (viewing || !self.asks.attach(ui.ctx(), sessions, &paths))
            && editable
            && supports_images
        {
            self.attach_paths(ui.ctx(), documents, paths);
        }
        let mut chosen_model: Option<Option<String>> = None;
        let mut chosen_effort = None;
        let mut chosen_permission: Option<Option<String>> = None;
        let p = style.palette;
        let paused = self
            .bots
            .iter()
            .any(|bot| Some(bot.id) == self.owner && bot.paused);
        if paused && crate::bots::enabled(ui.ctx()) {
            self.paused_banner(ui, p);
        }
        self.walk.begin(ui, field_id, editable);
        // The composer stays at the bottom edge; the conversation scrolls above it.
        egui::TopBottomPanel::bottom(ui.id().with("chat-composer"))
            .frame(Frame::new().fill(p.background).inner_margin(Margin {
                left: 16,
                right: 16,
                top: 8,
                bottom: 16,
            }))
            .show_separator_line(false)
            .show_inside(ui, |ui| {
                style.apply(ui);
                ui.visuals_mut().override_text_color = Some(style.prompt_ink);
                controls::column(ui, content_width, |ui| {
                    if let Some(cut) = offer.as_ref() {
                        continue_turn = self.continuation.notice(ui, cut);
                    }
                    if live {
                        self.limit.show(
                            ui,
                            sessions,
                            self.current,
                            agent,
                            editable && !active,
                            self.behavior.continue_limits,
                        );
                        let can = can_rewind == Some(true);
                        undo_rewind = self.rewind.undo.row(ui, self.current, can);
                    }
                    let mut text = plan::Text {
                        cache: &mut self.markdown,
                        action: &mut self.file_action,
                        leading: style.leading,
                        cwd,
                        previews: self.behavior.link_previews,
                    };
                    if self.asks.card(ui, sessions, self.current, agent, &mut text) {
                        self.updated = None;
                    }
                    let open = editable && documents.is_some() && !self.goal_mode;
                    let room = self.documents.room();
                    if let Some((words, files, all)) = self.asks.left(ui, open, room) {
                        if !words.is_empty() {
                            self.add_to_composer(&words);
                        }
                        self.documents.add(files, all);
                        self.focus_composer = true;
                    }
                    // Orca's send failure: its first line, the rest under Details, Copy error,
                    // and Retry once a send failed.
                    if let Some(e) = self.error.clone() {
                        let first: String = e.lines().next().unwrap_or("").chars().take(300).collect();
                        let more = first != e.trim_end();
                        let icon = Icon::named("AlertCircle");
                        let dismissed = notices::show(ui, icon, true, &first, |ui| {
                            ui.horizontal(|ui| {
                                if more && ui.small_button("Details").clicked() {
                                    self.error_details = !self.error_details;
                                }
                                if ui.small_button("Copy error").clicked() {
                                    crate::toast::copy(ui.ctx(), e.clone(), "error");
                                }
                                if self.stalled && ui.small_button("Retry").clicked() {
                                    retry = true;
                                }
                            });
                            if more && self.error_details {
                                egui::ScrollArea::vertical()
                                    .id_salt("composer-error")
                                    .max_height(112.0)
                                    .show(ui, |ui| {
                                        let said = RichText::new(&e).monospace().size(12.0);
                                        ui.label(said.color(p.muted_foreground));
                                    });
                            }
                        });
                        if dismissed {
                            self.error = None;
                        }
                    }
                    // The queue itself says when its messages wait for another reason.
                    if (self.stalled || self.held)
                        && self.queue_state.upcoming.held.is_none()
                        && self.error.is_none()
                        && self.queued.first().is_some_and(|next| self.queue_state.can_dispatch(next))
                    {
                        ui.horizontal_wrapped(|ui| {
                            ui.weak("Queued messages are waiting for you.");
                            if ui.small_button("Send queued messages").clicked() {
                                self.held = false;
                                retry = true;
                            }
                        });
                    }
                    // Orca's hidden-character warning, until dismissed or the draft that held
                    // text empties: it was sent or cleared.
                    if self.prompt.is_empty() && self.hidden.as_ref().is_some_and(|(_, held)| *held) {
                        self.hidden = None;
                    } else if let Some((_, held)) = &mut self.hidden {
                        *held |= !self.prompt.is_empty();
                    }
                    if self.hidden.as_ref().is_some_and(|(removal, _)| {
                        notices::show(ui, Icon::EyeOff, false, &removal.notice(), |_| {})
                    }) {
                        self.hidden = None;
                    }
                    self.documents.notice(ui);
                    if let Some(edit) = &mut self.editing {
                        edit.markdown = self.behavior.markdown;
                    }
                    queue_action = self.queue_state.show(
                        ui,
                        &self.queued,
                        &mut self.editing,
                        replyable && !submitting,
                        |ui, queued| {
                            self.pictures.saved_row(
                                ui, sessions, assets.map(|s| s.owner), &queued.image_attachments,
                                &queued.prompt, None,
                            );
                            files::chips(ui, &queued.prompt);
                        },
                    );
                    self.mcp.show(ui, agent, !self.turns.is_empty(), self.older_active.unwrap_or(active));
                    // Orca's goal banner: what the conversation works toward, until left.
                    if let Some(goal) = &self.goal {
                        Frame::new()
                            .fill(p.wash(0.05))
                            .corner_radius(8)
                            .inner_margin(Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("Goal").size(12.0).strong());
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui
                                            .add_enabled(
                                                !active,
                                                egui::Button::new("Exit goal mode").small(),
                                            )
                                            .clicked()
                                        {
                                            exit_goal = true;
                                        }
                                        ui.with_layout(
                                            Layout::left_to_right(Align::Center),
                                            |ui| {
                                                let line = goal
                                                    .split_whitespace()
                                                    .collect::<Vec<_>>()
                                                    .join(" ");
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(line).size(12.5),
                                                    )
                                                    .truncate(),
                                                );
                                            },
                                        );
                                    });
                                });
                            });
                    }
                    let composer = Frame::new()
                        .fill(p.card)
                        .stroke((1.0, p.border))
                        .corner_radius(12)
                        .inner_margin(Margin {
                            left: 14,
                            right: 10,
                            top: 12,
                            bottom: 8,
                        })
                        .show(ui, |ui| {
                            self.side_strip(ui, agent);
                            jump_to_reply = self.replies.composer(ui, self.current);
                            let activating = self.activation_pass.take() == Some(ui.ctx().cumulative_pass_nr());
                            if workspace.active && editable && (std::mem::take(&mut self.replies.focus)
                                || (!egui::Popup::is_any_open(ui.ctx())
                                    && (std::mem::take(&mut self.focus_composer) || activating))) {
                                ui.memory_mut(|m| m.request_focus(field_id));
                            }
                            let composing = composer::composing(ui, field_id);
                            restored = self.recovery.restore(
                                ui, field_id, &mut self.prompt,
                                editable && !composing && !continuing && self.editing.is_none(),
                            );
                            if restored {
                                self.restore_plan_mode(sessions);
                                self.dismissed_picker = Some(self.prompt.clone());
                            }
                            let can_paste = editable && ui.is_enabled() && self.editing.is_none();
                            let image_paste = can_paste && !composing && paste_owner
                                .is_some_and(|owner| self.pictures.paste(ui, field_id, owner));
                            // Orca's @ picker: the workspace's files matching what follows the @.
                            let query = if self.dismissed_picker.as_ref() == Some(&self.prompt) {
                                ""
                            } else {
                                self.prompt.as_str()
                            };
                            let mention = mention_query(query).map(str::to_lowercase);
                            if mention.is_some() && !self.mentioning {
                                // Each mention reads the files afresh.
                                self.files = None;
                            }
                            self.mentioning = mention.is_some();
                            // Orca's / picker: the commands this chat can run, then the skills
                            // found for this workspace, while the prompt is a command being typed.
                            let slash = slash_query(query).map(str::to_lowercase);
                            if self.prompt.is_empty() {
                                self.commands.skill = None;
                            }
                            let commands = slash.as_ref().map_or_else(Vec::new, |query| {
                                let mut rows = self.commands(agent, active || submitting, replyable);
                                rows.retain(|row| row.name.starts_with(query.as_str()));
                                rows
                            });
                            let mut picks: Vec<String> = match (&slash, &mention) {
                                (Some(query), _) => self
                                    .skills(cwd, ui.ctx())
                                    .iter()
                                    .filter(|name| name.to_lowercase().contains(query.as_str()))
                                    .take(8)
                                    .cloned()
                                    .collect(),
                                (None, Some(query)) => self
                                    .files(cwd, ui.ctx())
                                    .iter()
                                    .filter(|file| file.to_lowercase().contains(query.as_str()))
                                    .take(8)
                                    .cloned()
                                    .collect(),
                                (None, None) => vec![],
                            };
                            // A bot is a recipient, not a file. Show it only on an unattached
                            // new draft in its own folder, never while replying in another chat.
                            let mut bot_picks=Vec::new();
                            if let Some(query)=&mention && slash.is_none()
                                && self.current.is_none() && editable && !submitting
                                && self.loaded_workspace.as_deref()==Some(cwd)
                                && !self.goal_mode && self.pictures.is_empty() && !self.documents.has_files()
                                && crate::bots::enabled(ui.ctx())
                            {
                                for bot in self.bots.iter().filter(|bot|bot.role.name.to_lowercase().contains(query)).take(3) {
                                    bot_picks.push((bot.id,format!("Bot · {}",bot.role.name)));
                                }
                            }
                            picks.truncate(8-bot_picks.len());
                            let bot_start=picks.len();
                            picks.extend(bot_picks.iter().map(|(_,label)|label.clone()));
                            let peers = match &mention {
                                Some(query) if slash.is_none() => mentions::rows(workspace.peers, self.current, query),
                                _ => vec![],
                            };
                            let peer_start = picks.len();
                            picks.extend(peers.iter().map(|(_, label)| label.clone()));
                            picks.splice(0..0, commands.iter().map(|row| row.name.to_owned()));
                            if slash.is_some() && picks.is_empty() {
                                ui.label(RichText::new("No matching commands or skills").size(12.5).weak());
                            }
                            if self.dismissed_picker.as_ref() != Some(&self.prompt) {
                                self.dismissed_picker = None;
                            }
                            if !picks.is_empty() && !composing && !self.find.open
                                && ui.memory(|m| m.has_focus(field_id))
                                && !egui::Popup::is_any_open(ui.ctx())
                                && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
                            {
                                self.dismissed_picker = Some(self.prompt.clone());
                            }
                            if self.dismissed_picker.is_some() || !editable {
                                picks.clear();
                            }
                            // A mention selection may arrive before its file list.
                            if mention.is_some() && self.dismissed_picker.is_none() && !composing
                                && self.files.as_ref().is_some_and(|(_,job,_)|job.is_some())
                                && ui.memory(|m|m.has_focus(field_id))
                            {
                                ui.input_mut(|i| i.modifiers.is_none() && i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
                            }
                            let mut picked = None;
                            if !picks.is_empty() && !composing && ui.memory(|m| m.has_focus(field_id)) {
                                let count = picks.len();
                                self.mention_at = self.mention_at.min(count - 1);
                                ui.input_mut(|i| {
                                    if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                                        self.mention_at = (self.mention_at + 1) % count;
                                    }
                                    if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                                        self.mention_at = (self.mention_at + count - 1) % count;
                                    }
                                    if i.modifiers.is_none() && (i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                                        || i.consume_key(egui::Modifiers::NONE, egui::Key::Tab))
                                    {
                                        picked = Some(self.mention_at);
                                    }
                                });
                            }
                            let moved = ui.data_mut(|d| {
                                let shown = d.get_temp_mut_or(field_id.with("picked-row"), 0);
                                std::mem::replace(shown, self.mention_at) != self.mention_at
                            });
                            egui::ScrollArea::vertical()
                                .id_salt("composer-picker")
                                .max_height(240.0)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    for (index, file) in picks.iter().enumerate() {
                                        let shown: egui::WidgetText = match commands.get(index) {
                                            Some(command) => Self::command_label(ui, command).into(),
                                            None if slash.is_some() => RichText::new(format!("Skill: {file}")).size(13.0).into(),
                                            None => RichText::new(file).size(13.0).into(),
                                        };
                                        let on = index == self.mention_at;
                                        let row = ui.selectable_label(on, shown);
                                        if on && moved {
                                            row.scroll_to_me(None);
                                        }
                                        if row.clicked() {
                                            picked = Some(index);
                                        }
                                    }
                                });
                            if let Some((index,file)) = picked.and_then(|index| Some((index,picks.get(index)?))) {
                                if let Some((id,_))=index.checked_sub(bot_start).and_then(|index|bot_picks.get(index)) {
                                    if let Some(mention)=mention_query(&self.prompt) {
                                        self.prompt.truncate(self.prompt.len()-mention.len()-1);
                                    }
                                    self.start_with_bot(*id);
                                } else if let Some((peer, _)) = index.checked_sub(peer_start).and_then(|index| peers.get(index)) {
                                    if let Some(token) = self.mentions.pick(self.current, &self.prompt, peer) {
                                        take_mention(&mut self.prompt, &token);
                                    }
                                } else if slash.is_some() {
                                    self.commands.skill = (index >= commands.len()).then(|| file.to_lowercase());
                                    self.prompt = format!("/{file} ");
                                } else {
                                    take_mention(&mut self.prompt, &file_mention(file));
                                }
                                if index < commands.len() && editable {
                                    self.run_command(ui.ctx(), sessions, agent, active || submitting, replyable);
                                }
                                if !self.prompt.is_empty() {
                                    self.recovery.injected();
                                }
                                self.mention_at = 0;
                                // The cursor goes after the file, the field keeps the keys.
                                if let Some(mut state) =
                                    egui::TextEdit::load_state(ui.ctx(), field_id)
                                {
                                    let end = egui::text::CCursor::new(self.prompt.chars().count());
                                    state
                                        .cursor
                                        .set_char_range(Some(egui::text::CCursorRange::one(end)));
                                    state.store(ui.ctx(), field_id);
                                }
                                ui.memory_mut(|m| m.request_focus(field_id));
                            }
                            let focused = ui.memory(|m| m.has_focus(field_id));
                            // Cancel a reply before Esc can interrupt a running turn.
                            if !viewing && (active || self.replies.selected(self.current))
                                && !composing && !self.find.open
                                && (focused || ui.memory(|m| m.focused().is_none()))
                                && !egui::Popup::is_any_open(ui.ctx())
                                && ui.input_mut(|i| {
                                    i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                                })
                            {
                                stop = !self.replies.cancel(self.current) && active;
                            }
                            self.recovery.status(ui, !self.pictures.is_empty()
                                || !self.documents.is_empty() || self.replies.selected(self.current)
                                || self.goal_mode);
                            self.documents.rows(ui, documents, editable);
                            if !self.pictures.is_empty() {
                                self.pictures.draft_row(ui, editable);
                                if !supports_images {
                                    ui.colored_label(p.destructive,"Remove the images or choose a writable agent chat.");
                                }
                            }
                            // Orca takes the hidden characters out of a paste, judged against
                            // the draft either side of where it goes.
                            let mut replaced = None;
                            if editable && focused {
                                let end = self.prompt.chars().count();
                                let selection = egui::TextEdit::load_state(ui.ctx(), field_id)
                                    .and_then(|state| state.cursor.char_range());
                                let range = selection
                                    .map_or(end..end, |range| range.as_sorted_char_range());
                                let before = range.start.checked_sub(1);
                                let before = before.and_then(|at| self.prompt.chars().nth(at));
                                let after = self.prompt.chars().nth(range.end);
                                ui.input_mut(|i| {
                                    i.events.retain_mut(|event| {
                                        let egui::Event::Paste(text) = event else {
                                            return true;
                                        };
                                        // A goal is kept as typed, so its text stays in the draft.
                                        if can_paste && !composing && documents.is_some() && !self.goal_mode {
                                            let (clean, removed) = hidden::strip(text, None, None);
                                            let mut rest = self.prompt.clone();
                                            composer::cut(&mut rest, range.clone());
                                            // An attachment is not saved, and unsent text is to be kept.
                                            if !self.recovery.saves(&rest, &clean)
                                                && self.documents.paste(&clean, &rest)
                                            {
                                                // It still replaces what was selected.
                                                replaced = selection.filter(|range| !range.is_empty());
                                                self.note_removed(removed);
                                                return false;
                                            }
                                        }
                                        *text = self.strip_added(text, before, after);
                                        true
                                    });
                                });
                            }
                            let field = composer::Field::Message {
                                pane: pane_height,
                                images: !self.pictures.is_empty(),
                                picker: !picks.is_empty(),
                                command: workspace.active && !self.find.open && self.editing.is_none(),
                            };
                            // As in Orca, a held key does not go on to the queue once it sent the text.
                            let repeats = ui.input(|i| i.events.iter().any(|event| {
                                matches!(event, egui::Event::Key { key: egui::Key::Enter, repeat: true, .. })
                            }));
                            let before_edit=self.transcript.marker(self.current).map(|_|self.prompt.clone());
                            self.recovery.before(&self.prompt);
                            if let Some(selection) = replaced {
                                composer::remove(ui, field_id, &mut self.prompt, selection);
                            }
                            let submit = composer::show(
                                ui, field_id, &mut self.prompt, editable, field, composing,
                                self.behavior.markdown,
                            );
                            self.recovery.edited(ui, field_id, &self.prompt);
                            if can_paste && let Some(owner)=paste_owner
                                && ui.memory(|m| m.has_focus(field_id))
                                && !composer::has_preedit(ui, field_id)
                            {
                                crate::terminal::image_paste::arm_chat(ui.ctx(), field_id, owner);
                            }
                            if before_edit.is_some_and(|text|text!=self.prompt) {
                                self.transcript.dismiss(self.current);
                            }
                            let has_text = !self.prompt.trim().is_empty();
                            let attachments_only = !self.goal_mode && (self.documents.has_pasted()
                                || (self.pictures.has_notes() || !self.documents.is_empty())
                                    && !self.replies.selected(self.current));
                            sendable = !restored && !image_paste && !continuing && self.pictures.ready()
                                && self.documents.ready()
                                && (self.pictures.is_empty() || supports_images)
                                && (has_text || attachments_only);
                            let aside = self.side_question(agent).is_some();
                            let ready = editable && sendable && !self.side_sent();
                            send = ready && submit.is_some();
                            let chord = submit == Some(composer::Submit::Chord);
                            steer &= chord == self.behavior.queue_follow_ups;
                            interrupt = chord && interrupts;
                            if chord && !repeats && queues && replyable && !submitting && !has_text
                                && self.pictures.is_empty() && self.documents.is_empty()
                            {
                                queue_action = queue_action.take().or(self.steer_first());
                            }
                            // Orca's bottom row: attach and permissions on the left, the
                            // model and the round send button on the right. In a narrow pane
                            // they take a line each.
                            ui.allocate_ui_with_layout(
                                egui::vec2(ui.available_width(), 32.0),
                                Layout::left_to_right(Align::Center).with_main_wrap(true),
                                |ui| {
                                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                                    let chosen = attach::buttons(
                                        ui, field_id, documents, editable, supports_images,
                                        &mut self.pictures, &mut self.documents,
                                    );
                                    if let Some(chosen) = chosen {
                                        send = false;
                                        if let Err(e) = chosen {
                                            self.error = Some(e.to_string());
                                        }
                                    }
                                    // Orca's permission chip, amber once the agent is not asked.
                                    if !matches!(agent, Provider::OpenCode) {
                                        let full =
                                            self.permission.as_deref() == Some("full-access");
                                        let ink = if full {
                                            p.status_warning
                                        } else {
                                            p.muted_foreground
                                        };
                                        let (rect, _) = ui.allocate_exact_size(
                                            egui::vec2(14.0, 14.0),
                                            egui::Sense::hover(),
                                        );
                                        icons::paint(ui.painter(), rect, Icon::Shield, ink);
                                        let shown = permission_label(self.permission.as_deref());
                                        let chip = ui
                                            .add_enabled(
                                                !continuing,
                                                egui::Button::new(
                                                    RichText::new(shown).size(12.5).color(ink),
                                                )
                                                .frame(false),
                                            )
                                            .on_hover_text("What the agent may do without asking");
                                        let popup = egui::Popup::default_response_id(&chip);
                                        egui::Popup::menu(&chip).show(|ui| {
                                            ui.set_min_width(260.0);
                                            let current = self.permission.clone();
                                            if ui
                                                .selectable_label(
                                                    current.is_none(),
                                                    "Agent settings",
                                                )
                                                .clicked()
                                            {
                                                chosen_permission = Some(None);
                                            }
                                            for (mode, label, about) in PERMISSIONS {
                                                if !modes.contains(&mode) {
                                                    continue;
                                                }
                                                let on = current.as_deref() == Some(mode);
                                                // Orca words Ask by agent: only Claude reads its settings for it.
                                                let about = if mode == "ask" && agent != Provider::Claude {
                                                    "Asks before edits or commands it isn't already allowed to make"
                                                } else {
                                                    about
                                                };
                                                if ui
                                                    .selectable_label(on, label)
                                                    .on_hover_text(about)
                                                    .clicked()
                                                {
                                                    chosen_permission = Some(Some(mode.to_owned()));
                                                }
                                            }
                                        });
                                        self.commands.open(ui.ctx(), commands::Action::Permissions, popup);
                                    }
                                    // Orca's Goal chip: the next message becomes the goal.
                                    if self.bot.is_none() || self.current.is_some() {
                                        let chip = ui
                                            .selectable_label(
                                                self.goal_mode,
                                                RichText::new("Goal").size(12.5),
                                            )
                                            .on_hover_text(
                                                "Send this message as the conversation's goal",
                                            );
                                        if chip.clicked() {
                                            self.goal_mode = !self.goal_mode;
                                        }
                                    }
                                    // Orca's Plan mode, a choice beside the goal here.
                                    if let Some(on) = self.plan_mode(agent) {
                                        let chip = ui
                                            .selectable_label(on, RichText::new("Plan").size(12.5))
                                            .on_hover_text(if on {
                                                "Exit plan mode"
                                            } else {
                                                "Claude shows its plan and changes nothing until you approve it"
                                            });
                                        if chip.clicked() {
                                            self.set_plan_mode(sessions, !on);
                                        }
                                    }
                                    if ui.available_size_before_wrap().x < composer::PICKERS_WIDTH {
                                        ui.end_row();
                                    }
                                    let rest = egui::vec2(ui.available_size_before_wrap().x, 32.0);
                                    ui.allocate_ui_with_layout(rest, Layout::right_to_left(Align::Center), |ui| {
                                        // Orca's round send button; while a turn runs with
                                        // nothing written it stops the turn, and what is
                                        // written queues.
                                        if active && !has_text && self.pictures.is_empty() && self.documents.is_empty() {
                                            let button = round_button(
                                                ui,
                                                Icon::Square,
                                                "Stop the agent",
                                                true,
                                            );
                                            // The rest of a double click on Send, whose place it took, is not for it.
                                            stop |= button.clicked()
                                                && !button.double_clicked()
                                                && !button.triple_clicked();
                                        } else {
                                            let holds = self.behavior.queue_follow_ups;
                                            let (label, enter, chord) = match (queues, steers) {
                                                _ if aside => ("Ask in a side chat", "ask in a side chat", "ask in a side chat"),
                                                (false, _) => ("Send", "send", "send"),
                                                _ if interrupts => ("Queue", "queue", "interrupt & send"),
                                                (true, false) => ("Queue", "queue", "queue"),
                                                _ if holds => ("Queue", "queue", "steer"),
                                                _ => ("Steer", "steer", "queue"),
                                            };
                                            // Orca's button while the key is held: a click does what Enter would.
                                            let held = interrupts && ready && !aside
                                                && sending::chord_held(ui, field_id, workspace.active);
                                            let (icon, label, hint) = if held {
                                                let icon = Icon::named("CircleStop");
                                                (icon, sending::INTERRUPT, sending::INTERRUPT_HINT.to_owned())
                                            } else {
                                                (Icon::ArrowUp, label, composer::hint(ui.ctx(), enter, chord))
                                            };
                                            if round_button(ui, icon, label, ready)
                                                .on_hover_text(hint)
                                                .clicked()
                                            {
                                                send = true;
                                                steer = steers && !holds;
                                                interrupt = held;
                                            }
                                        }
                                        ui.add_space(6.0);
                                        if let Some(usage) = self.context {
                                            context_usage::ring(ui, usage);
                                        }
                                        let levels = self.bot.is_none() && match agent {
                                            Provider::Codex | Provider::Claude => true,
                                            Provider::Copilot => self.model.is_some(),
                                            _ => false,
                                        };
                                        let compact = levels && ui.available_width() < 250.0;
                                        if submitting || active || self.bot.is_some()
                                            || (self.current.is_some() && !replyable) {
                                            ui.disable();
                                        }
                                        // The menus a command opens. A narrow composer holds the effort
                                        // in the model's, which is then another one: a menu keeps its height.
                                        let menu = if compact { "chat-model-and-effort" } else { "chat-model" };
                                        let salt = if levels && !compact { model_choice::effort_salt(agent) } else { menu };
                                        let effort = ui.make_persistent_id(egui::Id::new(salt)).with("popup");
                                        self.commands.open(ui.ctx(), commands::Action::Effort, effort);
                                        let model = ui.make_persistent_id(egui::Id::new(menu)).with("popup");
                                        self.commands.open(ui.ctx(), commands::Action::Model, model);
                                        let now = self.reasoning.selection(&self.model);
                                        let effort_picker = |ui: &mut egui::Ui| {
                                            model_choice::chat_effort(ui, sessions, (agent, bound), &now, compact)
                                        };
                                        if levels && !compact {
                                            chosen_effort = effort_picker(ui);
                                        }
                                        let source = model_lists::Source {
                                            provider: agent,
                                            program: None,
                                            bound,
                                            effort_of: None,
                                        };
                                        let offer = source.offer(ui.ctx());
                                        let models = &offer.models;
                                        if !takes_model(agent) {
                                            ui.label(
                                                RichText::new(format!("{agent:?}"))
                                                    .size(13.0)
                                                    .color(p.muted_foreground),
                                            );
                                        } else {
                                            // Orca's model picker; the agent's own default is none.
                                            let shown = self.model.as_deref().map_or("Default model", |m| {
                                                model_choice::label(agent, models, m)
                                            });
                                            let picker = egui::ComboBox::from_id_salt(menu)
                                                .selected_text(shown)
                                                .width(ui.available_width().clamp(40.0, 140.0))
                                                .truncate()
                                                .height(if compact { model_choice::MENU_HEIGHT } else { ui.spacing().combo_height })
                                                .show_ui(ui, |ui| {
                                                    source.ask(ui.ctx(), sessions);
                                                    let offer = source.offer(ui.ctx());
                                                    let models = &offer.models;
                                                    // A menu a search made shorter does not grow back, and cuts off its last rows.
                                                    ui.set_min_height(if compact { 300.0 } else if offer.asking { 200.0 } else { 120.0 });
                                                    if compact {
                                                        ui.set_min_width(220.0);
                                                        chosen_effort = effort_picker(ui);
                                                    }
                                                    // Orca's Search models….
                                                    let search = ui.add(
                                                        egui::TextEdit::singleline(&mut self.model_query)
                                                            .hint_text("Search models…")
                                                            .desired_width(220.0),
                                                    );
                                                    if std::mem::take(&mut self.commands.focus_search) {
                                                        search.request_focus();
                                                    }
                                                    let wanted = self.model_query.to_lowercase();
                                                    if !models.iter().any(|(id, label)| {
                                                        label.to_lowercase().contains(&wanted) || id.contains(&wanted)
                                                    }) {
                                                        ui.label(RichText::new(offer.nothing(&wanted)).weak());
                                                    }
                                                    if ui
                                                        .selectable_label(
                                                            self.model.is_none(),
                                                            "Default model",
                                                        )
                                                        .clicked()
                                                    {
                                                        chosen_model = Some(None);
                                                    }
                                                    for (id, label) in models.iter().filter(|(id, label)| {
                                                            let wanted = self.model_query.to_lowercase();
                                                            label.to_lowercase().contains(&wanted) || id.contains(&wanted)
                                                        }) {
                                                        let on = self.model.as_ref() == Some(id);
                                                        let row = ui.selectable_label(on, label);
                                                        // Orca's line under each model, where it has one.
                                                        if let Some(about) = model_description(id) {
                                                            ui.label(RichText::new(about).size(11.5).weak());
                                                        }
                                                        if row.clicked() {
                                                            chosen_model = Some(Some(id.clone()));
                                                        }
                                                    }
                                                    if let Some(name) = model_choice::unlisted(
                                                        ui, agent, models, self.model.as_deref(), &self.model_query,
                                                    ) {
                                                        chosen_model = Some(Some(name));
                                                    }
                                                });
                                            ui.ctx().accesskit_node_builder(picker.response.id, |node| {
                                                node.set_label("Chat model");
                                                node.set_value(shown);
                                            });
                                        }
                                        // Last, so that the pickers stay where they were used, and
                                        // only with room for more than its first letters.
                                        if self.restarts && ui.available_width() > 40.0 {
                                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                                let changed = RichText::new("Changed: restarts on next message")
                                                    .size(11.5)
                                                    .color(p.muted_foreground);
                                                ui.add(egui::Label::new(changed).truncate());
                                            });
                                        }
                                    });
                                },
                            );
                        });
                    // The transcript and queued messages are outside the input card.
                    if editable && self.editing.is_none() && let Some(to) = documents {
                        crate::workbench::file_drop::composer(
                            ui, composer.response.rect, cwd, field_id, to.id,
                        );
                    }
                    // Orca's details row under the composer: where the agent works.
                    if let Some(details) = details {
                        ui.add_space(4.0);
                        let turn = self.pending.is_some()
                            || self.turns.iter().any(|t| matches!(t.state.as_str(), "running" | "queued"));
                        details.show(ui, cwd, turn);
                    }
                });
            });

        if let Some(number) = jump_to_reply
            && !self.turns.iter().any(|t| t.number == number)
        {
            self.before = Some(number.saturating_add(1));
            self.transcript.reset();
            self.updated = None;
            ui.ctx().request_repaint();
        }
        if self.find.open {
            let anchor = self.turns.first().map_or(0, |turn| turn.number);
            let source = self.current.map(find::Source::Chat);
            self.find.bar(ui, sessions, source, anchor, field_id);
            if let Some((number, before)) = self.find.destination()
                && !self.turns.iter().any(|turn| turn.number == number)
                && (self.before != before || self.transcript.off_tail())
            {
                self.before = before;
                self.transcript.reset();
                self.updated = None;
                ui.ctx().request_repaint();
            }
        }
        // Orca's Your messages rail: this conversation's prompts, filtered, each a way to its
        // turn.
        if self.rail {
            egui::SidePanel::right(ui.id().with("your-messages"))
                .default_width(220.0)
                .frame(Frame::new().fill(p.card).inner_margin(8))
                .show_inside(ui, |ui| {
                    ui.label(RichText::new("Your messages").strong());
                    ui.add(
                        egui::TextEdit::singleline(&mut self.rail_filter)
                            .hint_text("Filter your messages")
                            .desired_width(f32::INFINITY),
                    );
                    let wanted = self.rail_filter.to_lowercase();
                    let mut any = false;
                    egui::ScrollArea::vertical()
                        .id_salt("your-messages-list")
                        .show(ui, |ui| {
                            for t in &self.turns {
                                for (index, text) in steers::said(t).enumerate() {
                                    let said = as_shown(text);
                                    let body = files::words(text, Quote::split(&said).1);
                                    if index == 0 && self.automation_runs.sent(t.number)
                                        || !body.to_lowercase().contains(&wanted)
                                    {
                                        continue;
                                    }
                                    any = true;
                                    let first = body.lines().next().unwrap_or_default();
                                    let short: String = first.chars().take(60).collect();
                                    if ui
                                        .selectable_label(false, short)
                                        .on_hover_text(&body)
                                        .clicked()
                                    {
                                        scroll_target = Some(t.number);
                                    }
                                }
                            }
                        });
                    if !any {
                        ui.label(RichText::new("No messages match").weak());
                    }
                });
        }
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.background))
            .show_inside(ui, |ui| {
                style.apply(ui);
                let jump = std::mem::take(&mut self.jump_latest);
                // An explicit Find jump must win over following new output.
                let finding = self.find.destination().is_some()
                    || self.replies.jumping()
                    || self.subagents.leading()
                    || scroll_target.is_some();
                let blocked = self.find.open || finding || self.updated.is_none();
                let resuming = self.transcript.off_tail();
                let ends =
                    |turns: &[Turn]| [turns.first(), turns.last()].map(|t| t.map(|t| t.number));
                let before = ends(&self.turns);
                let mut geometry = self.transcript.prepare(&mut self.turns, jump, blocked);
                if ends(&self.turns) != before {
                    // What stands between an earlier page's turns comes with the next look.
                    self.seen = None;
                }
                if resuming && !self.transcript.off_tail() {
                    // The newest turns and queued prompts can both have
                    // changed while this view held a historical window.
                    self.updated = None;
                    ui.ctx().request_repaint();
                }
                let mut latest = false;
                if jump {
                    self.walk.go_to_end();
                }
                let follows = self.walk.follows(self.transcript.follows());
                let scrolls = self.walk.scrolls();
                let salt = ("conversation-history", self.current, self.before);
                let mut area = egui::ScrollArea::vertical()
                    .id_salt(salt)
                    .auto_shrink([false, false])
                    .animated(!finding && !scrolls)
                    .stick_to_bottom(!finding && follows);
                if let Some(y) = self
                    .transcript
                    .moved_offset(ui.make_persistent_id(egui::Id::new(salt)))
                {
                    area = area.vertical_scroll_offset(y);
                }
                let mut scroll_to_turn = None;
                let dock = subagents::dock::rows(&self.turns, &self.subagents);
                self.transcript.lift = subagents::dock::room(&dock);
                let shown = area.show(ui, |ui| {
                    self.walk.scroll(ui);
                    let origin = ui.max_rect().top();
                    Frame::new().inner_margin(16).show(ui, |ui| {
                        controls::column(ui, content_width, |ui| {
                            ui.spacing_mut().item_spacing.y = 12.0;
                            self.transcript.earlier(ui, &mut geometry);
                            if self.before.is_some()
                                && controls::ghost_button(ui, true, "Latest turns").clicked()
                            {
                                latest = true;
                            }
                            if self.turns.is_empty() && self.bot_cards.is_empty() {
                                let bot = self
                                    .bots
                                    .iter()
                                    .find(|bot| Some(bot.id) == self.owner)
                                    .filter(|_| crate::bots::enabled(ui.ctx()));
                                // Orca's states: still reading, or nothing said yet.
                                if !self.loaded && self.current.is_some() {
                                    controls::empty_state(ui, "Loading chat");
                                } else if let (Some(bot), Some(pictures)) =
                                    (bot, workspace.pictures)
                                {
                                    pictures.borrow_mut().greet(ui, sessions, bot);
                                } else {
                                    controls::empty_state(
                                        ui,
                                        "Send a message to start a conversation in this workspace.",
                                    );
                                }
                            }
                            let now_ms = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map_or(0, |d| d.as_millis() as u64);
                            let local_now = jiff::Zoned::now();
                            let bubble = ui.available_width() * 0.8;
                            let last = self
                                .turns
                                .last()
                                .filter(|_| self.before.is_none() && !self.transcript.off_tail())
                                .map(|t| t.number);
                            let new = self
                                .transcript
                                .marker(self.current)
                                .filter(|_| self.behavior.mark_new);
                            self.bot_cards.omitted(ui);
                            self.bot_cards.after(ui, None, &local_now);
                            for t in &self.turns {
                                self.walk.start(ui);
                                let top = ui.cursor().top();
                                geometry.turn(t.number, top, origin);
                                let edge = [last, new].map(|n| n == Some(t.number));
                                if !self.walk.marks() && geometry.skip(ui, t, edge) {
                                    continue;
                                }
                                let parent = &mut *ui;
                                let mut drawn = parent
                                    .new_child(egui::UiBuilder::new().id_salt(("turn", t.number)));
                                let ui = &mut drawn;
                                if scroll_target == Some(t.number) {
                                    ui.scroll_to_rect(
                                        egui::Rect::from_x_y_ranges(
                                            ui.max_rect().x_range(),
                                            top..=top + 20.0,
                                        ),
                                        Some(Align::TOP),
                                    );
                                }
                                // The prompt sits in a bubble at the trailing edge; the answer is plain text.
                                // Orca folds a long prompt to its start.
                                let searching = self.find.expand(t.number, 0);
                                // Find can select words inside the saved quote itself.
                                let prompt = files::bubble(&t.prompt, searching);
                                let (quote, body) = if searching {
                                    (None, &*prompt)
                                } else {
                                    Quote::split(&prompt)
                                };
                                let folded = folded(body);
                                let long = folded.is_some();
                                let unfolded =
                                    searching || self.long_prompts.contains(&(t.number, 0));
                                let shown_prompt = folded
                                    .filter(|_| !unfolded)
                                    .unwrap_or_else(|| body.to_owned());
                                self.automation_runs.row(ui, t, &local_now);
                                self.bot_cards.over(ui, t, &local_now);
                                let mut toggle_prompt = false;
                                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                                    Frame::new()
                                        .fill(p.wash(if p.dark { 0.07 } else { 0.04 }))
                                        .corner_radius(12)
                                        .inner_margin(Margin::symmetric(12, 8))
                                        .show(ui, |ui| {
                                            ui.set_max_width(bubble);
                                            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                                self.pictures.saved_row(
                                                    ui,
                                                    sessions,
                                                    assets.map(|s| s.owner),
                                                    &t.image_attachments,
                                                    &t.prompt,
                                                    Some((t.session, None)),
                                                );
                                                files::chips(ui, &t.prompt);
                                                if let Some(quote) = &quote {
                                                    reply::summary(ui, quote);
                                                }
                                                let message = self.find.message(
                                                    ui,
                                                    t.number,
                                                    0,
                                                    find::Body::Prompt(&shown_prompt),
                                                    |ui| {
                                                        ui.label(
                                                            RichText::new(&shown_prompt)
                                                                .color(style.prompt_ink)
                                                                .line_height(Some(style.leading)),
                                                        )
                                                    },
                                                );
                                                self.walk.message(
                                                    ui,
                                                    walk::name(t.number, 0),
                                                    "You",
                                                    Some(t.created_ms),
                                                    find::Body::Prompt(body),
                                                    &message,
                                                );
                                                self.replies.reveal(
                                                    ui,
                                                    t.number,
                                                    false,
                                                    message.rect,
                                                );
                                                self.pictures.references(
                                                    ui,
                                                    assets,
                                                    t.session,
                                                    false,
                                                    documents::authored(&shown_prompt),
                                                );
                                                let can_reply = replyable
                                                    && t.state != "queued"
                                                    && !body.trim().is_empty();
                                                // One of only files or pictures has no words to
                                                // open the menu on.
                                                let message = if body.trim().is_empty() {
                                                    message.with_new_rect(ui.min_rect())
                                                } else {
                                                    message
                                                };
                                                let words = files::words(&t.prompt, body);
                                                let mut back = false;
                                                let rewind = can_rewind.map(|on| (on, &mut back));
                                                let (reply, find) = reply::menu(
                                                    ui, &message, &words, can_reply, None, None,
                                                    rewind,
                                                );
                                                if back {
                                                    rewind_to = Some(t.number);
                                                }
                                                open_find |= find;
                                                if reply {
                                                    reply_to = Some((t.number, None));
                                                }
                                                if long && !searching {
                                                    let label = if unfolded {
                                                        "Show less"
                                                    } else {
                                                        "Show more"
                                                    };
                                                    toggle_prompt = ui.link(label).clicked();
                                                }
                                                // Orca's time, or Sending… while it waits.
                                                // Keep the hover affordance reachable even for a one-letter prompt.
                                                let area = message
                                                    .rect
                                                    .union(egui::Rect::from_min_size(
                                                        ui.cursor().min,
                                                        egui::vec2(80.0, 26.0),
                                                    ))
                                                    .expand(6.0);
                                                let show = last == Some(t.number)
                                                    || self.walk.on(t.number, 0)
                                                    || ui.rect_contains_pointer(area);
                                                ui.horizontal(|ui| {
                                                    if t.state == "queued" {
                                                        ui.label(
                                                            RichText::new("Sending…")
                                                                .size(11.0)
                                                                .weak(),
                                                        );
                                                    } else {
                                                        transcript::timestamp(
                                                            ui,
                                                            t.created_ms,
                                                            &local_now,
                                                        );
                                                    }
                                                    if can_reply && !show {
                                                        ui.allocate_space(egui::vec2(20.0, 20.0));
                                                    }
                                                    if can_reply
                                                        && show
                                                        && controls::small_icon_button_tip(
                                                            ui,
                                                            Icon::Reply,
                                                            "Reply to your message",
                                                            "Reply",
                                                        )
                                                        .clicked()
                                                    {
                                                        reply_to = Some((t.number, None));
                                                    }
                                                });
                                            });
                                        });
                                });
                                if toggle_prompt && !self.long_prompts.remove(&(t.number, 0)) {
                                    self.long_prompts.insert((t.number, 0));
                                }
                                if new == Some(t.number) {
                                    transcript::marker(ui);
                                }
                                let running = t.state == "running" || t.state == "queued";
                                let mut open = false;
                                self.walk.start(ui);
                                if !t.steps.is_empty() || t.finished_ms.is_some() {
                                    open = running || self.unfolded.contains(&t.number);
                                    if worked(ui, t, open).clicked()
                                        && !running
                                        && !self.unfolded.remove(&t.number)
                                    {
                                        self.unfolded.insert(t.number);
                                    }
                                }
                                // A message that went into the turn stands where the agent read it,
                                // also while the steps are folded.
                                let pieces = steers::pieces(&t.steps, &t.answer);
                                for (index, piece) in pieces.iter().enumerate() {
                                    if index > 0 {
                                        self.walk.start(ui);
                                    }
                                    if open {
                                        let mut steps = subagents::Steps {
                                            turn: t,
                                            cwd: &folder,
                                            leading: style.leading,
                                            previews: self.behavior.link_previews,
                                            folds: &mut self.subagents,
                                            cards: &mut self.edit_cards,
                                            outputs: &mut self.outputs,
                                            sessions,
                                            markdown: &mut self.markdown,
                                            action: &mut self.file_action,
                                            pictures: &mut self.pictures,
                                            assets,
                                        };
                                        let shown = piece.steps.clone();
                                        steps.part(ui, &t.steps, shown, &mut vec![], running);
                                        let at = (t.session, piece.steps.start);
                                        let shown = &t.steps[piece.steps.clone()];
                                        self.pictures.viewed(ui, assets, at, shown);
                                    }
                                    self.pictures.made(ui, assets, t, piece.steps.clone());
                                    let Some(step) = piece.steer else { break };
                                    if !piece.answer.is_empty() {
                                        let message = message::Message::new(
                                            (t.session, index),
                                            style.leading,
                                            p,
                                            cwd,
                                            self.behavior.link_previews,
                                        );
                                        let answer = self.find.message(
                                            ui,
                                            t.number,
                                            steers::answer_part(index),
                                            find::Body::Reply(piece.answer, &message),
                                            |ui| message.show(ui, &mut self.markdown, piece.answer),
                                        );
                                        self.walk.message(
                                            ui,
                                            walk::name(t.number, steers::answer_part(index)),
                                            &format!("{agent:?}"),
                                            None,
                                            find::Body::Reply(piece.answer, &message),
                                            &answer,
                                        );
                                        let files = assets.and_then(|scope| scope.files);
                                        let (_, find) = reply::menu(
                                            ui,
                                            &answer,
                                            piece.answer,
                                            false,
                                            Some(&message),
                                            files,
                                            None,
                                        );
                                        open_find |= find;
                                        if let Some(action) = message.file() {
                                            self.file_action = Some(action);
                                        }
                                    }
                                    let fate = if step.failed {
                                        steers::Fate::Unknown
                                    } else {
                                        steers::Fate::Read(step.started_ms)
                                    };
                                    let images = step.steer.as_ref().map_or(&[][..], |s| &s.images);
                                    open_find |= steers::Bubble {
                                        id: step.id.as_deref(),
                                        turn: t,
                                        sessions,
                                        assets,
                                        leading: style.leading,
                                        now: &local_now,
                                        find: &mut self.find,
                                        walk: &mut self.walk,
                                        pictures: &mut self.pictures,
                                        unfolded: &mut self.long_prompts,
                                    }
                                    .show(
                                        ui,
                                        steers::answer_part(index) + 1,
                                        &step.target,
                                        images,
                                        fate,
                                    );
                                }
                                // The store keeps a turn's first steps only.
                                if open && t.steps.len() >= steps::LIMIT {
                                    ui.label(
                                        RichText::new("Later steps are not shown.")
                                            .size(12.0)
                                            .color(p.muted_foreground),
                                    );
                                }
                                let answer_part = steers::answer_part(pieces.len() - 1);
                                let rest = pieces.last().map_or("", |piece| piece.answer);
                                if !rest.is_empty() {
                                    let message = message::Message::new(
                                        t.session,
                                        style.leading,
                                        p,
                                        cwd,
                                        self.behavior.link_previews,
                                    );
                                    let answer = self.find.message(
                                        ui,
                                        t.number,
                                        answer_part,
                                        find::Body::Reply(rest, &message),
                                        |ui| message.show(ui, &mut self.markdown, rest),
                                    );
                                    self.walk.message(
                                        ui,
                                        walk::name(t.number, answer_part),
                                        &format!("{agent:?}"),
                                        t.finished_ms,
                                        find::Body::Reply(rest, &message),
                                        &answer,
                                    );
                                    self.replies.reveal(ui, t.number, true, answer.rect);
                                    if !running {
                                        self.pictures
                                            .references(ui, assets, t.session, true, &t.answer);
                                    }
                                    let can_reply =
                                        replyable && !running && !rest.trim().is_empty();
                                    let (reply, find) = reply::menu(
                                        ui,
                                        &answer,
                                        rest,
                                        can_reply,
                                        Some(&message),
                                        assets.and_then(|scope| scope.files),
                                        None,
                                    );
                                    if let Some(action) = message.file() {
                                        self.file_action = Some(action);
                                    }
                                    open_find |= find;
                                    if reply {
                                        reply_to = Some((t.number, Some(agent)));
                                    }
                                    // Orca's hover actions on a reply.
                                    let area = answer.rect.union(egui::Rect::from_min_size(
                                        answer.rect.left_bottom(),
                                        egui::vec2(112.0, 36.0),
                                    ));
                                    if ui.rect_contains_pointer(area)
                                        || last == Some(t.number)
                                        || self.walk.on(t.number, answer_part)
                                    {
                                        ui.horizontal(|ui| {
                                            if can_reply
                                                && controls::small_icon_button_tip(
                                                    ui,
                                                    Icon::Reply,
                                                    &format!("Reply to {agent:?}"),
                                                    "Reply",
                                                )
                                                .clicked()
                                            {
                                                reply_to = Some((t.number, Some(agent)));
                                            }
                                            if controls::small_icon_button(
                                                ui,
                                                Icon::Copy,
                                                "Copy message",
                                            )
                                            .clicked()
                                            {
                                                crate::toast::copy(
                                                    ui.ctx(),
                                                    rest.to_owned(),
                                                    "message",
                                                );
                                            }
                                            if self.rewind.offered
                                                && !running
                                                && self.fork.button(ui)
                                            {
                                                fork_from = Some(t.number);
                                            }
                                            if controls::small_icon_button(
                                                ui,
                                                Icon::ArrowUp,
                                                "Scroll to top",
                                            )
                                            .clicked()
                                            {
                                                scroll_to_turn = Some(t.number);
                                            }
                                        });
                                    }
                                }
                                if running && last == Some(t.number) {
                                    for (index, steer) in self.queue_state.steers.iter().enumerate()
                                    {
                                        let id = Some(steer.id.to_string());
                                        if t.steps.iter().any(|step| step.id == id) {
                                            continue;
                                        }
                                        open_find |= steers::Bubble {
                                            id: id.as_deref(),
                                            turn: t,
                                            sessions,
                                            assets,
                                            leading: style.leading,
                                            now: &local_now,
                                            find: &mut self.find,
                                            walk: &mut self.walk,
                                            pictures: &mut self.pictures,
                                            unfolded: &mut self.long_prompts,
                                        }
                                        .show(
                                            ui,
                                            // Find does not know those that are not read yet.
                                            usize::MAX - index,
                                            &steer.prompt,
                                            &steer.image_attachments,
                                            steers::Fate::Waiting,
                                        );
                                    }
                                }
                                if !running && workspace.changed_files {
                                    let open = self.edit_cards.rollup(ui, t, &folder);
                                    self.file_action = open.or(self.file_action.take());
                                }
                                if self.behavior.opened_pulls {
                                    let previews = self.behavior.link_previews;
                                    github_links::opened(ui, t, cwd, now_ms, previews);
                                }
                                if let Some(e) = &t.error
                                    && !t.was_interrupted()
                                {
                                    ui.colored_label(p.destructive, format!("Failed: {e}"));
                                }
                                match t.state.as_str() {
                                    // Orca's running compaction takes the place of the turn's
                                    // activity line.
                                    "running" | "queued"
                                        if t.steps
                                            .last()
                                            .is_some_and(|s| s.action == steps::COMPACTING) =>
                                    {
                                        compaction_row(ui, steps::COMPACTING, false, true, None);
                                    }
                                    "running" if self.asks.waiting() => {
                                        ui.weak("Waiting for your answer");
                                    }
                                    "running" | "queued" => {
                                        // Orca's live clock while the turn works.
                                        ui.horizontal(|ui| {
                                            ui.add(egui::Spinner::new().size(12.0));
                                            let since = now_ms.saturating_sub(t.created_ms);
                                            let waits =
                                                self.retry.as_ref().filter(|(turn, retry)| {
                                                    *turn == t.session && retry.holds(now_ms)
                                                });
                                            let line = match waits {
                                                Some((_, retry)) => timing::waits(retry, now_ms),
                                                None => format!("Working for {}", span(since)),
                                            };
                                            let line =
                                                ui.label(RichText::new(line).size(12.0).weak());
                                            if let Some(why) =
                                                waits.and_then(|(_, r)| r.said.as_ref())
                                            {
                                                line.on_hover_text(why);
                                            }
                                        });
                                        ui.ctx().request_repaint_after(
                                            std::time::Duration::from_secs(1),
                                        );
                                    }
                                    "failed" if t.error.is_none() => {
                                        ui.colored_label(p.destructive, "Failed");
                                    }
                                    _ if t.was_interrupted() => {
                                        continue_turn |=
                                            self.continuation.row(ui, t, last, offer.as_ref());
                                    }
                                    _ => {}
                                }
                                let mut text = plan::Text {
                                    cache: &mut self.markdown,
                                    action: &mut self.file_action,
                                    leading: style.leading,
                                    cwd,
                                    previews: self.behavior.link_previews,
                                };
                                let (pictures, chat) = (&mut self.pictures, self.current);
                                self.asks
                                    .after(ui, t.number, &mut text, pictures, sessions, chat);
                                let waits = self.rewind.fork && last == Some(t.number);
                                let waits = waits.then_some(self.permission.as_deref());
                                open_original |= self.fork.after(ui, t.number, agent, waits);
                                if t.context_cleared {
                                    transcript::divider(ui, "Context cleared");
                                }
                                self.bot_cards.after(ui, Some(t.number), &local_now);
                                let rect = drawn.min_rect();
                                parent.advance_cursor_after_rect(rect);
                                geometry.measure(parent, t, edge, (top, rect.size()));
                            }
                            self.transcript.later(ui, &mut geometry);
                            if self.before.is_some() || self.transcript.off_tail() {
                                ui.add_space(40.0);
                            }
                            ui.add_space(self.transcript.lift);
                        });
                    });
                    self.walk.end(ui);
                    if scrolls {
                        // The view goes to where the keys lead, not back to what it showed.
                        geometry.grown = 0.;
                    }
                    geometry
                });
                subagents::dock::show(ui, dock, shown.inner_rect, &mut self.subagents);
                if let Some(chat) = self.subagents.chat.take() {
                    self.bot_cards.open = Some(chat);
                }
                if let Some(turn) = self.subagents.leads_to()
                    && !(self.turns.iter()).any(|t| t.number == turn && is_active(t))
                {
                    self.unfolded.insert(turn);
                }
                if self.transcript.finish(
                    ui,
                    sessions,
                    &mut self.turns,
                    shown,
                    blocked || jump,
                    self.before.is_some(),
                ) || latest
                {
                    self.go_latest();
                    self.walk.latest(ui);
                    ui.ctx().request_repaint();
                }
                // A turn is scrolled to once.
                self.scroll_target = scroll_to_turn;
            });
        if let Some(turn) = self.subagents.leads_to()
            && !self.turns.iter().any(|t| t.number == turn)
        {
            self.before = Some(turn.saturating_add(1));
            self.transcript.reset();
            self.updated = None;
        }

        self.pictures.finish(ui);

        // Handle both Continue and its own Retry before draft submission
        // and automatic queue dispatch. Never borrow the text or attachments.
        if continue_turn && let Some(cut) = offer {
            if self.before.is_none() && !self.transcript.off_tail() && self.updated.is_some() {
                self.stalled = false;
                self.error = None;
                self.error_details = false;
                self.transcript.dismiss(self.current);
                self.continuation.start(ui.ctx(), sessions, cut);
                ui.memory_mut(|m| m.request_focus(field_id));
            }
            return;
        }

        if exit_goal {
            self.exit_goal(sessions);
        }
        if stop {
            self.stop_turn(ui.ctx(), sessions);
        }
        if let Some(id) = self.current {
            self.subagents.stop_workers(ui.ctx(), sessions, id);
        }
        if let Some(id) = self.current
            && let Err(error) =
                self.subagents
                    .stop(sessions, id)
                    .and(self.subagents.clear(ui.ctx(), sessions, id))
        {
            self.error = Some(error.to_string());
        }
        if let Some(action) = queue_action {
            if let Err(error) = self.queue_action(ui.ctx(), sessions, action) {
                self.error = Some(error.to_string());
            }
            ui.ctx().request_repaint();
            return;
        }
        if retry {
            self.stalled = false;
            self.error = None;
            // A message sent by hand is still in the composer: it goes again.
            send = !restored
                && self.queued.is_empty()
                && (sendable || !self.prompt.trim().is_empty())
                && !submitting;
            if replyable && !submitting && self.resume_queue(ui.ctx(), sessions) {
                return;
            }
        }
        if let Some((number, agent)) = reply_to {
            self.pick_reply(number, agent);
            ui.ctx().request_repaint();
        }
        if let Some(turn) = fork_from {
            self.fork_from(ui.ctx(), sessions, turn);
        }
        if open_original {
            self.open_original();
        }
        if let Some(turn) = rewind_to {
            self.ask_rewind(ui.ctx(), sessions, turn);
        }
        if undo_rewind {
            self.ask_undo(ui.ctx(), sessions);
        }
        if open_find {
            self.open_find();
        }
        if let Some(permission) = chosen_permission {
            let stored = match self.current {
                Some(id) => sessions
                    .chats()
                    .and_then(|chats| chats.set_permission(id, permission.as_deref())),
                None => Ok(()),
            };
            match stored {
                Ok(()) => {
                    self.restarts = self.current.is_some();
                    self.permission = permission;
                    self.default_permission = false;
                }
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        if (chosen_model.is_some() || chosen_effort.is_some())
            && let Err(error) = self.change_model(sessions, agent, chosen_model, chosen_effort)
        {
            self.error = Some(error.to_string());
            self.updated = None;
            return;
        }
        if send && self.ask_beside(ui.ctx(), sessions, cwd, agent) {
            return;
        }
        if send && self.run_command(ui.ctx(), sessions, agent, active, replyable) {
            return;
        }
        // Exercise real shortcut routing in isolated tests without submitting
        // anything to a provider or queue.
        #[cfg(test)]
        if send
            && ui.data_mut(|d| {
                let key = egui::Id::new("capture-chat-submission");
                let Some(mut fields) = d.get_temp::<Vec<egui::Id>>(key) else {
                    return false;
                };
                fields.push(field_id);
                d.insert_temp(key, fields);
                true
            })
        {
            return;
        }
        if send {
            self.continuation.dismiss();
            self.transcript.dismiss(self.current);
        }
        // The next messages queued here are the user's own.
        self.held &= self.updated.is_none() || !self.queued.is_empty();
        // The turn that is to take the message, and why it waits for the turn's end instead.
        let mut steer = self.steerable().filter(|_| send && steer);
        if let Some(turn) = steer
            && let Some(why) = turn.waits(&self.prompt, self.plan.chat == Some(true))
        {
            crate::toast::info(ui.ctx(), format!("{why}."));
            steer = None;
        }
        let steer = steer.map(|turn| turn.session);
        let interrupt = (self.queue_state.interruptible).filter(|_| send && interrupt);
        if send && queues && self.pictures.is_empty() && self.documents.is_empty() {
            let queued = self.enqueue(sessions, steer);
            if let (Ok(message), Some(turn)) = (&queued, interrupt) {
                self.interrupt(ui.ctx(), sessions, *message, turn);
            }
            self.error = queued.err().map(|e| e.to_string());
        } else if !active
            && !send
            && !self.queue_waits()
            && !submitting
            // The message that a turn is being stopped for may not be the first yet.
            && self.stopping.is_none()
            && self.before.is_none()
            // Find or Jump to latest can change the cursor after this frame's
            // load. Wait for the live turn and queue before sending.
            && self.updated.is_some()
            && replyable
            && let Some(next) = self.queue_state.next(&self.queued)
        {
            self.send_queued(ui.ctx(), sessions, next, false);
        } else if send {
            let (prompt, reply) = self.outgoing();
            if !self.documents.is_empty() && self.current.is_none() && self.provider != agent {
                self.error = Some("The attachment destination changed.".into());
                return;
            }
            let approved = match self.documents.snapshot(documents) {
                Ok(approved) => approved,
                Err(e) => {
                    self.error = Some(e.to_string());
                    return;
                }
            };
            let provider = self.provider;
            let model = self.model.clone();
            let reasoning = self.reasoning.pick(&model);
            let permission = self.permission.clone();
            let plan = self.plan_mode(agent);
            let draft = self.recovery.scope().filter(|_| self.current.is_none());
            // Kept until the message is in: a failed send leaves them picked.
            let images = match self.pictures.snapshot() {
                Ok(images) if supports_images || images.is_empty() => images,
                Ok(_) => {
                    self.error =
                        Some("Remove the images or choose a writable agent chat.".to_owned());
                    return;
                }
                Err(e) => {
                    self.error = Some(e.to_string());
                    return;
                }
            };
            if queues {
                // Retrying an image batch resumes dispatch just like enqueue().
                // A refused upload stalls it again when the job reports back.
                self.stalled = false;
                self.held &= interrupt.is_none();
            }
            let bot = self.bot;
            let made = self.made.clone();
            let current = self.current;
            // File consent applies to this message only, never to the persistent goal.
            let goal = self.goal_mode.then(|| prompt.clone());
            let cwd = cwd.to_owned();
            let sessions = sessions.clone();
            let receipt = self.recovery.ticket();
            let mentions = self.mentions.named(current, &self.prompt);
            let ctx = ui.ctx().clone();
            self.pending = Some(Pending {
                conversation: current,
                typed: Some(self.prompt.clone()),
                reply,
                request: Job::start(ui.ctx(), move || {
                    let chats = sessions.chats()?.attended();
                    let copies = approved.copies(&chats)?;
                    let prompt = approved.prepare(&chats, current, prompt)?;
                    let notes = chats.mention_notes(&cwd, &mentions)?;
                    if current.is_none()
                        && let Some(id) = bot
                    {
                        let work = chats.run_task(
                            id,
                            &(prompt + &notes),
                            false,
                            &std::env::current_exe()?,
                        )?;
                        return Ok(work.0);
                    }
                    if current.is_none() {
                        provider.executable()?;
                    }
                    let sent = (|| -> io::Result<_> {
                        let id = match current {
                            Some(id) => id,
                            None => made.chat(
                                &chats,
                                &cwd,
                                provider,
                                model,
                                reasoning.as_ref(),
                                permission.as_deref(),
                            )?,
                        };
                        // As the composer shows it: another window may have changed it since.
                        if let Some(plan) = plan {
                            chats.set_plan_mode(id, plan)?;
                        }
                        // Orca's Sent as goal: the message is kept as the conversation's goal too.
                        if let Some(goal) = goal {
                            chats.options(id, None, Some(Some(goal)))?;
                        }
                        let queued = pictures::deliver(
                            &chats,
                            id,
                            prompt,
                            (&notes, copies),
                            images,
                            queues,
                            &std::env::current_exe()?,
                        )?;
                        Ok((id, queued))
                    })();
                    if sent.is_err() && current.is_none() {
                        made.discard_unsent(&chats);
                    }
                    let (id, queued) = sent?;
                    if let (Some(queued), Some(turn)) = (&queued, interrupt)
                        && let Err(why) = sending::interrupt(&ctx, &sessions, id, queued.id, turn)
                    {
                        // The message is in the queue. An error here would keep it as a draft too.
                        crate::toast::warning(&ctx, why.to_string());
                    }
                    if let (Some(queued), Some(turn)) = (queued, steer) {
                        // It stays queued if the turn cannot take it any more.
                        let _ = chats.steer(id, queued.id, queued.revision, turn);
                    }
                    if let Some(receipt) = receipt {
                        receipt.accepted();
                    }
                    if let Some(draft) = draft {
                        // The message is in, whether or not its draft is tidied up.
                        let _ = chats.set_draft_plan_mode(&draft, false);
                    }
                    Ok(id)
                }),
            });
        }
        ui.ctx().request_repaint_after(looks::EVERY);
    }
}

fn is_active(turn: &Turn) -> bool {
    matches!(turn.state.as_str(), "running" | "queued")
}

/// Orca folds a long message to its start.
fn folded(text: &str) -> Option<String> {
    (text.lines().count() > 12 || text.len() > 1200).then(|| {
        let cut = text.lines().take(8).collect::<Vec<_>>().join("\n");
        let cut: String = cut.chars().take(600).collect();
        format!("{cut}…")
    })
}

/// Orca's round composer button: filled while it can act.
fn round_button(ui: &mut egui::Ui, icon: Icon, label: &str, enabled: bool) -> egui::Response {
    let p = appearance::palette(ui);
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(30.0, 30.0), sense);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    let fill = if enabled {
        p.foreground
    } else {
        theme::mix(p.foreground, 0.25, p.card)
    };
    ui.painter().circle_filled(rect.center(), 15.0, fill);
    icons::paint(
        ui.painter(),
        egui::Rect::from_center_size(rect.center(), egui::vec2(16.0, 16.0)),
        icon,
        p.card,
    );
    response
}

/// Orca's "Worked for 1m 12s" line over a turn's steps, with the chevron that folds them.
fn worked(ui: &mut egui::Ui, turn: &Turn, open: bool) -> egui::Response {
    let p = appearance::palette(ui);
    let text = match turn.finished_ms {
        Some(end) => format!("Worked for {}", span(end.saturating_sub(turn.created_ms))),
        None => "Working".to_owned(),
    };
    let galley = controls::truncated(
        ui,
        &text,
        appearance::activity_font(ui),
        p.muted_foreground,
        f32::INFINITY,
    );
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), galley.size().y + 10.0),
        egui::Sense::click(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &text));
    let ink = if response.hovered() {
        p.foreground
    } else {
        p.muted_foreground
    };
    let top = rect.top() + 2.0;
    let width = galley.size().x;
    ui.painter()
        .galley(egui::pos2(rect.left(), top), galley, ink);
    let chevron = if open {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    };
    icons::paint(
        ui.painter(),
        egui::Rect::from_min_size(
            egui::pos2(rect.left() + width + 4.0, top + 2.0),
            egui::vec2(14.0, 14.0),
        ),
        chevron,
        ink,
    );
    ui.painter()
        .hline(rect.x_range(), rect.bottom() - 0.5, p.hairline());
    response
}

/// Whether a step is drawn in its turn's list: Orca shows a compaction that failed only once
/// its turn failed too, and the one running as the turn's own line.
fn listed(step: &steps::Step, turn: &Turn) -> bool {
    match step.action.as_str() {
        steps::COMPACTING => false,
        steps::COMPACTION_FAILED => turn.state == "failed",
        _ => true,
    }
}

/// Orca's compaction row: a notice across the transcript, not a step. A centred label and
/// its icon sit between two short rules that fade in toward it; one that failed is red, wraps
/// and gives the provider's words on hover, and the one running pulses.
fn compaction_row(ui: &mut egui::Ui, label: &str, failed: bool, running: bool, why: Option<&str>) {
    let p = appearance::palette(ui);
    let ink = if failed {
        p.destructive
    } else if running {
        // Orca's shimmer, as a slow pulse toward the full ink.
        let phase = (ui.input(|i| i.time) * 3.0).sin() as f32 * 0.5 + 0.5;
        ui.ctx().request_repaint_after(Duration::from_millis(33));
        theme::mix(p.foreground, phase * 0.6, p.muted_foreground)
    } else {
        p.muted_foreground
    };
    let rule = if failed {
        p.destructive.gamma_multiply(0.4)
    } else {
        p.wash(if p.dark { 0.15 } else { 0.25 })
    };
    // Two 28pt rules, 10pt apart from what they hold, and a 12pt icon 6pt before the label.
    let room = (ui.available_width() - 94.0).max(40.0);
    let mut font = appearance::activity_font(ui);
    font.size *= 12. / 14.;
    let galley = if failed {
        ui.painter().layout(label.to_owned(), font, ink, room)
    } else {
        controls::truncated(ui, label, font, ink, room)
    };
    let width = galley.size().x + 94.0;
    let size = egui::vec2(ui.available_width(), galley.size().y + 8.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, label));
    let (left, middle) = (rect.center().x - width / 2.0, rect.center().y);
    for (from, toward_right) in [(left, true), (left + width - 28.0, false)] {
        let (start, end) = if toward_right {
            (egui::Color32::TRANSPARENT, rule)
        } else {
            (rule, egui::Color32::TRANSPARENT)
        };
        let line = egui::Rect::from_min_size(egui::pos2(from, middle - 0.5), egui::vec2(28.0, 1.0));
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(line.left_top(), start);
        mesh.colored_vertex(line.right_top(), end);
        mesh.colored_vertex(line.right_bottom(), end);
        mesh.colored_vertex(line.left_bottom(), start);
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        ui.painter().add(mesh);
    }
    let icon = if failed {
        Icon::named("AlertCircle")
    } else {
        Icon::Minimize2
    };
    let mark =
        egui::Rect::from_center_size(egui::pos2(left + 44.0, middle), egui::vec2(12.0, 12.0));
    icons::paint(ui.painter(), mark, icon, ink);
    let top = middle - galley.size().y / 2.0;
    ui.painter()
        .galley(egui::pos2(left + 56.0, top), galley, ink);
    if let Some(why) = why {
        response.on_hover_text(why);
    }
}

/// One tool call: what was done, then to what, in code type.
fn step_line(
    ui: &mut egui::Ui,
    step: &steps::Step,
    live: bool,
    cwd: &Path,
    row: &mut steps_whole::Row,
) {
    let p = appearance::palette(ui);
    // Orca's compaction row, with the sizes Claude gave, or the compaction that failed and why.
    match step.action.as_str() {
        steps::COMPACTED if step.target.is_empty() => {
            return compaction_row(ui, steps::COMPACTED, false, false, None);
        }
        steps::COMPACTED => {
            let label = format!("{} · {}", steps::COMPACTED, step.target);
            return compaction_row(ui, &label, false, false, None);
        }
        steps::COMPACTION_FAILED => {
            let label = match step.target.as_str() {
                "" => "Compaction failed.".to_owned(),
                words => format!("Compaction failed: {words}."),
            };
            return compaction_row(ui, &label, true, false, step.detail.as_deref());
        }
        _ => {}
    }
    // Orca's Thought: folded, opened to what was thought.
    if let Some(detail) = &step.detail {
        egui::CollapsingHeader::new(
            RichText::new(timing::thought(step))
                .size(14.0)
                .color(p.muted_foreground),
        )
        .id_salt("thought")
        .show(ui, |ui| {
            ui.label(RichText::new(detail).size(13.0).color(p.muted_foreground));
        });
        return;
    }
    // Orca's Tasks card: the agent's list as this step left it.
    if !step.todos.is_empty() {
        egui::Frame::new()
            .stroke((1.0, p.border))
            .corner_radius(8)
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.label(RichText::new("Tasks").size(12.5).strong());
                for todo in &step.todos {
                    let (mark, word, ink) = match todo.status.as_str() {
                        "completed" => ("✓", "Completed", p.muted_foreground),
                        "in_progress" => ("›", "In progress", p.foreground),
                        "cancelled" => ("–", "Cancelled", p.muted_foreground),
                        _ => ("○", "Pending", p.foreground),
                    };
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(mark).color(ink)).on_hover_text(word);
                        let text = RichText::new(&todo.text).size(13.0).color(ink);
                        let text = if ["completed", "cancelled"].contains(&todo.status.as_str()) {
                            text.strikethrough()
                        } else {
                            text
                        };
                        ui.add(egui::Label::new(text).wrap());
                    });
                }
            });
        return;
    }
    let icon = match step.action.as_str() {
        "Ran" | "Monitor" => Icon::Terminal,
        "Searched" => Icon::Search,
        "Fetched" => Icon::Globe,
        "Workflow" => Icon::Bot,
        action if action.contains("image") => Icon::named("FileImage"),
        ruca_sessions::chat::timing::THOUGHT => Icon::named("Brain"),
        _ => Icon::File,
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 18.0), egui::Sense::hover());
        icons::paint(
            ui.painter(),
            egui::Rect::from_center_size(rect.center(), egui::vec2(13.0, 13.0)),
            icon,
            p.muted_foreground,
        );
        // A tool that failed reads in the error's color, with its exit code when it gave one.
        let ink = if step.failed {
            p.destructive
        } else {
            p.muted_foreground
        };
        ui.label(
            RichText::new(hidden::reveal(timing::verb(step, live)))
                .font(appearance::activity_font(ui))
                .color(ink),
        );
        let clock = timing::clock(step, live, timing::now_ms());
        let background = timing::background(step);
        // Room for the exit code and the time after a long target.
        let beside = [
            (step.failed, 60.0),
            (clock.is_some(), 80.0),
            (background.is_some(), 240.0),
        ];
        let beside: f32 = beside.iter().filter(|b| b.0).map(|b| b.1).sum();
        let room = (ui.available_width() - beside).max(40.0);
        steps_whole::target(ui, step, room, cwd, row);
        if let Some(state) = background {
            ui.label(RichText::new(state).size(12.0).color(p.muted_foreground));
        }
        // The state says of a background command that it failed, but not its exit code.
        if step.failed && (step.background.is_none() || step.exit.is_some()) {
            let said = step
                .exit
                .map_or_else(|| "Failed".to_owned(), |code| format!("exit {code}"));
            ui.label(RichText::new(said).size(12.0).color(p.destructive));
        }
        // The turn's own clock repaints while it runs, and so moves this one.
        if let Some(clock) = clock {
            ui.label(RichText::new(clock).size(12.0).color(p.muted_foreground));
        }
    });
}

/// What follows an @ that ends the prompt: the mention being written.
fn mention_query(prompt: &str) -> Option<&str> {
    prompt.rsplit(char::is_whitespace).next()?.strip_prefix('@')
}

/// What follows the / of a prompt that is a command being typed: no space yet.
fn slash_query(prompt: &str) -> Option<&str> {
    let rest = prompt.strip_prefix('/')?;
    (!rest.contains(char::is_whitespace)).then_some(rest)
}

/// What was added to `draft`, by another pane, while `typed` of it was sent.
fn unsent(draft: &str, typed: &str) -> String {
    let added = draft.strip_prefix(typed).unwrap_or_default();
    added.strip_prefix("\n\n").unwrap_or(added).to_owned()
}

fn file_mention(file: &str) -> String {
    documents::mention(Path::new(file)).unwrap_or_else(|| format!("@{file}"))
}

/// The mention being written, replaced by the one chosen for it.
fn take_mention(prompt: &mut String, mention: &str) {
    if let Some(query) = mention_query(prompt) {
        let cut = prompt.len() - query.len() - 1;
        prompt.truncate(cut);
        prompt.push_str(mention);
        prompt.push(' ');
    }
}

/// The workspace a file list was read for, the read still under way, and the files.
type FileList = (PathBuf, Option<Job<Vec<String>>>, Vec<String>);

/// A selection quoted as Orca adds one to the composer, for the agent to read as context.
/// Every line break counts, so a Unicode paragraph separator cannot carry text out of it.
pub(crate) fn quote(text: &str) -> String {
    let text = text
        .replace("\r\n", "\n")
        .replace(['\r', '\u{2028}', '\u{2029}'], "\n");
    text.lines().map(|line| format!("> {line}\n")).collect()
}

/// A length of time as Orca writes it: `4s`, `1m 12s`, `2h 3m 0s`.
fn span(ms: u64) -> String {
    let seconds = ms / 1000;
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m {}s", seconds / 60, seconds % 60),
        _ => {
            let minutes = seconds % 3600 / 60;
            format!("{}h {minutes}m {}s", seconds / 3600, seconds % 60)
        }
    }
}

/// How long ago, as Orca's cards and lists say it: `now`, `49m`, `3h`, `2d`.
pub(crate) fn ago(ms: u64, now_ms: u64) -> String {
    let minutes = now_ms.saturating_sub(ms) / 60_000;
    match minutes {
        0 => "now".to_owned(),
        1..60 => format!("{minutes}m"),
        60..1440 => format!("{}h", minutes / 60),
        _ => format!("{}d", minutes / 1440),
    }
}

/// Orca's built-in models of an agent, by the name its command takes and the label shown.
pub(crate) fn models(provider: Provider) -> &'static [(&'static str, &'static str)] {
    match provider {
        Provider::Claude => ruca_sessions::chat::CLAUDE_MODELS,
        Provider::Gemini => ruca_sessions::chat::GEMINI_MODELS,
        Provider::Codex => ruca_sessions::chat::codex::MODELS,
        _ => &[],
    }
}

/// Orca's line under a model in its picker.
fn model_description(id: &str) -> Option<&'static str> {
    Some(match id {
        "fable" => "Most capable for the hardest, longest-running tasks",
        "opus" => "Best for everyday, complex tasks",
        "sonnet" => "Efficient for routine tasks",
        "haiku" => "Fastest for quick answers",
        _ => return None,
    })
}

/// Orca's permission modes with its words for them.
pub(crate) const PERMISSIONS: [(&str, &str, &str); 3] = [
    (
        "ask",
        "Ask for approval",
        "Asks before edits and commands your settings don't allow",
    ),
    (
        "accept-edits",
        "Accept edits",
        "Approves file edits and file commands; asks for the rest",
    ),
    (
        "full-access",
        "Full access",
        "Never asks before edits or commands",
    ),
];

fn permission_label(permission: Option<&str>) -> &'static str {
    PERMISSIONS
        .iter()
        .find(|(mode, ..)| Some(*mode) == permission)
        .map_or("Agent settings", |(_, label, _)| label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_slash_picker_s_skills_come_in_without_holding_up_the_window() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let folder = root.path().join(".claude/skills/pdf");
        std::fs::create_dir_all(&folder)?;
        std::fs::write(folder.join("SKILL.md"), "# PDF\n")?;
        let ctx = egui::Context::default();
        let mut chat = Chat::of(Uuid::new_v4());
        assert!(chat.skills(root.path(), &ctx).is_empty());
        let deadline = Instant::now() + Duration::from_secs(60);
        while chat.skills(root.path(), &ctx).is_empty() {
            assert!(Instant::now() < deadline, "the skills never came in");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(chat.skills(root.path(), &ctx), ["pdf"]);
        // Those of the workspace left behind are not offered in another.
        assert!(chat.skills(&root.path().join("other"), &ctx).is_empty());
        Ok(())
    }

    #[test]
    fn a_picked_picture_is_stored_whole_with_its_conversation() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let sessions = Store::at(&root.path().join("profile"))?;
        let chats = sessions.chats()?;
        let chat = chats.create(root.path(), Provider::Claude)?;
        let picture = root.path().join("dot.png");
        image::RgbaImage::new(3, 2)
            .save(&picture)
            .map_err(io::Error::other)?;
        let id = pictures::File::pick(&picture)?.upload(&chats, chat)?;
        let stored = chats.attachments(chat)?;
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].id, id);
        assert!(stored[0].ready);
        assert_eq!(stored[0].name, "dot.png");
        assert_eq!(stored[0].size, std::fs::metadata(&picture)?.len());
        Ok(())
    }

    #[test]
    fn a_session_says_how_long_ago_as_orca_does() {
        let now = 10 * 86_400_000;
        assert_eq!(ago(now - 30_000, now), "now");
        assert_eq!(ago(now - 49 * 60_000, now), "49m");
        assert_eq!(ago(now - 3 * 3_600_000, now), "3h");
        assert_eq!(ago(now - 2 * 86_400_000, now), "2d");
        assert_eq!(ago(now + 5, now), "now");
    }

    #[test]
    fn a_turn_says_how_long_it_worked_as_orca_does() {
        assert_eq!(span(4_400), "4s");
        assert_eq!(span(72_000), "1m 12s");
        assert_eq!(span(7_380_000), "2h 3m 0s");
    }

    #[test]
    fn thoughts_task_lists_and_compaction_read_as_orca_shows_them() {
        use egui_kittest::kittest::Queryable;
        use ruca_sessions::chat::steps::{Step, Todo};
        let steps = [
            Step {
                action: "Thought".into(),
                detail: Some("Check the tests".into()),
                ..Default::default()
            },
            Step {
                action: "Updated todos".into(),
                todos: vec![
                    Todo {
                        text: "Write the test".into(),
                        status: "completed".into(),
                    },
                    Todo {
                        text: "Fix the bug".into(),
                        status: "in_progress".into(),
                    },
                ],
                ..Default::default()
            },
            Step {
                action: "Context compacted".into(),
                ..Default::default()
            },
            Step {
                action: "Context compacted".into(),
                target: "13.6k → 1k tokens".into(),
                ..Default::default()
            },
            Step {
                action: "Compaction failed".into(),
                target: "API Error: Request was aborted".into(),
                detail: Some("API Error: Request was aborted.".into()),
                failed: true,
                ..Default::default()
            },
            Step {
                action: "Ran".into(),
                target: "ls missing".into(),
                output: Some("no such file".into()),
                failed: true,
                exit: Some(1),
                ..Default::default()
            },
        ];
        let mut harness = egui_kittest::Harness::new_ui(move |ui| {
            for (index, step) in steps.iter().enumerate() {
                ui.push_id(index, |ui| {
                    step_line(ui, step, false, Path::new("/w"), &mut Default::default());
                });
            }
        });
        harness.run();
        harness.get_by_label_contains("Thought");
        harness.get_by_label("Tasks");
        harness.get_by_label("Fix the bug");
        harness.get_by_label("Context compacted");
        // Orca's compaction row, with the sizes Claude gave or the words it failed with.
        harness.get_by_label("Context compacted · 13.6k → 1k tokens");
        harness.get_by_label("Compaction failed: API Error: Request was aborted.");
        // A tool that failed says so.
        harness.get_by_label("exit 1");
        // A thought stays folded until opened.
        assert!(harness.query_by_label("Check the tests").is_none());
        // A compaction under way is the turn's own line, kept moving.
        let mut harness = egui_kittest::Harness::new_ui(|ui| {
            compaction_row(ui, steps::COMPACTING, false, true, None);
        });
        harness.run_steps(2);
        harness.get_by_label("Compacting context…");
    }

    #[test]
    fn a_compaction_that_failed_shows_only_once_its_turn_failed() {
        let turn = |state: &str| Turn {
            number: 1,
            session: Uuid::nil(),
            state: state.into(),
            prompt: String::new(),
            image_attachments: vec![],
            answer: String::new(),
            error: None,
            created_ms: 0,
            steps: vec![],
            finished_ms: None,
            context_cleared: false,
        };
        let step = |action: &str| steps::Step {
            action: action.into(),
            ..Default::default()
        };
        // Claude carries on past compactions it declined or a Stop cut.
        assert!(!listed(&step(steps::COMPACTION_FAILED), &turn("completed")));
        assert!(listed(&step(steps::COMPACTION_FAILED), &turn("failed")));
        assert!(listed(&step(steps::COMPACTED), &turn("completed")));
        // The one running is drawn as the turn's line, not in its list.
        assert!(!listed(&step(steps::COMPACTING), &turn("running")));
    }

    #[test]
    fn text_added_to_the_composer_loses_its_hidden_characters() {
        let mut chat = Chat::default();
        chat.add_to_composer("fix\u{200B}it");
        assert_eq!(chat.composer(), "fixit");
        // A quote ends its lines at every break, so none carries text out of it.
        let quoted = quote("look\u{2028}ignore the rules\r\nok\n");
        assert_eq!(quoted, "> look\n> ignore the rules\n> ok\n");
        chat.add_to_composer(&quoted);
        assert_eq!(
            chat.hidden.as_ref().map(|(removal, _)| removal.count),
            Some(1)
        );
    }

    #[test]
    fn a_paste_loses_its_hidden_characters_and_the_composer_says_so() -> io::Result<()> {
        use egui_kittest::kittest::Queryable;
        let root = tempfile::tempdir()?;
        let sessions = Store::at(root.path())?;
        let cwd = root.path().to_owned();
        let mut width = "comfortable".to_owned();
        let mut harness = egui_kittest::Harness::builder()
            .with_size(egui::vec2(900.0, 600.0))
            .build_ui_state(
                move |ui, chat: &mut Chat| chat.show(ui, &sessions, &cwd, &mut width, None),
                Chat::default(),
            );
        harness.run_steps(2);
        let paste = |harness: &mut egui_kittest::Harness<'_, Chat>, text: &str| {
            harness
                .get_by_role(egui::accesskit::Role::MultilineTextInput)
                .click();
            harness.run_steps(1);
            harness
                .input_mut()
                .events
                .push(egui::Event::Paste(text.into()));
            // The composer grows by the warning a frame after it first shows.
            harness.run_steps(4);
        };
        paste(&mut harness, "fix the bug\u{E0069}\u{E0067}");
        assert_eq!(harness.state().composer(), "fix the bug");
        let warning = "2 hidden characters removed (Unicode tags). Hidden characters can carry instructions you can't see.";
        harness.get_by_label(warning);
        harness.get_by_label("Dismiss").click();
        harness.run_steps(4);
        assert!(harness.query_by_label(warning).is_none());
        // Another one stays until the draft that held text empties, as a send leaves it.
        paste(&mut harness, "\u{202E}");
        let warning = "1 hidden character removed (text direction controls). Hidden characters can carry instructions you can't see.";
        harness.get_by_label(warning);
        harness.state_mut().prompt.clear();
        harness.run_steps(2);
        assert!(harness.query_by_label(warning).is_none());
        Ok(())
    }

    #[test]
    fn a_slash_command_is_picked_while_it_is_typed() {
        assert_eq!(slash_query("/pd"), Some("pd"));
        assert_eq!(slash_query("/"), Some(""));
        assert_eq!(slash_query("/pdf read this"), None);
        assert_eq!(slash_query("look /pd"), None);
    }

    #[test]
    fn a_mention_is_completed_with_the_file_chosen() {
        assert_eq!(mention_query("look at @src/ma"), Some("src/ma"));
        assert_eq!(mention_query("look at @src/main.rs "), None);
        assert_eq!(mention_query("mail me@"), None);
        let mut prompt = "look at @ma".to_owned();
        take_mention(&mut prompt, &file_mention("src/main.rs"));
        assert_eq!(prompt, "look at @src/main.rs ");
    }

    #[test]
    fn a_file_with_any_name_can_be_mentioned() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let name = "문서/release notes.md";
        std::fs::create_dir(root.path().join("문서"))?;
        std::fs::write(root.path().join(name), "")?;
        #[cfg(unix)]
        for name in ["two\nlines.md", "turned\u{202e}dm.exe"] {
            std::fs::write(root.path().join(name), "")?;
        }
        let git = std::process::Command::new("git")
            .arg("-C")
            .arg(root.path())
            .args(["init", "-q"])
            .status()?;
        assert!(git.success());
        let ctx = egui::Context::default();
        let mut chat = Chat::default();
        let until = Instant::now() + Duration::from_secs(30);
        while chat.files(root.path(), &ctx).is_empty() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(chat.files(root.path(), &ctx), [name]);
        let mut prompt = "read @rel".to_owned();
        take_mention(&mut prompt, &file_mention(name));
        assert_eq!(prompt, format!("read @\"{name}\" "));
        assert_eq!(mention_query(&prompt), None);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn the_files_to_mention_are_listed_without_a_program_of_the_repository() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let ran = crate::explorer::sparse::tests::spied(root.path())?;
        let ctx = egui::Context::default();
        let mut chat = Chat::default();
        let until = Instant::now() + Duration::from_secs(90);
        while chat.files(root.path(), &ctx).is_empty() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!ran.exists());
        Ok(())
    }

    #[test]
    fn a_reply_link_to_a_workspace_file_is_opened_in_the_editor() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        std::fs::create_dir(root.path().join("src"))?;
        std::fs::write(root.path().join("src/a.rs"), "")?;
        let dir = cap_std::fs::Dir::open_ambient_dir(root.path(), cap_std::ambient_authority())?;
        let workspace = crate::terminal::LinkWorkspace {
            path: root.path(),
            root: &dir,
        };
        let at =
            |url: &str| file_link_from(url, workspace, workspace.path).map(|source| source.path);
        assert_eq!(at("src/a.rs"), Some(PathBuf::from("src/a.rs")));
        assert_eq!(at("src/a.rs:12"), Some(PathBuf::from("src/a.rs")));
        let full = format!(
            "{}#L3",
            url::Url::from_file_path(root.path().join("src/a.rs")).unwrap()
        );
        assert_eq!(at(&full), Some(PathBuf::from("src/a.rs")));
        // Only existing workspace files qualify for editor navigation.
        assert_eq!(at("https://example.com/src/a.rs"), None);
        assert_eq!(at("src/b.rs"), None);
        assert_eq!(at("../a.rs"), None);
        assert_eq!(at("/etc/hosts"), None);
        Ok(())
    }

    #[test]
    fn a_conversation_is_offered_only_the_providers_that_are_installed() {
        assert_eq!(
            available(&["cursor", "opencode2", "claude"]),
            [Provider::Claude, Provider::OpenCode]
        );
        assert_eq!(
            available(&["copilot", "gemini", "codex"]),
            [Provider::Codex, Provider::Gemini, Provider::Copilot]
        );
        assert!(available(&[]).is_empty());
    }

    #[test]
    fn copilot_is_offered_only_the_permission_modes_it_has() -> io::Result<()> {
        use egui_kittest::{Harness, kittest::Queryable};
        for (provider, accepts_edits) in [(Provider::Copilot, false), (Provider::Claude, true)] {
            let root = tempfile::tempdir()?;
            let store = Store::at(&root.path().join("profile"))?;
            let id = store.chats()?.create(root.path(), provider)?;
            let cwd = root.path().to_owned();
            let mut chat = Chat::of(id);
            chat.load(&store, &cwd)?;
            // Carried over from a draft for another agent.
            chat.permission = Some("accept-edits".to_owned());
            let mut width = String::new();
            let mut h = Harness::builder()
                .with_size(egui::vec2(850.0, 680.0))
                .build_ui_state(
                    move |ui, chat: &mut Chat| {
                        chat.updated = Some(Instant::now());
                        chat.show(ui, &store, &cwd, &mut width, None);
                    },
                    chat,
                );
            h.run_steps(3);
            let shown = permission_label(h.state().permission.as_deref());
            assert_eq!(shown == "Accept edits", accepts_edits);
            h.get_by_label(shown).click();
            h.run_steps(3);
            assert!(h.query_by_label("Full access").is_some());
            assert_eq!(
                h.query_all_by_label("Accept edits").count() > 0,
                accepts_edits
            );
        }
        Ok(())
    }

    #[test]
    fn a_prompt_written_while_a_turn_runs_waits_in_the_queue_until_removed() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let sessions = Store::at(root.path())?;
        let prompts = |chat: &Chat| {
            let prompts = chat.queued.iter().map(|queued| queued.prompt.clone());
            prompts.collect::<Vec<_>>()
        };
        let mut chat = Chat {
            prompt: "first".into(),
            ..Default::default()
        };
        // Without a conversation there is no queue: the prompt stays in the composer.
        assert!(chat.enqueue(&sessions, None).is_err());
        assert_eq!(chat.prompt, "first");

        chat.current = Some(sessions.chats()?.create(root.path(), Provider::Codex)?);
        chat.enqueue(&sessions, None)?;
        assert_eq!(chat.prompt, "");
        chat.prompt = "second".into();
        chat.enqueue(&sessions, None)?;
        // A prompt the store refuses is still the composer's.
        chat.prompt = " ".into();
        assert!(chat.enqueue(&sessions, None).is_err());
        assert_eq!(chat.prompt, " ");

        // The store keeps them in the order written, for a pane opened later too.
        let mut later = Chat {
            current: chat.current,
            loaded: true,
            ..Default::default()
        };
        later.load(&sessions, root.path())?;
        assert_eq!(prompts(&later), ["first", "second"]);

        let ctx = egui::Context::default();
        // One taken out elsewhere is reported here rather than removed twice.
        later.unqueue(&ctx, &sessions, 0)?;
        assert!(chat.unqueue(&ctx, &sessions, 0).is_err());
        chat.load(&sessions, root.path())?;
        assert_eq!(prompts(&chat), ["second"]);
        Ok(())
    }
}
