use clap::{Args, Subcommand};
use ruca_workspace::google::{Google, Page};
use serde_json::Value;
use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};
#[derive(Args)]
pub struct Options {
    /// Environment variable containing the OAuth access token for this account.
    #[arg(long, global = true, default_value = "GOOGLE_WORKSPACE_ACCESS_TOKEN")]
    token_env: String,
    #[command(subcommand)]
    service: Service,
}
#[derive(Subcommand)]
enum Service {
    #[command(subcommand)]
    Gmail(Gmail),
    #[command(subcommand)]
    Calendar(Calendar),
    #[command(subcommand)]
    Drive(Drive),
    #[command(subcommand)]
    Docs(Docs),
    #[command(subcommand)]
    Sheets(Sheets),
    #[command(subcommand)]
    People(People),
}
#[derive(Args)]
struct Paging {
    #[arg(long,default_value_t=30,value_parser=clap::value_parser!(u32).range(1..=100))]
    limit: u32,
    #[arg(long)]
    cursor: Option<String>,
}
impl Paging {
    fn page(&self) -> Page<'_> {
        Page {
            limit: self.limit,
            cursor: self.cursor.as_deref(),
        }
    }
}
#[derive(Subcommand)]
enum Gmail {
    List {
        #[arg(long)]
        query: Option<String>,
        #[command(flatten)]
        page: Paging,
    },
    /// Read headers by default or MIME parts with --full.
    Get {
        id: String,
        #[arg(long)]
        full: bool,
    },
    Labels,
    Modify {
        id: String,
        #[arg(long)]
        add: Vec<String>,
        #[arg(long)]
        remove: Vec<String>,
    },
    /// Create an unsent draft from a complete RFC 5322 message. Use - for stdin.
    Draft {
        #[arg(long)]
        message_file: PathBuf,
    },
}
#[derive(Args)]
struct CalendarId {
    #[arg(long, default_value = "primary")]
    calendar: String,
}
#[derive(Subcommand)]
enum Calendar {
    Calendars {
        #[command(flatten)]
        page: Paging,
    },
    Events {
        #[command(flatten)]
        calendar: CalendarId,
        #[arg(long)]
        from: Option<String>,
        #[arg(long)]
        to: Option<String>,
        #[command(flatten)]
        page: Paging,
    },
    Get {
        #[command(flatten)]
        calendar: CalendarId,
        id: String,
    },
    /// Create an all-day event without guests; the end date is exclusive.
    Create {
        #[command(flatten)]
        calendar: CalendarId,
        #[arg(long)]
        title: String,
        #[arg(long)]
        start: String,
        #[arg(long)]
        end: String,
        #[arg(long)]
        event_id: Option<String>,
    },
    /// Update the title only if the given event ETag still matches.
    Rename {
        #[command(flatten)]
        calendar: CalendarId,
        id: String,
        #[arg(long)]
        etag: String,
        #[arg(long)]
        title: String,
    },
}
#[derive(Subcommand)]
enum Drive {
    List {
        #[arg(long)]
        folder: Option<String>,
        #[arg(long)]
        query: Option<String>,
        #[command(flatten)]
        page: Paging,
    },
    Get {
        id: String,
    },
    Mkdir {
        name: String,
        #[arg(long)]
        parent: Option<String>,
    },
}
#[derive(Subcommand)]
enum Docs {
    Get {
        id: String,
    },
    Create {
        title: String,
    },
    /// Append plain text at the end of this exact document revision.
    Append {
        id: String,
        #[arg(long)]
        revision: String,
        #[command(flatten)]
        text: crate::body::Body,
    },
    /// Replace every case-sensitive literal match at this document revision.
    Replace {
        id: String,
        #[arg(long)]
        revision: String,
        #[arg(long)]
        find: String,
        #[command(flatten)]
        text: crate::body::Body,
    },
}
#[derive(Subcommand)]
enum Sheets {
    Get {
        id: String,
    },
    Create {
        title: String,
    },
    Read {
        id: String,
        range: String,
    },
    /// Replace cells using RAW input. Supply a JSON array of row arrays; - reads stdin.
    Write {
        id: String,
        range: String,
        #[arg(long)]
        values_file: PathBuf,
    },
    /// Append rows using RAW input.
    Append {
        id: String,
        range: String,
        #[arg(long)]
        values_file: PathBuf,
    },
}
#[derive(Subcommand)]
enum People {
    Contacts {
        #[command(flatten)]
        page: Paging,
    },
    Find {
        query: String,
    },
}
fn file(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let source: Box<dyn Read> = if path == Path::new("-") {
        Box::new(io::stdin().lock())
    } else {
        Box::new(File::open(path)?)
    };
    let mut data = Vec::new();
    source.take(limit as u64 + 1).read_to_end(&mut data)?;
    if data.len() > limit {
        return Err(io::Error::other(format!("Input exceeds {limit} bytes")));
    }
    Ok(data)
}
impl Options {
    pub fn run(self, json_output: bool) -> io::Result<()> {
        let g = Google::from_env(&self.token_env)?;
        let result = match self.service {
            Service::Gmail(op) => match op {
                Gmail::List { query, page } => g.gmail_list(query.as_deref(), page.page())?,
                Gmail::Get { id, full } => g.gmail_get(&id, full)?,
                Gmail::Labels => g.gmail_labels()?,
                Gmail::Modify { id, add, remove } => g.gmail_modify(&id, &add, &remove)?,
                Gmail::Draft { message_file } => {
                    g.gmail_draft(&file(&message_file, 256 * 1024)?)?
                }
            },
            Service::Calendar(op) => match op {
                Calendar::Calendars { page } => g.calendars(page.page())?,
                Calendar::Events {
                    calendar,
                    from,
                    to,
                    page,
                } => g.events(
                    &calendar.calendar,
                    from.as_deref(),
                    to.as_deref(),
                    page.page(),
                )?,
                Calendar::Get { calendar, id } => g.event(&calendar.calendar, &id)?,
                Calendar::Create {
                    calendar,
                    title,
                    start,
                    end,
                    event_id,
                } => g.create_event(
                    &calendar.calendar,
                    event_id.as_deref(),
                    &title,
                    &start,
                    &end,
                )?,
                Calendar::Rename {
                    calendar,
                    id,
                    etag,
                    title,
                } => g.rename_event(&calendar.calendar, &id, &etag, &title)?,
            },
            Service::Drive(op) => match op {
                Drive::List {
                    folder,
                    query,
                    page,
                } => g.drive_list(folder.as_deref(), query.as_deref(), page.page())?,
                Drive::Get { id } => g.drive_file(&id)?,
                Drive::Mkdir { name, parent } => g.create_folder(&name, parent.as_deref())?,
            },
            Service::Docs(op) => match op {
                Docs::Get { id } => g.document(&id)?,
                Docs::Create { title } => g.create_document(&title)?,
                Docs::Append { id, revision, text } => {
                    g.edit_document(&id, &revision, &text.read()?, None)?
                }
                Docs::Replace {
                    id,
                    revision,
                    find,
                    text,
                } => g.edit_document(
                    &id,
                    &revision,
                    &text.read_optional()?.ok_or_else(|| {
                        io::Error::other(
                            "Supply --body or --body-file; an empty value removes matching text",
                        )
                    })?,
                    Some(&find),
                )?,
            },
            Service::Sheets(op) => {
                let append = matches!(op, Sheets::Append { .. });
                match op {
                    Sheets::Get { id } => g.spreadsheet(&id)?,
                    Sheets::Create { title } => g.create_sheet(&title)?,
                    Sheets::Read { id, range } => g.sheet_values(&id, &range)?,
                    Sheets::Write {
                        id,
                        range,
                        values_file,
                    }
                    | Sheets::Append {
                        id,
                        range,
                        values_file,
                    } => {
                        let rows: Value =
                            serde_json::from_slice(&file(&values_file, 1024 * 1024)?)?;
                        g.write_sheet(&id, &range, &rows, append)?
                    }
                }
            }
            Service::People(op) => match op {
                People::Contacts { page } => g.contacts(page.page())?,
                People::Find { query } => g.find_contacts(&query)?,
            },
        };
        super::print(
            json_output,
            "google",
            &result,
            [serde_json::to_string_pretty(&result)?],
        )
    }
}
