use serde::{Deserialize, Deserializer, Serialize};

#[derive(Clone, Debug, clap::Args, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreeSet {
    #[arg(long)]
    pub worktree: String,
    /// A blank label restores the branch or project display name.
    #[arg(long)]
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub display_name: Option<String>,
    #[arg(long)]
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub comment: Option<String>,
    #[arg(long="pinned",action=clap::ArgAction::Set)]
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub is_pinned: Option<bool>,
    #[arg(long="unread",action=clap::ArgAction::Set)]
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub is_unread: Option<bool>,
}

fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}
