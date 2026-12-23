//! Divider geometry belongs to the split, independent of which pane
//! currently has focus and how many points fit in this window.
use crate::{controls, egui};
use egui::{Frame, Id, Stroke, Ui, containers::panel::PanelState, emath::GuiRounding as _};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
#[serde(transparent)]
pub struct Ratio(Option<f32>);

impl Ratio {
    pub(crate) fn is_auto(&self) -> bool {
        self.0.is_none()
    }
}

impl<'de> Deserialize<'de> for Ratio {
    fn deserialize<D: serde::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        // Capture the token before conversion. A valid JSON exponent can
        // overflow even f64 and must not prevent loading the other tabs.
        let raw = Box::<serde_json::value::RawValue>::deserialize(input)?;
        Ok(Self(
            raw.get().parse::<f32>().ok().filter(|&v| v > 0. && v < 1.),
        ))
    }
}

pub(crate) struct Divider {
    pub id: Id,
    down: bool,
    before: bool,
    minimum: f32,
    default: f32,
}

impl Divider {
    pub fn group(path: &Path, down: bool, before: bool) -> Self {
        Self {
            id: Id::new(("tab-group", path, down, before)),
            down,
            before,
            minimum: if down { 120. } else { 200. },
            default: 0.5,
        }
    }

    pub fn beside(id: Id) -> Self {
        Self {
            id,
            down: false,
            before: false,
            minimum: 200.,
            default: 0.5,
        }
    }

    pub fn pane(id: Id, down: bool, default: f32) -> Self {
        Self {
            id,
            down,
            before: true,
            minimum: if down { 60. } else { 120. },
            default,
        }
    }

    pub fn show<R>(
        &self,
        ui: &mut Ui,
        frame: Frame,
        ratio: &mut Ratio,
        contents: impl FnOnce(&mut Ui) -> R,
    ) -> R {
        let area = ui.available_rect_before_wrap();
        let axis = |v: egui::Vec2| if self.down { v.y } else { v.x };
        let available = axis(area.size()).max(0.);
        // Orca constrains a dragged split to 15–85%. Automatic equalization
        // may give a smaller share to a leaf in a long row.
        let share = ratio.0.unwrap_or(self.default);
        let floor = |portion: f32| {
            self.minimum
                .max(available * 0.15_f32.min(portion))
                .min(available / 2.)
        };
        // Base each exception on the equalized layout. Using the latest
        // pointer position here would move the limit during a drag.
        let min = floor(self.default);
        let max = available - floor(1. - self.default);
        let range = min..=max;
        let extent = (share * available).clamp(min, max);
        // Panels prefer a cached absolute size to their default. Recompute
        // from the current parent before the children issue their PTY resize.
        ui.ctx().data_mut(|data| data.remove::<PanelState>(self.id));
        let result = controls::panel_edge(ui, Stroke::NONE, Stroke::NONE, |ui, own| {
            let body = |ui: &mut Ui| {
                own(ui);
                // Reserve the exact allocation for this subtree. An oversized
                // child must not push its sibling past the resize handle.
                let bounds = ui.available_rect_before_wrap();
                ui.set_min_size(ui.available_size());
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(bounds));
                child.shrink_clip_rect(bounds);
                contents(&mut child)
            };
            if self.down {
                let panel = if self.before {
                    egui::TopBottomPanel::top(self.id)
                } else {
                    egui::TopBottomPanel::bottom(self.id)
                };
                panel
                    .frame(frame)
                    .show_separator_line(false)
                    .resizable(true)
                    .default_height(extent)
                    .height_range(range)
                    .show_inside(ui, body)
                    .inner
            } else {
                let panel = if self.before {
                    egui::SidePanel::left(self.id)
                } else {
                    egui::SidePanel::right(self.id)
                };
                panel
                    .frame(frame)
                    .show_separator_line(false)
                    .resizable(true)
                    .default_width(extent)
                    .width_range(range)
                    .show_inside(ui, body)
                    .inner
            }
        });
        let handle = controls::panel_handle(ui.ctx(), self.id);
        if max > min
            && let Some(handle) = &handle
        {
            let keys = if self.down {
                [egui::Key::ArrowUp, egui::Key::ArrowDown]
            } else {
                [egui::Key::ArrowLeft, egui::Key::ArrowRight]
            };
            // The arrows move the line, so a panel after it shrinks as the line goes its way.
            let line = |extent: f32| {
                if self.before {
                    extent / available
                } else {
                    1. - extent / available
                }
            };
            let (a, b) = (line(min), line(max));
            let at = line(extent);
            let steps = [0.02, 0.1];
            let range = a.min(b)..=a.max(b);
            if let Some(at) =
                controls::resize_key(ui.ctx(), handle, "Resize split", keys, at, steps, range)
            {
                ratio.0 = Some(if self.before { at } else { 1. - at });
                ui.ctx().request_repaint();
            }
        }
        // Children can overflow their allocation. Read the seam directly.
        // Temporary constraints (small windows or toolbars) never overwrite
        // the user's choice unless the handle actually moves.
        if max > min
            && let Some(handle) = handle
            && handle.dragged()
            && axis(handle.drag_delta()) != 0.
        {
            // Match egui's panel rounding. A pointer can keep moving after
            // the handle has already reached a temporary minimum size.
            let anchor = axis(if self.before { area.min } else { area.max }.to_vec2());
            let expected = if self.before {
                anchor + extent
            } else {
                anchor - extent
            }
            .round_ui();
            let actual = axis(handle.rect.center().to_vec2()).round_ui();
            if actual.is_finite() && actual != expected {
                ratio.0 = Some((actual - anchor).abs().clamp(min, max) / available);
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::split::Split;
    use crate::state::{SavedTab, SavedTabs};
    use ruca_sessions::Uuid;
    use serde_json::json;

    #[test]
    fn legacy_and_invalid_ratios_do_not_discard_the_saved_strip() {
        let mut legacy = serde_json::to_value(SavedTabs {
            tabs: vec![SavedTab::Terminal(Split::Branch {
                down: true,
                ratio: Ratio::default(),
                first: Box::new(Split::Leaf(Uuid::new_v4())),
                second: Box::new(Split::Leaf(Uuid::new_v4())),
            })],
            ..Default::default()
        })
        .unwrap();
        let parsed: SavedTabs = serde_json::from_value(legacy.clone()).unwrap();
        assert!(parsed.group_ratio.is_auto() && parsed.side_ratio.is_auto());
        assert!(
            legacy["tabs"][0]["Terminal"]["Branch"]
                .get("ratio")
                .is_none()
        );
        assert!(legacy.get("side_ratio").is_none());
        assert!(legacy.get("group_ratio").is_none());
        let original = legacy.clone();
        for invalid in [
            json!(null),
            json!("0.65"),
            json!([1, 2]),
            json!(0),
            json!(-0.1),
            json!(1.0),
            json!(1e100),
        ] {
            legacy["tabs"][0]["Terminal"]["Branch"]["ratio"] = invalid.clone();
            legacy["group_ratio"] = invalid.clone();
            legacy["side_ratio"] = invalid;
            let restored: SavedTabs = serde_json::from_value(legacy.clone()).unwrap();
            assert_eq!(serde_json::to_value(restored).unwrap(), original);
        }
    }

    #[test]
    fn only_surviving_dividers_keep_their_ratios_when_panes_move_or_disappear() {
        let layout: Split<u8> = serde_json::from_value(json!({"Branch":{
            "down":false, "ratio":0.75,"first":{"Leaf":1},
            "second":{"Branch":{"down":true, "ratio":0.25, "first":{"Leaf":2}, "second":{"Leaf":3}}}
        }}))
        .unwrap();
        let share = |tree: &Split<u8>| {
            let Split::Branch { ratio, .. } = tree else {
                panic!("expected a divider")
            };
            ratio.0
        };
        for (missing, expected) in [(1, 0.25), (2, 0.75), (3, 0.75)] {
            let restored = layout
                .clone()
                .filter_map(&mut |id| (id != missing).then_some(id))
                .unwrap();
            assert_eq!(share(&restored), Some(expected));
            let (live, _) = layout.clone().remove(&|id| *id == missing);
            assert!(live.unwrap() == restored);
        }
        let (mut inserted, _) = layout.insert(&|id| *id == 1, false, 4);
        inserted.swap(&|id| *id == 2, &|id| *id == 4);
        let Split::Branch { first, second, .. } = &inserted else {
            unreachable!()
        };
        assert_eq!(share(&inserted), Some(0.75));
        assert_eq!(share(first), None);
        assert_eq!(share(second), Some(0.25));
        inserted.equalize();
        assert!(!serde_json::to_string(&inserted).unwrap().contains("ratio"));
    }

    fn drag(divider: Divider, width: f32, ratio: &mut Ratio, targets: &[f32]) -> Vec<f32> {
        let ctx = egui::Context::default();
        let mut draw = |event: Option<egui::Event>| {
            let mut seam = 0.;
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 360.),
                )),
                events: event.into_iter().collect(),
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default()
                    .frame(Frame::NONE)
                    .show(ctx, |ui| {
                        divider.show(ui, Frame::NONE, ratio, |ui| {
                            ui.set_min_size(ui.available_size())
                        });
                        seam = controls::panel_handle(ctx, divider.id)
                            .unwrap()
                            .rect
                            .center()
                            .x;
                    });
            });
            seam
        };
        let start = draw(None);
        let point = |x| egui::pos2(x, 180.);
        draw(Some(egui::Event::PointerMoved(point(start))));
        draw(Some(egui::Event::PointerButton {
            pos: point(start),
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        }));
        let mut result = vec![start];
        for &target in targets {
            result.push(draw(Some(egui::Event::PointerMoved(point(target)))));
        }
        result
    }

    #[test]
    fn pushing_past_a_temporary_minimum_does_not_replace_the_saved_share() {
        for (before, saved, seam, target) in [
            (true, 0.2, 200., 150.),
            (false, 0.2, 400., 450.),
            (true, 0.8, 400., 450.),
            (false, 0.8, 200., 150.),
        ] {
            let group = Divider::group(Path::new("workspace"), false, before);
            let mut ratio = Ratio(Some(saved));
            assert_eq!(drag(group, 600., &mut ratio, &[target]), [seam, seam]);
            assert_eq!(ratio.0, Some(saved));
        }
    }

    #[test]
    fn a_long_equalized_row_has_a_stable_drag_floor() {
        let pane = Divider::pane(Id::new("eight panes"), false, 1. / 8.);
        let mut ratio = Ratio::default();
        assert_eq!(
            drag(pane, 1600., &mut ratio, &[220., 210.]),
            [200., 220., 210.]
        );
        assert_eq!(ratio.0, Some(210. / 1600.));

        // A saved manual fraction cannot lower an ordinary 50/50 node's limit.
        let pair = Divider::pane(Id::new("two panes"), false, 0.5);
        assert_eq!(drag(pair, 1600., &mut ratio, &[150.]), [240., 240.]);
    }

    #[test]
    fn an_overflowing_json_number_only_discards_its_measurement() {
        use crate::state::{Saved, WindowWrites};
        let root = tempfile::tempdir().unwrap();
        let mut saved = Saved {
            sidebar_hidden: true,
            ..Default::default()
        };
        let ratio = Ratio(Some(0.25));
        saved.workspaces.insert(
            "workspace".into(),
            SavedTabs {
                group_ratio: ratio,
                side_ratio: ratio,
                tabs: vec![SavedTab::Terminal(Split::Branch {
                    down: true,
                    ratio,
                    first: Box::new(Split::Leaf(Uuid::new_v4())),
                    second: Box::new(Split::Leaf(Uuid::new_v4())),
                })],
                ..Default::default()
            },
        );
        let raw = serde_json::to_string(&saved)
            .unwrap()
            .replace(":0.25", ":1e400");
        assert_eq!(raw.matches(":1e400").count(), 3);
        std::fs::write(root.path().join("desktop.json"), raw).unwrap();
        let (restored, locked, _) = WindowWrites::load(root.path());
        assert!(!locked && restored.sidebar_hidden);
        let strip = &restored.workspaces["workspace"];
        assert!(strip.side_ratio.is_auto() && strip.group_ratio.is_auto());
        let SavedTab::Terminal(Split::Branch { ratio, .. }) = &strip.tabs[0] else {
            panic!()
        };
        assert!(ratio.is_auto());
    }
}
