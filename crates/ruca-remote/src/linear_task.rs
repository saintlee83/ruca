use clap::{Args, Subcommand, ValueEnum};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Subcommand)]
pub enum Operation {
    /// Assign to a user UUID or to the authenticated viewer, or clear the assignee.
    Assignee(Assignee),
    /// Set priority from 0 (none) to 4 (low).
    Priority {
        #[arg(value_parser=clap::value_parser!(u8).range(0..=4))]
        value: u8,
    },
    Estimate {
        #[arg(long,required_unless_present="clear",conflicts_with="clear",value_parser=clap::value_parser!(i32).range(0..))]
        value: Option<i32>,
        #[arg(long)]
        clear: bool,
    },
    DueDate {
        #[arg(
            long,
            required_unless_present = "clear",
            conflicts_with = "clear",
            value_name = "YYYY-MM-DD"
        )]
        value: Option<String>,
        #[arg(long)]
        clear: bool,
    },
    /// Select team labels by UUID or unambiguous exact name.
    Labels {
        mode: LabelMode,
        #[arg(required=true,num_args=1..)]
        labels: Vec<String>,
    },
}
#[derive(Args)]
#[group(required = true, multiple = false)]
pub struct Assignee {
    #[arg(long)]
    me: bool,
    #[arg(long)]
    to_id: Option<Uuid>,
    #[arg(long)]
    clear: bool,
}
#[derive(Clone, Copy, ValueEnum, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LabelMode {
    Add,
    Remove,
    Set,
}
impl Operation {
    pub(super) fn params(self) -> Value {
        match self {
            Self::Assignee(Assignee { me: true, .. }) => {
                json!({"operation":"assignee","assigneeMe":true})
            }
            Self::Assignee(Assignee { to_id, .. }) => {
                json!({"operation":"assignee","assigneeId":to_id})
            }
            Self::Priority { value } => json!({"operation":"priority","priority":value}),
            Self::Estimate { value, .. } => json!({"operation":"estimate","estimate":value}),
            Self::DueDate { value, .. } => json!({"operation":"dueDate","dueDate":value}),
            Self::Labels { mode, labels } => {
                json!({"operation":"labels","labelMode":mode,"labels":labels})
            }
        }
    }
}
