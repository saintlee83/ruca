use super::*;

fn excerpt(text: &str, cut: bool) -> Excerpt {
    Excerpt {
        text: text.into(),
        cut,
    }
}

fn shown(what: What) -> Row {
    let entry = Entry {
        turn: Some(1),
        at_ms: 5,
        what,
    };
    row(&entry, (5, 0))
}

fn item(change: ItemChange, text: Option<Excerpt>) -> Row {
    shown(What::Item {
        bot: Uuid::nil(),
        number: 3,
        title: "Ship\nit".into(),
        change,
        text,
    })
}

#[test]
fn each_change_says_what_happened_to_its_item() {
    let to = |status: &str| ItemChange::Moved(status.into());
    for (change, text, label) in [
        (ItemChange::Added, None, "Added #3 Ship it"),
        (
            to("needs_you"),
            Some("Which one?"),
            "Moved #3 Ship it to Needs you: Which one?",
        ),
        (to("done"), None, "Marked #3 Ship it done"),
        (to("canceled"), Some("Late"), "Canceled #3 Ship it: Late"),
        (
            ItemChange::OwnerCommented,
            Some("Go"),
            "You commented on #3 Ship it: Go",
        ),
        (
            ItemChange::Linked,
            Some("Nightly"),
            "Linked to #3 Ship it: Nightly",
        ),
    ] {
        let row = item(change, text.map(|text| excerpt(text, false)));
        assert_eq!(row.label, label);
        assert_eq!(
            row.target,
            Some((
                "Open item",
                Target::Item {
                    bot: Uuid::nil(),
                    number: 3
                }
            ))
        );
        assert_eq!(row.detail.as_deref(), text);
    }
}

#[test]
fn an_agent_s_text_is_bounded_and_loses_its_hidden_characters() {
    let tags = "\u{E0041}\u{E0042}";
    let long = format!("Wo{tags}rd\u{202E} one\n{}", "x".repeat(900));
    let row = item(ItemChange::Commented, Some(excerpt(&long, true)));
    assert!(
        row.label
            .starts_with("Commented on #3 Ship it: Word one xxx")
    );
    assert!(row.label.chars().count() < PREVIEW + 40, "{}", row.label);
    let detail = row.detail.unwrap();
    assert!(detail.starts_with("Word one\nxxx"), "{detail:?}");
    assert!(detail.ends_with("x…\n\nThe rest is not shown here."));

    let asked = shown(What::Asked {
        text: excerpt("Where?", false),
        options: vec![format!("lo{tags}cal"), "staging".into()],
    });
    assert_eq!(asked.label, "Asked the coordinator: Where?");
    assert_eq!(
        asked.detail.as_deref(),
        Some("Where?\n\nSuggested answers: local, staging")
    );
}

#[test]
fn a_question_and_a_handoff_say_how_they_stand() {
    let gate = |status: &str, resolution: Option<&str>| {
        shown(What::Gate {
            question: excerpt("Deploy?", false),
            status: status.into(),
            resolution: resolution.map(Into::into),
        })
        .label
    };
    assert_eq!(
        gate("pending", None),
        "Asked you · Waiting for you: Deploy?"
    );
    assert_eq!(
        gate("resolved", Some("deploy")),
        "Asked you · You chose deploy: Deploy?"
    );
    assert_eq!(gate("timeout", None), "Asked you · Expired: Deploy?");
    for (state, said) in [
        ("running", "Working"),
        ("completed", "Done"),
        ("failed", "Failed"),
        ("interrupted", "Stopped"),
    ] {
        let row = shown(What::HandedTo {
            bot: Uuid::new_v4(),
            name: "Builder".into(),
            chat: Uuid::new_v4(),
            saved: "build".into(),
            state: state.into(),
            reply: None,
        });
        assert_eq!(row.label, format!("Handed off to Builder · build · {said}"));
        assert_eq!(row.failed, state == "failed");
    }
}

#[test]
fn a_new_automation_and_a_memory_change_say_what_changed() {
    let automation = |exists| {
        shown(What::Automation {
            schedule: Uuid::nil(),
            name: "nightly".into(),
            exists,
        })
    };
    let row = automation(true);
    assert_eq!(row.label, "Automation created · nightly");
    let target = ("Open automation", Target::Automation(Uuid::nil()));
    assert_eq!(row.target, Some(target));
    assert_eq!(automation(false).target, None);

    for (old, new, label, detail) in [
        (None, Some("Tabs"), "Remembered: Tabs", "Tabs"),
        (Some("Tabs"), None, "Forgot: Tabs", "Tabs"),
        (
            Some("Tabs"),
            Some("Spaces"),
            "Updated memory: Spaces",
            "Before: Tabs\n\nNow: Spaces",
        ),
    ] {
        let row = shown(What::Memory {
            old: old.map(|text| excerpt(text, false)),
            new: new.map(|text| excerpt(text, false)),
        });
        assert_eq!(row.label, label);
        assert_eq!(row.detail.as_deref(), Some(detail));
    }
}
