//! Opaque account handles scoped to this host process. No credential or
//! provider directory names are accepted from the runtime client.
use uuid::Uuid;
pub const CAPABILITY: &str = "ruca.accounts.approved.v1";
pub const WATCH: &str = "ruca.watch.accounts.v1";
crate::rpc_commands::rpc_commands! {
    /// List approved display names, current handles and eligible chat slots.
    List=>"accounts.list"{}
    /// Select an account and open the one approved Codex slot.
    SelectCodex=>"accounts.selectCodex"{slot:Uuid,account_id:Uuid,#[arg(long)]#[serde(default)]replay_only:bool}
    /// Select an account and open the one approved Claude slot.
    SelectClaude=>"accounts.selectClaude"{slot:Uuid,account_id:Uuid,#[arg(long)]#[serde(default)]replay_only:bool}
    /// Rename a selected Codex account, retiring its current host label.
    RenameCodex=>"accounts.renameCodex"{account_id:Uuid,name:String}
    /// Rename a selected Claude account, retiring its current host label.
    RenameClaude=>"accounts.renameClaude"{account_id:Uuid,name:String}
    /// Revoke future use of one account. The provider directory is retained.
    RemoveCodex=>"accounts.removeCodex"{account_id:Uuid}
    /// Revoke future use of one account. The provider directory is retained.
    RemoveClaude=>"accounts.removeClaude"{account_id:Uuid}
}
