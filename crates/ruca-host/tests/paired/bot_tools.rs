use super::{
    bots::{register, result},
    peer::Peer,
    *,
};
use ruca_remote::{
    RuntimeRequest,
    bot_tools::{Command as Tools, Request},
};
use serde_json::json;
use std::io::{Seek, Write};
use uuid::Uuid;

#[tokio::test]
async fn tool_edits_preserve_owner_selections_and_reject_other_bots_users_and_old_versions()
-> Result<()> {
    let temp = tempdir()?;
    let profile = temp.path().join("profile");
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let bot = register(&chats, temp.path(), "reviewer")?;
    let other = register(&chats, temp.path(), "different")?;
    let readonly = register(&chats, temp.path(), "reader")?;
    let named = "fixture-owner@example.invalid";
    chats.set_composio_tools(bot, named, vec!["PRIVATE_FIXED".into()])?;
    chats.set_composio_tools(bot, "other-user", vec!["FOREIGN".into()])?;
    let link = profile.join("link");
    let mobile = profile.join("mobile");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.args([
        "--share-bot-tools",
        &bot.to_string(),
        named,
        "--share-bot-tools",
        &readonly.to_string(),
        "reader-user",
    ]);
    for tool in ["MAIL_READ", "MAIL_LIST"] {
        cmd.args(["--edit-bot-tool", &bot.to_string(), tool]);
    }
    let _host = start_command(cmd, &profile, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let status = "bots.composio.status";
    let list = "bots.tools.list";
    let base = json!({"botId":bot});
    assert_eq!(
        phone.call(list, base.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(status, json!({"botId":other})).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(list, json!({"botId":bot,"userId":"other-user"}))
            .await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        peer.call("bots.composio.apps", base.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call("bots.composio.connections", base.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let selection = result(&mut peer, list, base.clone()).await?;
    assert_eq!(selection["tools"], json!(["PRIVATE_FIXED"]));
    assert!(!selection.to_string().contains(named) && !selection.to_string().contains("FOREIGN"));
    assert_eq!(
        result(&mut peer, status, base.clone()).await?["catalog"],
        false
    );
    let version = selection["version"].as_str().unwrap();
    assert_eq!(
        peer.call(
            "bots.tools.add",
            json!({"botId":readonly,"name":"MAIL_READ","version":version})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        peer.call(
            "bots.tools.remove",
            json!({"botId":bot,"name":"PRIVATE_FIXED","version":version})
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    let add = RuntimeRequest::BotTools(Box::new(Request {
        bot,
        command: Tools::Add {
            name: "MAIL_READ".into(),
            version: version.into(),
        },
    }));
    let updated = inspect(Offer::read_file(&link)?, add).await?["result"].clone();
    assert_eq!(updated["tools"], json!(["MAIL_READ", "PRIVATE_FIXED"]));
    let replace = "bots.tools.update";
    assert_eq!(
        peer.call(replace, json!({"botId":bot,"version":version,"clear":true}))
            .await?["error"]["code"],
        "tools_changed"
    );
    let next = result(
        &mut peer,
        replace,
        json!({"botId":bot,"version":updated["version"],"tools":["MAIL_LIST"]}),
    )
    .await?;
    assert_eq!(next["tools"], json!(["MAIL_LIST", "PRIVATE_FIXED"]));
    let context = result(&mut peer, "bots.tools.context", base.clone()).await?;
    assert_eq!(context["availableToAdd"], json!(["MAIL_READ"]));
    let clear = result(
        &mut peer,
        replace,
        json!({"botId":bot,"version":next["version"],"clear":true}),
    )
    .await?;
    assert_eq!(clear["tools"], json!(["PRIVATE_FIXED"]));
    chats.set_composio_tools(bot, named, vec!["SPECIAL".into()])?;
    assert_eq!(
        peer.call(
            replace,
            json!({"botId":bot,"version":clear["version"],"tools":["MAIL_READ"]})
        )
        .await?["error"]["code"],
        "tools_changed"
    );
    assert_eq!(chats.composio_tools(bot, named)?, ["SPECIAL"]);
    assert_eq!(chats.composio_tools(bot, "other-user")?, ["FOREIGN"]);
    assert!(chats.work(bot, 10)?.is_empty());
    Ok(())
}

#[tokio::test]
async fn catalog_and_private_accounts_require_distinct_grants_without_forwarding_keys() -> Result<()>
{
    let temp = tempdir()?;
    let profile = temp.path().join("profile");
    let chats = ruca_sessions::Store::at(&profile)?.chats()?;
    let bot = register(&chats, temp.path(), "catalog")?;
    let limited = register(&chats, temp.path(), "connections")?;
    let mut token = tempfile::tempfile()?;
    token.write_all(b"synthetic-composio-project-key\n")?;
    token.rewind()?;
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.stdin(token).args([
        "--composio-key-stdin",
        "--share-bot-tools",
        &bot.to_string(),
        "user-one",
        "--share-bot-tools",
        &limited.to_string(),
        "user-two",
        "--share-composio-catalog",
        &bot.to_string(),
        "--share-composio-connections",
        &limited.to_string(),
    ]);
    let link = profile.join("runtime");
    let _host = start_command(cmd, &profile, "127.0.0.1:0", &link, None, &[])?;
    let mut peer = Peer::open(&link).await?;
    let state = result(&mut peer, "bots.composio.status", json!({"botId":bot})).await?;
    assert_eq!(state["catalog"], true);
    assert_eq!(state["connections"], false);
    assert!(!state.to_string().contains("synthetic") && !state.to_string().contains("user-one"));
    for (method, p) in [
        ("bots.composio.apps", json!({"botId":limited})),
        (
            "bots.tools.details",
            json!({"botId":limited,"name":"private"}),
        ),
        ("bots.composio.app", json!({"botId":limited,"app":"mail"})),
        ("bots.composio.connections", json!({"botId":bot})),
        (
            "bots.composio.connections",
            json!({"botId":limited,"cursor":Uuid::new_v4()}),
        ),
        (
            "bots.composio.apps",
            json!({"botId":bot,"cursor":Uuid::new_v4()}),
        ),
    ] {
        assert_eq!(
            peer.call(method, p).await?["error"]["code"],
            "permission_denied"
        );
    }
    assert_eq!(
        peer.call("bots.composio.apps", json!({"botId":bot,"limit":101}))
            .await?["error"]["code"],
        "invalid_params"
    );
    Ok(())
}
