//! Request a single reviewed transition on the host's managed backend.
pub const CAPABILITY: &str = "ruca.managed.status.v1";
pub const OFFER: &str = "ruca.managed.release.v1";
pub const APPLY: &str = "ruca.managed.apply.v1";

crate::rpc_commands::rpc_commands! {
    /// Check the installed backend and read its current approval fingerprint.
    Status=>"managedServer.status"{}
    /// Recheck the local manifest signature and the owner-approved release.
    Check=>"updater.check"{}
    /// Read the offered version and staging state without changing files.
    Progress=>"updater.getStatus"{}
    /// Copy the approved signed archive to private staging without selecting it.
    Stage=>"updater.download"{#[arg(long)]approval:String}
    /// Select the approved initial backend installation.
    Install=>"managedRuntime.install"{#[arg(long)]approval:String}
    /// Select the reviewed newer release without restarting running programs.
    Update=>"managedServer.update"{#[arg(long)]approval:String}
    /// Repair the current backend from the exact approved release.
    Recover=>"managedServer.recover"{#[arg(long)]approval:String}
    /// Return to the verified previous backend selection.
    Rollback=>"managedServer.rollback"{#[arg(long)]approval:String}
}
impl Command {
    pub(super) fn capability(&self) -> &'static str {
        match self {
            Self::Status {} => CAPABILITY,
            Self::Check {} | Self::Progress {} | Self::Stage { .. } => OFFER,
            _ => APPLY,
        }
    }
}
