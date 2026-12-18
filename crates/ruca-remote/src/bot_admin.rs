//! Explicit profile and roster operations. These commands never start turns.
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const REMOVE_EMPTY: &str = "ruca.bots.deleteEmpty.v1";
pub const CAPABILITY: &str = "ruca.bots.profiles.v1";
#[derive(clap::Args, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Role {
    #[arg(long)]
    pub name: String,
    #[arg(long)]
    pub purpose: String,
    #[arg(long)]
    pub watches: Option<String>,
    #[arg(long)]
    pub does: Option<String>,
    #[arg(long)]
    pub reports: Option<String>,
}
crate::rpc_commands::rpc_commands! {
    /// List approved bot profiles and group membership, excluding private chats.
    Roster=>"bots.roster"{}
    /// List the operator's bot and group creation slots.
    Choices=>"bots.agentChoices"{}
    /// Register one bot with the provider and worktree selected on the host.
    Create=>"bots.create"{slot:Uuid,#[command(flatten)]role:Role}
    /// Replace a complete role at its reviewed revision.
    Update=>"bots.update"{bot_id:Uuid,#[arg(long)]revision:String,#[command(flatten)]role:Role}
    /// Remove one approved, unused bot registration at the owner's reviewed revision.
    DeleteEmptyBot=>"bots.delete"{bot_id:Uuid,#[arg(long)]revision:String}
    /// Create a group containing exactly the approved local bots.
    CreateGroup=>"bots.groups.create"{slot:Uuid,#[arg(long)]name:String}
    /// Rename a group or provide its full new membership at a reviewed revision.
    UpdateGroup=>"bots.groups.update"{
        group_id:Uuid,#[arg(long)]revision:u64,#[arg(long)]name:Option<String>,
        #[arg(long="member")]#[serde(default)]members:Vec<Uuid>,
    }
    /// Set this group's sort key at its reviewed revision.
    ReorderGroup=>"bots.groups.reorder"{group_id:Uuid,#[arg(long)]revision:u64,#[arg(long)]sidebar_order:u32}
    /// Remove a reviewed empty group. No bot, thread or message is deleted.
    DeleteEmptyGroup=>"bots.groups.delete"{group_id:Uuid,#[arg(long)]revision:u64}
    /// Stop replies to a particular post, optionally for just one recipient.
    StopGroup=>"bots.groups.stop"{
        group_id:Uuid,post:u64,#[arg(long)]thread:Option<Uuid>,#[arg(long)]bot:Option<Uuid>,
    }
}
