//! Read-only MCP inventory. A preview travels on the paired channel only.
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::io::{self, IsTerminal, Read};

pub const CAPABILITY: &str = "ruca.mcpServers.metadata.v1";
pub const PREVIEW: &str = "ruca.mcpServers.previewPaste.v1";
pub const PASTE_LIMIT: usize = 6 * 1024;

#[derive(clap::Subcommand)]
pub enum Cli {
    /// List redacted MCP metadata from the approved user and workspace scopes.
    List,
    /// Inspect a server using the opaque ID returned by this host's list.
    Details { id: String },
    /// Report local configuration errors. No server or connectivity checks run.
    ConfigProblems,
    /// Preview up to 6 KiB of configuration from a pipe. Sends it to the
    /// selected host for parsing without saving, starting or connecting.
    PreviewPaste {
        #[arg(long, required = true)]
        stdin: bool,
    },
}

pub enum Command {
    List,
    Details { id: String },
    ConfigProblems,
    PreviewPaste { source: String },
}
fn paste(input: impl Read) -> Result<Command> {
    let mut bytes = Vec::new();
    input
        .take((PASTE_LIMIT + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= PASTE_LIMIT, "The preview limit is 6 KiB");
    let source =
        String::from_utf8(bytes).map_err(|_| anyhow::anyhow!("Expected a UTF-8 preview"))?;
    ensure!(
        !source.trim().is_empty() && !source.contains('\0'),
        "Supply a non-empty MCP preview"
    );
    Ok(Command::PreviewPaste { source })
}
impl Cli {
    pub fn into_request(self, pairing_stdin: bool) -> Result<Command> {
        Ok(match self {
            Self::List => Command::List,
            Self::Details { id } => Command::Details { id },
            Self::ConfigProblems => Command::ConfigProblems,
            Self::PreviewPaste { stdin } => {
                ensure!(
                    stdin && !pairing_stdin && !io::stdin().is_terminal(),
                    "Pipe the preview separately and select a saved pairing"
                );
                paste(io::stdin().lock())?
            }
        })
    }
}
impl Command {
    pub(crate) fn capability(&self) -> (&'static str, &'static str) {
        match self {
            Self::PreviewPaste { .. } => (PREVIEW, "Host does not allow MCP paste previews"),
            _ => (CAPABILITY, "Host does not share MCP metadata"),
        }
    }
    pub(crate) fn into_rpc(self) -> (&'static str, Option<Value>) {
        match self {
            Self::List => ("mcpServers.list", Some(json!({}))),
            Self::Details { id } => ("mcpServers.details", Some(json!({"id":id}))),
            Self::ConfigProblems => ("ruca.mcpServers.configProblems", Some(json!({}))),
            Self::PreviewPaste { source } => {
                ("mcpServers.previewPaste", Some(json!({"source":source})))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    #[derive(Parser)]
    struct Args {
        #[command(subcommand)]
        action: Cli,
    }
    #[test]
    fn mcp_servers_preview_requires_a_separate_bounded_pipe() {
        assert!(Args::try_parse_from(["mcp", "preview-paste", "secret"]).is_err());
        let args = Args::try_parse_from(["mcp", "preview-paste", "--stdin"]).unwrap();
        assert!(args.action.into_request(true).is_err());
        for invalid in [vec![b'x'; PASTE_LIMIT + 1], vec![0xff], vec![0], Vec::new()] {
            assert!(paste(&invalid[..]).is_err());
        }
        let cmd = paste("tool".as_bytes()).unwrap();
        assert_eq!(cmd.capability().0, PREVIEW);
        assert_eq!(
            cmd.into_rpc(),
            ("mcpServers.previewPaste", Some(json!({"source":"tool"})))
        );
        let details = Args::try_parse_from(["mcp", "details", "server-id"])
            .unwrap()
            .action
            .into_request(false)
            .unwrap();
        assert_eq!(details.capability().0, CAPABILITY);
        assert_eq!(
            details.into_rpc(),
            ("mcpServers.details", Some(json!({"id":"server-id"})))
        );
        assert_eq!(
            Command::ConfigProblems.into_rpc().0,
            "ruca.mcpServers.configProblems"
        );
    }
}
