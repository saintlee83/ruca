//! Divider geometry belongs to the split, independent of which pane
//! currently has focus and how many points fit in this window.
use crate::{controls, egui};
use egui::{Frame, Id, Stroke, Ui, containers::panel::PanelState};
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
        // A corrupt optional measurement must not invalidate the rest of the
        // workspace, even if a valid JSON number overflows a UI coordinate.
        let value = serde_json::Value::deserialize(input)?;
        Ok(Self(
            value
                .as_f64()
                .map(|v| v as f32)
                .filter(|&v| v > 0. && v < 1.),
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
        let min = floor(share);
        let max = available - floor(1. - share);
        let range = min..=max;
        let extent = share * available;
        // Panels prefer a cached absolute size to their default. Recompute
        // from the current parent before the children issue their PTY resize.
        ui.ctx().data_mut(|data| data.remove::<PanelState>(self.id));
        let result = controls::panel_edge(ui, Stroke::NONE, Stroke::NONE, |ui, own| {
            let body = |ui: &mut Ui| {
                own(ui);
                contents(ui)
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
        // Children can overflow their allocation. Read the seam directly.
        // Temporary constraints (small windows or toolbars) never overwrite
        // the user's choice unless the handle actually moves.
        if max > min
            && let Some(handle) = controls::panel_handle(ui.ctx(), self.id)
            && handle.dragged()
            && axis(handle.drag_delta()) != 0.
        {
            let at = axis(handle.rect.center() - area.min);
            let length = if self.before { at } else { available - at };
            if length.is_finite() {
                ratio.0 = Some(length.clamp(min, max) / available);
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
}
