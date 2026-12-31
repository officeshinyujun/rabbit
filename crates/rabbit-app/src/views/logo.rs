//! Painted marks, all on a 24 × 24 grid.
//!
//! The rabbit mark: two teardrops set as a check (Figma: rabbit › 로고 4차, H3).
//! Outlines clockwise, from `assets/mark.svg`'s source.
//!
//! The model providers' marks are the approved mockup's simple shapes
//! (rabbit › 9 · effort overview), not the official artwork.

use egui::epaint::{CubicBezierShape, EllipseShape, PathStroke};
use egui::{Color32, CornerRadius, Pos2, Rect, Shape, Stroke, Ui, pos2, vec2};

use crate::theme;

#[rustfmt::skip]
const SHORT: [[f32; 2]; 64] = [
    [3.88, 12.88], [4.26, 12.84], [4.64, 12.85], [5.01, 12.91],
    [5.37, 13.02], [5.72, 13.18], [6.04, 13.38], [6.33, 13.62],
    [6.59, 13.90], [6.82, 14.20], [7.04, 14.52], [7.24, 14.84],
    [7.43, 15.16], [7.61, 15.50], [7.78, 15.84], [7.93, 16.19],
    [8.07, 16.54], [8.20, 16.90], [8.32, 17.26], [8.42, 17.62],
    [8.51, 17.99], [8.58, 18.37], [8.63, 18.74], [8.68, 19.12],
    [8.70, 19.50], [8.71, 19.88], [8.69, 20.26], [8.64, 20.64],
    [8.53, 21.00], [8.23, 21.20], [7.85, 21.19], [7.48, 21.12],
    [7.11, 21.03], [6.75, 20.91], [6.39, 20.78], [6.04, 20.63],
    [5.70, 20.47], [5.36, 20.30], [5.03, 20.11], [4.71, 19.91],
    [4.40, 19.69], [4.09, 19.47], [3.79, 19.23], [3.50, 18.98],
    [3.23, 18.73], [2.96, 18.46], [2.69, 18.18], [2.44, 17.90],
    [2.21, 17.60], [1.98, 17.30], [1.79, 16.97], [1.65, 16.62],
    [1.55, 16.25], [1.50, 15.87], [1.51, 15.49], [1.56, 15.12],
    [1.66, 14.75], [1.81, 14.40], [2.01, 14.08], [2.25, 13.78],
    [2.52, 13.52], [2.82, 13.29], [3.16, 13.11], [3.51, 12.97],
];

#[rustfmt::skip]
const LONG: [[f32; 2]; 64] = [
    [11.69, 15.70], [11.86, 15.02], [12.03, 14.33], [12.22, 13.64],
    [12.42, 12.96], [12.63, 12.29], [12.85, 11.61], [13.08, 10.94],
    [13.32, 10.28], [13.57, 9.61], [13.84, 8.95], [14.11, 8.30],
    [14.39, 7.65], [14.69, 7.00], [14.99, 6.36], [15.31, 5.73],
    [15.64, 5.10], [15.98, 4.48], [16.41, 3.91], [16.94, 3.45],
    [17.55, 3.10], [18.23, 2.88], [18.93, 2.80], [19.64, 2.86],
    [20.32, 3.06], [20.94, 3.39], [21.48, 3.85], [21.93, 4.40],
    [22.25, 5.03], [22.45, 5.71], [22.50, 6.41], [22.41, 7.12],
    [22.18, 7.79], [21.85, 8.41], [21.49, 9.03], [21.13, 9.64],
    [20.76, 10.24], [20.38, 10.84], [19.99, 11.43], [19.59, 12.01],
    [19.17, 12.59], [18.75, 13.16], [18.32, 13.73], [17.89, 14.28],
    [17.44, 14.84], [16.98, 15.38], [16.52, 15.91], [16.05, 16.44],
    [15.57, 16.97], [15.08, 17.48], [14.59, 17.99], [14.08, 18.49],
    [13.57, 18.98], [13.05, 19.46], [12.52, 19.93], [11.97, 20.39],
    [11.40, 20.80], [10.91, 20.60], [10.93, 19.89], [11.02, 19.18],
    [11.12, 18.48], [11.25, 17.79], [11.38, 17.09], [11.53, 16.39],
];

/// Fill the mark into `rect` (square), in one colour.
pub fn paint(ui: &Ui, rect: Rect, color: Color32) {
    let scale = rect.width() / 24.0;
    for outline in [&SHORT[..], &LONG[..]] {
        let points: Vec<Pos2> = outline
            .iter()
            .map(|&[x, y]| rect.min + scale * pos2(x, y).to_vec2())
            .collect();
        ui.painter()
            .add(Shape::convex_polygon(points, color, Stroke::NONE));
    }
}

/// Who serves a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Claude,
    Codex,
    OpenCode,
    OllamaCloud,
}

/// Claude's rays: angle in degrees and length from the centre.
const RAYS: [(f32, f32); 12] = [
    (0.0, 10.5),
    (33.0, 8.6),
    (62.0, 10.2),
    (92.0, 9.0),
    (121.0, 10.6),
    (152.0, 8.4),
    (180.0, 10.0),
    (212.0, 9.2),
    (240.0, 10.6),
    (271.0, 8.6),
    (299.0, 10.2),
    (330.0, 9.0),
];

/// One stroked path: where it starts, then cubic segments `[c1, c2, end]`.
/// A straight line has its controls on its ends.
type Path = ([f32; 2], &'static [[f32; 6]]);

#[rustfmt::skip]
const CODEX: &[Path] = &[
    ([12.0, 2.5], &[
        [14.2, 2.5, 16.0, 3.6, 17.0, 5.3], [19.9, 5.4, 22.0, 7.6, 22.0, 10.3],
        [22.0, 11.0, 21.8, 11.6, 21.6, 12.2], [22.2, 13.0, 22.5, 14.0, 22.3, 15.1],
        [21.9, 17.4, 19.9, 19.0, 17.6, 18.8], [16.6, 20.6, 14.7, 21.6, 12.6, 21.5],
        [11.2, 21.5, 9.9, 21.0, 9.0, 20.0], [6.2, 20.4, 3.6, 18.5, 3.3, 15.8],
        [3.2, 15.0, 3.3, 14.3, 3.6, 13.6], [2.3, 12.5, 1.7, 10.8, 2.2, 9.1],
        [2.8, 7.1, 4.6, 5.8, 6.6, 5.8], [7.7, 3.8, 9.7, 2.5, 12.0, 2.5],
    ]),
    ([8.0, 9.5], &[[8.0, 9.5, 10.5, 12.0, 10.5, 12.0], [10.5, 12.0, 8.0, 14.5, 8.0, 14.5]]),
    ([13.0, 14.5], &[[13.0, 14.5, 16.5, 14.5, 16.5, 14.5]]),
];

#[rustfmt::skip]
const OLLAMA: &[Path] = &[
    // Ears, forehead and right cheek.
    ([7.0, 9.0], &[
        [7.0, 9.0, 7.0, 4.5, 7.0, 4.5], [7.0, 2.0, 10.0, 2.0, 10.0, 4.5],
        [10.0, 4.5, 10.0, 7.5, 10.0, 7.5], [10.6, 7.3, 11.3, 7.2, 12.0, 7.2],
        [12.7, 7.2, 13.4, 7.3, 14.0, 7.5], [14.0, 7.5, 14.0, 4.5, 14.0, 4.5],
        [14.0, 2.0, 17.0, 2.0, 17.0, 4.5], [17.0, 4.5, 17.0, 9.0, 17.0, 9.0],
        [18.3, 10.2, 19.0, 11.7, 19.0, 13.3], [19.0, 14.6, 18.6, 15.7, 17.9, 16.7],
        [18.6, 18.3, 18.7, 20.0, 18.2, 22.0],
    ]),
    // Left cheek.
    ([7.0, 9.0], &[
        [5.7, 10.2, 5.0, 11.7, 5.0, 13.3], [5.0, 14.6, 5.4, 15.7, 6.1, 16.7],
        [5.4, 18.3, 5.3, 20.0, 5.8, 22.0],
    ]),
];

/// Paint a provider's mark into `rect` (square). `color` is for the
/// monochrome ones; Claude keeps its orange.
pub fn provider(ui: &Ui, rect: Rect, who: Provider, color: Color32) {
    let scale = rect.width() / 24.0;
    let at = |x: f32, y: f32| rect.min + scale * vec2(x, y);
    let painter = ui.painter();
    match who {
        Provider::Claude => {
            let stroke = Stroke::new(2.4 * scale, theme::CLAUDE_ORANGE);
            let centre = at(12.0, 12.0);
            for (degrees, length) in RAYS {
                let (sin, cos) = degrees.to_radians().sin_cos();
                let tip = centre + scale * length * vec2(cos, sin);
                painter.line_segment([centre, tip], stroke);
                // Round cap.
                painter.circle_filled(tip, stroke.width / 2.0, stroke.color);
            }
        }
        Provider::Codex => outline(ui, rect, CODEX, 2.0, color),
        Provider::OpenCode => {
            let fill = |x0, y0, x1, y1, color| {
                let part = Rect::from_min_max(at(x0, y0), at(x1, y1));
                painter.rect_filled(part, CornerRadius::ZERO, color);
            };
            fill(4.0, 2.0, 20.0, 6.0, color);
            fill(4.0, 18.0, 20.0, 22.0, color);
            fill(4.0, 6.0, 8.0, 18.0, color);
            fill(16.0, 6.0, 20.0, 18.0, color);
            fill(8.0, 10.0, 16.0, 18.0, ultima_egui::fade(color, 0.45));
        }
        Provider::OllamaCloud => {
            outline(ui, rect, OLLAMA, 1.9, color);
            painter.add(Shape::Ellipse(EllipseShape::stroke(
                at(12.0, 15.2),
                scale * vec2(3.3, 2.4),
                Stroke::new(1.9 * scale, color),
            )));
            for x in [8.35, 15.65] {
                painter.circle_filled(at(x, 11.6), 1.1 * scale, color);
            }
        }
    }
}

fn outline(ui: &Ui, rect: Rect, paths: &[Path], width: f32, color: Color32) {
    let scale = rect.width() / 24.0;
    let at = |x: f32, y: f32| rect.min + scale * vec2(x, y);
    let stroke = PathStroke::new(width * scale, color);
    for &(start, segments) in paths {
        let mut from = at(start[0], start[1]);
        let mut points = vec![from];
        for &[x1, y1, x2, y2, x, y] in segments {
            let to = at(x, y);
            let curve = CubicBezierShape::from_points_stroke(
                [from, at(x1, y1), at(x2, y2), to],
                false,
                Color32::TRANSPARENT,
                Stroke::NONE,
            );
            points.extend(curve.flatten(Some(0.05)).into_iter().skip(1));
            from = to;
        }
        ui.painter().add(Shape::line(points, stroke.clone()));
    }
}
