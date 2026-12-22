//! The origin host seals these commands for the selected worker host.
//! A direct runtime pairing alone grants no worker operation.
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const CAPABILITY: &str = "ruca.runs.peerWorker.v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Start,
    Show,
    Fleet,
    Output,
    Retain,
    Release,
    Stop,
}

impl Action {
    pub fn method(self) -> &'static str {
        match self {
            Self::Start => "orchestration.federationAttachStart",
            Self::Show => "orchestration.federationShow",
            Self::Fleet => "orchestration.federationFleetSnapshot",
            Self::Output => "orchestration.federationReadOutput",
            Self::Retain => "orchestration.federationRetain",
            Self::Release => "orchestration.federationRelease",
            Self::Stop => "orchestration.federationStop",
        }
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
}
impl Command {
    pub fn action(&self) -> Action {
        match self {
            Self::Start { .. } => Action::Start,
            Self::Show { .. } => Action::Show,
            Self::Fleet { .. } => Action::Fleet,
            Self::ReadOutput { .. } => Action::Output,
            Self::Retain { .. } => Action::Retain,
            Self::Release { .. } => Action::Release,
            Self::Stop { .. } => Action::Stop,
        }
    }
}
