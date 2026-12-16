//! Shared controls and persistence for the lineup's head and body drafts.
use crate::common::toml_merge::{merge_at, to_table, write_atomically};
use std::path::{Path, PathBuf};
// These are lineup characters, independent of the gameplay classes providing their rigs.
const KEYS: [&str; 4] = ["cowboy", "society_lady", "businessman", "circus_performer"];

fn path<T: Parameters>(slot: usize) -> PathBuf {
    Path::new(crate::common::assets::USER_PACK)
        .join("lineup")
        .join(T::FOLDER)
        .join(format!("{}.toml", KEYS[slot]))
}

pub(super) type Field<'a> = (&'static str, &'a mut f32, std::ops::RangeInclusive<f32>);
pub(super) trait Parameters:
    Copy + PartialEq + serde::Serialize + serde::de::DeserializeOwned
{
    const PRESETS: [Self; 4];
    const FOLDER: &'static str;
    fn fields(&mut self) -> [Field<'_>; 8];
    fn validate(mut self) -> Result<Self, String> {
        for (key, value, range) in self.fields() {
            if !range.contains(value) {
                return Err(format!("{key} = {value} outside {range:?}"));
            }
        }
        Ok(self)
    }
}

fn read<T: Parameters>(path: &Path) -> Result<Option<(T, String)>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let value = toml::from_str::<T>(&text)
        .map_err(|e| e.to_string())?
        .validate()?;
    Ok(Some((value, text)))
}

pub(super) struct Draft<T> {
    pub value: T,
    compare: bool,
    saved: Option<T>,
    error: Option<String>,
}

impl<T: Parameters> Draft<T> {
    pub fn new(value: T) -> Self {
        Self {
            value,
            compare: false,
            saved: None,
            error: None,
        }
    }

    pub fn load(slot: usize) -> Self {
        let mut draft = Self::new(T::PRESETS[slot]);
        draft.reload(&path::<T>(slot), slot);
        draft
    }

    fn reload(&mut self, file: &Path, slot: usize) {
        match read::<T>(file) {
            Ok(data) => {
                self.saved = data.map(|(value, _)| value);
                self.value = self.saved.unwrap_or(T::PRESETS[slot]);
                self.compare = false;
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
    }

    fn save(&mut self, file: &Path) -> Result<(), String> {
        let previous = read::<T>(file)?;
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

    pub fn shown(&self, slot: usize) -> T {
        if self.compare {
            T::PRESETS[slot]
        } else {
            self.value
        }
    }

    pub fn controls(&mut self, ui: &mut bevy_egui::egui::Ui, slot: usize) -> bool {
        use crate::get;
        use bevy_egui::egui;
        let file = path::<T>(slot);
        ui.heading(get!(&format!(
            "character_editor.lineup.{}_sculpt",
            T::FOLDER
        )));
        ui.weak(get!("character_editor.lineup.session"))
            .on_hover_text(file.display().to_string());
        ui.horizontal_wrapped(|ui| {
            let dirty = self.saved != Some(self.value);
            if ui
                .add_enabled(
                    dirty && !self.compare,
                    egui::Button::new(get!(&format!("character_editor.lineup.{}_save", T::FOLDER))),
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
        if ui
            .button(get!(&format!(
                "character_editor.lineup.{}_reset",
                T::FOLDER
            )))
            .clicked()
        {
            self.value = T::PRESETS[slot];
            self.compare = false;
        }
        dragging
    }
}

#[cfg(test)]
mod tests {
    use super::super::heads::{STUDIES, Study};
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
        let (study, text) = read::<Study>(&file).unwrap().unwrap();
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
