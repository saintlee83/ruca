//! The origin host seals these commands for the selected worker host.
//! A direct runtime pairing alone grants no worker operation.
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const CAPABILITY: &str = "ruca.runs.peerWorker.v1";
pub const LIVE: &str = "ruca.runs.peerWorkerLive.v1";
pub const RELAY: &str = "ruca.runs.peerWorkerMail.v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Start,
    Show,
    Fleet,
    Read,
    Output,
    Retain,
    Release,
    Stop,
    Pull,
    Import,
    Ack,
}

impl Action {
    pub fn method(self) -> &'static str {
        match self {
            Self::Start => "orchestration.federationAttachStart",
            Self::Show => "orchestration.federationShow",
            Self::Fleet => "orchestration.federationFleetSnapshot",
            Self::Read => "orchestration.federationRead",
            Self::Output => "orchestration.federationReadOutput",
            Self::Retain => "orchestration.federationRetain",
            Self::Release => "orchestration.federationRelease",
            Self::Stop => "orchestration.federationStop",
            Self::Pull => "orchestration.federationPull",
            Self::Import => "orchestration.federationImport",
            Self::Ack => "orchestration.federationAck",
        }
    }

    pub fn is_relay(self) -> bool {
        matches!(self, Self::Pull | Self::Import | Self::Ack)
    }
}

#[derive(clap::Subcommand, Serialize, Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Command {
    /// Start only this approved saved task. Retry with the same UUID after a lost response.
    Start {
        dispatch: Uuid,
        #[arg(long)]
        request_id: Uuid,
    },
    /// Inspect the original dispatch without reading its prompt or answer.
    Show { dispatch: Uuid },
    /// Observe up to 16 exact workers on the same host.
    Fleet {
        #[arg(required=true,num_args=1..=16)]
        dispatches: Vec<Uuid>,
    },
    /// Read just the assistant text of this running worker, including provisional messages.
    Read {
        dispatch: Uuid,
        #[arg(long)]
        run: Uuid,
        #[arg(long)]
        session: Uuid,
        /// Use nextCursor from the previous page. Omit to start over.
        #[arg(long)]
        cursor: Option<String>,
        /// Maximum number of Unicode characters. Each page fits 60 KiB of escaped text.
        #[arg(long, default_value_t = 61_440, value_parser=clap::value_parser!(u16).range(1..=61_440))]
        limit: u16,
    },
    /// Read a UTF-8 page of one approved, completed answer.
    ReadOutput {
        dispatch: Uuid,
        #[arg(long, default_value_t = 0)]
        offset: usize,
    },
    /// Keep a settled worker in the remote dock.
    Retain { dispatch: Uuid },
    /// Release a settled worker without deleting its history.
    Release { dispatch: Uuid },
    /// Stop only the original worker. Cannot override the user's keep-open protection.
    Stop { dispatch: Uuid },
    /// Store questions from this worker. Does not mark the operator's inbox read.
    Pull {
        dispatch: Uuid,
        #[arg(long)]
        run: Uuid,
        #[arg(long)]
        session: Uuid,
        #[arg(long, conflicts_with = "replay_unacknowledged")]
        after_sequence: Option<u64>,
        #[arg(long)]
        replay_unacknowledged: bool,
        #[arg(long, default_value_t = 16, value_parser=clap::value_parser!(u16).range(1..=16))]
        limit: u16,
    },
    /// Acknowledge a contiguous prefix already stored by this home host.
    Ack {
        dispatch: Uuid,
        #[arg(long)]
        run: Uuid,
        #[arg(long)]
        session: Uuid,
        #[arg(long, value_parser=clap::value_parser!(u64).range(1..))]
        through_sequence: u64,
        // Supplied by the durable home inbox, never by a CLI flag.
        #[arg(skip)]
        message_id: Option<Uuid>,
    },
    /// Answer a pulled question. On retry, use the original request ID and omit the body.
    Import {
        dispatch: Uuid,
        #[arg(long)]
        run: Uuid,
        #[arg(long)]
        session: Uuid,
        #[arg(long)]
        question: Uuid,
        #[arg(long)]
        request_id: Uuid,
        #[arg(long, conflicts_with = "body_file")]
        #[serde(skip)]
        body: Option<String>,
        #[arg(long)]
        #[serde(skip)]
        body_file: Option<std::path::PathBuf>,
        #[arg(skip)]
        sequence: u64,
        #[arg(skip)]
        payload: String,
    },
}
impl Command {
    pub fn action(&self) -> Action {
        match self {
            Self::Start { .. } => Action::Start,
            Self::Show { .. } => Action::Show,
            Self::Fleet { .. } => Action::Fleet,
            Self::Read { .. } => Action::Read,
            Self::ReadOutput { .. } => Action::Output,
            Self::Retain { .. } => Action::Retain,
            Self::Release { .. } => Action::Release,
            Self::Stop { .. } => Action::Stop,
            Self::Pull { .. } => Action::Pull,
            Self::Import { .. } => Action::Import,
            Self::Ack { .. } => Action::Ack,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Cli {
        #[command(subcommand)]
        command: Command,
    }

    #[test]
    fn live_read_requires_a_run_and_session_and_has_no_transcript_selector() {
        let task = Uuid::new_v4().to_string();
        let run = Uuid::new_v4().to_string();
        let session = Uuid::new_v4().to_string();
        let args = [
            "federation",
            "read",
            &task,
            "--run",
            &run,
            "--session",
            &session,
        ];
        let cmd = Cli::try_parse_from(args).unwrap().command;
        assert_eq!(cmd.action().method(), "orchestration.federationRead");
        assert!(!cmd.action().is_relay());
        assert!(Cli::try_parse_from(&args[..5]).is_err());
        for extra in [
            ["--offset", "0"],
            ["--limit", "0"],
            ["--limit", "61441"],
            ["--source", "terminal"],
        ] {
            assert!(Cli::try_parse_from(args.into_iter().chain(extra)).is_err());
        }
        let mut value = serde_json::to_value(cmd).unwrap();
        value["chat"] = serde_json::json!(Uuid::new_v4());
        assert!(serde_json::from_value::<Command>(value).is_err());
    }

    #[test]
    fn relay_requires_an_exact_worker_and_the_cli_cannot_insert_a_cursor_or_proof() {
        let task = Uuid::new_v4().to_string();
        let run = Uuid::new_v4().to_string();
        let session = Uuid::new_v4().to_string();
        let mut args = [
            "federation",
            "pull",
            &task,
            "--run",
            &run,
            "--session",
            &session,
        ];
        let parsed = Cli::try_parse_from(args).unwrap();
        assert_eq!(
            parsed.command.action().method(),
            "orchestration.federationPull"
        );
        assert!(parsed.command.action().is_relay());
        assert!(Cli::try_parse_from(&args[..5]).is_err());
        assert!(Cli::try_parse_from(args.into_iter().chain(["--limit", "17"])).is_err());
        assert!(
            Cli::try_parse_from(args.into_iter().chain([
                "--after-sequence",
                "1",
                "--replay-unacknowledged"
            ]))
            .is_err()
        );
        args[1] = "ack";
        let ack = args.into_iter().chain(["--through-sequence", "2"]);
        assert_eq!(
            Cli::try_parse_from(ack.clone()).unwrap().command.action(),
            Action::Ack
        );
        assert!(Cli::try_parse_from(ack.chain(["--message-id", &task])).is_err());
    }

    #[test]
    fn reply_source_stays_local_and_execution_flags_are_not_accepted() {
        let task = Uuid::new_v4().to_string();
        let run = Uuid::new_v4().to_string();
        let session = Uuid::new_v4().to_string();
        let question = Uuid::new_v4().to_string();
        let request = Uuid::new_v4().to_string();
        let args = [
            "federation",
            "import",
            &task,
            "--run",
            &run,
            "--session",
            &session,
            "--question",
            &question,
            "--request-id",
            &request,
        ];
        let parsed =
            Cli::try_parse_from(args.into_iter().chain(["--body-file", "private-notes"])).unwrap();
        assert_eq!(
            parsed.command.action().method(),
            "orchestration.federationImport"
        );
        let mut encoded = serde_json::to_value(parsed.command).unwrap();
        assert!(!encoded.to_string().contains("private-notes"));
        encoded["command"] = serde_json::json!("unexpected");
        assert!(serde_json::from_value::<Command>(encoded).is_err());
        for extra in [
            ["--sequence", "3"],
            ["--payload", "data"],
            ["--command", "command"],
        ] {
            assert!(Cli::try_parse_from(args.into_iter().chain(extra)).is_err());
        }
        assert!(
            Cli::try_parse_from(args.into_iter().chain([
                "--body",
                "first",
                "--body-file",
                "other"
            ]))
            .is_err()
        );
    }
}
