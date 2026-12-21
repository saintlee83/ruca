//! Identical mail operations over direct and SSH runtime transports.
pub use ruca_sessions::chat::mailbox::{Access, Command};
use serde_json::Value;
use uuid::Uuid;

pub const READ: &str = "ruca.runMail.read.v1";
pub const ANSWER: &str = "ruca.runMail.answer.v1";
pub const WORKER: &str = "ruca.runMail.worker.v1";

#[derive(clap::Args)]
pub struct Request {
    /// Registered worktree ID or absolute path on the host.
    #[arg(long)]
    pub worktree: String,
    /// The exact run selected by the host.
    #[arg(long)]
    pub run: Uuid,
    #[command(subcommand)]
    pub command: Command,
}

impl Request {
    pub(crate) fn capability(&self) -> &'static str {
        match self.command.access(self.run) {
            Ok(Access::Worker(_)) => WORKER,
            Ok(Access::Answer) => ANSWER,
            _ => READ,
        }
    }

    pub(crate) fn into_rpc(self) -> (&'static str, Option<Value>) {
        let method = self.command.method();
        let mut params = serde_json::json!(self.command)[method].take();
        params["worktree"] = self.worktree.into();
        params["run"] = self.run.to_string().into();
        (method, Some(params))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use serde_json::json;

    #[derive(Parser)]
    struct Cli {
        #[command(flatten)]
        mail: Request,
    }

    #[test]
    fn the_mail_cli_preserves_address_and_distinguishes_read_from_consume() {
        let run = Uuid::new_v4().to_string();
        let sender = format!("dispatch:{}", Uuid::new_v4());
        let id = Uuid::new_v4().to_string();
        let args = ["run-mail", "--worktree", "/work", "--run", &run];
        let query = |sub: &[&str]| {
            Cli::try_parse_from(args.into_iter().chain(sub.iter().copied()))
                .unwrap()
                .mail
        };
        let ask = query(&[
            "ask",
            "--from",
            &sender,
            "--request-id",
            &id,
            "--question",
            "온전한 질문",
            "--options",
            "1,2",
        ]);
        assert_eq!(ask.capability(), WORKER);
        let (name, p) = ask.into_rpc();
        let p = p.unwrap();
        assert_eq!(name, "orchestration.ask");
        assert_eq!(p["question"], "온전한 질문");
        assert_eq!(p["requestId"], id);
        assert_eq!(p["wait"], false);
        assert_eq!(p["from"], sender);
        assert_eq!(p["run"], run);
        assert_eq!(p["worktree"], "/work");
        assert_eq!(query(&["check"]).capability(), ANSWER);
        assert_eq!(query(&["check", "--peek"]).capability(), READ);
        assert_eq!(query(&["check", "--unread"]).capability(), ANSWER);
        assert_eq!(query(&["check", "--all"]).capability(), READ);
        assert_eq!(
            query(&["check", "--terminal", &sender]).capability(),
            WORKER
        );
        assert_eq!(
            query(&["ask", "--from", &sender, "--resume", &id]).capability(),
            WORKER
        );
        assert_eq!(
            query(&["reply", "--id", &id, "--body", "answer"]).capability(),
            ANSWER
        );
        assert!(
            Cli::try_parse_from(args.into_iter().chain([
                "ask",
                "--from",
                &sender,
                "--question",
                "missing UUID"
            ]))
            .is_err()
        );
        assert!(
            Cli::try_parse_from(args.into_iter().chain(["check", "--peek", "--ack", &id])).is_err()
        );
        assert!(
            serde_json::from_value::<Command>(json!({"orchestration.inbox":{"reply":"no"}}))
                .is_err()
        );
    }
}
