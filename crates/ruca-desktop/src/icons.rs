//! Line icons painted on Lucide's 24-unit grid, so the shell needs no icon font.

use eframe::egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, pos2};
use std::f32::consts::TAU;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Icon {
    PanelLeft,
    PanelRight,
    SplitRight,
    SplitDown,
    Plus,
    Minus,
    Undo,
    Close,
    ChevronRight,
    ChevronDown,
    ArrowUp,
    Folder,
    FolderPlus,
    File,
    FilePlus,
    Files,
    GitBranch,
    GitPullRequest,
    Terminal,
    Chat,
    Globe,
    Search,
    Diff,
    Refresh,
    Settings,
    Server,
    Pin,
    Sort,
}

/// Paints `icon` to fill `rect`, which should be square.
pub fn paint(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let scale = rect.width() / 24.0;
    let stroke = Stroke::new((1.75 * scale).max(1.1), color);
    let at = |x: f32, y: f32| pos2(rect.left() + x * scale, rect.top() + y * scale);
    let line = |points: &[(f32, f32)]| {
        painter.add(Shape::line(
            points.iter().map(|&(x, y)| at(x, y)).collect(),
            stroke,
        ));
    };
    let closed = |points: &[(f32, f32)]| {
        painter.add(Shape::closed_line(
            points.iter().map(|&(x, y)| at(x, y)).collect(),
            stroke,
        ));
    };
    let circle = |x: f32, y: f32, radius: f32| {
        painter.circle_stroke(at(x, y), radius * scale, stroke);
    };
    let dot = |x: f32, y: f32| {
        painter.circle_filled(at(x, y), 1.2 * scale, color);
    };
    let frame = |x: f32, y: f32, width: f32, height: f32, radius: f32| {
        painter.rect_stroke(
            Rect::from_min_max(at(x, y), at(x + width, y + height)),
            radius * scale,
            stroke,
            StrokeKind::Middle,
        );
    };
    // Angles run clockwise from the positive x axis, as screen coordinates do.
    let arc = |x: f32, y: f32, rx: f32, ry: f32, from: f32, to: f32| {
        let steps = 16;
        let points: Vec<Pos2> = (0..=steps)
            .map(|i| {
                let angle = (from + (to - from) * i as f32 / steps as f32) * TAU / 360.0;
                at(x + rx * angle.cos(), y + ry * angle.sin())
            })
            .collect();
        painter.add(Shape::line(points, stroke));
    };
    let folder = || {
        closed(&[
            (2.0, 5.0),
            (3.5, 3.5),
            (8.0, 3.5),
            (9.5, 4.3),
            (11.3, 6.5),
            (20.0, 6.5),
            (22.0, 8.5),
            (22.0, 18.0),
            (20.0, 20.0),
            (4.0, 20.0),
            (2.0, 18.0),
        ]);
    };
    match icon {
        Icon::PanelLeft => {
            frame(3.0, 3.0, 18.0, 18.0, 2.0);
            line(&[(9.0, 3.0), (9.0, 21.0)]);
        }
        Icon::PanelRight => {
            frame(3.0, 3.0, 18.0, 18.0, 2.0);
            line(&[(15.0, 3.0), (15.0, 21.0)]);
        }
        Icon::SplitRight => {
            frame(3.0, 3.0, 18.0, 18.0, 2.0);
            line(&[(12.0, 3.0), (12.0, 21.0)]);
        }
        Icon::SplitDown => {
            frame(3.0, 3.0, 18.0, 18.0, 2.0);
            line(&[(3.0, 12.0), (21.0, 12.0)]);
        }
        Icon::Plus => {
            line(&[(5.0, 12.0), (19.0, 12.0)]);
            line(&[(12.0, 5.0), (12.0, 19.0)]);
        }
        Icon::Minus => line(&[(5.0, 12.0), (19.0, 12.0)]),
        Icon::Sort => {
            line(&[(3.0, 6.0), (21.0, 6.0)]);
            line(&[(6.0, 12.0), (18.0, 12.0)]);
            line(&[(10.0, 18.0), (14.0, 18.0)]);
        }
        Icon::Undo => {
            line(&[(9.0, 14.0), (4.0, 9.0), (9.0, 4.0)]);
            line(&[(4.0, 9.0), (14.5, 9.0)]);
            arc(14.5, 14.5, 5.5, 5.5, -90.0, 90.0);
            line(&[(14.5, 20.0), (11.0, 20.0)]);
        }
        Icon::Close => {
            line(&[(18.0, 6.0), (6.0, 18.0)]);
            line(&[(6.0, 6.0), (18.0, 18.0)]);
        }
        Icon::ChevronRight => line(&[(9.0, 18.0), (15.0, 12.0), (9.0, 6.0)]),
        Icon::ChevronDown => line(&[(6.0, 9.0), (12.0, 15.0), (18.0, 9.0)]),
        Icon::ArrowUp => {
            line(&[(12.0, 19.0), (12.0, 5.0)]);
            line(&[(5.0, 12.0), (12.0, 5.0), (19.0, 12.0)]);
        }
        Icon::Folder => folder(),
        Icon::FolderPlus => {
            folder();
            line(&[(12.0, 10.0), (12.0, 16.0)]);
            line(&[(9.0, 13.0), (15.0, 13.0)]);
        }
        Icon::File => {
            closed(&[
                (6.0, 2.0),
                (14.0, 2.0),
                (20.0, 8.0),
                (20.0, 20.0),
                (18.0, 22.0),
                (6.0, 22.0),
                (4.0, 20.0),
                (4.0, 4.0),
            ]);
            line(&[(14.0, 2.0), (14.0, 8.0), (20.0, 8.0)]);
        }
        Icon::FilePlus => {
            closed(&[
                (6.0, 2.0),
                (14.0, 2.0),
                (20.0, 8.0),
                (20.0, 20.0),
                (18.0, 22.0),
                (6.0, 22.0),
                (4.0, 20.0),
                (4.0, 4.0),
            ]);
            line(&[(12.0, 11.0), (12.0, 18.0)]);
            line(&[(8.5, 14.5), (15.5, 14.5)]);
        }
        Icon::Files => {
            closed(&[
                (9.0, 2.0),
                (15.5, 2.0),
                (20.0, 6.5),
                (20.0, 16.0),
                (18.0, 18.0),
                (9.0, 18.0),
                (7.0, 16.0),
                (7.0, 4.0),
            ]);
            line(&[(15.0, 2.0), (15.0, 7.0), (20.0, 7.0)]);
            line(&[(3.0, 7.5), (3.0, 20.0), (5.0, 22.0), (15.0, 22.0)]);
        }
        Icon::GitBranch => {
            line(&[(6.0, 3.0), (6.0, 15.0)]);
            circle(18.0, 6.0, 3.0);
            circle(6.0, 18.0, 3.0);
            arc(9.0, 9.0, 9.0, 9.0, 0.0, 90.0);
        }
        Icon::GitPullRequest => {
            circle(18.0, 18.0, 3.0);
            circle(6.0, 6.0, 3.0);
            line(&[(13.0, 6.0), (16.0, 6.0), (18.0, 8.0), (18.0, 15.0)]);
            line(&[(6.0, 9.0), (6.0, 21.0)]);
        }
        Icon::Terminal => {
            line(&[(4.0, 17.0), (10.0, 11.0), (4.0, 5.0)]);
            line(&[(12.0, 19.0), (20.0, 19.0)]);
        }
        Icon::Chat => closed(&[
            (21.0, 15.0),
            (19.0, 17.0),
            (7.0, 17.0),
            (3.0, 21.0),
            (3.0, 5.0),
            (5.0, 3.0),
            (19.0, 3.0),
            (21.0, 5.0),
        ]),
        Icon::Globe => {
            circle(12.0, 12.0, 10.0);
            line(&[(2.0, 12.0), (22.0, 12.0)]);
            arc(12.0, 12.0, 4.0, 10.0, 0.0, 360.0);
        }
        Icon::Search => {
            circle(11.0, 11.0, 7.0);
            line(&[(16.0, 16.0), (21.0, 21.0)]);
        }
        Icon::Diff => {
            line(&[(12.0, 3.0), (12.0, 17.0)]);
            line(&[(5.0, 10.0), (19.0, 10.0)]);
            line(&[(5.0, 21.0), (19.0, 21.0)]);
        }
        Icon::Refresh => {
            arc(12.0, 12.0, 9.0, 9.0, 0.0, 315.0);
            line(&[(18.4, 5.6), (21.0, 8.0)]);
            line(&[(21.0, 3.0), (21.0, 8.0), (16.0, 8.0)]);
        }
        Icon::Settings => {
            let teeth = 8;
            let points: Vec<(f32, f32)> = (0..teeth * 4)
                .map(|i| {
                    let radius = if i % 4 < 2 { 10.0 } else { 7.4 };
                    // Each tooth and each gap spans two points; offset centers a tooth on top.
                    let angle = (i as f32 - 0.5) * TAU / (teeth * 4) as f32;
                    (12.0 + radius * angle.sin(), 12.0 - radius * angle.cos())
                })
                .collect();
            closed(&points);
            circle(12.0, 12.0, 3.0);
        }
        Icon::Server => {
            frame(2.0, 2.0, 20.0, 8.0, 2.0);
            frame(2.0, 14.0, 20.0, 8.0, 2.0);
            dot(6.0, 6.0);
            dot(6.0, 18.0);
        }
        Icon::Pin => {
            line(&[(12.0, 17.0), (12.0, 22.0)]);
            closed(&[
                (8.0, 2.0),
                (16.0, 2.0),
                (17.5, 4.0),
                (16.0, 6.0),
                (15.0, 7.0),
                (15.0, 11.0),
                (18.5, 13.5),
                (19.0, 17.0),
                (5.0, 17.0),
                (5.5, 13.5),
                (9.0, 11.0),
                (9.0, 7.0),
                (8.0, 6.0),
                (6.5, 4.0),
            ]);
        }
    }
}
