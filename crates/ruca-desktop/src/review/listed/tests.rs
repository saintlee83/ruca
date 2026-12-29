use super::*;
use egui_kittest::{Harness, kittest::Queryable};

type Panel = Harness<'static, (Review, bool)>;

/// A status with this many made-up files in folders of fifty.
fn status(files: usize) -> String {
    let lines = (0..files).map(|n| format!(" M {:03}/{n:05}\0", n / 50));
    format!("## main\0{}", lines.collect::<String>())
}

fn show(h: &mut Panel, files: usize) {
    let review = &mut h.state_mut().0;
    review.status.generation += 1;
    review.status.result = Some(Ok(Changes {
        text: status(files),
        truncated: false,
    }));
}

#[test]
fn the_list_is_made_once_for_each_status_filter_and_fold() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let at = ruca_workspace::canonical_path(root.path())?;
    let store = Store::new(at.join("profile"));
    let review = Review {
        worktree: Some(at.clone()),
        status: Load {
            requested: Some((at.clone(), ChangeView::Summary, Target::default())),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut h: Panel = Harness::builder()
        .with_size(vec2(420.0, 900.0))
        .build_ui_state(
            move |ui, (review, tree): &mut (Review, bool)| {
                review.panel(ui, PanelTarget::Direct(&at), &store, tree, None);
            },
            (review, true),
        );
    crate::configure_style(&h.ctx);
    let before = BUILDS.get();
    let mut made = 0;
    let mut frames = |h: &mut Panel, more: usize| {
        h.run_steps(10);
        made += more;
        assert_eq!(BUILDS.get() - before, made);
    };
    show(&mut h, 2000);
    frames(&mut h, 1);
    h.get_by_label("Changes, 2000 files");
    show(&mut h, 1999);
    frames(&mut h, 1);
    h.get_by_label("Changes, 1999 files");
    h.state_mut().0.filter = "00/".into();
    frames(&mut h, 1);
    h.get_by_label("Changes, 50 files");
    h.get_by_label("000").click();
    frames(&mut h, 1);
    assert!(h.query_by_label("000/00000").is_none());
    h.state_mut().0.filter.clear();
    frames(&mut h, 1);
    // To pick a file makes nothing anew, and what is out of view has no row.
    h.get_by_label("001/00050")
        .click_modifiers(egui::Modifiers::COMMAND);
    frames(&mut h, 0);
    h.get_by_label("Stage (1)");
    assert!(h.query_by_label("010/00500").is_none());
    Ok(())
}

#[test]
fn a_run_of_picked_files_is_all_that_is_between_its_ends() {
    let status = parse_status(&status(20_000));
    let mut list = Listed::default();
    let folds = tree::Folds::default();
    let refresh = |list: &mut Listed, filter: &str| {
        let folds = (&folds, false);
        list.refresh((1, &status), filter, folds, &HashSet::new(), false);
    };
    refresh(&mut list, "");
    list.pick(1, 0, false);
    // From the last one picked to either side.
    list.pick(1, 19_999, true);
    assert_eq!((list.picked.len(), list.bulk), (20_000, [20_000, 0]));
    list.pick(1, 10_000, true);
    list.pick(1, 5, false);
    assert_eq!(list.bulk, [19_999, 0]);
    assert!(
        !list
            .picked
            .contains(&("000/00005".into(), ChangeView::Unstaged))
    );
    // A filter is typed as one syllable, and a file can have its parts in its name.
    let apart = "\u{1112}\u{1161}\u{11ab}.md";
    let mut korean = Listed::default();
    let status = parse_status(&format!("## main\0 M {apart}\0 M other.md\0"));
    korean.refresh((1, &status), "한", (&folds, false), &HashSet::new(), false);
    let shown: Vec<_> = korean
        .groups
        .iter()
        .flat_map(|group| &group.entries)
        .collect();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].path, apart);
    // A filter leaves those that it shows.
    refresh(&mut list, "000/");
    assert_eq!((list.picked.len(), list.bulk), (49, [49, 0]));
    list.begin(1, 3);
    assert!(list.picked.is_empty());
    list.pick(1, 6, true);
    assert_eq!(list.picked.len(), 4);
    // No run begins at a file that left the section meanwhile, as a staged one does.
    refresh(&mut list, "nothing");
    refresh(&mut list, "000/");
    list.pick(1, 9, true);
    assert_eq!(list.picked.len(), 1);
}
