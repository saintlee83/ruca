//! Actions for the current host's own, automatically named linked checkout.
use serde_json::Value;

pub const CAPABILITY: &str = "worktree.auto-name-actions.v1";

#[derive(clap::Args)]
pub struct Request {
    #[command(subcommand)]
    pub command: Command,
}

impl Request {
    pub(crate) fn into_rpc(self) -> (&'static str, Option<Value>) {
        self.command.rpc()
    }
}

crate::rpc_commands::rpc_commands! {
    /// Check eligibility and look up a running attempt without generating a name.
    Availability=>"worktree.autoName.availability"{ worktree_id:String }
    /// Generate from the owner's reviewed task title and rename an eligible local branch.
    Retry=>"worktree.autoName.retry"{ worktree_id:String }
    /// Keep the current name and stop further attempts for this checkout.
    Dismiss=>"worktree.autoName.dismiss"{ worktree_id:String }
    /// Wait for this running attempt. A finished or unrelated ID returns null.
    Wait=>"worktree.autoName.wait"{ worktree_id:String,attempt_id:u64 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use serde_json::json;

    #[derive(Parser)]
    struct Cli {
        #[command(flatten)]
        request: Request,
    }

    #[test]
    fn workspace_actions_send_only_the_exact_identity_and_wait_id() {
        for operation in ["availability", "retry", "dismiss", "wait"] {
            let mut args = vec!["auto-name", operation, "repo::checkout"];
            let mut expected = json!({"worktreeId":"repo::checkout"});
            if operation == "wait" {
                assert!(Cli::try_parse_from(args.clone()).is_err());
                args.push("123");
                expected["attemptId"] = 123.into();
            }
            let cli = Cli::try_parse_from(args).unwrap();
            let (method, params) = cli.request.into_rpc();
            assert_eq!(method, format!("worktree.autoName.{operation}"));
            assert_eq!(params, Some(expected));
            assert!(
                serde_json::from_value::<Command>(
                    json!({(method):{"worktreeId":"repo::checkout","branch":"override"}})
                )
                .is_err()
            );
        }
    }
}
