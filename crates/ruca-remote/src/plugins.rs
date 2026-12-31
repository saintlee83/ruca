//! Operate only the exact trusted worker snapshots chosen by the host.
use serde_json::Value;
use uuid::Uuid;
pub const CATALOG: &str = "ruca.plugins.catalogs.v1";
pub const PANELS: &str = "ruca.plugins.staticPanels.v1";
fn page() -> usize {
    25
}
pub const CAPABILITY: &str = "ruca.plugins.workers.v1";
fn payload(s: &str) -> Result<Value, String> {
    if s.len() > 256 * 1024 {
        return Err("Worker input exceeds 256 KiB".into());
    }
    serde_json::from_str(s).map_err(|_| "Supply JSON for the worker input".into())
}
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Decision {
    Enable,
    KeepDisabled,
}
crate::rpc_commands::rpc_commands! {
    /// List approved catalogs and offers, or inspect a page of releases.
    CatalogList=>"plugins.catalogList"{
        #[arg(long)]catalog:Option<String>,
        #[arg(long,default_value_t=0)]#[serde(default)]offset:usize,
        #[arg(long,default_value_t=25)]#[serde(default="page")]limit:usize,
    }
    /// Register this host-provided, reviewed v2 catalog snapshot.
    CatalogAdd=>"plugins.catalogAdd"{input:String,#[arg(long="fingerprint")]approval_fingerprint:String}
    /// Remove this exact catalog grant, retaining installed code and settings.
    CatalogRemove=>"plugins.catalogRemove"{catalog:String,#[arg(long="fingerprint")]approval_fingerprint:String}
    /// List approved workers and their activation states.
    List=>"plugins.list"{}
    /// Recheck the operator-selected candidate on the host.
    Refresh=>"plugins.refresh"{plugin_key:String}
    /// Install this reviewed source as a disabled worker.
    Install=>"plugins.install"{plugin_key:String,#[arg(long="fingerprint")]approval_fingerprint:String}
    /// Replace the original installed snapshot and leave the updated worker disabled.
    Update=>"plugins.update"{plugin_key:String,#[arg(long="fingerprint")]approval_fingerprint:String}
    /// Inspect declared capabilities and the installed fingerprint.
    Inspect=>"plugins.devInspect"{plugin_key:String}
    /// Read the named static panel from the approved installation.
    Panel=>"plugins.readPanelEntry"{plugin_key:String,panel_id:String}
    /// Read redacted execution outcomes. Continue from the returned cursor.
    Logs=>"plugins.getLogs"{plugin_key:String,#[arg(long)]after:Option<String>}
    /// Invoke the named command once with JSON input.
    Run=>"plugins.invokeCommand"{
        plugin_key:String,command:String,#[arg(long)]request_id:Uuid,
        #[arg(long,default_value="null",value_parser=payload)]#[serde(default)]args:Value,
    }
    /// Deliver one explicitly approved event with a JSON payload.
    Emit=>"plugins.devEmit"{
        plugin_key:String,event:String,#[arg(long)]request_id:Uuid,
        #[arg(long,default_value="null",value_parser=payload)]#[serde(default)]payload:Value,
    }
    /// Change activation of the reviewed worker snapshot.
    SetEnabled=>"plugins.setEnabled"{
        plugin_key:String,#[arg(long,action=clap::ArgAction::Set,required=true)]enabled:bool,
        #[arg(long="fingerprint")]approval_fingerprint:String,
    }
    /// Approve the reviewed worker or keep it disabled.
    Consent=>"plugins.consent"{
        plugin_key:String,decision:Decision,#[arg(long="fingerprint")]approval_fingerprint:String,
    }
    /// Remove the approved worker and its private state.
    Uninstall=>"plugins.uninstall"{
        plugin_key:String,#[arg(long="fingerprint")]approval_fingerprint:String,
    }
    /// Change the profile-wide plugin switch after reading its current state.
    System=>"plugins.setSystemEnabled"{
        #[arg(long,action=clap::ArgAction::Set,required=true)]expected:bool,
        #[arg(long,action=clap::ArgAction::Set,required=true)]enabled:bool,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use serde_json::json;

    #[derive(Parser)]
    struct Cli {
        #[command(subcommand)]
        plugin: Command,
    }

    #[test]
    fn a_panel_read_only_sends_the_installed_key_and_panel_id() {
        let args = ["plugin", "panel", "sample.tools", "status"];
        let cmd = Cli::try_parse_from(args).unwrap().plugin;
        assert_eq!(
            cmd.rpc(),
            (
                "plugins.readPanelEntry",
                Some(json!({"pluginKey":"sample.tools","panelId":"status"}))
            )
        );
        assert!(Cli::try_parse_from(args.into_iter().chain(["--path", "entry.js"])).is_err());
    }
}
