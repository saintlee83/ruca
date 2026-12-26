//! Inspect what TextEdit actually drew. These events go through the
//! normal editor without a system IME, provider or platform clipboard.
use super::*;
use crate::input_method_tests::{Mac, korean};
use egui::{
    Event,
    ImeEvent::{self, Commit, Disabled, Enabled, Preedit},
    TextFormat,
};

fn ime(h: &mut Harness<'_, Draft>, events: impl IntoIterator<Item = ImeEvent>) {
    h.input_mut()
        .events
        .extend(events.into_iter().map(Event::Ime));
    h.run_steps(1);
}

#[track_caller]
fn format(h: &Harness<'_, Draft>, part: &str) -> TextFormat {
    let text = &h.state().text;
    let at = text.find(part).expect("expected composer text");
    let job = h
        .output()
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == text => Some(&t.galley.job),
            _ => None,
        })
        .expect("composer galley");
    assert_eq!(
        job.sections
            .iter()
            .map(|s| &job.text[s.byte_range.clone()])
            .collect::<String>(),
        *text
    );
    job.sections
        .iter()
        .find(|s| s.byte_range.contains(&at))
        .unwrap()
        .format
        .clone()
}

#[test]
fn consecutive_hangul_compositions_hold_new_markdown_until_the_last_commit() {
    let mut h = editor("**기존** ");
    let fixed = format(&h, "기존");
    assert!(fixed.extra_letter_spacing > 0.);
    ime(&mut h, [Enabled, Preedit("**한".into())]);
    ime(&mut h, [Commit("**한".into()), Disabled]);
    // The frame requested by the first commit receives a new preedit.
    ime(&mut h, [Enabled, Preedit("글**".into())]);
    h.run_steps(3);
    assert_eq!(h.state().text, "**기존** **한글**");
    assert_eq!(format(&h, "기존"), fixed);
    assert_eq!(format(&h, "한글").extra_letter_spacing, 0.);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Enter);
    h.run_steps(1);
    assert!(h.state().sent.is_empty());
    ime(&mut h, [Commit("글**".into()), Disabled]);
    assert_eq!(format(&h, "한글").extra_letter_spacing, 0.);
    h.run_steps(2);
    assert_eq!(format(&h, "한글"), fixed);
    assert!(h.ctx.memory(|m| m.has_focus(field_id())));
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert_eq!(h.state().sent, ["**기존** **한글**"]);
}

#[test]
fn queue_selection_and_delimiters_survive_a_second_composition_in_the_commit_frame() {
    let mut h = editor("**고정** 바꿀곳 🔖 뒤");
    h.state_mut().field = Field::QueueEdit;
    let start = "**고정** ".chars().count();
    let mut state = egui::TextEdit::load_state(&h.ctx, field_id()).unwrap();
    state.cursor.set_char_range(Some(CCursorRange::two(
        CCursor::new(start),
        CCursor::new(start + 3),
    )));
    state.store(&h.ctx, field_id());
    ime(&mut h, [Enabled, Preedit("_사".into())]);
    ime(
        &mut h,
        [
            Commit("_새".into()),
            Disabled,
            Enabled,
            Preedit("값_".into()),
        ],
    );
    h.run_steps(2);
    assert_eq!(h.state().text, "**고정** _새값_ 🔖 뒤");
    assert!(!format(&h, "새값").italics);
    assert!(format(&h, "고정").extra_letter_spacing > 0.);
    ime(&mut h, [Commit("값_".into()), Disabled]);
    h.run_steps(2);
    assert!(format(&h, "새값").italics);
    let cursor = egui::TextEdit::load_state(&h.ctx, field_id())
        .unwrap()
        .cursor
        .char_range()
        .unwrap();
    assert_eq!(cursor.as_sorted_char_range(), start + 4..start + 4);
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert_eq!(h.state().text, "**고정** _새값_\n 🔖 뒤");
    assert!(h.state().sent.is_empty());
}

#[test]
fn theme_changes_and_cancelled_candidates_reconcile_after_switching_input_languages() {
    let mut h = editor("**기존** ");
    let initial = format(&h, "기존");
    ime(&mut h, [Enabled, Preedit("_취소_".into())]);
    let ink = egui::Color32::from_rgb(50, 101, 123);
    h.ctx.style_mut(|style| {
        style.visuals.override_text_color = Some(ink);
        style
            .text_styles
            .get_mut(&egui::TextStyle::Body)
            .unwrap()
            .size = 21.;
    });
    h.run_steps(2);
    assert_eq!(format(&h, "기존"), initial);
    assert!(!format(&h, "취소").italics);
    ime(
        &mut h,
        [
            Preedit(String::new()),
            Disabled,
            Enabled,
            Preedit("_日本語_".into()),
        ],
    );
    assert_eq!(h.state().text, "**기존** _日本語_");
    assert_eq!(format(&h, "기존"), initial);
    assert!(!format(&h, "日本語").italics);
    ime(&mut h, [Commit("_日本語_".into()), Disabled]);
    h.run_steps(2);
    assert!(format(&h, "日本語").italics);
    assert_eq!(format(&h, "기존").color, ink);
    assert!(format(&h, "기존").font_id.size > initial.font_id.size);
    h.input_mut().events.push(Event::Text(" English".into()));
    h.run_steps(2);
    assert_eq!(h.state().text, "**기존** _日本語_ English");
}

#[test]
fn identical_ids_in_other_windows_and_reopening_the_field_do_not_reuse_a_preedit() {
    let mut left = editor("");
    let mut right = editor("**다른 창**");
    ime(&mut left, [Enabled, Preedit("**작성 중**".into())]);
    right.run_steps(2);
    assert_eq!(format(&left, "작성 중").extra_letter_spacing, 0.);
    assert!(format(&right, "다른 창").extra_letter_spacing > 0.);
    right.key_press(Key::Enter);
    right.run_steps(2);
    assert_eq!(right.state().sent, ["**다른 창**"]);
    assert!(left.state().sent.is_empty());

    left.state_mut().hidden = true;
    left.run_steps(3);
    left.state_mut().text = "**새 입력**".into();
    left.state_mut().hidden = false;
    left.ctx.memory_mut(|m| m.request_focus(field_id()));
    left.run_steps(2);
    assert!(format(&left, "새 입력").extra_letter_spacing > 0.);
    left.key_press(Key::Enter);
    left.run_steps(2);
    assert_eq!(left.state().sent, ["**새 입력**"]);
}

#[test]
fn overlapping_text_in_a_replaced_selection_cannot_inherit_its_old_markup() {
    let mut h = editor("**한국** `suffix`");
    let mut state = egui::TextEdit::load_state(&h.ctx, field_id()).unwrap();
    state
        .cursor
        .set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(6))));
    state.store(&h.ctx, field_id());
    ime(&mut h, [Enabled, Preedit("**한글**".into())]);
    assert_eq!(format(&h, "한글").extra_letter_spacing, 0.);
    assert_eq!(
        format(&h, "suffix").font_id.family,
        egui::FontFamily::Monospace
    );
    ime(&mut h, [Commit("**한글**".into()), Disabled]);
    h.run_steps(2);
    assert_eq!(h.state().text, "**한글** `suffix`");
    assert!(format(&h, "한글").extra_letter_spacing > 0.);
}

#[test]
fn a_font_removed_during_preedit_is_not_used_by_the_frozen_layout() {
    let mut h = editor("**kept** ");
    let family = egui::FontFamily::Name("test-ephemeral".into());
    let mut fonts = egui::FontDefinitions::default();
    fonts.families.insert(
        family.clone(),
        fonts.families[&egui::FontFamily::Proportional].clone(),
    );
    h.ctx.set_fonts(fonts);
    h.ctx.style_mut(|s| {
        s.text_styles
            .get_mut(&egui::TextStyle::Body)
            .unwrap()
            .family = family.clone()
    });
    h.run_steps(3);
    assert_eq!(format(&h, "kept").font_id.family, family);
    ime(&mut h, [Enabled, Preedit("**한**".into())]);
    h.ctx.style_mut(|s| {
        s.text_styles
            .get_mut(&egui::TextStyle::Body)
            .unwrap()
            .family = egui::FontFamily::Proportional
    });
    h.ctx.set_fonts(egui::FontDefinitions::default());
    h.run_steps(3);
    assert_eq!(
        format(&h, "kept").font_id.family,
        egui::FontFamily::Proportional
    );
    assert_eq!(format(&h, "한").extra_letter_spacing, 0.);
    ime(&mut h, [Commit("**한**".into()), Disabled]);
    h.run_steps(2);
    assert!(format(&h, "한").extra_letter_spacing > 0.);
}

#[test]
fn a_second_start_can_precede_its_candidate_and_plain_input_ends_the_wait() {
    let mut h = editor("");
    ime(&mut h, [Enabled, Preedit("**첫**".into())]);
    ime(&mut h, [Commit("**첫**".into()), Disabled, Enabled]);
    h.run_steps(3);
    assert_eq!(format(&h, "첫").extra_letter_spacing, 0.);
    ime(&mut h, [Preedit(" 둘".into())]);
    assert_eq!(format(&h, "첫").extra_letter_spacing, 0.);
    ime(&mut h, [Commit(" 둘".into()), Disabled]);
    h.run_steps(2);
    assert!(format(&h, "첫").extra_letter_spacing > 0.);
    ime(&mut h, [Enabled]);
    h.run_steps(2);
    h.input_mut()
        .events
        .push(Event::Text(" **English**".into()));
    h.run_steps(2);
    assert!(format(&h, "English").extra_letter_spacing > 0.);
}

#[test]
fn a_korean_message_on_macos_is_sent_once_and_whole() {
    for (typed, sent, text) in [
        ("한글.\n", Some("한글."), "한글."),
        ("(한글) 됨\n\n", Some("(한글) 됨"), "(한글) 됨"),
        // The Enter that ends a syllable does not send.
        ("한글\n", None, "한글"),
        ("한글\n\n", Some("한글"), "한글"),
        // A letter that was taken back is gone.
        ("가ㅎ⌫\n", Some("가"), "가"),
        ("ㅎ⌫\n", Some(""), ""),
    ] {
        let mut h = editor("");
        let mut mac = Mac::new(&h.ctx);
        mac.types(&mut h, &korean(typed), 1);
        assert_eq!(h.state().text, text);
        assert_eq!(h.state().sent, Vec::from_iter(sent), "{typed:?}");
    }
    // Nor does one that comes in the same frame.
    let mut h = editor("");
    let mut mac = Mac::new(&h.ctx);
    mac.types(&mut h, &korean("한글.\n"), 100);
    assert_eq!(h.state().text, "한글.");
    assert!(h.state().sent.is_empty());
    mac.types(&mut h, &korean("\n"), 1);
    assert_eq!(h.state().sent, ["한글."]);
}
