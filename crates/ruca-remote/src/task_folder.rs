//! Reads refer to an existing folder registration and an exact member root
//! from the host's attachment list. No request can supply a discovery scope.
use serde_json::{Value, json};

#[derive(clap::Args)]
pub struct Status {
    /// Registered folder workspace path or ID.
    #[arg(allow_hyphen_values = true)]
    pub worktree: String,
}
impl Status {
    pub(crate) fn into_rpc(self) -> (&'static str, Option<Value>) {
        (
            "git.taskFolderStatus",
            Some(json!({"worktree":self.worktree})),
        )
    }
}

#[derive(clap::Args)]
pub struct MemberDiff {
    /// Registered folder workspace path or ID.
    #[arg(allow_hyphen_values = true)]
    pub worktree: String,
    /// Exact rootPath of an approved Git member.
    #[arg(allow_hyphen_values = true)]
    pub member_root_path: String,
    /// One changed file relative to the member root.
    #[arg(allow_hyphen_values = true)]
    pub file_path: String,
    /// Previous path of a staged rename.
    #[arg(long, allow_hyphen_values = true)]
    pub old_path: Option<String>,
    /// Preview a file reported as untracked.
    #[arg(long)]
    pub untracked: bool,
    /// Reject this read if the member changed after task-folder-status.
    #[arg(long)]
    pub expected_status: Option<String>,
}
impl MemberDiff {
    pub(crate) fn into_rpc(self) -> (&'static str, Option<Value>) {
        let mut p = json!({"worktree":self.worktree,"memberRootPath":self.member_root_path,
            "filePath":self.file_path});
        if let Some(name) = self.old_path {
            p["oldPath"] = name.into();
        }
        if self.untracked {
            p["untracked"] = true.into();
        }
        if let Some(expected) = self.expected_status {
            p["expectedStatus"] = expected.into();
        }
        ("git.taskFolderMemberDiff", Some(p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Args {
        #[command(flatten)]
        member: MemberDiff,
    }
    #[test]
    fn task_folder_reads_carry_the_selected_member_and_optional_status() {
        let parse = |args: &[&str]| {
            Args::try_parse_from(
                ["diff", "folder", "member", "-changed"]
                    .into_iter()
                    .chain(args.iter().copied()),
            )
            .unwrap()
            .member
            .into_rpc()
        };
        let status = Status {
            worktree: "folder".into(),
        };
        assert_eq!(
            status.into_rpc(),
            ("git.taskFolderStatus", Some(json!({"worktree":"folder"})))
        );
        assert_eq!(
            parse(&[]),
            (
                "git.taskFolderMemberDiff",
                Some(json!({
                    "worktree":"folder","memberRootPath":"member","filePath":"-changed"
                }))
            )
        );
        let (_, params) = parse(&["--old-path", "old", "--expected-status", "token"]);
        let params = params.unwrap();
        assert_eq!(params["oldPath"], "old");
        assert_eq!(params["expectedStatus"], "token");
        assert_eq!(parse(&["--untracked"]).1.unwrap()["untracked"], true);
    }
}
