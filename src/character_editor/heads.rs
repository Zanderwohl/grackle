//! Temporary lineup studies. Dimensions are fractions of the head bone's
//! width, length and depth. Studies face body -Z with the neck at Y=0.
//! The humanoid head bone faces local +Z, so turn the mesh into bone space.
use crate::common::skeleton::{
    rig::Bone,
    volume::{self, capsule, join, rounded_box},
};
use bevy::prelude::*;

use crate::common::toml_merge::{merge_at, to_table, write_atomically};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Study {
    temple: f32,
    jaw: f32,
    corner: f32,
    chin: f32,
    nose: f32,
    brow: f32,
    spacing: f32,
    ear: f32,
}

pub(super) const STUDIES: [Study; 4] = [
    // Cowboy, society lady, businessman, performer.
    Study {
        temple: 0.39,
        jaw: 0.36,
        corner: 0.09,
        chin: 0.05,
        nose: 0.16,
        brow: 0.08,
        spacing: 0.46,
        ear: 0.068,
    },
    Study {
        temple: 0.43,
        jaw: 0.27,
        corner: 0.19,
        chin: 0.01,
        nose: 0.09,
        brow: 0.035,
        spacing: 0.46,
        ear: 0.068,
    },
    Study {
        temple: 0.36,
        jaw: 0.25,
        corner: 0.08,
        chin: 0.09,
        nose: 0.22,
        brow: 0.065,
        spacing: 0.46,
        ear: 0.068,
    },
    Study {
        temple: 0.47,
        jaw: 0.51,
        corner: 0.11,
        chin: 0.12,
        nose: 0.11,
        brow: 0.085,
        spacing: 0.46,
        ear: 0.068,
    },
];

impl Study {
    fn field(self, mut p: Vec3) -> f32 {
        p.x = p.x.abs();
        let skull = rounded_box(
            p - Vec3::new(0., 0.62, 0.03),
            Vec3::new(self.temple, 0.38, 0.43),
            0.21,
        );
        let jaw = rounded_box(
            p - Vec3::new(0., 0.27, -self.chin),
            Vec3::new(self.jaw, 0.265, 0.37),
            self.corner,
        );
        let mut d = join(skull, jaw, 0.13);
        let ear = capsule(
            p,
            Vec3::new(self.temple, 0.51, 0.),
            Vec3::new(self.temple, 0.37, 0.02),
            self.ear,
        );
        d = join(d, ear, 0.04);
        let brow = capsule(
            p,
            Vec3::new(0.065, 0.61, -0.396),
            Vec3::new(self.temple * 0.72, 0.65, -0.36),
            self.brow,
        );
        d = join(d, brow, 0.05);
        let socket = (p - Vec3::new(self.temple * self.spacing, 0.485, -0.462)).length() - 0.128;
        d = -join(-d, socket, 0.038);
        let nose = capsule(
            p,
            Vec3::new(0., 0.57, -0.4),
            Vec3::new(0., 0.365, -0.37 - self.nose),
            0.075,
        );
        join(d, nose, 0.055)
    }
}

pub(super) fn generate(study: Study, bone: &Bone, cells: usize) -> Mesh {
    let size = Vec3::new(bone.thickness.x, bone.length, bone.thickness.y);
    volume::mesh(
        cells,
        size * Vec3::new(-0.66, -0.12, -0.78),
        size * Vec3::new(0.66, 1.12, 0.58),
        |p| study.field(p / size),
    )
    .rotated_by(Quat::from_rotation_y(std::f32::consts::PI))
}

// These are lineup characters, independent of the gameplay classes providing their rigs.
const KEYS: [&str; STUDIES.len()] = ["cowboy", "society_lady", "businessman", "circus_performer"];

fn path(slot: usize) -> PathBuf {
    Path::new(crate::common::assets::USER_PACK)
        .join("lineup/heads")
        .join(format!("{}.toml", KEYS[slot]))
}

impl Study {
    fn fields(&mut self) -> [(&'static str, &mut f32, std::ops::RangeInclusive<f32>); 8] {
        [
            ("temple", &mut self.temple, 0.31..=0.51),
            ("jaw", &mut self.jaw, 0.22..=0.55),
            ("corner", &mut self.corner, 0.03..=0.21),
            ("chin", &mut self.chin, -0.04..=0.16),
            ("nose", &mut self.nose, 0.06..=0.26),
            ("brow", &mut self.brow, 0.025..=0.11),
            ("spacing", &mut self.spacing, 0.38..=0.56),
            ("ear", &mut self.ear, 0.04..=0.095),
        ]
    }

    fn validate(mut self) -> Result<Self, String> {
        for (key, value, range) in self.fields() {
            if !range.contains(value) {
                return Err(format!("{key} = {value} outside {range:?}"));
            }
        }
        Ok(self)
    }
}

fn read(path: &Path) -> Result<Option<(Study, String)>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let value = toml::from_str::<Study>(&text)
        .map_err(|e| e.to_string())?
        .validate()?;
    Ok(Some((value, text)))
}

pub(super) struct Draft {
    pub value: Study,
    compare: bool,
    saved: Option<Study>,
    error: Option<String>,
}

impl Draft {
    pub fn new(value: Study) -> Self {
        Self {
            value,
            compare: false,
            saved: None,
            error: None,
        }
    }

    pub fn load(slot: usize) -> Self {
        let mut draft = Self::new(STUDIES[slot]);
        draft.reload(&path(slot), slot);
        draft
    }

    fn reload(&mut self, file: &Path, slot: usize) {
        match read(file) {
            Ok(data) => {
                self.saved = data.map(|(value, _)| value);
                self.value = self.saved.unwrap_or(STUDIES[slot]);
                self.compare = false;
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
    }

    fn save(&mut self, file: &Path) -> Result<(), String> {
        let previous = read(file)?;
        if previous.as_ref().map(|(v, _)| *v) != self.saved {
            return Err(crate::get!("character_editor.lineup.conflict"));
        }
        let value = self.value.validate()?;
        let text = if let Some((before, text)) = previous {
            let mut doc = text
                .parse::<toml_edit::DocumentMut>()
                .map_err(|e| e.to_string())?;
            merge_at(&mut doc, &[], &to_table(&before)?, &to_table(&value)?);
            doc.to_string()
        } else {
            toml::to_string(&value).map_err(|e| e.to_string())?
        };
        write_atomically(file, &text)?;
        self.saved = Some(value);
        Ok(())
    }

    pub fn shown(&self, slot: usize) -> Study {
        if self.compare {
            STUDIES[slot]
        } else {
            self.value
        }
    }

    pub fn controls(&mut self, ui: &mut bevy_egui::egui::Ui, slot: usize) -> bool {
        use crate::get;
        use bevy_egui::egui;
        let file = path(slot);
        ui.heading(get!("character_editor.lineup.sculpt"));
        ui.weak(get!("character_editor.lineup.session"))
            .on_hover_text(file.display().to_string());
        ui.horizontal_wrapped(|ui| {
            let dirty = self.saved != Some(self.value);
            if ui
                .add_enabled(
                    dirty && !self.compare,
                    egui::Button::new(get!("character_editor.lineup.save")),
                )
                .clicked()
            {
                self.error = self.save(&file).err();
            }
            if ui
                .button(get!("character_editor.lineup.reload"))
                .on_hover_text(get!("character_editor.lineup.discard"))
                .clicked()
            {
                self.reload(&file, slot);
            }
            if !dirty && self.error.is_none() {
                ui.label(get!("character_editor.lineup.saved"));
            }
        });
        if let Some(e) = &self.error {
            ui.colored_label(
                ui.visuals().error_fg_color,
                format!("{}: {e}", file.display()),
            );
        }
        ui.separator();
        let mut dragging = false;
        ui.add_enabled_ui(!self.compare, |ui| {
            ui.spacing_mut().slider_width = (ui.available_width() - 64.).max(64.);
            for (key, value, range) in self.value.fields() {
                ui.label(get!(&format!("character_editor.lineup.{key}")));
                let response = ui.add(egui::Slider::new(value, range).fixed_decimals(3));
                dragging |= response.dragged();
            }
        });
        ui.separator();
        ui.toggle_value(&mut self.compare, get!("character_editor.lineup.preset"));
        if ui.button(get!("character_editor.lineup.reset")).clicked() {
            self.value = STUDIES[slot];
            self.compare = false;
        }
        dragging
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn head_files_validate_every_slider() {
        for study in STUDIES {
            assert_eq!(study.validate().unwrap(), study);
        }
        for index in 0..8 {
            let mut study = STUDIES[0];
            *study.fields()[index].1 = f32::NAN;
            assert!(study.validate().is_err());
        }
    }

    #[test]
    fn saving_preserves_comments_and_rejects_external_edits() {
        let dir = std::env::temp_dir().join(format!(
            "grackle-head-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let file = dir.join("cowboy.toml");
        let mut draft = Draft::new(STUDIES[0]);
        draft.save(&file).unwrap();
        let original = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, format!("# my study\n{original}")).unwrap();
        draft.value = STUDIES[1];
        draft.save(&file).unwrap();
        let (study, text) = read(&file).unwrap().unwrap();
        assert_eq!(study, STUDIES[1]);
        assert!(text.contains("# my study"));
        draft.value = STUDIES[2];
        std::fs::write(&file, &original).unwrap();
        assert!(draft.save(&file).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
        std::fs::write(&file, "invalid").unwrap();
        draft.reload(&file, 0);
        assert!(draft.error.is_some());
        assert_eq!(draft.value, STUDIES[2]);
        std::fs::write(&file, original).unwrap();
        draft.reload(&file, 0);
        assert_eq!(draft.value, STUDIES[0]);
        assert!(draft.error.is_none());
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
