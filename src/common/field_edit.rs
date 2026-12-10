//! The inspector's row for a [`Field`]: the feature's own widget while it holds a literal, and a
//! text field with the value beside it while it holds anything else.

use bevy_egui::egui;

use crate::common::field::{Field, Wants};
use crate::get;

/// `widget` edits a copy of the literal and returns whether it changed it. `label` is shown beside
/// the text field, since a widget usually carries its own.
pub fn field_edit<T: Wants + Clone>(
    ui: &mut egui::Ui,
    field: &mut Field<T>,
    label: &str,
    widget: impl FnOnce(&mut egui::Ui, &mut T) -> bool,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| match field.literal() {
        Some(mut value) => {
            if ui.small_button(get!("editor.point_ref.expression")).clicked() {
                field.set_source(format!("={}", value.shown()));
                changed = true;
            } else if widget(ui, &mut value) {
                *field = Field::of(&value);
                changed = true;
            }
        }
        None => {
            let mut text = field.source().to_owned();
            let edit = egui::TextEdit::singleline(&mut text).font(egui::TextStyle::Monospace).desired_width(160.0);
            if ui.add(edit).changed() {
                field.set_source(text);
                changed = true;
            }
            if let Some(value) = field.value() {
                ui.label(egui::RichText::new(value.shown()).monospace().weak());
            }
            ui.label(label);
        }
    });
    changed
}

/// A yaw or other single angle: degrees in the inspector, radians stored.
pub fn angle_edit(ui: &mut egui::Ui, field: &mut Field<crate::common::field::Radians>, label: &str) -> bool {
    field_edit(ui, field, label, |ui, value| {
        let mut degrees = value.0.to_degrees();
        let changed = ui
            .add(egui::DragValue::new(&mut degrees).speed(1.0).prefix(format!("{label}: ")).suffix("\u{b0}"))
            .changed();
        value.0 = degrees.to_radians();
        changed
    })
}

/// Pitch, yaw and roll as three rows, yaw first: degrees in the inspector, radians stored. The
/// caller labels it above.
pub fn rotation_edit(ui: &mut egui::Ui, field: &mut Field<crate::common::field::RadiansXyz>) -> bool {
    field_edit(ui, field, "", |ui, value| {
        ui.vertical(|ui| {
            let mut changed = false;
            let rows = [
                (1, get!("editor.features.prop.yaw")),
                (0, get!("editor.features.prop.pitch")),
                (2, get!("editor.features.prop.roll")),
            ];
            for (axis, label) in rows {
                let mut degrees = value.0[axis].to_degrees();
                if ui.add(egui::DragValue::new(&mut degrees).speed(1.0).prefix(format!("{label}: ")).suffix("\u{b0}")).changed() {
                    value.0[axis] = degrees.to_radians();
                    changed = true;
                }
            }
            changed
        })
        .inner
    })
}
