//! A list of named expressions that the features below it read
//! ([documentation/variables.md](../../documentation/variables.md)). Each row is a node of its own
//! in the timeline's plan, so a row reads the rows above it and anything above the feature.

use std::collections::BTreeSet;

use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy_egui::egui;
use serde::{Deserialize, Serialize};

use crate::common::reorder;
use crate::common::PointResolutionError;
use crate::editor::editable::{Feature, FeatureId, FeatureTrait, PickedBy, RowShown, BROKEN};
use crate::get;

/// Stable across reordering and renaming, so the plan's key for a row does not change.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct RowId(pub u32);

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Row {
    pub id: RowId,
    pub name: String,
    /// Without a leading `=`: every row is an expression.
    pub expression: String,
}

impl Row {
    /// `None` for a name birdbrain would not read as a variable, which then defines nothing.
    pub fn defines(&self) -> Option<&str> {
        birdbrain::is_valid_name(&self.name).then_some(self.name.as_str())
    }

    pub fn reads(&self) -> BTreeSet<String> {
        birdbrain::names_read(&self.expression, &[])
    }
}

#[derive(Serialize, Deserialize, Default)]
pub struct Variables {
    rows: Vec<Row>,
    next_row: u32,
    #[serde(skip)]
    entity: Option<Entity>,
    /// Each row's value or problem from the timeline's last evaluation.
    #[serde(skip)]
    shown: Vec<(RowId, RowShown)>,
}

fn shown_of(shown: &[(RowId, RowShown)], id: RowId) -> Option<&RowShown> {
    shown.iter().find(|(row, _)| *row == id).map(|(_, shown)| shown)
}

impl Variables {
    pub fn with_row(mut self, name: &str, expression: &str) -> Self {
        self.add_row(name, expression);
        self
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn row(&self, id: RowId) -> Option<&Row> {
        self.rows.iter().find(|row| row.id == id)
    }

    pub fn shown(&self, id: RowId) -> Option<&RowShown> {
        self.shown.iter().find(|(row, _)| *row == id).map(|(_, shown)| shown)
    }

    pub fn show(&mut self, shown: Vec<(RowId, RowShown)>) {
        self.shown = shown;
    }

    pub fn add_row(&mut self, name: &str, expression: &str) -> RowId {
        let id = RowId(self.next_row);
        self.next_row += 1;
        self.rows.push(Row { id, name: name.into(), expression: expression.into() });
        id
    }

    /// Where row `id` may go among this feature's rows, and the rows that bound it. What lies above
    /// the feature cannot bound a row, since every row is below it.
    pub fn row_bounds(&self, id: RowId) -> Option<(std::ops::RangeInclusive<usize>, Vec<RowId>)> {
        let nodes = self.rows.iter().map(|row| {
            let node = birdbrain::Node::new(row.id).reading(row.reads());
            match row.defines() {
                Some(name) => node.defining(name),
                None => node,
            }
        });
        let plan = birdbrain::Plan::new(nodes).ok()?;
        let legal = plan.legal_range(&id)?;
        let pins = plan.get(&id)?.deps.iter().copied().chain(plan.dependants(&id)).collect();
        Some((legal, pins))
    }

    /// Clamped into [`Self::row_bounds`], so a drag stops at the last legal place.
    pub fn move_row(&mut self, id: RowId, target: usize) -> bool {
        let Some((legal, _)) = self.row_bounds(id) else { return false };
        let Some(at) = self.rows.iter().position(|row| row.id == id) else { return false };
        let target = target.clamp(*legal.start(), *legal.end());
        if target == at {
            return false;
        }
        let row = self.rows.remove(at);
        self.rows.insert(target, row);
        true
    }

    fn rows_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let list = ui.id().with("variables_rows");
        let mut changed = false;
        let mut rects: Vec<(RowId, egui::Rect)> = Vec::new();
        let mut dragging: Option<RowId> = None;
        let mut dropped = false;
        let mut remove: Option<RowId> = None;
        for row in &mut self.rows {
            let inner = ui.horizontal(|ui| {
                let (handle, _) = ui.allocate_exact_size(egui::vec2(12.0, ui.spacing().interact_size.y), egui::Sense::hover());
                let grip = ui
                    .interact(handle, list.with(row.id), egui::Sense::drag())
                    .on_hover_cursor(egui::CursorIcon::Grab);
                ui.painter().text(handle.center(), egui::Align2::CENTER_CENTER, "⠿", egui::FontId::monospace(12.0), ui.visuals().weak_text_color());
                if grip.dragged() {
                    dragging = Some(row.id);
                }
                if grip.drag_stopped() {
                    dragging = Some(row.id);
                    dropped = true;
                }
                let bad = row.defines().is_none();
                let mut name = egui::TextEdit::singleline(&mut row.name).desired_width(80.0).font(egui::TextStyle::Monospace);
                if bad {
                    name = name.text_color(BROKEN);
                }
                changed |= ui.add(name).changed();
                ui.label("=");
                let expression = egui::TextEdit::singleline(&mut row.expression).desired_width(160.0).font(egui::TextStyle::Monospace);
                changed |= ui.add(expression).changed();
                if let Some(RowShown::Value(value)) = shown_of(&self.shown, row.id) {
                    ui.label(egui::RichText::new(value).monospace().weak());
                }
                if ui.small_button("−").clicked() {
                    remove = Some(row.id);
                }
            });
            if let Some(RowShown::Problem(problem)) = shown_of(&self.shown, row.id) {
                ui.colored_label(BROKEN, problem);
            }
            rects.push((row.id, inner.response.rect));
        }
        if let Some(id) = remove {
            self.rows.retain(|row| row.id != id);
            changed = true;
        }
        for row in &self.rows {
            if row.defines().is_none() {
                ui.colored_label(BROKEN, get!("editor.features.variables.bad_name", "name", row.name.clone()));
            }
        }
        if ui.small_button("+").clicked() {
            let name = format!("v{}", self.next_row);
            self.add_row(&name, "0");
            changed = true;
        }

        let cancelled = reorder::cancelled(ui, list, dragging.is_some());
        if let Some(id) = dragging.filter(|_| !cancelled)
            && let Some((legal, pins)) = self.row_bounds(id)
        {
            let target = reorder::show_the_drop(ui, &rects, &id, &pins, &legal);
            if dropped {
                changed |= self.move_row(id, target);
            }
        }
        changed
    }
}

#[typetag::serde(name = "variables")]
impl FeatureTrait for Variables {
    fn get_point(&self, _key: &str) -> Result<Vec3, PointResolutionError> {
        Err(PointResolutionError::NoSuchPoint)
    }

    fn editor_ui(&mut self, ui: &mut egui::Ui, _: &HashMap<FeatureId, Feature>, _: &[FeatureId], _: &mut Option<String>) -> bool {
        self.rows_ui(ui)
    }

    fn type_name(&self) -> String {
        get!("editor.features.variables.title")
    }

    fn type_key(&self) -> &'static str {
        "variables"
    }

    fn tool(&self) -> Option<crate::tool::Tools> {
        Some(crate::tool::Tools::Variables)
    }

    fn picked_by(&self) -> PickedBy {
        PickedBy::Nothing
    }

    fn debug_gizmos(&self, _: &mut Gizmos) {}

    fn entity(&self) -> Option<Entity> {
        self.entity
    }

    fn set_entity(&mut self, entity: Option<Entity>) {
        self.entity = entity;
    }

    fn apply_to_entity(&mut self, _: &mut Commands, _: Entity) {}

    fn resolve_references(&mut self, _: &HashMap<FeatureId, Feature>) {}

    fn parent_ids(&self) -> Vec<FeatureId> {
        Vec::new()
    }

    fn available_point_keys(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    fn reference_points_for_ray(&self, _: &Ray3d) -> Vec<(String, Vec3)> {
        Vec::new()
    }

    fn variables(&self) -> Option<&Variables> {
        Some(self)
    }

    fn variables_mut(&mut self) -> Option<&mut Variables> {
        Some(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(variables: &Variables) -> Vec<&str> {
        variables.rows().iter().map(|row| row.name.as_str()).collect()
    }

    #[test]
    fn a_row_stays_below_what_it_reads_and_above_what_reads_it() {
        let mut variables = Variables::default().with_row("a", "1").with_row("b", "a * 2").with_row("c", "5").with_row("d", "b + 1");
        let [_, b, c, d] = [0, 1, 2, 3].map(|at| variables.rows()[at].id);

        assert!(!variables.move_row(b, 0), "already just under a");
        assert!(variables.move_row(b, 3));
        assert_eq!(order(&variables), ["a", "c", "b", "d"], "stopped just above d");
        assert!(variables.move_row(c, 3));
        assert_eq!(order(&variables), ["a", "b", "d", "c"], "nothing bounds c");
        assert!(!variables.move_row(d, 0), "d is as high as it can go under b");
    }

    #[test]
    fn an_idle_table_reports_no_change() {
        let mut variables = Variables::default().with_row("story", "4").with_row("2nd", "story");
        let ctx = egui::Context::default();
        for frame in 0..3 {
            let mut touched = true;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                touched = variables.editor_ui(ui, &HashMap::new(), &[], &mut None);
            });
            output.textures_delta.clear();
            assert!(!touched, "frame {frame}");
        }
    }

    #[test]
    fn a_name_that_is_not_an_identifier_defines_nothing() {
        let variables = Variables::default().with_row("2nd", "1").with_row("if", "1").with_row("ok", "1");
        let defined: Vec<Option<&str>> = variables.rows().iter().map(Row::defines).collect();
        assert_eq!(defined, [None, None, Some("ok")]);
    }

    #[test]
    fn a_row_keeps_its_id_through_a_move() {
        let mut variables = Variables::default().with_row("a", "1").with_row("b", "2");
        let b = variables.rows()[1].id;
        variables.move_row(b, 0);
        assert_eq!(variables.rows()[0].id, b);
        assert_eq!(variables.add_row("c", "3"), RowId(2), "a new row takes a fresh id");
    }
}
