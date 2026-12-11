//! Drawings that say what a number means where the number alone does not: damage over distance,
//! the curve bots weigh a weapon by and the one the range's damage numbers should match, and a
//! pellet pattern against a body at two distances.

use bevy_egui::egui;

use crate::common::class::{CLASS_RADIUS, TALLEST_CLASS_HEIGHT};
use crate::common::formula::{halves, Formula, FormulaValue, ShotInputs};
use crate::common::weapon::{PelletGrid, Unit};
use crate::get;

use super::form::unit_key;

const HEIGHT: f32 = 90.0;
const SAMPLES: usize = 64;

/// Meters the damage graph starts at: a hit is never closer than a body's half-width.
const NEAREST: f32 = 0.5;
/// Meters a distance input is graphed out to at most.
const FURTHEST: f32 = 50.0;
/// Seconds a time input is graphed over at most.
const LONGEST_TIME: f32 = 10.0;

/// How far `damage` is drawn, no further than `reach` meters; `None` for no curve.
pub fn damage_extent(damage: &Formula<f32>, reach: f32) -> Option<f32> {
    let extent = settles_at(damage)?.max(10.0).min(reach);
    // A reach inside the nearest hit has no distance to draw over.
    (extent > NEAREST).then_some(extent)
}

/// Where `formula` stops changing as `input` runs from 0 to `longest`, plus a quarter, so a
/// curve that settles early is not drawn flat for the rest.
fn settling<T: FormulaValue>(formula: &Formula<T>, input: &str, longest: f32) -> Option<f32> {
    let at = |t: f32| formula.resolve(&ShotInputs::nominal_with(input, t), &mut halves).ok().map(T::plotted);
    let last = at(longest)?;
    let changing = (0..=SAMPLES)
        .map(|i| longest * i as f32 / SAMPLES as f32)
        .filter(|t| at(*t).is_some_and(|y| (y - last).abs() > 1e-6))
        .fold(0.0, f32::max);
    Some((changing * 1.25 + longest / SAMPLES as f32).clamp(longest / 40.0, longest))
}

/// Meters past which `damage` stops changing, plus a quarter.
pub fn settles_at(damage: &Formula<f32>) -> Option<f32> {
    if !ShotInputs::reads(damage.expression()?, "distance") {
        return None;
    }
    settling(damage, "distance", FURTHEST)
}

/// The damage formula from [`NEAREST`] out, every random draw at its middle.
pub fn damage_over_distance(ui: &mut egui::Ui, damage: &Formula<f32>, reach: f32) {
    let Some(extent) = damage_extent(damage, reach) else { return };
    let meters = get!(unit_key(Unit::Meters));
    let at = |distance: f32| damage.at_distance(&ShotInputs::NOMINAL, distance, &mut halves);
    let span = extent - NEAREST;
    let points: Vec<(f32, f32)> =
        (0..=SAMPLES).map(|i| NEAREST + span * i as f32 / SAMPLES as f32).map(|d| (d, at(d))).collect();
    let most = points.iter().map(|(_, y)| *y).fold(1.0, f32::max) * 1.1;

    let (response, painter) = ui.allocate_painter(egui::vec2(ui.available_width(), HEIGHT), egui::Sense::hover());
    let rect = response.rect;
    let visuals = ui.visuals();
    painter.rect_stroke(rect, 2.0, visuals.widgets.noninteractive.bg_stroke, egui::StrokeKind::Inside);
    let to_screen = |(d, y): (f32, f32)| {
        egui::pos2(rect.left() + rect.width() * (d - NEAREST) / span, rect.bottom() - rect.height() * y / most)
    };
    painter.add(egui::Shape::line(
        points.iter().copied().map(to_screen).collect(),
        egui::Stroke::new(2.0, visuals.selection.bg_fill),
    ));
    let font = egui::FontId::monospace(11.0);
    let color = visuals.weak_text_color();
    let corners = [
        (rect.left_top() + egui::vec2(4.0, 2.0), egui::Align2::LEFT_TOP, format!("{:.0}", at(NEAREST))),
        (rect.right_top() + egui::vec2(-4.0, 2.0), egui::Align2::RIGHT_TOP, format!("{:.0}", at(extent))),
        (rect.left_bottom() + egui::vec2(4.0, -2.0), egui::Align2::LEFT_BOTTOM, format!("{NEAREST}{meters}")),
        (rect.right_bottom() + egui::vec2(-4.0, -2.0), egui::Align2::RIGHT_BOTTOM, format!("{extent:.0}{meters}")),
    ];
    for (at, align, text) in corners {
        painter.text(at, align, text, font.clone(), color);
    }
    response.on_hover_ui_at_pointer(|ui| {
        if let Some(pointer) = ui.ctx().pointer_hover_pos() {
            let d = NEAREST + ((pointer.x - rect.left()) / rect.width() * span).clamp(0.0, span);
            ui.label(format!("{d:.1}{meters}: {:.1}", at(d)));
        }
    });
}

fn formula_domain<T: FormulaValue>(formula: &Formula<T>) -> Option<(&'static str, f32)> {
    let input = ShotInputs::graphed_by(formula.expression()?)?;
    let extent = match input {
        "rev" => 1.0,
        "shot" | "pellet" => 16.0,
        _ => settling(formula, input, LONGEST_TIME)?,
    };
    Some((input, extent))
}

pub fn has_graph<T: FormulaValue>(formula: &Formula<T>) -> bool {
    formula_domain(formula).is_some()
}

/// A small graph of an expression against the input it reads, every random draw at its middle.
pub fn formula_graph<T: FormulaValue>(ui: &mut egui::Ui, formula: &Formula<T>) {
    let Some((input, extent)) = formula_domain(formula) else { return };
    let points: Vec<(f32, f32)> = (0..=SAMPLES)
        .map(|i| extent * i as f32 / SAMPLES as f32)
        .filter_map(|t| Some((t, formula.resolve(&ShotInputs::nominal_with(input, t), &mut halves).ok()?.plotted())))
        .collect();
    if points.len() < 2 {
        return;
    }
    let low = points.iter().map(|(_, y)| *y).fold(f32::INFINITY, f32::min).min(0.0);
    let high = points.iter().map(|(_, y)| *y).fold(f32::NEG_INFINITY, f32::max);
    let span = (high - low).max(1e-6);
    let (response, painter) = ui.allocate_painter(egui::vec2(ui.available_width(), 36.0), egui::Sense::hover());
    let rect = response.rect;
    let visuals = ui.visuals();
    painter.rect_stroke(rect, 2.0, visuals.widgets.noninteractive.bg_stroke, egui::StrokeKind::Inside);
    let to_screen = |(t, y): (f32, f32)| {
        egui::pos2(rect.left() + rect.width() * t / extent, rect.bottom() - 2.0 - (rect.height() - 4.0) * (y - low) / span)
    };
    painter.add(egui::Shape::line(points.iter().copied().map(to_screen).collect(), egui::Stroke::new(1.5, visuals.selection.bg_fill)));
    response.on_hover_ui_at_pointer(|ui| {
        if let Some(pointer) = ui.ctx().pointer_hover_pos() {
            let t = ((pointer.x - rect.left()) / rect.width() * extent).clamp(0.0, extent);
            if let Ok(value) = formula.resolve(&ShotInputs::nominal_with(input, t), &mut halves) {
                ui.label(format!("{input} {t:.2}: {:.3}", value.plotted()));
            }
        }
    });
}

/// Boxes this many meters across, so a body and the pattern are to scale.
const WINDOW: f32 = 2.5;

pub fn pellet_pattern(ui: &mut egui::Ui, grid: &PelletGrid) {
    let meters = get!(unit_key(Unit::Meters));
    let side = (ui.available_width() / 2.0 - ui.spacing().item_spacing.x).min(HEIGHT * 1.2);
    ui.horizontal(|ui| {
        for distance in [10.0, 30.0] {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::hover());
            let painter = ui.painter_at(rect);
            let visuals = ui.visuals();
            painter.rect_stroke(rect, 2.0, visuals.widgets.noninteractive.bg_stroke, egui::StrokeKind::Inside);
            let scale = side / WINDOW;
            // The body's box, centered on the aim, as tall as the tallest class.
            let body = egui::Rect::from_center_size(
                rect.center(),
                egui::vec2(CLASS_RADIUS * 2.0 * scale, TALLEST_CLASS_HEIGHT * scale),
            );
            painter.rect_filled(body, 2.0, visuals.faint_bg_color.gamma_multiply(3.0));
            for offset in grid.offsets() {
                let at = rect.center() + egui::vec2(offset.x, -offset.y) * distance * scale;
                painter.circle_filled(at, 2.5, visuals.selection.bg_fill);
            }
            painter.text(
                rect.left_top() + egui::vec2(4.0, 2.0),
                egui::Align2::LEFT_TOP,
                format!("{distance:.0}{meters}"),
                egui::FontId::monospace(11.0),
                visuals.weak_text_color(),
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::weapon::HitscanSpec;

    fn falling() -> Formula<f32> {
        Formula::parse("=if distance < 10 then 20 else lerp(20, 10, clamp((distance - 10) / 10, 0, 1))").unwrap()
    }

    #[test]
    fn a_weapon_reaching_nowhere_draws_no_curve() {
        assert!(damage_extent(&falling(), 0.3).is_none());
    }

    /// Fails if a field other than damage is graphed against `distance`, which it reads only as
    /// 5 m.
    #[test]
    fn distance_gets_no_small_graph() {
        assert!(formula_domain(&falling()).is_none());
    }

    #[test]
    fn a_damage_that_reads_no_distance_draws_no_curve() {
        assert!(damage_extent(&HitscanSpec::default().damage, 100.0).is_none());
    }

    /// Fails if the graph stops short of where the damage settles, or runs far past it.
    #[test]
    fn the_curve_runs_just_past_where_the_damage_settles() {
        let extent = damage_extent(&falling(), 100.0).expect("a curve");
        assert!((20.0..30.0).contains(&extent), "{extent}");
    }

    /// Fails if a curve that settles after a second is graphed over all ten.
    #[test]
    fn a_settling_curve_is_graphed_until_it_settles() {
        let formula = Formula::<f32>::parse("=lerp(0.05, 0, clamp(revved, 0, 1))").unwrap();
        let (input, extent) = formula_domain(&formula).unwrap();
        assert_eq!(input, "revved");
        assert!((1.0..2.0).contains(&extent), "{extent}");
        assert!(formula_domain(&Formula::<f32>::of(3.0)).is_none());
    }
}
