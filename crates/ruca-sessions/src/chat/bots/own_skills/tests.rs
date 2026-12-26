use super::*;
use crate::chat::bots::own_tools::tests::fixture;

fn skill(folder: &Path) -> io::Result<Contents> {
    fs::create_dir_all(folder.join("scripts"))?;
    fs::write(folder.join("SKILL.md"), "---\nname: pdf\n---\n")?;
    fs::write(folder.join("scripts/run.sh"), "#!/bin/sh\n")?;
    skill_copy::read(folder)
}

#[test]
fn a_skill_is_kept_whole_under_its_bot_and_never_replaced() -> io::Result<()> {
    let (root, chats, bot) = fixture()?;
    assert_eq!(chats.bot_skill_names(bot)?.len(), 0);
    let source = root.path().join("pdf");
    let pdf = skill(&source)?;
    chats.add_bot_skill(bot, "pdf", &pdf)?;
    let folder = chats.bot_skills_folder(bot);
    assert!(folder.join("pdf/scripts/run.sh").is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = chats.bot_plugin(bot).metadata()?.permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    fs::write(source.join("SKILL.md"), "another")?;
    let again = chats.add_bot_skill(bot, "pdf", &skill_copy::read(&source)?);
    let again = again.unwrap_err().to_string();
    assert!(again.contains("Remove that one first"), "{again}");
    assert!(fs::read_to_string(folder.join("pdf/SKILL.md"))?.contains("name: pdf"));
    for name in ["", ".", "..", ".hidden", "../pdf", "a/b"] {
        assert!(chats.add_bot_skill(bot, name, &pdf).is_err(), "{name}");
        assert!(chats.remove_bot_skill(bot, name).is_err(), "{name}");
    }
    // Nothing is left of what was refused.
    assert_eq!(folder.read_dir()?.count(), 1);
    assert_eq!(chats.bot_skill_names(bot)?.len(), 1);

    chats.remove_bot_skill(bot, "pdf")?;
    assert_eq!(folder.read_dir()?.count(), 0);
    assert_eq!(chats.bot_plugin(bot).read_dir()?.count(), 2);
    assert!(chats.remove_bot_skill(bot, "pdf").is_err());
    assert!(source.join("scripts/run.sh").is_file());
    Ok(())
}

#[test]
fn a_working_bot_keeps_its_skills_and_a_deleted_one_takes_them_along() -> io::Result<()> {
    let (root, chats, bot) = fixture()?;
    let other = chats.register_bot(root.path(), Provider::Claude, chats.bot(bot)?.role)?;
    let pdf = skill(&root.path().join("pdf"))?;
    chats.add_bot_skill(bot, "pdf", &pdf)?;
    chats.add_bot_skill(other, "pdf", &pdf)?;
    let home = chats.open_bot_thread(bot, "home")?;
    let running = |state: &str| {
        let session = Uuid::new_v4().to_string();
        let sql = "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'Go',?,?)";
        let values = params![home.to_string(), session, state, now()];
        chats.db.execute(sql, values).unwrap();
    };
    running("queued");
    let error = chats.remove_bot_skill(bot, "pdf").unwrap_err().to_string();
    assert!(error.contains("then remove the skill"), "{error}");
    // Another one does not touch what the turn reads.
    chats.add_bot_skill(bot, "docs", &pdf)?;
    assert_eq!(chats.bot_skill_names(bot)?.len(), 2);
    chats
        .db
        .execute("UPDATE turns SET state='completed'", [])
        .map_err(db_err)?;

    let shown = chats.review_bot_deletion(bot)?;
    assert_eq!(shown.skills, 2);
    chats.remove_bot_skill(bot, "docs")?;
    assert!(chats.delete_bot(bot, &shown).is_err());
    assert_eq!(chats.bot_skill_names(bot)?.len(), 1);
    let shown = chats.review_bot_deletion(bot)?;
    chats.delete_bot(bot, &shown)?;
    assert!(!chats.bot_plugin(bot).exists());
    assert!(chats.add_bot_skill(bot, "pdf", &pdf).is_err());
    assert!(!chats.bot_plugin(bot).exists());
    assert_eq!(chats.bot_skill_names(other)?.len(), 1);

    // The check for an unused bot does not take away what nobody asked about.
    let review = chats.review_bot_removal(other)?;
    assert!(!review.empty);
    assert!(chats.remove_empty_bot(other, &review.revision).is_err());
    assert_eq!(chats.bot_skill_names(other)?.len(), 1);
    chats.remove_bot_skill(other, "pdf")?;
    let review = chats.review_bot_removal(other)?;
    assert!(review.empty && chats.remove_empty_bot(other, &review.revision)?);
    assert!(!chats.bot_plugin(other).exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn claude_may_read_that_folder_only_whatever_its_name() -> io::Result<()> {
    let mut cmd = Command::new("claude");
    claude(&mut cmd, Path::new(r"/a [bc]/d*(e)\f?"))?;
    let given: Vec<_> = cmd.get_args().map(|arg| arg.to_str().unwrap()).collect();
    // As Claude 2.1.358 was seen to take it: that folder, and not `/a b/…` or `/a [bc]/dXX…`.
    let rule = r"Read(//a \\[bc]/d\\*\(e\)\\\\f\\?/**)";
    assert_eq!(given[..2], ["--allowedTools", rule]);
    assert_eq!(given[2..], ["--plugin-dir", r"/a [bc]/d*(e)\f?"]);
    Ok(())
}
