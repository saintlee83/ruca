//! Host picker preferences are independent from command lines and permission modes.
pub const QUICK_READ: &str = "ruca.terminalQuickCommands.read.v1";
pub const QUICK_EDIT: &str = "ruca.terminalQuickCommands.edit.v1";
pub const READ: &str = "settings.getAgentLaunch.picker.v1";
pub const EDIT: &str = "settings.mutateAgentLaunch.picker.v1";
#[derive(serde::Serialize, serde::Deserialize, clap::Subcommand)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum Change {
    /// Choose an enabled agent ID, auto or blank.
    Default {
        agent: String,
        #[arg(long)]
        revision: String,
    },
    /// Enable or disable an agent in the picker.
    Availability {
        agent: String,
        #[arg(long,action=clap::ArgAction::Set,required=true)]
        enabled: bool,
        #[arg(long)]
        revision: String,
    },
}
