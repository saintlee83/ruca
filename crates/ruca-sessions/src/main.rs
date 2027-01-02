macro_rules! println {
    ($($line:tt)*) => { ruca_sessions::print_line(format_args!($($line)*)) };
}

mod account_cli;
mod attachment_cli;
mod bot_cli;
mod config_cli;
mod external_cli;
mod gate_cli;
mod github_webhook;
mod group_cli;
mod item_cli;
mod linear_webhook;
mod memory_cli;
mod queue_cli;
mod quick_cli;
mod run_cli;
mod slack_cli;
mod slack_webhook;
mod user_webhook;
mod webhook;
use clap::{Parser, Subcommand};
#[cfg(windows)]
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::{cursor, execute, terminal};
use ruca_sessions::{Session, State, Store, Uuid, chat::schedule::Dispatch};
use std::{
    env,
    ffi::OsString,
    io::{self, IsTerminal, Read, Write},
    path::PathBuf,
    time::Duration,
};

#[derive(Parser)]
#[command(name = env!("CARGO_BIN_NAME"), version, about = "Local restart-surviving ruca terminal sessions")]
struct Cli {
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    /// Register and revoke private Codex and Claude homes for explicitly selected local chats.
    Account {
        #[command(subcommand)]
        command: account_cli::AccountAction,
    },
    /// Report running, starting and lost workers, or change the durable admission limit.
    Capacity {
        #[arg(long,conflicts_with="clear",value_parser=clap::value_parser!(u16).range(1..=4096))]
        limit: Option<u16>,
        #[arg(long)]
        clear: bool,
    },
    /// Manage workspace runs of explicitly started local bot tasks.
    Run {
        #[arg(long, default_value = ".")]
        cwd: PathBuf,
        #[command(subcommand)]
        command: run_cli::RunCommand,
    },
    /// Exchange questions and answers for one local run.
    RunMail {
        #[arg(long, default_value = ".")]
        cwd: PathBuf,
        #[arg(long)]
        run: uuid::Uuid,
        #[command(subcommand)]
        command: ruca_sessions::chat::mailbox::Command,
    },
    /// Register, inspect and serve local user webhooks.
    #[command(subcommand)]
    Webhook(user_webhook::Action),
    /// Admit signed GitHub deliveries for one local event trigger.
    GithubWebhook(github_webhook::Args),
    /// Reply or react in the thread selected by an existing Slack event trigger.
    #[command(subcommand)]
    Slack(slack_cli::Command),
    /// Admit signed Slack Events API callbacks for one local event trigger.
    SlackWebhook(slack_webhook::Args),
    /// Admit signed Linear webhooks for one local event trigger.
    LinearWebhook(linear_webhook::Args),
    /// Dispatch due schedules and queued bot events, or control automatic dispatch for this profile.
    #[command(args_conflicts_with_subcommands = true)]
    Scheduler {
        /// Log sustained process growth without applying this dispatcher's pressure gate.
        #[arg(long)]
        observe_pressure: bool,
        #[command(subcommand)]
        control: Option<SchedulerControl>,
        /// Process one batch and exit.
        #[arg(long)]
        once: bool,
    },
    /// Manage workspace bots and launch user-requested tasks.
    Bot {
        #[command(subcommand)]
        command: bot_cli::BotAction,
    },
    /// Save or inspect terminal commands and agent prompt templates.
    Quick(quick_cli::Options),
    /// Import one desktop-format template from a file chosen by the owner.
    QuickImport(quick_cli::Import),
    /// Export one selected template to a new desktop-format JSON array.
    QuickExport(quick_cli::Export),
    /// Aggregate reported token counts for completed native turns by provider.
    Usage {
        #[arg(long, default_value = ".")]
        cwd: PathBuf,
        #[arg(long,default_value_t=30,value_parser=clap::value_parser!(u16).range(1..=366))]
        days: u16,
        #[arg(long)]
        through_ms: Option<u64>,
        #[arg(long)]
        daily: bool,
    },
    /// Create, import, and read local chats and submit provider turns.
    Chat {
        #[command(subcommand)]
        command: ChatAction,
    },
    /// Launch a shell or program in its own detached PTY.
    Start {
        #[arg(long, default_value = ".")]
        cwd: PathBuf,
        #[arg(last = true, allow_hyphen_values = true)]
        command: Vec<OsString>,
    },
    /// List running and historical sessions as JSON.
    List,
    /// Show session state, owner loss and exit code.
    Status { id: Uuid },
    /// Inspect one registered terminal's recovery state and history range.
    TerminalRecovery {
        #[arg(long)]
        worktree: PathBuf,
        id: Uuid,
    },
    /// Inspect launch identity and optionally check the live PTY's direct children.
    InspectProcess {
        id: Uuid,
        #[arg(long)]
        scan_children: bool,
    },
    /// Attach the current terminal. Control-] detaches and leaves the process running.
    Attach { id: Uuid },
    /// Print retained output. Raw mode includes original terminal control codes.
    Read {
        id: Uuid,
        #[arg(long)]
        raw: bool,
    },
    /// Queue text or bytes from stdin. --enter appends a carriage return.
    Send {
        id: Uuid,
        text: Option<String>,
        #[arg(long)]
        enter: bool,
    },
    /// Stop one interactive PTY after verifying the live set in its launch directory.
    StopExact {
        id: Uuid,
        #[arg(long, default_value = ".")]
        cwd: PathBuf,
        #[arg(long)]
        target_only: bool,
    },
    /// Stop the owner and its shell, keeping the transcript.
    Stop { id: Uuid },
}

#[derive(Subcommand)]
enum ChatAction {
    /// Review the most recent nonblocking question in a personal Codex conversation.
    AsyncQuestions {
        id: Uuid,
    },
    /// Hide exactly the displayed nonblocking question without sending a message.
    SkipAsyncQuestions {
        id: Uuid,
        #[arg(long)]
        item_id: String,
    },
    /// Search messages in the current context of one native conversation.
    Find {
        id: Uuid,
        #[command(flatten)]
        search: ruca_sessions::chat::find::Request,
    },
    /// Inspect or change a personal chat title at a reviewed revision.
    Title {
        id: Uuid,
        #[arg(long,requires="revision",conflicts_with_all=["regenerate","clear"])]
        name: Option<String>,
        /// Use the first visible user prompt, omitting internal provider context.
        #[arg(long, requires = "revision", conflicts_with = "clear")]
        regenerate: bool,
        #[arg(long, requires = "revision")]
        clear: bool,
        #[arg(long)]
        revision: Option<u64>,
    },
    /// Extract issue and review URLs from one completed agent answer.
    References {
        id: Uuid,
        #[arg(long)]
        turn: u64,
        /// Attach the recognized links and their agent origin to this chat's registered worktree.
        #[arg(long)]
        attach: bool,
    },
    /// Show or edit this conversation's persistent model and goal while it is idle.
    Options {
        id: Uuid,
        #[arg(long, conflicts_with = "clear_model")]
        model: Option<String>,
        #[arg(long)]
        clear_model: bool,
        #[arg(long, conflicts_with = "clear_goal")]
        goal: Option<String>,
        #[arg(long)]
        clear_goal: bool,
    },
    /// Save, edit, or explicitly send prompts waiting for this conversation.
    #[command(subcommand)]
    Queue(queue_cli::Action),
    /// Upload and read attachments in one private local chat.
    #[command(subcommand)]
    Attachment(attachment_cli::Action),
    /// Import a provider transcript or an Orca journal session as read-only history.
    Import {
        file: PathBuf,
        #[arg(
            long,
            value_enum,
            required_unless_present = "journal_session",
            conflicts_with = "journal_session"
        )]
        provider: Option<ruca_sessions::chat::Provider>,
        #[arg(long)]
        journal_session: Option<String>,
        /// Exact provider session ID inside an OpenCode SQLite backup.
        #[arg(long, requires = "provider", conflicts_with = "journal_session")]
        source_session: Option<String>,
        #[arg(long, default_value = ".")]
        cwd: PathBuf,
    },
    /// Create a conversation and print its ID.
    New {
        #[arg(long, default_value = ".")]
        cwd: PathBuf,
        #[arg(long, value_enum)]
        provider: ruca_sessions::chat::Provider,
        /// Pin this named account for every turn in this new conversation.
        #[arg(long)]
        account: Option<String>,
    },
    List,
    /// List sleeping independent chats without changing their state.
    Sleeping,
    /// Return one sleeping chat to the active list. Does not start a provider.
    Wake {
        id: Uuid,
    },
    /// List the live, one-time permission options for a Gemini image turn.
    Approvals {
        id: Uuid,
    },
    /// List pending single-choice Claude questions on an opted-in turn.
    Questions {
        id: Uuid,
    },
    /// Choose a displayed answer. Retry with the same request UUID if confirmation is missing.
    RespondToQuestion {
        id: Uuid,
        #[arg(long)]
        turn_id: Uuid,
        #[arg(long)]
        item_id: Uuid,
        #[arg(long)]
        expected_revision: u32,
        #[arg(long)]
        option_id: String,
        #[arg(long)]
        request_id: Uuid,
    },
    /// Record one of the options displayed by chat approvals.
    RespondToApproval {
        id: Uuid,
        #[arg(long)]
        turn_id: Uuid,
        #[arg(long)]
        item_id: Uuid,
        #[arg(long)]
        expected_revision: u32,
        #[arg(long)]
        option_id: String,
        #[arg(long)]
        request_id: Uuid,
    },
    /// Send a prompt, or read it from stdin. --wait prints the finished turn.
    Send {
        id: Uuid,
        /// Append this conversation's selected UTF-8 attachment to the provider prompt.
        #[arg(long = "attach-text")]
        attachments: Vec<Uuid>,
        /// Include a completed PNG or JPEG attachment from this chat.
        #[arg(long = "attach-image")]
        images: Vec<Uuid>,
        /// Give the agent a copy of a completed attachment of this chat, of any type.
        #[arg(long = "attach-file")]
        files: Vec<Uuid>,
        /// Allow interactive one-time decisions for this Gemini image turn only.
        #[arg(long, requires = "images")]
        interactive_approvals: bool,
        /// Enable Claude AskUserQuestion for this personal text turn only. Other tool requests are refused.
        #[arg(long, conflicts_with_all = ["images", "files", "attachments", "interactive_approvals"])]
        interactive_questions: bool,
        #[arg(long)]
        prompt: Option<String>,
        #[arg(long)]
        wait: bool,
    },
    /// Inspect the last context boundary and the current clear eligibility.
    Context {
        id: Uuid,
    },
    /// Start fresh on the next turn while preserving this chat's local history.
    ClearContext {
        id: Uuid,
        #[arg(long)]
        version: String,
        #[arg(long)]
        request_id: Uuid,
    },
    /// Close a particular structured provider turn while retaining the conversation.
    Close {
        id: Uuid,
        #[arg(long)]
        turn: u64,
    },
    /// Prepare the CLI argument list for an idle native thread without starting a process.
    PrepareResume {
        id: Uuid,
    },
    /// Review an imported transcript. Supply the version to remove only the stored read-only copy.
    RemoveImport {
        id: Uuid,
        #[arg(long)]
        version: Option<String>,
    },
    /// Prepare the latest host-local handoff file or continuation prompts from one saved chat.
    PrepareHandoff {
        id: Uuid,
        #[arg(long)]
        prompts: bool,
    },
    /// List saved history with recent message previews and a conditional freshness fingerprint.
    VaultList {
        #[arg(long, conflicts_with="unlimited",value_parser=clap::value_parser!(u16).range(..=2000))]
        limit: Option<u16>,
        #[arg(long)]
        unlimited: bool,
        #[arg(long)]
        path: Vec<String>,
        #[arg(long, requires = "path")]
        scope_only: bool,
        #[arg(long)]
        after_fingerprint: Option<String>,
        #[arg(long)]
        force: bool,
    },
    /// Read the names or first visible prompts of recorded Claude or Codex sessions.
    Titles {
        #[arg(long, value_parser = ["claude", "codex"])]
        agent: String,
        #[arg(required = true, num_args=1..=64)]
        ids: Vec<String>,
    },
    /// Search stored user and assistant text in the owner's profile.
    Search {
        query: String,
        #[arg(long, value_enum, visible_alias = "agent")]
        provider: Option<ruca_sessions::chat::Provider>,
        #[arg(long, visible_alias = "path")]
        cwd: Option<PathBuf>,
        #[arg(long)]
        before: Option<u64>,
        #[arg(long, default_value_t = 25)]
        limit: u16,
    },
    /// Inspect session indexing consent and counts or enable or disable search.
    SearchConsent {
        #[arg(long, conflicts_with = "disable")]
        enable: bool,
        #[arg(long)]
        disable: bool,
    },
    /// Inspect the derived text index or remove it until the next search. What the search of sessions
    /// outside Ruca copied goes with it.
    SearchIndex {
        #[arg(long)]
        clear: bool,
    },
    /// Prepare a private, standalone handoff snapshot. Prints its path and an owner prompt.
    Handoff {
        id: Uuid,
        /// Include this many recent completed or imported turns. Defaults to 12.
        #[arg(long, conflicts_with = "full")]
        limit: Option<u16>,
        /// Include every retained turn and its full stored text, up to 64 MiB.
        #[arg(long)]
        full: bool,
    },
    /// Print recent turns in chronological order. Use --before to page back.
    History {
        id: Uuid,
        #[arg(long)]
        before: Option<u64>,
        #[arg(long, default_value_t = 25)]
        limit: u16,
    },
    /// Stop the active local provider process.
    Cancel {
        id: Uuid,
    },
}

fn chat(store: &Store, action: ChatAction) -> io::Result<()> {
    let chats = store.chats()?;
    match action {
        ChatAction::AsyncQuestions { id } => {
            println!("{}", serde_json::json!({"card":chats.async_questions(id)?}))
        }
        ChatAction::SkipAsyncQuestions { id, item_id } => println!(
            "{}",
            serde_json::json!({"ok":true,"changed":chats.skip_async_questions(id,&item_id)?})
        ),
        ChatAction::Find { id, search } => println!("{:#}", chats.find_messages(id, &search)?),
        ChatAction::Import {
            file,
            provider,
            journal_session,
            source_session,
            cwd,
        } => {
            println!(
                "{}",
                chats.import_source(
                    &file,
                    provider,
                    journal_session.as_deref(),
                    source_session.as_deref(),
                    &cwd
                )?
            )
        }
        ChatAction::New {
            cwd,
            provider,
            account,
        } => println!(
            "{}",
            chats.create_with_account(&cwd, provider, account.as_deref())?
        ),
        ChatAction::Context { id } => println!(
            "{}",
            serde_json::to_string_pretty(&chats.chat_context(id)?)?
        ),
        ChatAction::ClearContext {
            id,
            version,
            request_id,
        } => println!(
            "{}",
            serde_json::to_string_pretty(&chats.clear_chat_context(id, &version, request_id)?)?
        ),
        ChatAction::Close { id, turn } => println!(
            "{}",
            serde_json::json!({"turn":turn,"stopped":chats.close_chat_turn(id,turn)?,"closed":true})
        ),
        ChatAction::PrepareResume { id } => println!(
            "{}",
            serde_json::to_string_pretty(&chats.prepare_session_resume(id)?)?
        ),
        ChatAction::RemoveImport { id, version } => {
            let reply = match version {
                None => serde_json::to_value(chats.review_import_removal(id)?)?,
                Some(key) => {
                    serde_json::json!({"chat":id,"deleted":true,"originalDeleted":false,"replayed":!chats.remove_import(id,&key)?})
                }
            };
            println!("{}", serde_json::to_string_pretty(&reply)?);
        }
        ChatAction::PrepareHandoff { id, prompts } => println!(
            "{}",
            serde_json::to_string_pretty(&chats.history_handoff(id, None, None, prompts)?)?
        ),
        ChatAction::VaultList {
            limit,
            unlimited,
            path,
            scope_only,
            after_fingerprint,
            force,
        } => {
            let params = serde_json::json!({"limit":limit,"unlimited":unlimited,"scopePaths":path,"scopeOnly":scope_only,
                "afterFingerprint":after_fingerprint,"force":force});
            println!(
                "{}",
                serde_json::to_string_pretty(&chats.vault_list(params, None)?)?
            );
        }
        ChatAction::Titles { agent, ids } => {
            use ruca_sessions::chat::vault_titles::TitleRequest;
            let requests = ids
                .into_iter()
                .map(|session_id| TitleRequest {
                    agent: agent.clone(),
                    session_id,
                    transcript_path: None,
                })
                .collect::<Vec<_>>();
            println!(
                "{}",
                serde_json::json!({"titles":chats.session_titles(&requests,None)?})
            );
        }
        ChatAction::Title {
            id,
            name,
            regenerate,
            clear,
            revision,
        } => {
            use ruca_sessions::chat::titles::Change;
            let change = match (name, regenerate, clear) {
                (Some(name), false, false) => Some(Change::Rename(name)),
                (None, true, false) => Some(Change::Regenerate),
                (None, false, true) => Some(Change::Clear),
                _ => None,
            };
            let result = match (revision, change) {
                (Some(revision), Some(change)) => chats.change_title(id, revision, change)?,
                (None, None) => chats.chat_title(id)?,
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Select one title change and provide the current --revision",
                    ));
                }
            };
            println!("{}", serde_json::to_string_pretty(&result)?);
        }
        ChatAction::List => println!("{}", serde_json::to_string_pretty(&chats.list()?)?),
        ChatAction::Sleeping => println!(
            "{}",
            serde_json::to_string_pretty(&chats.sleeping_chats()?)?
        ),
        ChatAction::Wake { id } => println!(
            "{}",
            serde_json::json!({"sessionId":id,"changed":chats.wake_chat(id)?})
        ),
        ChatAction::Approvals { id } => {
            let offers = chats.pending_approvals(id)?;
            println!("{}", serde_json::json!({"sessionId":id,"approvals":offers}));
        }
        ChatAction::Questions { id } => {
            let offers = chats.pending_questions(id)?;
            println!("{}", serde_json::json!({"sessionId":id,"questions":offers}));
        }
        ChatAction::RespondToQuestion {
            id,
            turn_id,
            item_id,
            expected_revision,
            option_id,
            request_id,
        } => {
            let receipt = chats.respond_to_question(
                id,
                turn_id,
                item_id,
                expected_revision,
                &option_id,
                request_id,
            )?;
            println!("{}", serde_json::to_string_pretty(&receipt)?);
        }
        ChatAction::RespondToApproval {
            id,
            turn_id,
            item_id,
            expected_revision,
            option_id,
            request_id,
        } => {
            if ruca_sessions::chat::Chats::called_by_agent() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "An agent cannot answer a permission request. Its user does, in a terminal of their own.",
                ));
            }
            let receipt = chats.respond_to_approval(
                id,
                turn_id,
                item_id,
                expected_revision,
                &option_id,
                request_id,
            )?;
            println!("{}", serde_json::to_string_pretty(&receipt)?);
        }
        ChatAction::References { id, turn, attach } => println!(
            "{}",
            serde_json::to_string_pretty(&chats.turn_references(id, turn, attach)?)?
        ),
        ChatAction::History { id, before, limit } => println!(
            "{}",
            serde_json::to_string_pretty(&chats.history(id, before, limit)?)?
        ),
        ChatAction::Search {
            query,
            provider,
            cwd,
            before,
            limit,
        } => println!(
            "{}",
            serde_json::to_string_pretty(&chats.search(
                &query,
                provider,
                cwd.as_deref(),
                before,
                limit
            )?)?
        ),
        ChatAction::SearchConsent { enable, disable } => {
            if enable || disable {
                chats.configure_vault_search(enable)?;
                chats.index_messages(|_, _| true)?;
            }
            let status = chats.vault_search_status()?;
            println!("{}", serde_json::to_string_pretty(&status)?);
        }
        ChatAction::SearchIndex { clear } => {
            if clear {
                chats.clear_search_index()?;
                chats.index_messages(|_, _| true)?;
            }
            println!("{}", serde_json::to_string_pretty(&chats.search_status()?)?);
        }
        ChatAction::Handoff { id, limit, full } => {
            use ruca_sessions::chat::vault::HandoffScope;
            let scope = if full {
                HandoffScope::Full
            } else {
                HandoffScope::Recent(limit.unwrap_or(12))
            };
            println!(
                "{}",
                serde_json::to_string_pretty(&chats.handoff_snapshot(id, scope)?)?
            );
        }
        ChatAction::Cancel { id } => {
            chats.cancel(id)?;
        }
        ChatAction::Options {
            id,
            model,
            clear_model,
            goal,
            clear_goal,
        } => {
            let model = if clear_model {
                Some(None)
            } else {
                model.map(Some)
            };
            let goal = if clear_goal {
                Some(None)
            } else {
                goal.map(Some)
            };
            println!(
                "{}",
                serde_json::to_string_pretty(&chats.options(id, model, goal)?)?
            );
        }
        ChatAction::Queue(action) => queue_cli::run(&chats, action)?,
        ChatAction::Attachment(action) => attachment_cli::run(&chats, action)?,
        ChatAction::Send {
            id,
            prompt,
            wait,
            attachments,
            images,
            files,
            interactive_approvals,
            interactive_questions,
        } => {
            let prompt = attachment_cli::with_text(&chats, id, read_prompt(prompt)?, &attachments)?;
            let prompt = chats.with_stored_files(id, &prompt, &files)?;
            let exe = env::current_exe()?;
            let number = if interactive_questions {
                chats.send_with_interactive_questions(id, &prompt, &exe)?
            } else if interactive_approvals {
                chats.send_with_interactive_approvals(id, &prompt, &exe, &images)?
            } else {
                chats.send_with_images(id, &prompt, &exe, &images)?
            };
            if wait {
                let turn = wait_turn(&chats, id, number)?;
                println!("{}", serde_json::to_string_pretty(&turn)?);
                check_turn(&turn)?;
            } else {
                println!("{number}");
            }
        }
    }
    Ok(())
}
fn read_prompt(prompt: Option<String>) -> io::Result<String> {
    if let Some(prompt) = prompt {
        return Ok(prompt);
    }
    let mut text = String::new();
    io::stdin()
        .lock()
        .take(128 * 1024 + 1)
        .read_to_string(&mut text)?;
    Ok(text)
}
fn wait_turn(
    chats: &ruca_sessions::chat::Chats,
    id: Uuid,
    number: u64,
) -> io::Result<ruca_sessions::chat::Turn> {
    loop {
        let turn = chats
            .history(id, Some(number + 1), 1)?
            .pop()
            .filter(|t| t.number == number)
            .ok_or_else(|| io::Error::other("turn disappeared"))?;
        if !matches!(turn.state.as_str(), "running" | "queued") {
            return Ok(turn);
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}
fn check_turn(turn: &ruca_sessions::chat::Turn) -> io::Result<()> {
    if turn.state == "completed" {
        Ok(())
    } else {
        Err(io::Error::other("provider turn did not complete"))
    }
}
fn main() {
    if ruca_sessions::run_worker_if_requested() {
        return;
    }
    if let Err(err) = run(Cli::parse()) {
        eprintln!("ruca-session: {err}");
        std::process::exit(1)
    }
}
#[derive(Subcommand)]
enum SchedulerControl {
    /// Show the persistent pause timestamp, or null when dispatch is enabled.
    Status,
    /// Stop claiming new work. In-flight work can finish.
    Pause,
    /// Allow schedulers to claim pending work again.
    Resume,
}

fn run(cli: Cli) -> io::Result<()> {
    // Inspecting a missing session must not initialize a sessions directory.
    let store = match &cli.action {
        Action::TerminalRecovery { worktree, id } => {
            let catalog = ruca_workspace::Store::open_default()?;
            let state = ruca_sessions::terminal_recovery::inspect(&catalog, worktree, *id)?;
            println!("{}", serde_json::to_string_pretty(&state)?);
            return Ok(());
        }
        _ => Store::open_default()?,
    };
    match cli.action {
        Action::TerminalRecovery { .. } => unreachable!("handled before opening the session store"),
        Action::Webhook(action) => user_webhook::run(store, action)?,
        Action::GithubWebhook(args) => github_webhook::run(store, args)?,
        Action::Slack(command) => slack_cli::run(&store, command)?,
        Action::SlackWebhook(args) => slack_webhook::run(store, args)?,
        Action::LinearWebhook(args) => linear_webhook::run(store, args)?,
        Action::Run { cwd, command } => run_cli::run(&store.chats()?, &cwd, command)?,
        Action::RunMail { cwd, run, command } => {
            let chats = store.chats()?;
            let reply = command.execute(|request| chats.run_mail(&cwd, run, request))?;
            println!("{}", serde_json::to_string(&reply)?);
        }
        Action::Scheduler {
            once,
            control,
            observe_pressure,
        } => {
            let mut chats = store.chats()?;
            chats.observe_scheduler_pressure(observe_pressure);
            if let Some(control) = control {
                let (state, critical) = match control {
                    SchedulerControl::Status => chats.scheduler_snapshot(false)?,
                    SchedulerControl::Pause => (Some(chats.pause_scheduler()?), false),
                    SchedulerControl::Resume => (None, chats.scheduler_snapshot(true)?.1),
                };
                let mut report = serde_json::json!({"pausedSinceMs":state.map(|s|s.since)});
                if critical {
                    report["rucaPressureCritical"] = true.into();
                }
                if let Some(pause) = state {
                    report["reason"] = serde_json::to_value(pause.reason)?;
                }
                println!("{report}");
                return Ok(());
            }
            let exe = env::current_exe()?;
            let shutdown = store.closing();
            #[cfg(unix)]
            for signal in [libc::SIGTERM, libc::SIGINT] {
                signal_hook::flag::register(signal, shutdown.clone())?;
            }
            // One that cannot be read comes with every pass, and is told of once.
            let unread = |run: &Dispatch| Some((run.schedule, run.unread()?.to_owned()));
            let mut told = None;
            while !shutdown.load(std::sync::atomic::Ordering::Relaxed) {
                match chats.dispatch_due(&exe) {
                    Ok(mut events) => {
                        // Nothing else would start a run whose precheck this pass began.
                        while once
                            && chats.precheck_pending()?
                            && !shutdown.load(std::sync::atomic::Ordering::Relaxed)
                        {
                            std::thread::sleep(Duration::from_secs(1));
                            for run in chats.dispatch_checked(&exe)? {
                                let why = unread(&run);
                                if why.is_none() || events.iter().all(|e| unread(e) != why) {
                                    events.push(run);
                                }
                            }
                        }
                        let why = events.iter().find_map(unread);
                        if why.is_some() && why == told {
                            events.retain(|run| run.unread().is_none());
                        }
                        told = why;
                        if once || !events.is_empty() {
                            println!("{}", serde_json::to_string(&events)?);
                        }
                        if once {
                            if events.iter().any(|e| e.error.is_some()) {
                                return Err(io::Error::other("one or more tasks could not start"));
                            }
                            break;
                        }
                    }
                    Err(e) if once => return Err(e),
                    Err(e) => {
                        eprintln!("ruca-session scheduler: {e}");
                        std::thread::sleep(Duration::from_secs(4));
                    }
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        }
        Action::Bot { command } => bot_cli::run(&store, command)?,
        Action::Account { command } => account_cli::run(&store.chats()?, command)?,
        Action::Quick(opt) => quick_cli::run(&store, opt.repo.as_deref(), opt.command.mutation())?,
        Action::QuickImport(opt) => quick_cli::import(&store, opt)?,
        Action::QuickExport(opt) => quick_cli::export(&store, opt)?,
        Action::Usage {
            cwd,
            days,
            through_ms,
            daily,
        } => {
            let report = store
                .chats()?
                .workspace_usage(&cwd, days, through_ms, daily)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        Action::Chat { command } => chat(&store, command)?,
        Action::Start { cwd, command } => println!(
            "{}",
            store.start(&cwd, &command, &env::current_exe()?)?.id()
        ),
        Action::Capacity { limit, clear } => {
            let setting = if clear { Some(None) } else { limit.map(Some) };
            println!(
                "{}",
                serde_json::to_string_pretty(&store.capacity(setting)?)?
            );
        }
        Action::List => println!("{}", serde_json::to_string_pretty(&store.list()?)?),
        Action::Status { id } => println!(
            "{}",
            serde_json::to_string_pretty(&store.open(id)?.info()?)?
        ),
        Action::InspectProcess { id, scan_children } => println!(
            "{}",
            serde_json::to_string_pretty(&store.open(id)?.inspect_process(scan_children)?)?
        ),
        Action::Read { id, raw } => {
            let data = store.open(id)?.transcript()?;
            let mut out = io::stdout().lock();
            ruca_sessions::written(if raw {
                out.write_all(&data)
            } else {
                out.write_all(ruca_sessions::plain_transcript(&data).as_bytes())
            });
        }
        Action::Send { id, text, enter } => {
            let mut data = match text {
                Some(s) => s.into_bytes(),
                None => {
                    let mut buf = vec![];
                    io::stdin()
                        .lock()
                        .take(1024 * 1024 + 1)
                        .read_to_end(&mut buf)?;
                    buf
                }
            };
            if enter {
                data.push(b'\r')
            }
            store.open(id)?.send(&data)?;
        }
        Action::StopExact {
            id,
            cwd,
            target_only,
        } => {
            let cwd = cwd.canonicalize()?;
            let directory = ruca_sessions::control::open_directory(&cwd)?;
            let stopped = store.stop_exact(&cwd, &directory, id, target_only)?;
            println!("{}", serde_json::to_string(&stopped)?);
        }
        Action::Stop { id } => {
            let session = store.open(id)?;
            session.stop()?;
            let deadline = std::time::Instant::now() + Duration::from_secs(15);
            session.wait_stopped(deadline)?;
        }
        Action::Attach { id } => attach(store.open(id)?)?,
    }
    Ok(())
}

struct Restore;
impl Drop for Restore {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), terminal::LeaveAlternateScreen, cursor::Show);
        let _ = terminal::disable_raw_mode();
    }
}
fn attach(mut session: Session) -> io::Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(io::Error::other("attach requires an interactive terminal"));
    }
    if session.info()?.state != State::Running {
        return Err(io::Error::other(
            "session has ended; use read for the retained transcript",
        ));
    }
    terminal::enable_raw_mode()?;
    let _restore = Restore;
    let mut stdout = io::stdout();
    execute!(stdout, terminal::EnterAlternateScreen)?;
    let (cols, rows) = terminal::size()?;
    session.resize(rows, cols)?;
    #[cfg(unix)]
    let mut size = (cols, rows);
    let mut revision = u64::MAX;
    loop {
        if let Some(s) = session.screen_since(revision)? {
            revision = s.revision;
            stdout.write_all(b"\x1b[0m\x1b[2J\x1b[H")?;
            stdout.write_all(&s.bytes)?;
            stdout.flush()?;
        }
        if session.info()?.state != State::Running {
            return Ok(());
        }
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            let stdin = io::stdin();
            let mut poll = libc::pollfd {
                fd: stdin.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let ready = unsafe { libc::poll(&mut poll, 1, 45) };
            if ready < 0 {
                let e = io::Error::last_os_error();
                if e.kind() != io::ErrorKind::Interrupted {
                    return Err(e);
                }
            } else if ready > 0 {
                let mut buf = [0; 4096];
                let n = stdin.lock().read(&mut buf)?;
                let detach = buf[..n].iter().position(|b| *b == 0x1d);
                let bytes = &buf[..detach.unwrap_or(n)];
                if !bytes.is_empty() {
                    session.send(bytes)?;
                }
                if n == 0 || detach.is_some() {
                    return Ok(());
                }
            }
            let new = terminal::size()?;
            if new != size {
                session.resize(new.1, new.0)?;
                size = new;
            }
        }
        #[cfg(windows)]
        {
            if !event::poll(Duration::from_millis(45))? {
                continue;
            }
            match event::read()? {
                Event::Resize(cols, rows) => session.resize(rows, cols)?,
                Event::Key(key) if key.kind != KeyEventKind::Release => {
                    if key.modifiers.contains(KeyModifiers::CONTROL)
                        && key.code == KeyCode::Char(']')
                    {
                        return Ok(());
                    }
                    let bytes = key_bytes(key);
                    if !bytes.is_empty() {
                        session.send(&bytes)?
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(windows)]
fn key_bytes(key: KeyEvent) -> Vec<u8> {
    let mut bytes = Vec::new();
    if key.modifiers.contains(KeyModifiers::ALT) {
        bytes.push(0x1b)
    }
    match key.code {
        KeyCode::Char(c) if key.modifiers.contains(KeyModifiers::CONTROL) && c.is_ascii() => {
            bytes.push(c.to_ascii_uppercase() as u8 & 0x1f)
        }
        KeyCode::Char(c) => bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
        code => bytes.extend_from_slice(match code {
            KeyCode::Enter => b"\r",
            KeyCode::Esc => b"\x1b",
            KeyCode::Backspace => b"\x7f",
            KeyCode::Tab => b"\t",
            KeyCode::BackTab => b"\x1b[Z",
            KeyCode::Up => b"\x1b[A",
            KeyCode::Down => b"\x1b[B",
            KeyCode::Left => b"\x1b[D",
            KeyCode::Right => b"\x1b[C",
            KeyCode::Home => b"\x1b[H",
            KeyCode::End => b"\x1b[F",
            KeyCode::Delete => b"\x1b[3~",
            KeyCode::Insert => b"\x1b[2~",
            KeyCode::PageUp => b"\x1b[5~",
            KeyCode::PageDown => b"\x1b[6~",
            _ => b"",
        }),
    }
    bytes
}
