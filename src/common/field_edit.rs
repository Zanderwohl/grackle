//! The inspector's number box. A number drags left and right; an `=` expression is shown as typed,
//! with its value beside it. A click on either turns it into a text field.

use std::ops::RangeInclusive;

use bevy::math::{Vec2, Vec3};
use bevy_egui::egui;

use crate::common::field::{Field, Radians, RadiansXyz, Wants};

const BOX_WIDTH: f32 = 90.0;

/// How a number is shown: `scale` times what is stored (100 for a share shown as a percentage), with
/// a suffix, kept inside `range` in shown units.
#[derive(Clone)]
pub struct Look {
    suffix: String,
    range: RangeInclusive<f64>,
    scale: f64,
    /// The smallest step a drag lands on, in shown units.
    finest: f64,
}

impl Default for Look {
    fn default() -> Self {
        Look { suffix: String::new(), range: f64::NEG_INFINITY..=f64::INFINITY, scale: 1.0, finest: 0.1 }
    }
}

impl Look {
    pub fn suffix(mut self, suffix: impl Into<String>) -> Self {
        self.suffix = suffix.into();
        self
    }

    pub fn range(mut self, range: RangeInclusive<f64>) -> Self {
        self.range = range;
        self
    }

    pub fn within(self, range: RangeInclusive<f32>) -> Self {
        self.range(*range.start() as f64..=*range.end() as f64)
    }

    /// 0.1 unless set.
    pub fn finest(mut self, finest: f64) -> Self {
        self.finest = finest;
        self
    }

    pub fn scale(mut self, scale: f64) -> Self {
        self.scale = scale;
        self
    }

    pub fn meters() -> Self {
        Look::default().suffix(crate::get!("editor.units.meters"))
    }

    pub fn seconds() -> Self {
        Look::default().suffix(crate::get!("editor.units.seconds"))
    }

    pub fn degrees() -> Self {
        Look::default().suffix(crate::get!("editor.units.degrees"))
    }

    fn clamp(&self, shown: f64) -> f64 {
        shown.clamp(*self.range.start(), *self.range.end())
    }
}

/// A field type the number box can show as one number, in the units the inspector shows.
pub trait Number: Wants + Clone {
    const WHOLE: bool = false;
    fn to_shown(&self) -> f64;
    fn from_shown(shown: f64) -> Self;
}

impl Number for f32 {
    fn to_shown(&self) -> f64 {
        *self as f64
    }

    fn from_shown(shown: f64) -> Self {
        shown as f32
    }
}

impl Number for u8 {
    const WHOLE: bool = true;

    fn to_shown(&self) -> f64 {
        *self as f64
    }

    fn from_shown(shown: f64) -> Self {
        shown.round().clamp(0.0, u8::MAX as f64) as u8
    }
}

impl Number for u32 {
    const WHOLE: bool = true;

    fn to_shown(&self) -> f64 {
        *self as f64
    }

    fn from_shown(shown: f64) -> Self {
        shown.round().clamp(0.0, u32::MAX as f64) as u32
    }
}

impl Number for Radians {
    fn to_shown(&self) -> f64 {
        self.0.to_degrees() as f64
    }

    fn from_shown(shown: f64) -> Self {
        Radians((shown as f32).to_radians())
    }
}

/// A field type shown as one number box per component.
pub trait Parts: Wants + Clone {
    fn parts(&self) -> Vec<f64>;
    fn from_parts(parts: &[f64]) -> Self;
}

impl Parts for Vec2 {
    fn parts(&self) -> Vec<f64> {
        vec![self.x as f64, self.y as f64]
    }

    fn from_parts(parts: &[f64]) -> Self {
        Vec2::new(parts[0] as f32, parts[1] as f32)
    }
}

impl Parts for Vec3 {
    fn parts(&self) -> Vec<f64> {
        self.to_array().iter().map(|part| *part as f64).collect()
    }

    fn from_parts(parts: &[f64]) -> Self {
        Vec3::new(parts[0] as f32, parts[1] as f32, parts[2] as f32)
    }
}

impl Parts for RadiansXyz {
    fn parts(&self) -> Vec<f64> {
        self.0.to_array().iter().map(|radians| radians.to_degrees() as f64).collect()
    }

    fn from_parts(parts: &[f64]) -> Self {
        RadiansXyz(Vec3::new(parts[0] as f32, parts[1] as f32, parts[2] as f32).map(f32::to_radians))
    }
}

/// Shown units per pixel dragged: 0.1 up to 10, then a hundredth of the value, so each decade
/// drags ten times as fast as the one below it.
pub fn drag_rate(shown: f64, finest: f64) -> f64 {
    (shown.abs() / 100.0).max(finest)
}

/// The step a dragged number lands on: the decade of `rate`, never finer than `finest`, or 1 for a
/// whole number.
pub fn grain(rate: f64, finest: f64, whole: bool) -> f64 {
    let grain = 10f64.powf(rate.log10().floor()).max(finest);
    if whole { grain.max(1.0) } else { grain }
}

/// Shortest text that reads back as the same `f32`, and `0` for negative zero.
pub fn number_text(shown: f64) -> String {
    (unsigned_zero(shown) as f32).to_string()
}

/// Adding positive zero turns `-0.0` into `0.0` and leaves every other number as it is. Rounding
/// a small negative number, as a drag toward zero does, gives `-0.0`.
fn unsigned_zero(shown: f64) -> f64 {
    shown + 0.0
}

pub enum Edit {
    Typed(String),
    Dragged(f64),
}

/// `value` is the shown number of a literal, which a drag moves; an expression passes `None`. `id`
/// must not depend on what else the row shows, or typing that changes it loses the focus. `weak`
/// draws the text as a default rather than a value of the field's own.
pub fn number_box(ui: &mut egui::Ui, id: egui::Id, text: &str, value: Option<f64>, whole: bool, look: &Look, weak: bool) -> Option<Edit> {
    let text_id = id.with("text");
    // Text left from a box whose text field stopped being drawn (another feature selected) is dropped.
    if ui.data(|data| data.get_temp::<String>(id).is_some()) && !ui.memory(|memory| memory.has_focus(text_id)) {
        ui.data_mut(|data| data.remove::<String>(id));
    }
    if let Some(mut editing) = ui.data(|data| data.get_temp::<String>(id)) {
        let response = ui.add(
            egui::TextEdit::singleline(&mut editing).id(text_id).font(egui::TextStyle::Monospace).desired_width(BOX_WIDTH * 1.5),
        );
        if response.lost_focus() {
            ui.data_mut(|data| data.remove::<String>(id));
            let cancelled = ui.input(|input| input.key_pressed(egui::Key::Escape));
            return (!cancelled).then_some(Edit::Typed(editing));
        }
        ui.data_mut(|data| data.insert_temp(id, editing));
        return None;
    }

    let shown = match value {
        Some(_) => format!("{text}{}", look.suffix),
        None => text.to_owned(),
    };
    let sense = if value.is_some() { egui::Sense::click_and_drag() } else { egui::Sense::click() };
    let shown = egui::RichText::new(shown).monospace();
    let shown = if weak { shown.weak() } else { shown };
    let mut response = ui.add(
        egui::Button::new(shown).min_size(egui::vec2(BOX_WIDTH, 0.0)).sense(sense),
    );
    if response.clicked() {
        ui.data_mut(|data| data.insert_temp(id, text.to_owned()));
        ui.memory_mut(|memory| memory.request_focus(text_id));
        return None;
    }
    let value = value?;
    response = response.on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    let precise_id = id.with("precise");
    if response.drag_started() {
        ui.data_mut(|data| data.insert_temp(precise_id, value));
    }
    if !response.dragged() {
        return None;
    }
    // The unrounded position, kept between frames so slow drags still add up.
    let mut precise = ui.data(|data| data.get_temp::<f64>(precise_id)).unwrap_or(value);
    precise = look.clamp(precise + response.drag_delta().x as f64 * drag_rate(precise, look.finest));
    ui.data_mut(|data| data.insert_temp(precise_id, precise));
    let grain = grain(drag_rate(precise, look.finest), look.finest, whole);
    let landed = unsigned_zero(look.clamp((precise / grain).round() * grain));
    (landed != value).then_some(Edit::Dragged(landed))
}

/// A label and a number box for `field`. Returns whether it changed.
pub fn number_edit<T: Number>(ui: &mut egui::Ui, field: &mut Field<T>, label: &str, look: Look) -> bool {
    ui.horizontal(|ui| {
        if !label.is_empty() {
            ui.label(label);
        }
        number_field(ui, field, &look)
    })
    .inner
}

/// The number box alone, for a caller that lays out its own label.
pub fn number_field<T: Number>(ui: &mut egui::Ui, field: &mut Field<T>, look: &Look) -> bool {
    let literal = field.literal().map(|value| value.to_shown() * look.scale);
    let text = match literal {
        Some(shown) => number_text(shown),
        None => field.source().to_owned(),
    };
    let edit = number_box(ui, ui.next_auto_id(), &text, literal, T::WHOLE, look, false);
    if literal.is_none() {
        if let Some(value) = field.value() {
            ui.label(egui::RichText::new(format!("{}{}", number_text(value.to_shown() * look.scale), look.suffix)).monospace().weak());
        }
    }
    match edit {
        None => false,
        Some(Edit::Dragged(shown)) => {
            *field = Field::of(&T::from_shown(shown / look.scale));
            true
        }
        Some(Edit::Typed(text)) => {
            // A fraction typed into a count is kept as text, so its problem is shown.
            match text.trim().parse::<f64>() {
                Ok(shown) if !T::WHOLE || shown.fract() == 0.0 => {
                    *field = Field::of(&T::from_shown(unsigned_zero(look.clamp(shown) / look.scale)))
                }
                _ => field.set_source(text.trim()),
            }
            true
        }
    }
}

/// A yaw or other single angle: degrees in the inspector, radians stored.
pub fn angle_edit(ui: &mut egui::Ui, field: &mut Field<Radians>, label: &str) -> bool {
    number_edit(ui, field, label, Look::degrees())
}

/// Pitch, yaw and roll, yaw first, in degrees. The caller labels it above.
pub fn rotation_edit(ui: &mut egui::Ui, field: &mut Field<RadiansXyz>) -> bool {
    let rows = [
        (1, crate::get!("editor.features.prop.yaw")),
        (0, crate::get!("editor.features.prop.pitch")),
        (2, crate::get!("editor.features.prop.roll")),
    ];
    parts_edit(ui, field, "", &rows, Look::degrees())
}

/// A number box for a plain number that is not a field: drags and takes typed numbers only.
pub fn plain_number<T: Number + PartialEq>(ui: &mut egui::Ui, value: &mut T, label: &str, look: Look) -> bool {
    let mut field = Field::of(value);
    let changed = number_edit(ui, &mut field, label, look);
    if let Some(literal) = field.literal().filter(|_| changed) {
        *value = literal;
    }
    changed && field.literal().is_some()
}

/// One labeled number box per component, in the order `rows` lists them by index. Typing an
/// expression into one turns the whole field into a tuple expression; an expression field is one
/// box.
pub fn parts_edit<T: Parts>(ui: &mut egui::Ui, field: &mut Field<T>, label: &str, rows: &[(usize, String)], look: Look) -> bool {
    let Some(literal) = field.literal() else {
        return ui
            .horizontal(|ui| {
                ui.label(label);
                let edit = number_box(ui, ui.next_auto_id(), field.source(), None, false, &look, false);
                if let Some(value) = field.value() {
                    ui.label(egui::RichText::new(parts_text(&value.parts(), &look)).monospace().weak());
                }
                match edit {
                    Some(Edit::Typed(text)) => {
                        match parse_parts(&text, rows.len()) {
                            Some(parts) => *field = Field::of(&T::from_parts(&scaled(&parts, &look))),
                            None => field.set_source(text.trim()),
                        }
                        true
                    }
                    _ => false,
                }
            })
            .inner;
    };
    let mut parts: Vec<f64> = literal.parts().iter().map(|part| part * look.scale).collect();
    let mut changed = false;
    if !label.is_empty() {
        ui.label(label);
    }
    for (index, row_label) in rows {
        let edit = ui
            .horizontal(|ui| {
                ui.label(row_label);
                number_box(ui, ui.next_auto_id(), &number_text(parts[*index]), Some(parts[*index]), false, &look, false)
            })
            .inner;
        match edit {
            None => {}
            Some(Edit::Dragged(shown)) => {
                parts[*index] = shown;
                *field = Field::of(&T::from_parts(&scaled(&parts, &look)));
                changed = true;
            }
            Some(Edit::Typed(text)) => {
                let text = text.trim();
                match text.parse::<f64>() {
                    Ok(shown) => {
                        parts[*index] = unsigned_zero(look.clamp(shown));
                        *field = Field::of(&T::from_parts(&scaled(&parts, &look)));
                    }
                    Err(_) => {
                        let mut sources: Vec<String> = parts.iter().map(|part| number_text(*part)).collect();
                        sources[*index] = text.strip_prefix('=').unwrap_or(text).to_owned();
                        field.set_source(format!("=({})", sources.join(", ")));
                    }
                }
                changed = true;
            }
        }
    }
    changed
}

fn scaled(parts: &[f64], look: &Look) -> Vec<f64> {
    parts.iter().map(|part| part / look.scale).collect()
}

fn parts_text(parts: &[f64], look: &Look) -> String {
    let shown: Vec<String> = parts.iter().map(|part| number_text(part * look.scale)).collect();
    format!("({}){}", shown.join(", "), look.suffix)
}

/// `(a, b)` with `count` numbers, parentheses optional, in shown units.
fn parse_parts(text: &str, count: usize) -> Option<Vec<f64>> {
    let inner = text.trim().trim_start_matches('(').trim_end_matches(')');
    let parts: Vec<f64> = inner.split(',').map(|part| part.trim().parse::<f64>().ok()).collect::<Option<_>>()?;
    (parts.len() == count).then_some(parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_decade_drags_ten_times_as_fast_and_never_finer_than_a_tenth() {
        assert_eq!(drag_rate(0.0, 0.1), 0.1);
        assert_eq!(drag_rate(5.0, 0.1), 0.1);
        assert!((drag_rate(1000.0, 0.1) / drag_rate(100.0, 0.1) - 10.0).abs() < 1e-9);
        assert_eq!(grain(drag_rate(3.0, 0.1), 0.1, false), 0.1);
        assert_eq!(grain(drag_rate(250.0, 0.1), 0.1, false), 1.0);
        assert_eq!(grain(drag_rate(40_000.0, 0.1), 0.1, false), 100.0);
        assert_eq!(grain(drag_rate(3.0, 0.1), 0.1, true), 1.0);
        assert_eq!(grain(drag_rate(0.02, 0.001), 0.001, false), 0.001, "a prop's centimeters");
    }

    #[test]
    fn zero_has_no_sign() {
        assert_eq!(number_text(-0.0), "0");
        assert_eq!(number_text((-0.04f64 / 0.1).round() * 0.1), "0");
        assert_eq!(number_text(-0.5), "-0.5");
    }

    #[test]
    fn typed_tuples_read_in_shown_units() {
        assert_eq!(parse_parts("(0, 90, 0)", 3), Some(vec![0.0, 90.0, 0.0]));
        assert_eq!(parse_parts("1, 2", 2), Some(vec![1.0, 2.0]));
        assert_eq!(parse_parts("(1, 2)", 3), None);
        let turned = RadiansXyz::from_parts(&[0.0, 90.0, 0.0]);
        assert!((turned.0.y - std::f32::consts::FRAC_PI_2).abs() < 1e-6);
    }

    /// Runs one frame drawing `field` with no label, so its box is the first widget, at the top left.
    fn frame(ctx: &egui::Context, field: &mut Field<f32>, events: Vec<egui::Event>) -> bool {
        let mut changed = false;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 200.0))),
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| changed = number_edit(ui, field, "", Look::meters()));
        output.textures_delta.clear();
        changed
    }

    fn press(at: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() }
    }

    #[test]
    fn a_number_drags_and_a_click_types_an_expression() {
        let ctx = egui::Context::default();
        let mut field = Field::of(&2.5f32);
        let at = egui::pos2(20.0, 12.0);
        frame(&ctx, &mut field, vec![egui::Event::PointerMoved(at)]);
        frame(&ctx, &mut field, vec![press(at, true)]);
        for step in 1..=5 {
            frame(&ctx, &mut field, vec![egui::Event::PointerMoved(at + egui::vec2(10.0 * step as f32, 0.0))]);
        }
        frame(&ctx, &mut field, vec![press(at + egui::vec2(50.0, 0.0), false)]);
        let dragged = field.literal().unwrap();
        assert!((dragged - 7.5).abs() < 1e-4, "50 px at 0.1 m a pixel from 2.5 landed on {dragged}");

        frame(&ctx, &mut field, vec![press(at, true)]);
        frame(&ctx, &mut field, vec![press(at, false)]);
        frame(&ctx, &mut field, vec![]);
        let select_all = egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::COMMAND };
        frame(&ctx, &mut field, vec![select_all, egui::Event::Text("=story * 2".into())]);
        let enter = egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        assert!(frame(&ctx, &mut field, vec![enter]));
        assert_eq!(field.source(), "=story * 2");
    }

    #[test]
    fn an_idle_box_reports_no_change() {
        let ctx = egui::Context::default();
        let mut number = Field::of(&2.5f32);
        let mut expression = Field::<f32>::new("=1 + 2");
        let mut rotation = Field::of(&RadiansXyz(Vec3::new(0.0, 1.0, 0.0)));
        let rows = [(1, "yaw".to_owned()), (0, "pitch".to_owned()), (2, "roll".to_owned())];
        for frame in 0..3 {
            let mut changed = false;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                changed |= number_edit(ui, &mut number, "a", Look::meters());
                changed |= number_edit(ui, &mut expression, "b", Look::default());
                changed |= parts_edit(ui, &mut rotation, "c", &rows, Look::degrees());
            });
            output.textures_delta.clear();
            assert!(!changed, "frame {frame}");
        }
    }
}
