//! Runtime-only Google operations. The host chooses the account, resource
//! grants and saved searches. Cursors are local to that host process.
use serde_json::Value;
use uuid::Uuid;

pub const CAPABILITY: &str = "ruca.google.workspace.v1";

fn values(s: &str) -> Result<Value, String> {
    if s.len() > 1024 * 1024 {
        return Err("Input exceeds 1 MiB".into());
    }
    serde_json::from_str(s).map_err(|_| "Expected a JSON array of sheet rows".into())
}
fn limit() -> u32 {
    20
}

crate::rpc_commands::rpc_commands! {
    /// Report configured operations, counts and saved search aliases without contacting Google.
    Status=>"google.status"{}
    /// List calendar metadata for the host account.
    Calendars=>"google.calendar.calendars"{
        #[arg(long,default_value_t=20)]#[serde(default="limit")]limit:u32,
        #[arg(long)]cursor:Option<Uuid>,
    }
    /// List events on a shared calendar, optionally between two RFC 3339 instants.
    Events=>"google.calendar.list"{
        calendar:String,#[arg(long)]from:Option<String>,#[arg(long)]to:Option<String>,
        #[arg(long,default_value_t=20)]#[serde(default="limit")]limit:u32,
        #[arg(long)]cursor:Option<Uuid>,
    }
    /// Read one event, including the ETag required to rename it.
    Event=>"google.calendar.get"{calendar:String,id:String}
    /// Create an all-day event with a stable UUID and exclusive end date, both dates YYYY-MM-DD.
    AddEvent=>"google.calendar.create"{
        calendar:String,#[arg(long)]request_id:Uuid,#[arg(long)]title:String,
        #[arg(long)]start:String,#[arg(long)]end:String,
    }
    /// Rename one approved event using its quoted ETag.
    RenameEvent=>"google.calendar.update"{
        calendar:String,id:String,#[arg(long)]etag:String,#[arg(long)]title:String,
    }
    /// List metadata for direct children of a shared Drive folder.
    Folder=>"google.drive.list"{
        folder:String,#[arg(long,default_value_t=20)]#[serde(default="limit")]limit:u32,
        #[arg(long)]cursor:Option<Uuid>,
    }
    /// Search by file name inside one shared Drive folder.
    SearchFiles=>"google.drive.search"{
        folder:String,query:String,#[arg(long,default_value_t=20)]#[serde(default="limit")]limit:u32,
        #[arg(long)]cursor:Option<Uuid>,
    }
    /// Read metadata for one Drive file.
    File=>"google.drive.read"{id:String}
    /// Read document body text, title and revision ID.
    Doc=>"google.docs.read"{id:String}
    /// Append plain text with a required Docs revision ID.
    Append=>"google.docs.append"{id:String,#[arg(long)]revision:String,#[arg(long)]text:String}
    /// Replace every case-sensitive occurrence with a required Docs revision ID.
    Replace=>"google.docs.replace"{id:String,#[arg(long)]revision:String,#[arg(long)]find:String,#[arg(long)]text:String}
    /// Read values and a snapshot hash for the exact approved A1 range.
    Sheet=>"google.sheets.read"{id:String,range:String}
    /// Write raw values after rechecking the visible values. Sheets does not lock edits.
    Write=>"google.sheets.write"{
        id:String,range:String,#[arg(long)]revision:String,#[arg(long,value_parser=values)]values:Value,
    }
    /// Look up message and thread IDs in a host-defined Gmail search.
    MailSearch=>"google.gmail.search"{
        alias:String,#[arg(long,default_value_t=20)]#[serde(default="limit")]limit:u32,
        #[arg(long)]cursor:Option<Uuid>,
    }
    /// Read selected headers or also the approved UTF-8 plain-text body.
    Message=>"google.gmail.read"{id:String,#[arg(long)]#[serde(default)]body:bool}
    /// Add or remove an approved label on the selected Gmail message.
    Label=>"google.gmail.modify"{
        id:String,label:String,#[arg(long,action=clap::ArgAction::Set,required=true)]add:bool,
    }
    /// Search the shared address book by name, phone number or email.
    Contacts=>"google.contacts.find"{query:String}
}
