use crate::body::Body;
use clap::{Args, Subcommand, ValueEnum};
use orca_workspace::jira::{Create, Filter, Jira, Labels};
use serde_json::{Value, json};
use std::io::{self, Write};

#[derive(Args)]
pub struct Options {
    /// Select a registered checkout for account selection. Defaults to the current directory.
    #[arg(long, global = true)]
    worktree: Option<std::path::PathBuf>,
    /// Select the configured tenant by its URL, hostname, tenant name or cloud ID.
    #[arg(long, global = true)]
    site: Option<String>,
    #[command(subcommand)]
    action: Action,
}
#[derive(Args)]
struct IssueKey {
    #[arg(
        value_name = "KEY",
        conflicts_with = "key_flag",
        required_unless_present = "key_flag"
    )]
    issue_key: Option<String>,
    #[arg(long = "key", value_name = "KEY")]
    key_flag: Option<String>,
}
impl IssueKey {
    fn value(&self) -> &str {
        self.issue_key
            .as_deref()
            .or(self.key_flag.as_deref())
            .expect("clap requires an issue key")
    }
}
#[derive(Args)]
struct Page {
    #[arg(long, default_value_t = 0)]
    start: u32,
    #[arg(long,default_value_t=50,value_parser=clap::value_parser!(u32).range(1..=100))]
    limit: u32,
}
#[derive(Args)]
struct SearchPage {
    #[arg(long,default_value_t=30,value_parser=clap::value_parser!(u32).range(1..=100))]
    limit: u32,
    /// Pass nextPageToken from the previous response.
    #[arg(long)]
    cursor: Option<String>,
}
#[derive(Clone, Copy, ValueEnum)]
enum Preset {
    Assigned,
    Reported,
    All,
    Done,
}
#[derive(Subcommand)]
enum Action {
    /// List and save supported raster image attachments from a selected Jira issue.
    #[command(subcommand)]
    Attachment(Attachment),
    /// Show the site configured for this process.
    Connection,
    /// Verify the current account against the selected Atlassian tenant.
    TestConnection,
    /// Fetch the issue summary fields and timestamps for a single tenant.
    Summary {
        #[command(flatten)]
        key: IssueKey,
    },
    /// Read saved favourite JQL filters for this account and site.
    #[command(alias = "favorite-filters")]
    FavouriteFilters,
    /// Search the site's directory by account name or email.
    Users {
        query: String,
        #[command(flatten)]
        page: Page,
    },
    Issue {
        #[command(flatten)]
        key: IssueKey,
        /// Emit bounded JSON lines with chunk and end events.
        #[arg(long)]
        stream: bool,
    },
    List {
        #[arg(long, value_enum, default_value = "assigned")]
        filter: Preset,
        #[command(flatten)]
        page: SearchPage,
    },
    Search {
        #[arg(
            value_name = "JQL",
            required_unless_present = "jql_flag",
            conflicts_with = "jql_flag"
        )]
        jql: Option<String>,
        #[arg(long = "jql", value_name = "JQL")]
        jql_flag: Option<String>,
        #[command(flatten)]
        page: SearchPage,
    },
    Create {
        #[arg(long)]
        project: String,
        #[arg(long = "type")]
        kind: String,
        #[arg(long)]
        title: String,
        #[command(flatten)]
        text: Body,
        #[arg(long)]
        fields_json: Option<String>,
        #[arg(long = "user-field")]
        users: Vec<String>,
    },
    #[command(subcommand)]
    Project(Project),
    #[command(subcommand)]
    Comment(Comment),
    #[command(subcommand)]
    Status(Status),
    #[command(subcommand)]
    Assignee(Assignee),
    #[command(subcommand)]
    Priority(Priority),
    #[command(subcommand)]
    Label(Label),
}
#[derive(Subcommand)]
enum Attachment {
    List {
        #[command(flatten)]
        key: IssueKey,
    },
    /// Save the selected image to a new file. Existing paths are preserved.
    Image {
        issue: String,
        id: String,
        #[arg(long)]
        output: std::path::PathBuf,
    },
}
#[derive(Subcommand)]
enum Project {
    /// Read board status column order when this project has exactly one visible board.
    StatusOrder { project: String },
    List {
        #[command(flatten)]
        page: Page,
    },
    Types {
        #[arg(long)]
        project: String,
        #[command(flatten)]
        page: Page,
    },
    Fields {
        #[arg(long)]
        project: String,
        #[arg(long = "type")]
        kind: String,
        #[command(flatten)]
        page: Page,
    },
}
#[derive(Subcommand)]
enum Comment {
    List {
        #[command(flatten)]
        key: IssueKey,
        #[command(flatten)]
        page: Page,
        /// Emit the selected page as bounded JSON lines.
        #[arg(long)]
        stream: bool,
    },
    Add {
        #[command(flatten)]
        key: IssueKey,
        #[command(flatten)]
        text: Body,
    },
}
#[derive(Subcommand)]
enum Status {
    List {
        #[command(flatten)]
        key: IssueKey,
    },
    Set {
        #[command(flatten)]
        key: IssueKey,
        #[arg(long, conflicts_with = "to_id", required_unless_present = "to_id")]
        to: Option<String>,
        #[arg(long)]
        to_id: Option<String>,
    },
}
#[derive(Subcommand)]
enum Assignee {
    List {
        #[command(flatten)]
        key: IssueKey,
        #[arg(long)]
        query: Option<String>,
        #[command(flatten)]
        page: Page,
    },
    Set {
        #[command(flatten)]
        key: IssueKey,
        #[arg(long)]
        to_id: String,
    },
    Clear {
        #[command(flatten)]
        key: IssueKey,
    },
}
#[derive(Subcommand)]
enum Priority {
    List {
        #[command(flatten)]
        page: Page,
    },
    Set {
        #[command(flatten)]
        key: IssueKey,
        #[arg(long)]
        to_id: String,
    },
    Clear {
        #[command(flatten)]
        key: IssueKey,
    },
}
#[derive(Args)]
struct LabelArgs {
    #[command(flatten)]
    key: IssueKey,
    #[arg(long, required = true)]
    label: Vec<String>,
}
#[derive(Subcommand)]
enum Label {
    Set(LabelArgs),
    Add(LabelArgs),
    Rm(LabelArgs),
}

pub fn run(store: &orca_workspace::Store, options: Options, as_json: bool) -> io::Result<()> {
    let path = super::account_checkout(store, options.worktree.as_deref())?;
    let api = Jira::for_path(&path, options.site.as_deref())?;
    let (name, data) = match options.action {
        Action::Attachment(Attachment::List { key }) => {
            ("attachments", api.attachment_images(key.value())?)
        }
        Action::Attachment(Attachment::Image { issue, id, output }) => (
            "attachment",
            api.save_attachment_image(&issue, &id, &output)?,
        ),
        Action::Summary { key } => ("summary", api.summary(key.value())?),
        Action::FavouriteFilters => ("favouriteFilters", api.favourites()?),
        Action::Users { query, page } => ("users", api.users(&query, page.start, page.limit)?),
        Action::Project(Project::StatusOrder { project }) => {
            ("statusOrder", api.status_order(&project)?)
        }
        Action::TestConnection => ("connection", api.test_connection()?),
        Action::Connection => ("connection", api.connection()),
        Action::Issue { key, stream } => {
            let issue = api.issue(key.value())?;
            if stream {
                return write_payload(&issue, &mut io::stdout().lock());
            }
            ("issue", issue)
        }
        Action::Search {
            jql,
            jql_flag,
            page,
        } => (
            "issues",
            api.search(
                jql.as_deref()
                    .or(jql_flag.as_deref())
                    .expect("clap requires JQL"),
                page.limit,
                page.cursor.as_deref(),
            )?,
        ),
        Action::List { filter, page } => {
            let f = match filter {
                Preset::Assigned => Filter::Assigned,
                Preset::Reported => Filter::Reported,
                Preset::All => Filter::All,
                Preset::Done => Filter::Done,
            };
            ("issues", api.list(f, page.limit, page.cursor.as_deref())?)
        }
        Action::Project(Project::List { page }) => {
            ("projects", api.projects(page.start, page.limit)?)
        }
        Action::Project(Project::Types { project, page }) => {
            ("issueTypes", api.types(&project, page.start, page.limit)?)
        }
        Action::Project(Project::Fields {
            project,
            kind,
            page,
        }) => (
            "fields",
            api.fields(&project, &kind, page.start, page.limit)?,
        ),
        Action::Create {
            project,
            kind,
            title,
            text,
            fields_json,
            users,
        } => {
            let fields: Value = fields_json
                .map(|raw| serde_json::from_str(&raw))
                .transpose()?
                .unwrap_or_else(|| json!({}));
            (
                "issue",
                api.create(Create {
                    project: &project,
                    kind: &kind,
                    title: &title,
                    body: &text.read()?,
                    fields,
                    user_fields: &users,
                })?,
            )
        }
        Action::Comment(Comment::List { key, page, stream }) => {
            let comments = api.comments(key.value(), page.start, page.limit)?;
            if stream {
                return write_payload(&comments, &mut io::stdout().lock());
            }
            ("comments", comments)
        }
        Action::Comment(Comment::Add { key, text }) => {
            ("comment", api.add_comment(key.value(), &text.read()?)?)
        }
        Action::Status(Status::List { key }) => ("transitions", api.transitions(key.value())?),
        Action::Status(Status::Set { key, to, to_id }) => (
            "issue",
            api.transition(key.value(), to.as_deref(), to_id.as_deref())?,
        ),
        Action::Assignee(Assignee::List { key, query, page }) => (
            "users",
            api.assignees(key.value(), query.as_deref(), page.start, page.limit)?,
        ),
        Action::Assignee(Assignee::Set { key, to_id }) => {
            ("issue", api.assignee(key.value(), Some(&to_id))?)
        }
        Action::Assignee(Assignee::Clear { key }) => ("issue", api.assignee(key.value(), None)?),
        Action::Priority(Priority::List { page }) => {
            ("priorities", api.priorities(page.start, page.limit)?)
        }
        Action::Priority(Priority::Set { key, to_id }) => {
            ("issue", api.priority(key.value(), Some(&to_id))?)
        }
        Action::Priority(Priority::Clear { key }) => ("issue", api.priority(key.value(), None)?),
        Action::Label(action) => {
            let (args, mode) = match action {
                Label::Set(a) => (a, Labels::Set),
                Label::Add(a) => (a, Labels::Add),
                Label::Rm(a) => (a, Labels::Remove),
            };
            ("issue", api.labels(args.key.value(), mode, &args.label)?)
        }
    };
    super::print(as_json, name, &data, [serde_json::to_string_pretty(&data)?])
}

/// Jira clients reassemble UTF-16-sized content chunks before parsing the inner JSON.
fn write_payload(value: &Value, out: &mut impl Write) -> io::Result<()> {
    const CHUNK: usize = 256 * 1024;
    const MAX: usize = 32 * 1024 * 1024;
    let text = serde_json::to_string(value)?;
    if text.encode_utf16().count() > MAX {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Jira payload exceeded the transfer limit",
        ));
    }
    let mut emit = |content: &str| -> io::Result<()> {
        serde_json::to_writer(&mut *out, &json!({"type":"chunk","content":content}))?;
        out.write_all(b"\n")?;
        out.flush()
    };
    let (mut start, mut used) = (0, 0);
    for (offset, ch) in text.char_indices() {
        if used + ch.len_utf16() > CHUNK {
            emit(&text[start..offset])?;
            start = offset;
            used = 0;
        }
        used += ch.len_utf16();
    }
    emit(&text[start..])?;
    out.write_all(b"{\"type\":\"end\"}\n")?;
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn chunked_jira_payload_round_trips_across_non_bmp_boundary() {
        let value = json!({"issue":"a".repeat(256*1024-11) + "🌱한글\n\"" });
        let mut bytes = vec![];
        write_payload(&value, &mut bytes).unwrap();
        let events: Vec<Value> = std::str::from_utf8(&bytes)
            .unwrap()
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        assert_eq!(events.len(), 3);
        assert_eq!(events[2], json!({"type":"end"}));
        let mut payload = String::new();
        for e in &events[..2] {
            assert_eq!(e["type"], "chunk");
            let chunk = e["content"].as_str().unwrap();
            assert!(chunk.encode_utf16().count() <= 256 * 1024);
            payload.push_str(chunk);
        }
        assert_eq!(serde_json::from_str::<Value>(&payload).unwrap(), value);
    }
}
