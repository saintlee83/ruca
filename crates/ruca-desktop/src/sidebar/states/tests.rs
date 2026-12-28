use super::*;
use crate::{Store, configure_style, sidebar::drop_tests};
use egui_kittest::kittest::{NodeT, Queryable};
use std::io;

fn workspace() -> Workspace {
    Workspace {
        path: "/work/tree".into(),
        branch: Some("Topic".into()),
        head: None,
        is_main: false,
    }
}

#[test]
fn a_card_is_told_in_few_words_and_one_order() {
    let row = workspace();
    let mut card = Card::of(&row, None, true);
    let said = |card: &Card, checks| words(card, checks);
    assert_eq!(said(&card, None), "Topic");
    // One at a time, the most urgent one.
    for (set, word) in [
        ((|card| card.live = true) as fn(&mut Card), "running"),
        (|card| card.asleep = true, "asleep"),
        (|card| card.working = true, "working"),
        (|card| card.waiting = true, "waiting for you"),
    ] {
        set(&mut card);
        assert_eq!(said(&card, None), format!("Topic, {word}"));
    }
    card.pinned = true;
    card.unread = true;
    card.pull = Some((12, None));
    assert_eq!(
        said(&card, Some(Status::Passing)),
        "Topic, waiting for you, unread, pinned, pull request #12"
    );
    // Nothing but that goes before what is unread.
    card.waiting = false;
    assert!(said(&card, None).starts_with("Topic, unread, working, "));
    card.waiting = true;
    for (standing, word) in [
        (Standing::Draft, "draft"),
        (Standing::Open, "open"),
        (Standing::Closed, "closed"),
        (Standing::Merged, "merged"),
    ] {
        card.pull = Some((12, Some(standing)));
        assert!(said(&card, None).ends_with(&format!(", pull request #12 {word}")));
    }
    card.notice = Some("Git's own words");
    card.unnamed = Some(("why", false));
    assert_eq!(
        said(&card, Some(Status::Failing)),
        "Topic, waiting for you, unread, pinned, pull request #12 merged, checks failing, \
         delete failed, naming failed"
    );
    card.unnamed = Some(("why", true));
    assert!(said(&card, None).ends_with(", delete failed"));
}

/// Without their colours no two states look the same.
#[test]
fn every_state_has_a_shape_of_its_own() {
    let ctx = egui::Context::default();
    configure_style(&ctx);
    let shapes = |draw: &dyn Fn(&egui::Painter, egui::Pos2, &Palette)| {
        let mut p = theme::palette(&ctx);
        let ink = p.foreground;
        for color in [
            &mut p.status_warning,
            &mut p.status_success,
            &mut p.muted_foreground,
            &mut p.destructive,
            &mut p.link,
        ] {
            *color = ink;
        }
        let output = ctx.run(Default::default(), |ctx| {
            let painter = ctx.debug_painter();
            draw(&painter, pos2(20., 20.), &p);
        });
        let shapes: Vec<_> = output.shapes.iter().map(|s| &s.shape).collect();
        assert!(!shapes.is_empty());
        format!("{shapes:?}")
    };
    let different = |all: Vec<String>| {
        for (at, one) in all.iter().enumerate() {
            assert!(!all[..at].contains(one), "{one}");
        }
    };
    let states = [
        None,
        Some(State::Waiting),
        Some(State::Working),
        Some(State::Asleep),
        Some(State::Running),
    ];
    let states = states.map(|state| shapes(&|painter, at, p| paint(painter, at, state, p)));
    different(states.to_vec());
    let checks = [
        Status::Failing,
        Status::Action,
        Status::Pending,
        Status::Cancelled,
        Status::Passing,
    ];
    let checks = checks.map(|c| shapes(&|painter, at, p| paint_checks(painter, at, c, p)));
    different(checks.to_vec());
    // One that is not known must not look like an open one.
    let pulls = [
        None,
        Some(Standing::Draft),
        Some(Standing::Open),
        Some(Standing::Closed),
        Some(Standing::Merged),
    ];
    let pulls = pulls.map(|standing| {
        shapes(&|painter, at, p| {
            let (icon, ink) = pull_look(standing, p);
            let at = Rect::from_center_size(at, vec2(11., 11.));
            icons::paint(painter, at, icon, ink);
        })
    });
    different(pulls.to_vec());
}

#[test]
fn a_folded_header_tells_of_what_it_hides() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().join("state"));
    for name in ["alpha", "beta"] {
        std::fs::create_dir(root.path().join(name))?;
        store.add(&root.path().join(name))?;
    }
    let mut app = Desktop::new(store)?;
    let (alpha, beta) = (app.projects[0].clone(), app.projects[1].clone());
    let row = |name: &str| Workspace {
        path: beta.path.join(name),
        branch: Some(name.into()),
        ..workspace()
    };
    let mut listing = Listing {
        workspaces: vec![row("one"), row("two")],
        failed: Some("fatal: no".into()),
        ..Default::default()
    };
    let two = listing.metadata.entry(beta.path.join("two")).or_default();
    two.unread = true;
    app.listings.insert(beta.path.clone(), listing);
    (app.readings, app.listings_stale) = (Default::default(), false);
    app.settings.hide_sleeping_workspaces = false;
    app.collapsed.clear();
    let group = |id: &str, parent: Option<&str>, projects: &[&Path]| {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": id, "parentGroupId": parent, "isCollapsed": false,
            "tabOrder": 0, "projects": projects
        }))
        .unwrap()
    };
    app.groups = vec![
        group("top", None, &[]),
        group("sub", Some("top"), &[&beta.path]),
    ];
    let mut h = drop_tests::paint(app);
    let mut told = |fold: &[PathBuf]| -> Vec<(String, bool)> {
        let app = h.state_mut();
        app.collapsed = fold.iter().cloned().collect();
        h.run_steps(3);
        h.query_all_by(|node| node.role() == egui::accesskit::Role::Button)
            .map(|node| node.accesskit_node())
            .filter_map(|node| {
                // It opens and closes, and is no switch.
                let open = node.data().is_expanded()?;
                assert!(node.toggled().is_none());
                Some((node.label()?, open))
            })
            .collect()
    };
    let expect = |rows: &[(&str, bool)]| -> Vec<(String, bool)> {
        rows.iter()
            .map(|(name, open)| (name.to_string(), *open))
            .collect()
    };
    assert_eq!(
        told(&[]),
        expect(&[
            ("top", true),
            ("sub", true),
            ("beta, scan failed", true),
            ("alpha", true),
        ])
    );
    assert_eq!(
        told(&[beta.path.clone(), alpha.path.clone()]),
        expect(&[
            ("top", true),
            ("sub", true),
            ("beta, unread, scan failed", false),
            ("alpha", false),
        ])
    );
    assert_eq!(
        told(&[group_key("top")]),
        expect(&[("top, unread", false), ("alpha", true)])
    );
    // What is pinned is listed, and told, above.
    h.state_mut()
        .listings
        .get_mut(&beta.path)
        .unwrap()
        .metadata
        .get_mut(&beta.path.join("two"))
        .unwrap()
        .pinned = true;
    h.run_steps(3);
    h.get_by_label("top");
    h.get_by_label("two, unread, pinned");
    Ok(())
}
