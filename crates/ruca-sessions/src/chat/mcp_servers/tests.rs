use super::*;
use crate::Store;
use serde_json::json;

fn row(server: &Server) -> (&str, Status, Option<usize>) {
    (&server.name, server.status, server.tools)
}

#[test]
fn claude_s_servers_come_with_their_tools_and_go_with_the_next_turn() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let chats = Store::at(&temp.path().join("profile"))?.chats()?;
    let chat = chats.create(temp.path(), Provider::Claude)?;
    let turn = || {
        let session = Uuid::new_v4();
        let sql = "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'go','x',1)";
        let values = params![chat.to_string(), session.to_string()];
        chats.db.execute(sql, values).map_err(db_err)?;
        io::Result::Ok(Tracker::new(&chats.db, chat, session))
    };
    let init = |servers: Value| {
        json!({"type":"system","subtype":"init","mcp_servers":servers,"tools":[
            "Bash","mcp__good_one__a","mcp__good_one__b","mcp__good_one__x__c",
            "mcp__claude_ai_Notes_App__read","mcp__off__z"]})
    };
    let mut first = turn()?;
    assert_eq!(chats.mcp_servers(chat)?, None);
    first.observe(
        Provider::Claude,
        &init(json!([
            {"name":"good one","status":"connected","source":"project"},
            {"name":"good one__x","status":"connected"},
            {"name":"claude.ai Notes (App)","status":"connected","source":"claudeai"},
            {"name":"quiet","status":"connected"},
            {"name":"off","status":"disabled"},
            {"name":"locked","status":"needs-auth"},
            {"name":"slow","status":"pending"},
            {"name":"broken","status":"failed"},
            {"name":"odd","status":"resting"},
            {"status":"connected"},
        ])),
    );
    let found = chats.mcp_servers(chat)?.unwrap();
    assert_eq!(
        found.iter().map(row).collect::<Vec<_>>(),
        [
            ("good one", Status::Connected, Some(2)),
            ("good one__x", Status::Connected, Some(1)),
            ("claude.ai Notes (App)", Status::Connected, Some(1)),
            ("quiet", Status::Connected, None),
            ("off", Status::Disabled, None),
            ("locked", Status::NeedsSignIn, None),
            ("slow", Status::Connecting, None),
            ("broken", Status::Failed, None),
            ("odd", Status::Unknown, None),
        ]
    );
    assert_eq!(found[0].source.as_deref(), Some("project"));
    // Until the next turn's report comes, the last one's is not passed off as it.
    let mut second = turn()?;
    assert_eq!(chats.mcp_servers(chat)?, None);
    second.observe(Provider::Claude, &init(json!([])));
    assert_eq!(chats.mcp_servers(chat)?, Some(vec![]));
    Ok(())
}

#[test]
fn what_a_server_is_called_and_says_is_one_short_line_without_its_tokens() {
    let told = json!({"name":"a\n\u{202e}b","status":"failed","error":
        format!("no answer from (https://me:pw@mcp.example.com/k3y?t=k3y)\u{1b}[31m {}", "x".repeat(9000))});
    let server = codex(&told).unwrap();
    assert_eq!(server.name, "a b");
    let error = server.error.unwrap();
    assert!(
        error.starts_with("no answer from (https://mcp.example.com [31m xxx"),
        "{error}"
    );
    assert_eq!(error.chars().count(), ERROR + 1);
    let error = format!("https://me:{}@mcp.example.com/k3y", "pw".repeat(3300));
    let told = json!({"name":"a","status":"failed","error":error});
    assert_eq!(
        codex(&told).unwrap().error.as_deref(),
        Some("https://mcp.example.com")
    );
    assert!(codex(&json!({"name":" \n","status":"ready"})).is_none());
}
