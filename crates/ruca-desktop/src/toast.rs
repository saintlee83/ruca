//! Orca's toasts: short notices at the window's bottom right, and the error that waits there
//! until it is read.

use crate::icons::{self, Icon};
use crate::theme::{self, STATUS_BAR_HEIGHT};
use eframe::egui::{self, Align2, Frame, Margin, RichText, text::LayoutJob, vec2};

/// How long a notice stays, in seconds.
pub const STAYS: f64 = 4.0;

#[derive(Clone, Default)]
struct Notice {
    text: String,
    shown_at: f64,
    /// Orca's description under the title.
    detail: Option<String>,
    /// The action's label and the key its click is read back under, with [`acted`].
    action: Option<(String, &'static str)>,
    stays: f64,
    /// The key a newer notice replaces it under, and the rest of Orca's card.
    key: Option<&'static str>,
    card: Card,
}

/// The rest of Orca's notice card: the action's hover text and whether it is running, held
/// in place and disabled, and what the title's chevron opens, lines and then a link whose
/// click [`acted`] reads back under its key.
#[derive(Clone, Default)]
pub struct Card {
    /// Allow manual dismissal before a longer timer expires.
    pub dismissible: bool,
    pub tip: String,
    pub running: bool,
    pub details: Vec<String>,
    pub link: Option<(String, &'static str)>,
    pub open: bool,
    /// Orca's quiet button before the action, as Not now: the two then sit at the card's
    /// right, the action filled.
    pub quiet: Option<(String, &'static str)>,
    /// A link right after the description, as Orca's Settings.
    pub after: Option<(String, &'static str)>,
    /// The key the close button's click is read back under, with [`acted`].
    pub closed: Option<&'static str>,
}

fn notices_id() -> egui::Id {
    egui::Id::new("ruca-toasts")
}

/// Shows `text` for a few seconds at the window's bottom right.
pub fn info(ctx: &egui::Context, text: impl Into<String>) {
    push(
        ctx,
        Notice {
            text: text.into(),
            stays: STAYS,
            ..Default::default()
        },
    );
}

/// Something that went wrong beside an action that worked. It is said nowhere else, so it
/// stays until it is closed.
pub fn warning(ctx: &egui::Context, text: impl Into<String>) {
    push(
        ctx,
        Notice {
            text: text.into(),
            stays: f64::INFINITY,
            ..Default::default()
        },
    );
}

/// Orca's toast with a description and an action, staying `stays` seconds. It replaces one
/// with the same `key`; [`acted`] says when its action was clicked.
pub fn action(
    ctx: &egui::Context,
    title: impl Into<String>,
    detail: impl Into<String>,
    label: impl Into<String>,
    key: &'static str,
    stays: f64,
) {
    let action = Some((label.into(), key));
    card(ctx, key, title, detail, action, Card::default(), stays);
}

/// Orca's card under `key`, as [`action`] shows one, with or without an action, whose click
/// is read back under its own key, and with the rest of `card`. One that stays until closed
/// has a close button.
pub fn card(
    ctx: &egui::Context,
    key: &'static str,
    title: impl Into<String>,
    detail: impl Into<String>,
    action: Option<(String, &'static str)>,
    card: Card,
    stays: f64,
) {
    dismiss(ctx, key);
    let detail: String = detail.into();
    push(
        ctx,
        Notice {
            text: title.into(),
            detail: Some(detail).filter(|d| !d.is_empty()),
            action,
            stays,
            key: Some(key),
            card,
            ..Default::default()
        },
    );
}

#[cfg(test)]
pub(crate) fn said(ctx: &egui::Context) -> Vec<String> {
    ctx.data_mut(|d| {
        let notices = d.get_temp_mut_or_default::<Vec<Notice>>(notices_id());
        notices.iter().map(|n| n.text.clone()).collect()
    })
}

/// Whether the toast under `key` is still up.
pub fn showing(ctx: &egui::Context, key: &'static str) -> bool {
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<Vec<Notice>>(notices_id())
            .iter()
            .any(|n| n.key == Some(key))
    })
}

pub(crate) fn dismiss(ctx: &egui::Context, key: &'static str) {
    ctx.data_mut(|data| {
        data.get_temp_mut_or_default::<Vec<Notice>>(notices_id())
            .retain(|notice| notice.key != Some(key))
    });
}

/// Whether the action of the toast under `key` was clicked since last asked.
pub fn acted(ctx: &egui::Context, key: &'static str) -> bool {
    ctx.data_mut(|d| d.remove_temp::<bool>(egui::Id::new(key)))
        .is_some()
}

fn push(ctx: &egui::Context, mut notice: Notice) {
    notice.shown_at = ctx.input(|i| i.time);
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<Vec<Notice>>(notices_id())
            .push(notice)
    });
    ctx.request_repaint();
}

/// Copies `text` and says what was copied, as Orca's copy actions do.
pub fn copy(ctx: &egui::Context, text: impl Into<String>, what: &str) {
    ctx.copy_text(text.into());
    info(ctx, format!("Copied {what}"));
}

/// How many rows of a title are shown.
const ROWS: usize = 10;

/// A notice left after the pointer was on it stays this long.
const LEFT: f64 = 1.0;

/// Lets the stack scroll when the window has no room for all of it. The newest are in view then.
fn in_room(ui: &mut egui::Ui, draw: impl FnOnce(&mut egui::Ui)) {
    let ctx = ui.ctx().clone();
    let room = ctx.screen_rect().height() - STATUS_BAR_HEIGHT - 28.0;
    let id = notices_id().with("height");
    let before: f32 = ctx.data(|d| d.get_temp(id)).unwrap_or_default();
    let shown = egui::ScrollArea::vertical()
        // Else it would cut off the shadows.
        .vscroll(before > room)
        .max_height(room)
        .min_scrolled_height(room)
        .stick_to_bottom(true)
        .show(ui, draw);
    let height = shown.content_size.y;
    ctx.data_mut(|d| d.insert_temp(id, height));
    if (height > room) != (before > room) {
        ctx.request_repaint();
    }
}

/// Draws the notices, newest last, under the error of the last action. The error waits
/// until dismissed; `quiet` holds it back while a dialog shows it in place.
pub fn show(ctx: &egui::Context, error: &mut Option<String>, quiet: bool) {
    let now = ctx.input(|i| i.time);
    let notices = ctx.data_mut(|d| {
        let list = d.get_temp_mut_or_default::<Vec<Notice>>(notices_id());
        list.retain(|n| now - n.shown_at < n.stays);
        list.clone()
    });
    let shown_error = error.clone().filter(|_| !quiet);
    if notices.is_empty() && shown_error.is_none() {
        return;
    }
    if notices.iter().any(|n| n.stays.is_finite()) {
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
    }
    let p = theme::palette(ctx);
    let card = |stroke: egui::Color32| {
        Frame::new()
            .fill(p.popover)
            .stroke((1.0, stroke))
            .corner_radius(8)
            .inner_margin(Margin::symmetric(12, 10))
            .shadow(ctx.style().visuals.popup_shadow)
    };
    // A screen reader reads a notice out when it comes, as the web's live regions.
    let say = |id: egui::Id, live: egui::accesskit::Live| {
        ctx.accesskit_node_builder(id, |node| node.set_live(live));
    };
    let stack = egui::Area::new(egui::Id::new("ruca-toast-stack"))
        .order(egui::Order::Foreground)
        // Its buttons take the keyboard, the stack itself has nothing to press.
        .sense(egui::Sense::CLICK)
        .anchor(
            Align2::RIGHT_BOTTOM,
            vec2(-16.0, -(STATUS_BAR_HEIGHT + 12.0)),
        )
        .show(ctx, |ui| {
            in_room(ui, |ui| {
                ui.set_max_width(360.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                if let Some(text) = &shown_error {
                    card(theme::mix(p.destructive, 0.5, p.popover)).show(ui, |ui| {
                        ui.set_width(336.0);
                        let said = ui.label(RichText::new(text).size(13.0).color(p.destructive));
                        say(said.id, egui::accesskit::Live::Assertive);
                        ui.horizontal(|ui| {
                            if ui.small_button("Copy error details").clicked() {
                                ui.ctx().copy_text(text.clone());
                            }
                            if ui.small_button("Dismiss").clicked() {
                                *error = None;
                            }
                        });
                    });
                }
                let (mut done, mut folded) = (None, None);
                let clicked = |key: &'static str| {
                    ctx.data_mut(|d| d.insert_temp(egui::Id::new(key), true));
                };
                for (at, notice) in notices.iter().enumerate() {
                    let more = &notice.card;
                    card(p.border).show(ui, |ui| {
                        ui.set_width(336.0);
                        let mut title = |ui: &mut egui::Ui| {
                            let (text, font) = (notice.text.clone(), theme::sans(13.0));
                            let mut text =
                                LayoutJob::simple(text, font, p.foreground, f32::INFINITY);
                            if more.details.is_empty() && more.link.is_none() {
                                // A program can say any amount. The pointer on it shows the rest.
                                text.wrap.max_rows = ROWS;
                                say(ui.label(text).id, egui::accesskit::Live::Polite);
                            } else {
                                // Orca's chevron after the title opens what the card holds back.
                                let chevron = if more.open {
                                    Icon::ChevronDown
                                } else {
                                    Icon::ChevronRight
                                };
                                let icon = icons::widget(chevron, 12.0, p.muted_foreground);
                                let title = ui.add(egui::Button::new((text, icon)).frame(false));
                                ctx.accesskit_node_builder(title.id, |n| n.set_expanded(more.open));
                                say(title.id, egui::accesskit::Live::Polite);
                                if title.clicked() {
                                    folded = Some(at);
                                }
                            }
                        };
                        // With nothing under the title, the action sits beside it, outlined.
                        let beside = notice
                            .action
                            .as_ref()
                            .filter(|_| notice.detail.is_none() && more.quiet.is_none())
                            .filter(|_| !more.running && more.tip.is_empty());
                        let close = notice.stays.is_infinite() || more.dismissible;
                        if close || beside.is_some() {
                            egui::Sides::new()
                                .shrink_left()
                                // A title can be all there is, and name what it is about at its end.
                                .wrap()
                                .show(ui, title, |ui| {
                                    let label = if more.dismissible {
                                        "Dismiss notice"
                                    } else {
                                        "Close"
                                    };
                                    if close
                                        && crate::controls::small_icon_button(
                                            ui,
                                            Icon::Close,
                                            label,
                                        )
                                        .clicked()
                                    {
                                        if let Some(key) = more.closed {
                                            clicked(key);
                                        }
                                        done = Some(at);
                                    }
                                    if let Some((label, key)) = beside
                                        && ui
                                            .add(
                                                egui::Button::new(label)
                                                    .small()
                                                    .fill(egui::Color32::TRANSPARENT)
                                                    .stroke((1.0, p.border)),
                                            )
                                            .clicked()
                                    {
                                        clicked(key);
                                        done = Some(at);
                                    }
                                });
                        } else {
                            title(ui);
                        }
                        if let Some(detail) = &notice.detail {
                            let detail = RichText::new(detail).size(12.0).color(p.muted_foreground);
                            match &more.after {
                                // Rows of text height, so the link runs on from the last line.
                                Some((label, key)) => {
                                    ui.scope(|ui| {
                                        ui.spacing_mut().interact_size.y = 0.0;
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        ui.horizontal_wrapped(|ui| {
                                            say(ui.label(detail).id, egui::accesskit::Live::Polite);
                                            if ui.link(RichText::new(label).size(12.0)).clicked() {
                                                clicked(key);
                                                done = Some(at);
                                            }
                                        });
                                    });
                                }
                                None => say(ui.label(detail).id, egui::accesskit::Live::Polite),
                            }
                        }
                        if let Some((label, key)) =
                            notice.action.as_ref().filter(|_| beside.is_none())
                        {
                            let mut button = match &more.quiet {
                                Some((quiet, quiet_key)) => {
                                    let row = egui::Layout::right_to_left(egui::Align::Center);
                                    // By itself the layout takes all the height that is left.
                                    ui.horizontal(|ui| {
                                        ui.with_layout(row, |ui| {
                                            let running = more.running;
                                            let action = crate::controls::primary_button(
                                                ui, !running, label,
                                            );
                                            if crate::controls::ghost_button(ui, !running, quiet)
                                                .clicked()
                                            {
                                                clicked(quiet_key);
                                                done = Some(at);
                                            }
                                            action
                                        })
                                        .inner
                                    })
                                    .inner
                                }
                                None => ui.add_enabled(
                                    !more.running,
                                    egui::Button::new(label.as_str()).small(),
                                ),
                            };
                            if !more.tip.is_empty() {
                                button = button.on_hover_text(&more.tip);
                            }
                            if button.clicked() {
                                clicked(key);
                                done = Some(at);
                            }
                        }
                        if more.open {
                            for line in &more.details {
                                ui.label(RichText::new(line).size(12.0).color(p.muted_foreground));
                            }
                            if let Some((label, key)) = &more.link
                                && ui.link(label.as_str()).clicked()
                            {
                                clicked(key);
                                done = Some(at);
                            }
                        }
                    });
                }
                // As Orca's, they wait while the pointer is on them: one that leaves moves the rest
                // under it.
                let held = ui.rect_contains_pointer(ui.min_rect());
                ctx.data_mut(|d| {
                    let list = d.get_temp_mut_or_default::<Vec<Notice>>(notices_id());
                    for notice in list.iter_mut().filter(|_| held) {
                        notice.shown_at = notice.shown_at.max(now + LEFT - notice.stays);
                    }
                    if let Some(notice) = folded.and_then(|at| list.get_mut(at)) {
                        notice.card.open = !notice.card.open;
                    }
                    if let Some(at) = done {
                        list.remove(at);
                    }
                });
            })
        });
    // Nor while one of its buttons has the focus.
    let layer = stack.response.layer_id;
    let focused = ctx.memory(|m| m.focused());
    // `read_response` would take the focus from what is pressed.
    let read = focused.is_some_and(|id| {
        ctx.viewport(|v| {
            let widget = v.this_pass.widgets.get(id);
            widget.is_some_and(|w| w.layer_id == layer)
        })
    });
    if read {
        let passed = ctx.input(|i| f64::from(i.unstable_dt));
        ctx.data_mut(|d| {
            for notice in d.get_temp_mut_or_default::<Vec<Notice>>(notices_id()) {
                notice.shown_at += passed;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notice_is_read_out_and_waits_while_its_button_has_the_focus() {
        use egui::accesskit::Live;
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut h = egui_kittest::Harness::builder()
            .with_step_dt(0.5)
            .build(|ctx| show(ctx, &mut Some("It broke".into()), false));
        action(
            &h.ctx,
            "Kept",
            "The draft is here.",
            "Reopen",
            "reopen",
            4.0,
        );
        warning(&h.ctx, "Could not save its source");
        h.run_steps(2);
        for (text, live) in [
            ("It broke", Live::Assertive),
            ("Kept", Live::Polite),
            ("The draft is here.", Live::Polite),
        ] {
            assert_eq!(h.get_by_label(text).accesskit_node().live(), live, "{text}");
        }
        h.get_by_label("Reopen").focus();
        h.run_steps(20);
        h.get_by_label("Reopen");
        h.ctx.memory_mut(|m| m.stop_text_input());
        h.run_steps(20);
        assert!(h.query_by_label("Reopen").is_none());
        // Only its Close button takes away what is said nowhere else.
        h.get_by_label("Could not save its source");
        h.get_by_label("Close").focus();
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert!(h.query_by_label("Could not save its source").is_none());
    }

    #[test]
    fn a_notice_shows_all_it_says_and_is_no_higher_than_that() {
        use egui_kittest::{Harness, kittest::Queryable};
        let mut h = Harness::builder()
            .with_size(vec2(800., 600.))
            .build(|ctx| show(ctx, &mut None, false));
        crate::configure_style(&h.ctx);
        let long = "The folder with a rather long name is deleted, but not all of its saved output: Permission denied.";
        let quiet = Some(("Later".to_owned(), "later"));
        let two = Card {
            quiet,
            ..Default::default()
        };
        let restart = Some(("Restart".to_owned(), "restart"));
        let stays = f64::INFINITY;
        card(
            &h.ctx,
            "restart",
            "Updated",
            "Start it again.",
            restart,
            two,
            stays,
        );
        warning(&h.ctx, long);
        h.run_steps(4);
        let rect = |name: &str| h.get_by_label(name).rect();
        let gap = rect("Restart").top() - rect("Start it again.").bottom();
        assert!((0.0..12.0).contains(&gap), "{gap}");
        assert!(rect("Later").right() <= rect("Restart").left());
        // The reason stands at the end: the title goes on in other rows, beside the button.
        let title = rect(long);
        assert!(title.height() > 30.0, "{title:?}");
        assert!(h.ctx.screen_rect().contains_rect(title));
        for close in h.query_all_by_label("Close").map(|node| node.rect()) {
            assert!(!close.intersects(title), "{close:?} is over {title:?}");
        }
    }

    #[test]
    fn what_is_said_in_a_low_window_can_be_read_and_closed() {
        use egui_kittest::{Harness, kittest::Queryable};
        let mut h = Harness::builder()
            .with_size(vec2(640., 400.))
            .build(|ctx| show(ctx, &mut None, false));
        crate::configure_style(&h.ctx);
        let place = |h: &Harness<'_>, name: &str| {
            let rect = h.get_by_label(name).rect();
            let seen = h.ctx.screen_rect().contains_rect(rect);
            (rect, seen)
        };
        // Many rows, and one word without an end. A screen reader has all of it.
        for text in ["fatal: no\n".repeat(60), "x".repeat(4000)] {
            warning(&h.ctx, text.as_str());
            h.run_steps(4);
            let (title, seen) = place(&h, &text);
            assert!(seen && title.height() < 200.0, "{title:?}");
            assert!(place(&h, "Close").1);
            h.get_by_label("Close").click();
            h.run_steps(4);
            assert!(h.query_by_label(&text).is_none());
        }
        let name = |at: usize| format!("Notice {at}{}", "\nand why".repeat(3));
        for at in 0..8 {
            warning(&h.ctx, name(at));
        }
        h.run_steps(6);
        // The newest are in view, and the wheel brings the others.
        let (newest, seen) = place(&h, &name(7));
        assert!(seen && !place(&h, &name(0)).1, "{newest:?}");
        let events = &mut h.input_mut().events;
        events.push(egui::Event::PointerMoved(newest.center()));
        events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, 2000.0),
            modifiers: egui::Modifiers::NONE,
        });
        h.run_steps(30);
        assert!(place(&h, &name(0)).1);
        let first = |h: &Harness<'_>| {
            let all = h.query_all_by_label("Close").map(|node| node.rect());
            all.min_by(|a, b| a.top().total_cmp(&b.top())).unwrap()
        };
        assert!(h.ctx.screen_rect().contains_rect(first(&h)));
    }

    #[test]
    fn a_notice_that_stays_asks_for_no_frames() {
        let mut h = egui_kittest::Harness::new(|ctx| show(ctx, &mut None, false));
        let wait = |h: &mut egui_kittest::Harness<'_>| {
            h.run_steps(8);
            h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay
        };
        warning(&h.ctx, "Read this");
        assert!(wait(&mut h) > std::time::Duration::from_secs(60));
        info(&h.ctx, "Copied");
        assert!(wait(&mut h) < std::time::Duration::from_secs(1));
    }

    #[test]
    fn notices_wait_while_the_pointer_is_on_them() {
        use egui_kittest::{Harness, kittest::Queryable};
        let mut h = Harness::builder()
            .with_size(vec2(800., 600.))
            .with_step_dt(0.25)
            .build(|ctx| show(ctx, &mut None, false));
        crate::configure_style(&h.ctx);
        let ctx = h.ctx.clone();
        info(&ctx, "First");
        h.run_steps(4);
        info(&ctx, "Second");
        h.run_steps(2);
        let at = h.get_by_label("Second").rect().center();
        h.input_mut().events.push(egui::Event::PointerMoved(at));
        h.run_steps(40);
        h.get_by_label("First");
        assert_eq!(h.get_by_label("Second").rect().center(), at);
        h.input_mut().events.push(egui::Event::PointerGone);
        h.run_steps(8);
        assert!(h.query_by_label("Second").is_none());
    }

    #[test]
    fn a_notice_leaves_after_a_few_seconds_and_an_error_waits_to_be_read() {
        let ctx = egui::Context::default();
        let at = |time: f64| egui::RawInput {
            time: Some(time),
            ..Default::default()
        };
        let mut error = Some("It broke".to_owned());
        let count = |ctx: &egui::Context| {
            ctx.data_mut(|d| d.get_temp_mut_or_default::<Vec<Notice>>(notices_id()).len())
        };
        let out = ctx.run(at(1.0), |ctx| {
            copy(ctx, "/a/b", "path");
            show(ctx, &mut error, false);
        });
        assert_eq!(count(&ctx), 1);
        let copied = out
            .platform_output
            .commands
            .iter()
            .any(|c| matches!(c, egui::OutputCommand::CopyText(text) if text == "/a/b"));
        assert!(copied);
        let _ = ctx.run(at(1.0 + STAYS + 0.5), |ctx| show(ctx, &mut error, false));
        assert_eq!(count(&ctx), 0);
        assert_eq!(error.as_deref(), Some("It broke"));
    }
}
