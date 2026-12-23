use super::*;
use crate::Store;

fn setup(texts: &[&str]) -> io::Result<(tempfile::TempDir, Chats, Uuid)> {
    let root = tempfile::tempdir()?;
    let chats = Store::at(&root.path().join("profile"))?.chats()?;
    let role = bots::Role {
        name: "Planner".into(),
        purpose: "Test".into(),
        watches: None,
        does: None,
        reports: None,
    };
    let bot = chats.register_bot(root.path(), Provider::Claude, role)?;
    for text in texts {
        chats.edit_memory(bot, None, Some(text), None)?;
    }
    Ok((root, chats, bot))
}

fn texts(chats: &Chats, bot: Uuid) -> Vec<String> {
    let mut facts: Vec<_> = chats
        .memory_facts(bot, None, 100)
        .unwrap()
        .into_iter()
        .map(|fact| fact.text)
        .collect();
    facts.sort();
    facts
}

#[test]
fn an_answer_that_breaks_a_rule_is_refused_whole() -> io::Result<()> {
    let (_root, chats, bot) = setup(&["Ship on Fridays", "Friday is ship day", "Use tabs"])?;
    let seen = chats.tidy_snapshot(bot)?;
    let [c, b, a] = [0, 1, 2].map(|at| seen.facts[at].id.clone());
    let merge = format!(r#"{{"kind":"merge","facts":["{a}","{b}"],"text":"Ship on Fridays"}}"#);
    let parse = |changes: &str| seen.parse(&format!(r#"{{"changes":[{changes}]}}"#));
    assert_eq!(parse("")?, []);
    assert_eq!(parse(&merge)?.len(), 1);
    let reword =
        |id: &str, text: &str| format!(r#"{{"kind":"reword","fact":"{id}","text":{text:?}}}"#);
    assert_eq!(
        parse(&format!("{merge},{}", reword(&c, "Use spaces")))?.len(),
        2
    );
    let long = "x".repeat(1001);
    for refused in [
        reword(&Uuid::new_v4().to_string(), "Unknown"),
        format!("{merge},{}", reword(&a, "Named twice")),
        format!(r#"{{"kind":"merge","facts":["{a}","{a}"],"text":"Same"}}"#),
        format!(r#"{{"kind":"merge","facts":["{a}"],"text":"Alone"}}"#),
        format!("{},{}", reword(&a, "Same"), reword(&b, "Same")),
        reword(&a, "Use tabs"),
        reword(&a, "Ship on Fridays"),
        reword(&a, ""),
        reword(&a, "two\nlines"),
        reword(&a, &long),
        reword(&a, "password: hunter2"),
        format!(r#"{{"kind":"drop","fact":"{a}","note":"x"}}"#),
        r#"{"kind":"add","text":"New"}"#.to_owned(),
    ] {
        assert!(parse(&refused).is_err(), "{refused}");
    }
    for answer in ["", "Sure!\n{\"changes\":[]}", "[]", "{}"] {
        assert!(seen.parse(answer).is_err(), "{answer}");
    }
    let padded = format!("{{\"changes\":[]}}{}", " ".repeat(MAX_ANSWER));
    assert!(seen.parse(&padded).is_err());
    Ok(())
}

#[test]
fn accepted_changes_are_written_together_and_undone_one_by_one() -> io::Result<()> {
    let before = [
        "Friday is ship day",
        "Old office",
        "Ship on Fridays",
        "Tabs",
    ];
    let (_root, chats, bot) = setup(&before)?;
    let seen = chats.tidy_snapshot(bot)?;
    let id = |text: &str| {
        let fact = seen.facts.iter().find(|fact| fact.text == text);
        fact.unwrap().id.clone()
    };
    let accepted = [
        Change::Merge {
            facts: vec![id("Friday is ship day"), id("Ship on Fridays")],
            text: "Ship on Fridays".into(),
        },
        Change::Reword {
            fact: id("Tabs"),
            text: "Indent with tabs".into(),
        },
        Change::Drop {
            fact: id("Old office"),
        },
    ];
    assert!(chats.apply_tidy(bot, &seen, &accepted)?);
    assert_eq!(texts(&chats, bot), ["Indent with tabs", "Ship on Fridays"]);
    // The same proposal is not written twice.
    assert!(!chats.apply_tidy(bot, &seen, &accepted)?);
    let made = chats.memory_history(bot, None, 100)?;
    assert_eq!(made.len(), before.len() + 3);
    for entry in &made[..3] {
        chats.undo_memory(bot, entry.seq)?;
    }
    assert_eq!(texts(&chats, bot), before);
    Ok(())
}

#[test]
fn changed_facts_or_one_bad_line_leave_the_memory_as_it_was() -> io::Result<()> {
    let (_root, chats, bot) = setup(&["One", "Two"])?;
    let seen = chats.tidy_snapshot(bot)?;
    let drop = Change::Drop {
        fact: seen.facts[0].id.clone(),
    };
    chats.edit_memory(bot, Some("One"), Some("Uno"), None)?;
    assert!(!chats.apply_tidy(bot, &seen, std::slice::from_ref(&drop))?);
    assert_eq!(texts(&chats, bot), ["Two", "Uno"]);

    // Facts past the bound are not read, but their words are still taken.
    let (_root, chats, bot) = setup(&["Hidden"])?;
    for n in 0..MAX_FACTS {
        chats.edit_memory(bot, None, Some(&format!("Fact {n}")), None)?;
    }
    let seen = chats.tidy_snapshot(bot)?;
    assert!(seen.more && seen.facts.len() == usize::from(MAX_FACTS));
    let changes = [
        Change::Drop {
            fact: seen.facts[0].id.clone(),
        },
        Change::Reword {
            fact: seen.facts[1].id.clone(),
            text: "Hidden".into(),
        },
    ];
    let error = chats.apply_tidy(bot, &seen, &changes).unwrap_err();
    assert!(error.to_string().contains("already says"), "{error}");
    assert!(chats.apply_tidy(bot, &seen, &changes[..1])?);
    Ok(())
}
