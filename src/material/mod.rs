//! The material editor: texture-graph's panels in Grackle's window, editing one `.tgraph` under a
//! pack's `materials/`. What a material is for is planned in
//! [documentation/surfaces.md](../../documentation/surfaces.md).
//!
//! The panels and their text are texture-graph's, so they are English whatever `--lang` says;
//! Grackle's menus around them go through the lang layer. Previews are baked on Bevy's own device
//! ([`gpu`]) and fall back to texture-graph's CPU path until it exists.
//!
//! Undo is whole-document snapshots taken when the editor is idle, as the map's is: texture-graph
//! queues its edits as commands and has no history of its own.

pub mod gpu;
pub mod library;
pub mod picker;
pub mod pit;
pub mod prop_textures;
pub mod sky;
pub mod ui;
pub mod uses;

use std::path::{Path, PathBuf};

use bevy::prelude::*;
use texture_graph_core::{FileMetadata, Graph, TextureGraphFile};
use texture_graph_editor::{EditCmd, Editor};

use crate::common::app_mode::AppMode;

pub const MATERIALS_DIR: &str = "materials";
pub use texture_graph_core::FILE_EXTENSION;

const UNDO_DEPTH: usize = 256;

/// Square; the panel offers others.
const PREVIEW_SIZE: u32 = 512;

/// What a `.tgraph` holds that the editor edits: the graph, and the file's tags, which say which
/// pickers offer it ([`uses`]).
#[derive(Clone, Debug, Default)]
pub struct Document {
    pub graph: Graph,
    pub tags: Vec<String>,
}

impl Document {
    pub fn new(graph: Graph) -> Self {
        Self { graph, tags: Vec::new() }
    }
}

/// Non-`Send`: the editor holds its host's texture registry as a trait object.
pub struct MaterialEditor {
    pub editor: Editor,
    /// `None` until saved; a save then asks where.
    pub path: Option<PathBuf>,
    tags: Vec<String>,
    undo: Vec<Document>,
    redo: Vec<Document>,
    /// The document as of the last checkpoint, and its text. `Graph` has no `PartialEq`, so
    /// changes are found by comparing text.
    checkpoint: (Document, String),
    /// The text as last opened or saved, which is what dirty is measured from.
    clean: String,
    /// Set when an edit lands; the checkpoint waits for idle.
    unsettled: bool,
    /// Names saved since the map last looked, so it bakes them again.
    saved_names: Vec<String>,
}

impl Default for MaterialEditor {
    fn default() -> Self {
        let mut material = Self {
            editor: Editor::new(None, PREVIEW_SIZE),
            path: None,
            tags: Vec::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            checkpoint: (Document::default(), String::new()),
            clean: String::new(),
            unsettled: false,
            saved_names: Vec::new(),
        };
        material.open(Document::default(), None);
        material
    }
}

fn text_of(graph: &Graph) -> String {
    ron::to_string(graph).unwrap_or_default()
}

fn text_of_document(graph: &Graph, tags: &[String]) -> String {
    format!("{}\n{tags:?}", text_of(graph))
}

impl MaterialEditor {
    pub fn graph(&self) -> &Graph {
        &self.editor.graph
    }

    pub fn tags(&self) -> &[String] {
        &self.tags
    }

    /// An edit, undone like one to the graph.
    pub fn set_tags(&mut self, tags: Vec<String>) {
        if tags != self.tags {
            self.tags = tags;
            self.unsettled = true;
        }
    }

    pub fn document(&self) -> Document {
        Document { graph: self.editor.graph.clone(), tags: self.tags.clone() }
    }

    /// Changed since it was opened or saved, as of the last checkpoint.
    pub fn dirty(&self) -> bool {
        self.clean != self.checkpoint.1
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// What the panels queued this frame has landed.
    pub fn edited(&mut self, changed: bool) {
        self.unsettled |= changed;
    }

    /// One undo step per stretch of activity: a drag or a typed name is one step, not one per
    /// frame or letter.
    pub fn checkpoint_when_idle(&mut self, idle: bool) {
        if !idle || !self.unsettled {
            return;
        }
        self.unsettled = false;
        let text = text_of_document(&self.editor.graph, &self.tags);
        if text == self.checkpoint.1 {
            return;
        }
        let now = self.document();
        let before = std::mem::replace(&mut self.checkpoint, (now, text));
        self.undo.push(before.0);
        if self.undo.len() > UNDO_DEPTH {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    pub fn undo(&mut self) {
        // An edit not yet checkpointed is the step being undone.
        self.checkpoint_when_idle(true);
        let Some(previous) = self.undo.pop() else { return };
        self.redo.push(self.document());
        self.show(previous);
    }

    pub fn redo(&mut self) {
        let Some(next) = self.redo.pop() else { return };
        self.undo.push(self.document());
        self.show(next);
    }

    /// Replaces the graph through texture-graph's own command, so its selection and previews are
    /// reset the way an open resets them, and applies it now rather than next frame.
    ///
    /// The canvas the panels draw on is added here if the graph lacks it. The panels would add it
    /// themselves on their first frame, and that is housekeeping rather than an edit: counted, a
    /// file would read as changed the moment it opened, and undo would take the canvas away.
    fn show(&mut self, document: Document) {
        let canvas = self.editor.ui.active_canvas.clone();
        let lacks_canvas = !document.graph.canvases.contains_key(&canvas);
        self.editor.ui.push(EditCmd::Replace(document.graph));
        if lacks_canvas {
            self.editor.ui.push(EditCmd::AddCanvas(canvas));
        }
        self.editor.end_frame();
        self.tags = document.tags;
        self.checkpoint = (self.document(), text_of_document(&self.editor.graph, &self.tags));
        self.unsettled = false;
    }

    /// A different document: history does not carry over.
    pub fn open(&mut self, document: Document, path: Option<PathBuf>) {
        self.undo.clear();
        self.redo.clear();
        self.path = path;
        self.show(document);
        self.clean = self.checkpoint.1.clone();
    }

    /// Back to what is on disk, as one undo step.
    pub fn revert_to(&mut self, saved: Document) {
        self.checkpoint_when_idle(true);
        self.undo.push(self.document());
        self.redo.clear();
        self.show(saved);
        self.clean = self.checkpoint.1.clone();
    }

    pub fn mark_saved(&mut self, path: PathBuf) {
        self.checkpoint_when_idle(true);
        self.clean = self.checkpoint.1.clone();
        // The stem, because that is what a room names a material by.
        if let Some(stem) = path.file_stem() {
            self.saved_names.push(stem.to_string_lossy().into_owned());
        }
        self.path = Some(path);
    }
}

/// The file's stem is its name, as a prop's is.
pub fn to_text(document: &Document, path: &Path) -> Result<String, String> {
    let name = path.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default();
    let metadata = FileMetadata {
        name,
        written_by: format!("grackle {}", env!("CARGO_PKG_VERSION")),
        tags: document.tags.clone(),
        ..Default::default()
    };
    texture_graph_core::save_to_string(&TextureGraphFile::new(metadata, document.graph.clone()))
        .map_err(|e| e.to_string())
}

/// Authoring side, so `std::fs`; the game will read materials through `Assets`.
pub fn save(path: &Path, document: &Document) -> Result<(), String> {
    let text = to_text(document, path)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn load(path: &Path) -> Result<Document, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    texture_graph_core::load_from_str(&text)
        .map(|file| Document { graph: file.graph, tags: file.metadata.tags })
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// `--material`. A resource rather than an initial state, so entering goes through
/// `OnEnter(AppMode::Material)`.
#[derive(Resource, Debug, Clone, Copy, Default)]
pub struct StartInMaterialEditor(pub bool);

fn start_in_the_material_editor(
    start: Res<StartInMaterialEditor>,
    mut next: ResMut<NextState<AppMode>>,
    mut done: Local<bool>,
) {
    if !start.0 || *done {
        return;
    }
    info!("Opening the material editor, as the command line asked");
    next.set(AppMode::Material);
    *done = true;
}

/// Once, the first time the mode opens: the renderer's device does not exist while plugins build.
fn share_bevys_gpu(mut material: NonSendMut<MaterialEditor>, device: gpu::BevyDevice) {
    if material.editor.gpu.is_some() {
        return;
    }
    material.editor.gpu = device.gpu();
    if material.editor.gpu.is_none() {
        warn!("No render device to bake materials on; previews use the CPU");
    }
}

/// Saving a material is publishing it: without this, a wall drawn before the save keeps the old
/// bake for the rest of the process.
fn forget_materials_for_new_packs(
    mut changed: MessageReader<crate::common::assets::PacksChanged>,
    mut library: ResMut<library::MaterialLibrary>,
    mut baked: ResMut<gpu::BakedTextures>,
    mut standard: ResMut<Assets<crate::common::air_lit::LitMaterial>>,
) {
    for changed in changed.read() {
        match &changed.only {
            None => library.forget_all(&mut baked, &mut standard),
            Some(paths) => {
                for path in paths {
                    let Some(name) = path.strip_prefix(&format!("{MATERIALS_DIR}/")).and_then(|rest| rest.strip_suffix(&format!(".{FILE_EXTENSION}"))) else { continue };
                    library.forget(name, &mut baked, &mut standard);
                }
            }
        }
    }
}

fn publish_saved_materials(
    mut material: NonSendMut<MaterialEditor>,
    mut library: ResMut<library::MaterialLibrary>,
    mut baked: ResMut<gpu::BakedTextures>,
    mut standard: ResMut<Assets<crate::common::air_lit::LitMaterial>>,
) {
    if material.saved_names.is_empty() {
        return;
    }
    for name in std::mem::take(&mut material.saved_names) {
        library.forget(&name, &mut baked, &mut standard);
    }
}

/// Lays textures on props and nothing else, for an app with no editor, such as `render_prop`. Not
/// beside [`MaterialEditorPlugin`], which does the same.
pub struct PropTexturesOnlyPlugin;

impl Plugin for PropTexturesOnlyPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<library::MaterialLibrary>()
            .add_plugins(gpu::MaterialGpuPlugin)
            .add_systems(Update, (library::run_bakes, prop_textures::texture_prop_surfaces).chain());
    }
}

pub struct MaterialEditorPlugin;

impl Plugin for MaterialEditorPlugin {
    fn build(&self, app: &mut App) {
        crate::common::assets::ensure_packs_changed(app);
        app.insert_non_send(MaterialEditor::default())
            .init_resource::<StartInMaterialEditor>()
            .init_resource::<library::MaterialLibrary>()
            .init_resource::<pit::Pit>()
            // Ungated: rooms are drawn in the editor and in a round alike.
            .add_systems(Update, (publish_saved_materials, forget_materials_for_new_packs, library::paint_rooms, library::evict_unwanted_bakes, library::run_bakes).chain())
            .add_systems(Update, library::bake_a_material_for_joining.run_if(in_state(AppMode::Joining)))
            // Ungated: it has to run in whatever mode the process started in.
            .add_systems(Update, start_in_the_material_editor)
            .add_systems(Update, picker::publish_choices.run_if(in_state(AppMode::Editor)))
            .add_systems(OnExit(AppMode::Editor), picker::forget_previewed)
            .add_systems(Update, prop_textures::publish_choices.run_if(in_state(AppMode::Prop)))
            .add_systems(Update, picker::publish_params.run_if(in_state(AppMode::Editor).or_else(in_state(AppMode::Prop))))
            // Ungated: a prop is drawn in every mode that shows one.
            .add_systems(Update, prop_textures::texture_prop_surfaces.after(forget_materials_for_new_packs))
            .add_systems(OnEnter(AppMode::Material), share_bevys_gpu)
            .add_plugins((gpu::MaterialGpuPlugin, ui::MaterialUiPlugin, sky::SkyPlugin));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use texture_graph_core::LayerKind;

    /// A graph that differs from `Graph::new()`.
    fn edited(editor: &mut MaterialEditor) {
        let mut graph = editor.graph().clone();
        graph.add_layer("edit", LayerKind::Noise(Default::default())).expect("a noise layer can be added");
        editor.editor.ui.push(EditCmd::Replace(graph));
        let changed = editor.editor.end_frame();
        editor.edited(changed);
    }

    #[test]
    fn an_edit_is_one_undo_step_once_idle() {
        let mut material = MaterialEditor::default();
        let fresh = text_of(material.graph());
        edited(&mut material);
        material.checkpoint_when_idle(false);
        assert!(!material.can_undo(), "checkpointed while busy");
        material.checkpoint_when_idle(true);
        assert!(material.can_undo());

        material.undo();
        assert_eq!(text_of(material.graph()), fresh);
        assert!(material.can_redo());
        material.redo();
        assert_ne!(text_of(material.graph()), fresh);
    }

    #[test]
    fn undo_takes_an_edit_that_was_never_checkpointed() {
        let mut material = MaterialEditor::default();
        let fresh = text_of(material.graph());
        edited(&mut material);
        material.undo();
        assert_eq!(text_of(material.graph()), fresh);
    }

    /// The panels add their canvas on the first frame; if `show` did not, a new material would
    /// open with an asterisk and an undo step.
    #[test]
    fn opening_brings_the_canvas_the_panels_draw_on() {
        let material = MaterialEditor::default();
        assert!(material.graph().canvases.contains_key(&material.editor.ui.active_canvas));
        assert!(!material.dirty());
        assert!(!material.can_undo());
    }

    #[test]
    fn saving_clears_dirty_and_editing_sets_it() {
        let mut material = MaterialEditor::default();
        assert!(!material.dirty(), "an empty untitled graph has nothing to lose");
        edited(&mut material);
        material.checkpoint_when_idle(true);
        assert!(material.dirty());
        material.mark_saved(PathBuf::from("assets/user/materials/x.tgraph"));
        assert!(!material.dirty());
    }

    #[test]
    fn a_saved_material_reads_back_the_same() {
        let mut material = MaterialEditor::default();
        edited(&mut material);
        let path = Path::new("assets/user/materials/round_trip.tgraph");
        material.set_tags(vec!["props".into()]);
        let text = to_text(&material.document(), path).expect("writes");
        let read = texture_graph_core::load_from_str(&text).expect("reads");
        assert_eq!(text_of(&read.graph), text_of(material.graph()));
        assert_eq!(read.metadata.tags, ["props"]);
    }

    #[test]
    fn changing_the_tags_is_an_undo_step() {
        let mut material = MaterialEditor::default();
        material.set_tags(vec!["props".into()]);
        material.checkpoint_when_idle(true);
        assert!(material.dirty());
        material.undo();
        assert!(material.tags().is_empty());
        assert!(!material.dirty());
        material.redo();
        assert_eq!(material.tags(), ["props"]);
    }
}
