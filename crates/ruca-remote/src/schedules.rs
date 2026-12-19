//! Only disabled plans may be created remotely. Starting work requires a
//! separate operator grant on the exact saved time schedule.
use uuid::Uuid;
pub const CAPABILITY: &str = "ruca.schedules.v1";
fn page() -> u16 {
    25
}
crate::rpc_commands::rpc_commands! {
    /// List shared time schedules without their private prompts.
    List => "automation.list" {}
    /// Read the trigger, next slot, last run and granted actions.
    Show => "automation.show" {id:Uuid}
    /// Read run states newest first. Continue with the last slot in milliseconds.
    Runs => "automation.runs" {
        automation_id:Uuid,
        #[arg(long)] before:Option<u64>,
        #[arg(long,default_value_t=page())] #[serde(default="page")] limit:u16,
    }
    /// Save a disabled schedule for host review. Reuse the creation UUID on retry.
    Plan => "automation.create" {
        #[arg(long)] creation_key:Uuid,
        #[arg(long)] bot:Uuid,
        #[arg(long)] saved:String,
        #[arg(long)] rrule:String,
        #[arg(long)] timezone:String,
    }
    /// Enable or pause future dispatches for the selected schedule.
    Set => "automation.update" {
        id:Uuid,
        #[arg(long,action=clap::ArgAction::Set,required=true)] enabled:bool,
    }
    /// Remove a selected schedule while retaining its chats.
    Remove => "automation.delete" {id:Uuid}
    /// Run a single enabled schedule once. Retry with the same request ID.
    RunNow => "automation.runNow" {
        id:Uuid,
        #[arg(long)] request_id:Uuid,
    }
}
