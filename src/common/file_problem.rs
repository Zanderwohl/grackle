//! A file that would not open, shown in a window in every mode until Ok, as well as logged.

use std::fmt::Display;
use std::path::{Path, PathBuf};

use bevy::prelude::*;
use bevy_egui::{EguiContexts, EguiPrimaryContextPass, egui};

use crate::get;

/// `assets/error`: a file of each kind an editor opens, each broken on purpose. Never shipped, so
/// checks of shipped files pass over it.
pub const ERROR_PACK: &str = "error";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileProblem {
    pub path: PathBuf,
    pub reason: String,
}

/// Oldest first; the window shows one at a time.
#[derive(Resource, Debug, Default)]
pub struct FileProblems(Vec<FileProblem>);

impl FileProblems {
    pub fn could_not_open(&mut self, path: &Path, reason: impl Display) {
        let reason = reason.to_string();
        error!("Could not open {}: {reason}", path.display());
        // Loaders often name the file themselves, which the window's title already does.
        let shown = path.to_str().and_then(|named| reason.strip_prefix(named)).and_then(|rest| rest.strip_prefix(": "));
        let reason = shown.map(str::to_owned).unwrap_or(reason);
        self.0.push(FileProblem { path: path.to_path_buf(), reason });
    }

    pub fn is_open(&self) -> bool {
        !self.0.is_empty()
    }

    pub fn first(&self) -> Option<&FileProblem> {
        self.0.first()
    }
}

pub struct FileProblemPlugin;

impl Plugin for FileProblemPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<FileProblems>().add_systems(EguiPrimaryContextPass, file_problem_window);
    }
}

pub fn ensure(app: &mut App) {
    if !app.is_plugin_added::<FileProblemPlugin>() {
        app.add_plugins(FileProblemPlugin);
    }
}

fn file_problem_window(mut contexts: EguiContexts, mut problems: ResMut<FileProblems>) {
    let Some(problem) = problems.first() else { return };
    let Ok(ctx) = contexts.ctx_mut() else { return };
    let name = problem.path.file_name().map_or_else(|| problem.path.display().to_string(), |name| name.to_string_lossy().into_owned());
    let title = get!("file_problem.could_not_open", "name", name);
    let mut ok = false;
    egui::Window::new(&title)
        .id(egui::Id::new("file_problem"))
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(ctx.viewport_rect().center())
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            ui.set_max_width(560.0);
            ui.vertical_centered(|ui| {
                ui.heading(&title);
                ui.label(egui::RichText::new(problem.path.display().to_string()).weak());
                ui.add_space(4.0);
            });
            ui.label(egui::RichText::new(&problem.reason).monospace());
            ui.add_space(8.0);
            ui.vertical_centered(|ui| {
                ok = ui.button(get!("file_problem.ok")).clicked() || ui.input(|input| input.key_pressed(egui::Key::Enter));
            });
        });
    if ok {
        problems.0.remove(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reason_that_names_its_file_is_shown_without_the_name() {
        let mut problems = FileProblems::default();
        let path = Path::new("assets/user/blueprints/range.gmb");
        problems.could_not_open(path, "assets/user/blueprints/range.gmb: 530:25-530:26: bad");
        problems.could_not_open(path, "no such file");
        assert_eq!(problems.0[0].reason, "530:25-530:26: bad");
        assert_eq!(problems.0[1].reason, "no such file");
    }

    /// A file in the error pack that reads no longer tests anything.
    #[test]
    fn every_file_in_the_error_pack_fails_to_open() {
        let pack = Path::new("assets").join(ERROR_PACK);
        let mut kinds = 0;
        for (folder, open) in [
            ("blueprints", (|path: &Path| crate::editor::save::load(path).err()) as fn(&Path) -> Option<String>),
            ("props", |path| crate::prop::document::parse(&std::fs::read_to_string(path).unwrap()).err().map(|e| e.to_string())),
            ("weapons", |path| crate::common::weapon_file::parse_weapon(&std::fs::read_to_string(path).unwrap()).err()),
            ("materials", |path| crate::material::load(path).err()),
            ("lang", |path| crate::lang_editor::load(path).err()),
        ] {
            let files: Vec<_> = std::fs::read_dir(pack.join(folder)).unwrap().map(|entry| entry.unwrap().path()).collect();
            assert!(!files.is_empty(), "{}/{folder} is empty", pack.display());
            for path in files {
                assert!(open(&path).is_some(), "{} opened", path.display());
            }
            kinds += 1;
        }
        assert_eq!(kinds, 5);
    }
}
