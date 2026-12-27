use super::*;
use crate::egui::{self, Event, ImeEvent, vec2};
use egui_kittest::{Harness, kittest::Queryable};

struct Page {
    texts: [String; 2],
    enabled: bool,
    menu: bool,
    taken: Vec<Ask>,
}

type Window = Harness<'static, Page>;

/// A page with a search field and another field below it.
fn window() -> Window {
    Harness::builder().with_size(vec2(400., 300.)).build_state(
        |ctx, page: &mut Page| {
            egui::CentralPanel::default().show(ctx, |ui| {
                offer(ctx, Place::Front, || {
                    let [search, other] = &mut page.texts;
                    let field = TextEdit::singleline(search).hint_text("search");
                    let field = ui.add_enabled(page.enabled, field);
                    page_field(&field, search);
                    ui.add(TextEdit::singleline(other).hint_text("other"));
                    if page.menu {
                        Popup::open_id(ctx, Id::new("menu"));
                        Popup::new(Id::new("menu"), ctx.clone(), field.rect, field.layer_id)
                            .open_memory(None)
                            .show(|ui| ui.label("menu"));
                    }
                    page.taken.extend(asked(ctx, Id::new("last")));
                });
            });
        },
        Page {
            texts: ["한글 query".into(), "other text".into()],
            enabled: true,
            menu: false,
            taken: vec![],
        },
    )
}

fn open(h: &mut Window) {
    ask(&h.ctx, Place::Front, Ask::Open);
    h.run_steps(3);
}

fn typed(h: &mut Window, text: &str) -> String {
    h.input_mut().events.push(Event::Text(text.into()));
    h.run_steps(2);
    h.state().texts[0].clone()
}

#[test]
fn find_goes_to_the_search_field_of_a_page_and_selects_its_text() {
    let mut h = window();
    h.run_steps(2);
    open(&mut h);
    assert_eq!(typed(&mut h, "new"), "new");
    // Again, from the field itself.
    open(&mut h);
    assert_eq!(typed(&mut h, "x"), "x");
    assert!(h.state().taken.is_empty());
    // A syllable that is not finished yet stays.
    for event in [ImeEvent::Enabled, ImeEvent::Preedit("ㅎ".into())] {
        h.input_mut().events.push(Event::Ime(event));
    }
    h.run_steps(2);
    open(&mut h);
    let commit = Event::Ime(ImeEvent::Commit("한".into()));
    h.input_mut().events.push(commit);
    h.run_steps(2);
    assert_eq!(h.state().texts[0], "x한");
}

#[test]
fn another_field_and_an_open_menu_keep_the_keyboard() {
    let mut h = window();
    h.run_steps(2);
    let other = h.get_all_by_value("other text").next();
    other.unwrap().focus();
    h.run_steps(2);
    let focused = h.ctx.memory(|m| m.focused());
    open(&mut h);
    assert_eq!(h.ctx.memory(|m| m.focused()), focused);
    h.ctx.memory_mut(|m| m.surrender_focus(focused.unwrap()));
    h.state_mut().menu = true;
    h.run_steps(2);
    open(&mut h);
    assert_eq!(h.ctx.memory(|m| m.focused()), None);
    h.state_mut().menu = false;
    h.run_steps(3);
    // It is not kept for later either.
    assert_eq!(h.ctx.memory(|m| m.focused()), None);
    assert!(h.state().taken.is_empty());
}

#[test]
fn a_request_is_for_one_search_of_the_place_that_is_drawn_next() {
    let mut h = window();
    h.run_steps(2);
    // A field that is disabled leaves it to the next search.
    h.state_mut().enabled = false;
    open(&mut h);
    assert_eq!(h.state().taken, [Ask::Open]);
    ask(&h.ctx, Place::Activity, Ask::Step(1));
    h.run_steps(3);
    assert_eq!(h.state().taken, [Ask::Open]);
    // Its place comes into view too late.
    assert_eq!(
        offer(&h.ctx, Place::Activity, || asked(&h.ctx, Id::NULL)),
        None
    );
    ask(&h.ctx, Place::Activity, Ask::Step(1));
    let first = || asked(&h.ctx, Id::NULL).zip(Some(asked(&h.ctx, Id::NULL)));
    let taken = offer(&h.ctx, Place::Activity, first);
    assert_eq!(taken, Some((Ask::Step(1), None)));
    // A field has no steps.
    h.state_mut().enabled = true;
    ask(&h.ctx, Place::Front, Ask::Step(1));
    h.run_steps(2);
    assert_eq!(h.ctx.memory(|m| m.focused()), None);
}
