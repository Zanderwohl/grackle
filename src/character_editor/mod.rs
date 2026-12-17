//! The character editor: one class's body under sliders for its build, posed by any clip and
//! holding any weapon, seen through a lit View and a black Silhouette that orbit together. Nothing
//! is saved yet.
//!
//! The game's animation clock and gait run only in a round, so [`pose_the_body`] and
//! [`walk_in_place`] drive this body themselves, before the game's pose chain.

mod bodies;
mod studies;
mod eyes;
mod heads;
mod lineup;
pub(crate) use lineup::cast;
pub mod bones;
pub mod constraints;
pub mod model;
pub mod drop;
pub mod rig_tab;
pub mod save;
pub mod ui;

use bevy::camera::visibility::RenderLayers;
use bevy::camera::{ClearColorConfig, RenderTarget};
use bevy::core_pipeline::tonemapping::{DebandDither, Tonemapping};
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::transform::TransformSystems;

use crate::anim::body::BodyClips;
use crate::common::app_mode::AppMode;
use crate::common::class::{Class, ClassBuilds, Stance, TALLEST_CLASS_HEIGHT};
use crate::common::hitbox::{hitboxes, Box3};
use crate::common::render_layers;
use crate::common::skeleton::clip::Clip;
use crate::common::skeleton::play::{ClipStack, Layer, Playing};
use crate::common::skeleton::gait::{direction_of, Gait};
use crate::common::skeleton::ik::{leg_length, stepping};
use crate::common::skeleton::rig::{Build, Pose, Skeleton, HUMANOID};
use crate::common::skeleton::rig_file::RigFile;
use crate::common::skeleton::state::{AnimationPhase, AnimationState, ForcedAnimation};
use crate::common::skeleton::{PoseInputs, SkeletonAnimator};
use crate::common::taunt::TauntSpec;
use crate::common::weapon::{Equipped, WeaponId};
use crate::editor::multicam::Multicam;

/// Where the body's feet stand: far from any map, as the class picker's portraits are.
const STUDIO: Vec3 = Vec3::new(0.0, -6000.0, 0.0);
/// Both cameras' vertical field of view, radians.
const FOV: f32 = 0.6;
const VIEW_BACKGROUND: Color = Color::srgb(0.17, 0.17, 0.19);
const AMBIENT: f32 = 400.0;
/// Wide enough to show under a body a shove has thrown; the floor it falls onto is 20 m across.
const FLOOR_RADIUS: f32 = 6.0;
const FLOOR_THICKNESS: f32 = 0.02;
/// Dark, so the translucent constraint regions read against it.
const FLOOR_COLOR: Color = Color::hsl(0.0, 0.0, 0.10);
/// Directions from the body toward each light, in the camera's starting frame, and lux.
const LIGHTS: [(Vec3, f32); 3] = [
    (Vec3::new(-0.6, 0.8, -0.7), 9000.0),
    (Vec3::new(0.8, 0.3, -0.5), 3000.0),
    (Vec3::new(0.2, 0.6, 1.0), 5000.0),
];

const SOLO_LABEL_COLOR: Color = Color::srgb(0.55, 0.78, 1.0);

const CONTROLLER_COLOR: Color = Color::srgb(1.0, 0.85, 0.2);
/// The game's own hitbox colors (`game::hitbox::draw_hitboxes`).
const BODY_BOX_COLOR: Color = Color::srgb(0.55, 0.16, 0.16);
const HEAD_BOX_COLOR: Color = Color::srgb(1.0, 0.25, 0.25);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Layout {
    #[default]
    Both,
    View,
    Silhouette,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    View,
    Silhouette,
}

impl Pane {
    pub const BOTH: [Pane; 2] = [Pane::View, Pane::Silhouette];

    fn index(self) -> usize {
        match self {
            Pane::View => 0,
            Pane::Silhouette => 1,
        }
    }
}

impl Layout {
    /// A label shows its view alone, or both again if it was already alone.
    pub fn clicked(self, pane: Pane) -> Layout {
        match self {
            Layout::Both => match pane {
                Pane::View => Layout::View,
                Pane::Silhouette => Layout::Silhouette,
            },
            Layout::View | Layout::Silhouette => Layout::Both,
        }
    }

    pub fn shows(self, pane: Pane) -> bool {
        matches!((self, pane), (Layout::Both, _) | (Layout::View, Pane::View) | (Layout::Silhouette, Pane::Silhouette))
    }
}

/// Which joint constraints the View draws. Showing all of them draws the skeleton too, and
/// `Only` hides the body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConstraintView {
    #[default]
    Selected,
    All,
    Only,
}

impl ConstraintView {
    pub const ALL: [ConstraintView; 3] = [ConstraintView::Selected, ConstraintView::All, ConstraintView::Only];

    pub fn name_key(self) -> &'static str {
        match self {
            ConstraintView::Selected => "character_editor.constraints.views.selected",
            ConstraintView::All => "character_editor.constraints.views.all",
            ConstraintView::Only => "character_editor.constraints.views.only",
        }
    }

    pub fn shows_all(self) -> bool {
        self != ConstraintView::Selected
    }
}

/// A match's ground speeds, for the states that step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GaitSpeed {
    Crouch,
    Walk,
    #[default]
    Run,
}

impl GaitSpeed {
    pub const ALL: [GaitSpeed; 3] = [GaitSpeed::Crouch, GaitSpeed::Walk, GaitSpeed::Run];

    /// Meters per second, so a longer leg takes longer strides at the same speed, as in a match.
    pub fn meters_per_second(self) -> f32 {
        match self {
            GaitSpeed::Crouch => crate::game::player::CROUCH_SPEED,
            GaitSpeed::Walk => crate::game::player::WALK_SPEED,
            GaitSpeed::Run => crate::game::player::SPRINT_SPEED,
        }
    }

    pub fn name_key(self) -> &'static str {
        match self {
            GaitSpeed::Crouch => "character_editor.speed.crouch",
            GaitSpeed::Walk => "character_editor.speed.walk",
            GaitSpeed::Run => "character_editor.speed.run",
        }
    }
}

/// What undo walks: the class, its build and the draft of its rig. The clip, weapon and views are
/// view state.
type Shape = (Class, Build, RigFile, Vec<Rename>);

#[derive(Debug, Clone, PartialEq)]
pub struct Rename {
    pub rig: String,
    pub from: String,
    pub to: String,
}

/// A rig file as last read from or written to disk, which a save is checked against.
#[derive(Debug, Clone, PartialEq)]
pub struct RigOnDisk {
    pub name: String,
    pub pack: std::path::PathBuf,
    pub rig: RigFile,
}

/// Asked of [`answer_file_requests`], which has the class table and the packs.
#[derive(Debug, Clone, PartialEq)]
pub enum FileRequest {
    Save,
    SaveRigAs(String),
    /// A copy of the class under this key, in the user pack.
    NewClass(String),
    Revert,
}

const UNDO_DEPTH: usize = 256;

#[derive(Resource, Debug)]
pub struct CharacterEditor {
    pub class: Class,
    pub build: Build,
    /// The rig `build` names, as edited. The class table holds it as saved.
    pub rig: RigFile,
    rig_on_disk: Option<RigOnDisk>,
    pub request: Option<FileRequest>,
    /// The draft rig and its name as last checked, and the problem found.
    checked: Option<(RigFile, String, Option<String>)>,
    /// Why the last save or save-as failed.
    pub save_error: Option<String>,
    /// A name [`BodyClips`] answers; `None` is A-Pose.
    pub clip: Option<String>,
    /// With no clip: the rig's natural body posture rather than its rest.
    pub natural: bool,
    pub weapon: Option<WeaponId>,
    pub speed: GaitSpeed,
    pub show_controller: bool,
    pub show_hitboxes: bool,
    /// The bone whose joint's constraint is drawn bright.
    pub joint: Option<String>,
    pub constraint_view: ConstraintView,
    pub show_bones: bool,
    /// Whether the body is wanted dropped as a ragdoll; any edit stands it back up.
    pub dropping: bool,
    pub shove: drop::Shove,
    pub layout: Layout,
    /// Set by the panels each frame the Model tab is drawn.
    pub editing_parts: bool,
    /// Likewise for the Rig tab, which the bone handle needs.
    pub editing_rig: bool,
    /// The prop body picked in the Model tab or the View, which a click on a bone binds.
    pub part: Option<crate::prop::feature::BodyRef>,
    pub click: Option<model::ViewClick>,
    pub pointer: bones::ViewPointer,
    pub handle_hovered: bool,
    /// Every bone renamed, in order, which undo walks with the rig.
    renames: Vec<Rename>,
    /// `renames` as of the last save, so renamed clips count as unsaved.
    renames_saved: Vec<Rename>,
    /// Renames [`carry_renames_into_clips`] has yet to make, an undone rename's reverse included.
    pub clip_renames: Vec<Rename>,
    /// The clips the body plays and those keying bones the draft rig lacks, kept by
    /// [`note_the_clips`].
    pub notes: ClipNotes,
    /// Whether `build` has been taken from the class table, which waits for the mode to open.
    loaded: bool,
    undo: Vec<Shape>,
    redo: Vec<Shape>,
    /// The shape as of the last undo step, which an edit is measured from.
    checkpoint: Shape,
}

impl Default for CharacterEditor {
    fn default() -> Self {
        Self {
            class: Class::Mercenary,
            build: Build::default(),
            rig: crate::common::skeleton::rig::humanoid_file().clone(),
            rig_on_disk: None,
            request: None,
            checked: None,
            save_error: None,
            clip: None,
            natural: false,
            weapon: None,
            speed: GaitSpeed::default(),
            show_controller: false,
            show_hitboxes: false,
            joint: None,
            constraint_view: ConstraintView::default(),
            show_bones: false,
            dropping: false,
            shove: drop::Shove::default(),
            layout: Layout::default(),
            editing_parts: false,
            editing_rig: false,
            part: None,
            click: None,
            pointer: bones::ViewPointer::default(),
            handle_hovered: false,
            renames: Vec::new(),
            renames_saved: Vec::new(),
            clip_renames: Vec::new(),
            notes: ClipNotes::default(),
            loaded: false,
            undo: Vec::new(),
            redo: Vec::new(),
            checkpoint: (Class::Mercenary, Build::default(), crate::common::skeleton::rig::humanoid_file().clone(), Vec::new()),
        }
    }
}

impl CharacterEditor {
    /// Throws away slider changes.
    pub fn choose_class(&mut self, class: Class, builds: &ClassBuilds) {
        let build = builds.of(class);
        // Another rig's clips are named apart, so a clip chosen for the last rig may mean nothing.
        if build.kind() != self.build.kind() {
            self.clip = None;
            self.joint = None;
            self.rig = saved_rig(&build, builds);
        }
        self.class = class;
        self.build = build;
    }

    fn shape(&self) -> Shape {
        (self.class, self.build.clone(), self.rig.clone(), self.renames.clone())
    }

    /// The rig's clips follow once [`carry_renames_into_clips`] runs.
    pub fn rename_bone(&mut self, from: &str, to: &str) -> Result<(), String> {
        bones::rename(&mut self.rig, &mut self.build, from, to)?;
        let rename = Rename { rig: self.build.kind().to_owned(), from: from.to_owned(), to: to.to_owned() };
        self.renames.push(rename.clone());
        self.clip_renames.push(rename);
        if self.joint.as_deref() == Some(from) {
            self.joint = Some(to.to_owned());
        }
        Ok(())
    }

    /// The bones of the draft rig's that a rename took away, which its borrowed clips may still key.
    fn renamed_away(&self) -> Vec<&str> {
        let mut gone: Vec<&str> = self
            .renames
            .iter()
            .filter(|rename| rename.rig == self.build.kind() && !self.rig.bones.iter().any(|bone| bone.name == rename.from))
            .map(|rename| rename.from.as_str())
            .collect();
        gone.sort_unstable();
        gone.dedup();
        gone
    }

    /// The clip renames that take the clips from `was` to `now`: the renames past where they part,
    /// undone last first, then the new ones made.
    fn renames_between(was: &[Rename], now: &[Rename]) -> Vec<Rename> {
        let shared = was.iter().zip(now).take_while(|(a, b)| a == b).count();
        let undone = was[shared..].iter().rev().map(|rename| Rename { from: rename.to.clone(), to: rename.from.clone(), ..rename.clone() });
        undone.chain(now[shared..].iter().cloned()).collect()
    }

    /// Built from the draft rig, or from the class table's while the draft does not build.
    pub fn skeleton(&self, builds: &ClassBuilds) -> Skeleton {
        crate::common::skeleton::rig_file::build_rig(&self.rig, &self.build).unwrap_or_else(|_| builds.skeleton(&self.build))
    }

    /// Why the draft rig will not build, checked again only when it changes.
    pub fn rig_problem(&mut self) -> Option<String> {
        let fresh = self.checked.as_ref().is_some_and(|(rig, name, _)| *rig == self.rig && *name == self.build.rig);
        if !fresh {
            let problem = self.rig.check(&self.build.rig).err();
            self.checked = Some((self.rig.clone(), self.build.rig.clone(), problem));
        }
        self.checked.as_ref().and_then(|(_, _, problem)| problem.clone())
    }

    /// The rig file Save writes, once it has been read.
    pub fn clip_rigs(&self) -> crate::common::skeleton::rig::ClipRigs<'_> {
        crate::common::skeleton::rig::ClipRigs { own: self.build.kind(), from: self.rig.clips_from.as_deref() }
    }

    pub fn rig_file(&self) -> Option<std::path::PathBuf> {
        let disk = self.rig_on_disk.as_ref().filter(|disk| disk.name == self.build.rig)?;
        Some(save::rig_path(&disk.pack, &disk.name))
    }

    /// Whether the build or the rig differs from what is on disk, as the class table holds it.
    pub fn unsaved(&self, builds: &ClassBuilds) -> bool {
        let build = builds.builds.get(&Class::key(self.class)) != Some(&self.build);
        let rig = self.rig_on_disk.as_ref().is_some_and(|disk| disk.name == self.build.rig && disk.rig != self.rig)
            || self.renames != self.renames_saved;
        build || rig
    }

    /// One step per drag or typed number, taken once the pointer and keyboard are free.
    pub fn checkpoint_when_idle(&mut self, idle: bool) {
        if !idle {
            return;
        }
        let now = self.shape();
        if now == self.checkpoint {
            return;
        }
        let before = std::mem::replace(&mut self.checkpoint, now);
        self.undo.push(before);
        if self.undo.len() > UNDO_DEPTH {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty() || self.shape() != self.checkpoint
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) {
        // An edit not yet checkpointed is the step being undone.
        self.checkpoint_when_idle(true);
        if let Some(previous) = self.undo.pop() {
            let was = self.restore(previous);
            self.redo.push(was);
        }
    }

    pub fn redo(&mut self) {
        if let Some(next) = self.redo.pop() {
            let was = self.restore(next);
            self.undo.push(was);
        }
    }

    fn restore(&mut self, (class, build, rig, renames): Shape) -> Shape {
        if build.kind() != self.build.kind() {
            self.clip = None;
            self.joint = None;
        }
        let was = self.shape();
        let carried = Self::renames_between(&self.renames, &renames);
        self.clip_renames.extend(carried);
        self.renames = renames;
        self.class = class;
        self.build = build;
        self.rig = rig;
        self.checkpoint = self.shape();
        was
    }

    /// The class table's build, with no history before it.
    fn start_from(&mut self, class: Class, builds: &ClassBuilds) {
        self.choose_class(class, builds);
        self.rig = saved_rig(&self.build, builds);
        self.checkpoint = self.shape();
        self.undo.clear();
        self.redo.clear();
    }
}

/// The rig `build` names as the class table holds it, or the compiled-in humanoid.
fn saved_rig(build: &Build, builds: &ClassBuilds) -> RigFile {
    builds.rigs.get(&build.rig).cloned().unwrap_or_else(|| crate::common::skeleton::rig::humanoid_file().clone())
}

/// A name for a new rig file, or why it cannot be one: taken in a pack, or not lowercase letters,
/// digits and underscores, which a rig file's name has to be to be a path in every pack.
pub fn rig_name_problem(name: &str, assets: &crate::common::assets::Assets) -> Option<String> {
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') {
        return Some(crate::get!("character_editor.save_rig_as.invalid"));
    }
    let taken = assets.packs().iter().any(|pack| save::rig_path(pack, name).exists());
    taken.then(|| crate::get!("character_editor.save_rig_as.taken", "name", name))
}

/// A key for a new class, or why it cannot be one: taken, or not lowercase letters, digits and
/// underscores.
pub fn class_name_problem(name: &str, assets: &crate::common::assets::Assets) -> Option<String> {
    if !Class::is_key(name) {
        return Some(crate::get!("character_editor.save_rig_as.invalid"));
    }
    // A pack file may name a key no loader has declared, as a build with no loadout does.
    let taken = Class::named(name).is_some() || save::class_in_packs(&assets.packs(), name);
    taken.then(|| crate::get!("character_editor.new_class.taken", "name", name))
}

/// Reads the rig the build names from disk once it names another.
fn know_the_rig_on_disk(mut editor: ResMut<CharacterEditor>, assets: Res<crate::common::assets::Assets>) {
    if editor.rig_on_disk.as_ref().is_some_and(|disk| disk.name == editor.build.rig) {
        return;
    }
    let name = editor.build.rig.clone();
    editor.rig_on_disk = match crate::common::class_file::find_rig(&assets, &assets.match_packs(), &name) {
        Ok((rig, pack)) => Some(RigOnDisk { name, pack, rig }),
        Err(why) => {
            warn!("The character editor could not read the {name} rig: {why}");
            None
        }
    };
}

/// Kept by [`note_the_clips`], so the panels list them without walking every clip each frame.
#[derive(Debug, Default)]
pub struct ClipNotes {
    /// What they were worked out from: the clips' generation, the rig and the rig it borrows from,
    /// its bones, and the renames.
    from: Option<(u64, String, Option<String>, Vec<String>, Vec<Rename>)>,
    /// The rig's own clips, then the borrowed ones it has no clip of its own for.
    pub played: Vec<String>,
    /// Each clip of the rig's own keying bones it lacks, by its shown name.
    pub missing: Vec<(String, Vec<&'static str>)>,
    /// Each borrowed clip keying bones a rename took away.
    pub borrowed_missing: Vec<(String, Vec<&'static str>)>,
}

fn note_the_clips(mut editor: ResMut<CharacterEditor>, clips: Res<BodyClips>) {
    let editor = editor.bypass_change_detection();
    let rigs = editor.clip_rigs();
    let fresh = editor.notes.from.as_ref().is_some_and(|(generation, own, from, bones, renames)| {
        *generation == clips.generation()
            && own == rigs.own
            && from.as_deref() == rigs.from
            && bones.iter().eq(editor.rig.bones.iter().map(|bone| &bone.name))
            && *renames == editor.renames
    });
    if fresh {
        return;
    }
    let clip = |name: &str| clips.get(name).or_else(|| clips.get(&crate::anim::body::variant_name(name, 0)));
    let names = clips.names();
    let own = clips_for_rig(&names, rigs.own);
    let played_clips = own.iter().filter_map(|name| Some((shown_name(name), clip(name)?)));
    let missing = bones::clips_missing_bones(&editor.rig, played_clips).into_iter().map(|(name, bones)| (name.to_owned(), bones)).collect();
    let played = clips_played_by(&names, rigs);
    // A borrowed clip may name bones this rig never had, so only the ones a rename took are listed.
    let gone = editor.renamed_away();
    let borrowed_missing = match gone.is_empty() {
        true => Vec::new(),
        false => played
            .iter()
            .filter(|name| !own.contains(name))
            .filter_map(|name| {
                let missing: Vec<&'static str> = bones::bones_in(clip(name)?).into_iter().filter(|bone| gone.contains(bone)).collect();
                (!missing.is_empty()).then(|| (shown_name(name).to_owned(), missing))
            })
            .collect(),
    };
    let from = (
        clips.generation(),
        rigs.own.to_owned(),
        rigs.from.map(str::to_owned),
        editor.rig.bones.iter().map(|bone| bone.name.clone()).collect(),
        editor.renames.clone(),
    );
    editor.notes = ClipNotes { from: Some(from), played, missing, borrowed_missing };
}

fn carry_renames_into_clips(mut editor: ResMut<CharacterEditor>, mut clips: ResMut<BodyClips>) {
    if editor.clip_renames.is_empty() {
        return;
    }
    for rename in std::mem::take(&mut editor.clip_renames) {
        let count = bones::rename_in_clips(&mut clips, &rename.rig, &rename.from, &rename.to);
        info!("Renamed bone {} to {} in {count} of the {} rig's clips", rename.from, rename.to, rename.rig);
    }
}

fn answer_file_requests(
    mut editor: ResMut<CharacterEditor>,
    mut clips: ResMut<BodyClips>,
    mut builds: ResMut<ClassBuilds>,
    assets: Res<crate::common::assets::Assets>,
    mut changed: MessageWriter<crate::common::assets::PacksChanged>,
) {
    let Some(request) = editor.request.take() else { return };
    let outcome = match request {
        FileRequest::Save => save_the_character(&mut editor, &mut builds, &assets).and_then(|()| save_renamed_clips(&mut editor, &mut clips)),
        FileRequest::SaveRigAs(name) => save_the_rig_as(&mut editor, &assets, &name),
        FileRequest::NewClass(name) => copy_the_class(&mut editor, &mut builds, &assets, &name).map(|()| {
            // The catalog and the modes read the new class's loadout and places again.
            let only = vec![crate::common::class_file::body_path(&name), "loadouts.toml".into(), "modes.toml".into()];
            changed.write(crate::common::assets::PacksChanged { only: Some(only) });
        }),
        FileRequest::Revert => {
            // One undo step, since the checkpoint sees the change.
            editor.build = builds.of(editor.class);
            editor.rig = saved_rig(&editor.build, &builds);
            let saved = editor.renames_saved.clone();
            let carried = CharacterEditor::renames_between(&editor.renames, &saved);
            editor.clip_renames.extend(carried);
            editor.renames = saved;
            Ok(())
        }
    };
    match outcome {
        Ok(()) => editor.save_error = None,
        Err(why) => {
            error!("The character editor could not save: {why}");
            editor.save_error = Some(why);
        }
    }
}

/// The rig in place in its pack, and the build where it came from; a build naming a rig only the
/// user pack has goes to the user pack, so the default pack never names a file it lacks.
fn save_the_character(editor: &mut CharacterEditor, builds: &mut ClassBuilds, assets: &crate::common::assets::Assets) -> Result<(), String> {
    let key = Class::key(editor.class);
    let disk = editor.rig_on_disk.clone().filter(|disk| disk.name == editor.build.rig).ok_or_else(|| format!("the {} rig's file has not been read", editor.build.rig))?;
    let build_changed = builds.builds.get(&key) != Some(&editor.build);
    if build_changed {
        let height = editor.skeleton(builds).height();
        if height > TALLEST_CLASS_HEIGHT + 1.0e-4 {
            return Err(crate::get!(
                "character_editor.save.too_tall",
                "height",
                format!("{:.1}", height * 100.0),
                "limit",
                format!("{:.0}", TALLEST_CLASS_HEIGHT * 100.0)
            ));
        }
    }
    if disk.rig != editor.rig {
        editor.rig.check(&disk.name)?;
        save::save_rig(&disk.pack, &disk.name, &editor.rig, &disk.rig)?;
    }
    if build_changed {
        let user = std::path::PathBuf::from(crate::common::assets::USER_PACK);
        let pack = match disk.pack == user {
            true => user.clone(),
            false => builds.build_packs.get(&key).cloned().unwrap_or(user),
        };
        let expected = builds.builds.get(&key).filter(|_| builds.build_packs.get(&key) == Some(&pack));
        save::save_build(&pack, &key, &editor.build, expected)?;
    }
    // Another class built on this rig names its bones in its parts too.
    let renamed: Vec<Rename> =
        CharacterEditor::renames_between(&editor.renames_saved, &editor.renames).into_iter().filter(|rename| rename.rig == disk.name).collect();
    for (other, build) in builds.builds.iter().filter(|(other, build)| **other != key && build.rig == disk.name) {
        let mut moved = build.clone();
        for rename in &renamed {
            moved.parts.iter_mut().filter(|part| part.bone == rename.from).for_each(|part| part.bone = rename.to.clone());
        }
        if moved != *build {
            let pack = builds.build_packs.get(other).cloned().unwrap_or_else(|| std::path::PathBuf::from(crate::common::assets::USER_PACK));
            let expected = builds.build_packs.contains_key(other).then_some(build);
            save::save_build(&pack, other, &moved, expected)?;
        }
    }
    info!("Saved the {key} build and the {} rig", disk.name);
    *builds = crate::common::class_file::load_builds(assets, &assets.match_packs());
    editor.rig_on_disk = Some(RigOnDisk { rig: editor.rig.clone(), ..disk });
    Ok(())
}

/// Writes every unsaved body clip, since they are one document with the animation editor's.
fn save_renamed_clips(editor: &mut CharacterEditor, clips: &mut BodyClips) -> Result<(), String> {
    if editor.renames == editor.renames_saved {
        return Ok(());
    }
    let pack = editor.rig_on_disk.as_ref().map(|disk| disk.pack.clone()).unwrap_or_else(BodyClips::default_pack);
    let count = clips.save(&pack)?;
    info!("Saved {count} body animation file(s) to {} for the renamed bones", pack.display());
    editor.renames_saved = editor.renames.clone();
    Ok(())
}

/// The class being edited copied as `name` into the user pack, which the editor then edits.
fn copy_the_class(editor: &mut CharacterEditor, builds: &mut ClassBuilds, assets: &crate::common::assets::Assets, name: &str) -> Result<(), String> {
    if let Some(problem) = class_name_problem(name, assets) {
        return Err(problem);
    }
    let user = std::path::PathBuf::from(crate::common::assets::USER_PACK);
    let packs = assets.match_packs();
    save::copy_class(&packs, &user, editor.class.as_str(), name, &editor.build)?;
    let class = Class::declare(name).ok_or_else(|| format!("`{name}` cannot name a class"))?;
    info!("Copied the {} class as {name} in {}", editor.class.as_str(), user.display());
    *builds = crate::common::class_file::load_builds(assets, &packs);
    editor.class = class;
    Ok(())
}

/// A copy of the draft rig under `name` in the user pack, which the build then names.
fn save_the_rig_as(editor: &mut CharacterEditor, assets: &crate::common::assets::Assets, name: &str) -> Result<(), String> {
    if let Some(problem) = rig_name_problem(name, assets) {
        return Err(problem);
    }
    let disk = editor.rig_on_disk.clone().ok_or("the rig's file has not been read")?;
    // The copy has no clips of its own yet, so it plays the original's.
    let mut copy = editor.rig.clone();
    if copy.clips_from.is_none() {
        copy.clips_from = Some(disk.name.clone());
    }
    copy.check(name)?;
    let user = std::path::PathBuf::from(crate::common::assets::USER_PACK);
    save::save_rig_as_new(&user, name, &copy, &save::rig_path(&disk.pack, &disk.name))?;
    editor.rig = copy;
    info!("Saved the {} rig as {name} in {}", disk.name, user.display());
    editor.build.rig = name.to_owned();
    editor.rig_on_disk = Some(RigOnDisk { name: name.to_owned(), pack: user, rig: editor.rig.clone() });
    Ok(())
}

/// One orbit for both cameras, so they stay in step.
#[derive(Resource, Debug, Clone, Copy, PartialEq)]
pub struct Orbit {
    /// Radians about the vertical; at `PI` the camera is in front of a body facing `-Z`.
    pub yaw: f32,
    /// Radians above level.
    pub pitch: f32,
    /// Meters from the pivot.
    pub distance: f32,
    /// Meters, added to the pivot at the middle of the body.
    pub pan: Vec3,
}

impl Default for Orbit {
    fn default() -> Self {
        Self { yaw: std::f32::consts::PI - 0.5, pitch: 0.12, distance: 4.5, pan: Vec3::ZERO }
    }
}

const PITCH_LIMIT: f32 = 1.5;
const NEAREST: f32 = 0.4;
const FARTHEST: f32 = 40.0;

impl Orbit {
    pub fn turn(&mut self, by: Vec2) {
        self.yaw -= by.x;
        self.pitch = (self.pitch + by.y).clamp(-PITCH_LIMIT, PITCH_LIMIT);
    }

    /// Multiplicative, so a notch is the same share of the distance near or far.
    pub fn zoom(&mut self, notches: f32) {
        self.distance = (self.distance * (-notches * 0.1).exp()).clamp(NEAREST, FARTHEST);
    }

    fn rotation(&self) -> Quat {
        Quat::from_euler(EulerRot::YXZ, self.yaw, -self.pitch, 0.0)
    }

    /// `by` in meters across and up the screen.
    pub fn slide(&mut self, by: Vec2) {
        let rotation = self.rotation();
        self.pan += rotation * Vec3::X * by.x + rotation * Vec3::Y * by.y;
    }

    pub fn transform(&self, pivot: Vec3) -> Transform {
        let rotation = self.rotation();
        let target = pivot + self.pan;
        Transform::from_translation(target + rotation * Vec3::Z * self.distance).with_rotation(rotation)
    }
}

/// The middle's rects, in egui points, written by the panels each frame.
#[derive(Resource, Debug, Default)]
pub struct ViewRects {
    pub rects: [Option<bevy_egui::egui::Rect>; 2],
    pub pixels_per_point: f32,
    /// Each view's label as laid out, in egui points, so the panels can make it clickable.
    pub labels: [Vec2; 2],
}

#[derive(Component)]
struct ViewLabel(Pane);

#[derive(Component)]
pub struct CharacterBody;

#[derive(Component)]
struct CharacterCamera(Pane);

/// The View's own camera, under the constraint cameras stacked over it.
#[derive(Component)]
pub struct ViewCamera;

#[derive(Default, Reflect, GizmoConfigGroup)]
pub struct CharacterGizmos;

#[derive(Resource, Default)]
pub struct Studio {
    entities: Vec<Entity>,
    body: Option<Entity>,
    /// By [`Pane::index`].
    pub images: [Option<Handle<Image>>; 2],
    /// The clip on the body, and the [`BodyClips`] generation it was copied at.
    clip: Option<(String, u64, Handle<Clip>)>,
    /// Images whose cameras are being despawned, freed a frame later.
    retired: Vec<Handle<Image>>,
    /// The draft rig the body was last built from.
    built_from: Option<RigFile>,
    /// What a dropped body falls onto.
    floor: Option<crate::game::collision::CollisionWorld>,
    dropped: Option<drop::Dropped>,
}

impl Studio {
    pub fn drop_report(&self) -> Option<drop::Report> {
        self.dropped.as_ref().map(|dropped| dropped.report)
    }

    fn dropped_middle(&self) -> Option<Vec3> {
        self.dropped.as_ref().and_then(drop::Dropped::middle)
    }
}

/// Another rig's clips are filed under `{kind}/`, the humanoid's under no folder. A blended state
/// is one entry, since the animator plays its variants together.
pub fn clips_for_rig(names: &[String], kind: &str) -> Vec<String> {
    let mut listed: Vec<String> = Vec::new();
    for name in names {
        let (state, _) = crate::anim::body::address(name);
        let ours = match state.split_once('/') {
            Some((rig, _)) => rig == kind,
            None => kind == HUMANOID,
        };
        if ours && listed.last().is_none_or(|last| last != state) {
            listed.push(state.to_owned());
        }
    }
    listed
}

/// The rig's own clips, then the borrowed ones it has no clip of its own for.
pub fn clips_played_by(names: &[String], rigs: crate::common::skeleton::rig::ClipRigs) -> Vec<String> {
    let mut listed = clips_for_rig(names, rigs.own);
    if let Some(from) = rigs.from {
        let borrowed: Vec<String> =
            clips_for_rig(names, from).into_iter().filter(|name| !listed.iter().any(|own| shown_name(own) == shown_name(name))).collect();
        listed.extend(borrowed);
    }
    listed
}

/// A clip's name as listed, without its rig's folder.
pub fn shown_name(name: &str) -> &str {
    name.split_once('/').map_or(name, |(_, stem)| stem)
}

/// The taunt whose clip `name` is, on the rig whose folder it is filed in.
fn taunt_playing<'a>(taunts: &'a [(String, TauntSpec)], name: &str) -> Option<&'a TauntSpec> {
    let (state, _) = crate::anim::body::address(name);
    let stem = shown_name(state);
    let kind = state.split_once('/').map_or(HUMANOID, |(rig, _)| rig);
    taunts.iter().map(|(_, spec)| spec).find(|spec| match kind {
        HUMANOID => spec.clip == stem,
        rig => spec.rigs.get(rig).is_some_and(|clip| clip == stem),
    })
}

fn open_the_studio(
    mut commands: Commands,
    mut editor: ResMut<CharacterEditor>,
    mut studio: ResMut<Studio>,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut clips: ResMut<BodyClips>,
    assets: Res<crate::common::assets::Assets>,
    builds: Res<ClassBuilds>,
    mut cameras: Query<&mut Camera, With<Multicam>>,
) {
    // The panels cover the window; the next mode that shows the viewports switches them back on.
    for mut camera in &mut cameras {
        camera.is_active = false;
    }
    clips.ensure_loaded(&assets);
    if !editor.loaded {
        let class = editor.class;
        editor.start_from(class, &builds);
        editor.loaded = true;
    }

    let layer = RenderLayers::layer(render_layers::CHARACTER);
    let lit = RenderLayers::from_layers(&[render_layers::CHARACTER, render_layers::CHARACTER_VIEW, render_layers::LINEUP]);
    let facing = Orbit::default().rotation();
    for (toward, lux) in LIGHTS {
        let light = commands
            .spawn((
                DirectionalLight { illuminance: lux, shadow_maps_enabled: false, ..default() },
                Transform::default().looking_to(-(facing * toward), Vec3::Y),
                lit.clone(),
                Name::new("Character editor light"),
            ))
            .id();
        studio.entities.push(light);
    }

    for pane in Pane::BOTH {
        let image = images.add(Image::new_target_texture(64, 64, TextureFormat::Rgba8UnormSrgb, None));
        let (layers, clear, tonemapping, dither) = match pane {
            Pane::View => (
                RenderLayers::from_layers(&[render_layers::CHARACTER, render_layers::CHARACTER_VIEW]),
                VIEW_BACKGROUND,
                Tonemapping::default(),
                DebandDither::Enabled,
            ),
            // Cleared to nothing: the panel paints the background and draws the body black by
            // its alpha alone, so no material or light can show through.
            Pane::Silhouette => (layer.clone(), Color::NONE, Tonemapping::None, DebandDither::Disabled),
        };
        let mut camera = commands.spawn((
                CharacterCamera(pane),
                Camera3d::default(),
                Camera { order: -40 - pane.index() as isize, clear_color: ClearColorConfig::Custom(clear), ..default() },
                RenderTarget::Image(image.clone().into()),
                Projection::Perspective(PerspectiveProjection { fov: FOV, near: 0.05, ..default() }),
                AmbientLight { brightness: AMBIENT, ..default() },
                tonemapping,
                dither,
                Transform::default(),
                layers,
                Name::new(format!("Character editor camera: {pane:?}")),
            ));
        if pane == Pane::View {
            camera.insert(ViewCamera);
        }
        let camera = camera.id();
        studio.entities.push(camera);
        // On the top camera of the view's stack, so nothing is drawn over it.
        let mut labeled = camera;
        if pane == Pane::View {
            let over = constraints::spawn_the_cameras(&mut commands, &image);
            labeled = over.last().copied().unwrap_or(camera);
            studio.entities.extend(over);
        }
        let name = match pane {
            Pane::View => crate::get!("character_editor.views.view"),
            Pane::Silhouette => crate::get!("character_editor.views.silhouette"),
        };
        let inset = Val::Px(crate::editor::multicam::LABEL_INSET);
        let label = commands
            .spawn((UiTargetCamera(labeled), Node { width: Val::Percent(100.0), height: Val::Percent(100.0), ..default() }))
            .with_children(|parent| {
                parent.spawn((
                    ViewLabel(pane),
                    Node { position_type: PositionType::Absolute, top: inset, left: inset, ..default() },
                    Text::new(name),
                ));
            })
            .id();
        studio.entities.push(label);
        studio.images[pane.index()] = Some(image);
    }

    // In the View only, so the Silhouette shows the body alone. The foot IK does not read it.
    let floor = commands
        .spawn((
            Mesh3d(meshes.add(Cylinder::new(FLOOR_RADIUS, FLOOR_THICKNESS))),
            MeshMaterial3d(materials.add(StandardMaterial { base_color: FLOOR_COLOR, perceptual_roughness: 0.95, ..default() })),
            Transform::from_translation(STUDIO - Vec3::Y * FLOOR_THICKNESS * 0.5),
            RenderLayers::layer(render_layers::CHARACTER_VIEW),
            Name::new("Character editor floor"),
        ))
        .id();
    studio.entities.push(floor);

    let body = commands
        .spawn((
            CharacterBody,
            editor.class,
            editor.skeleton(&builds),
            Pose::rest(),
            ClipStack::default(),
            Gait::default(),
            AnimationPhase::default(),
            equipped(editor.weapon),
            Transform::from_translation(STUDIO),
            Visibility::default(),
            layer,
            Name::new("Character editor body"),
        ))
        .id();
    studio.entities.push(body);
    studio.body = Some(body);
    studio.built_from = Some(editor.rig.clone());
    studio.floor = Some(drop::floor(STUDIO));
    editor.dropping = false;
}

fn equipped(weapon: Option<WeaponId>) -> Equipped {
    weapon.map_or_else(Equipped::default, |weapon| Equipped::carrying([weapon]))
}

fn close_the_studio(
    mut commands: Commands,
    mut studio: ResMut<Studio>,
    mut clip_assets: ResMut<Assets<Clip>>,
    mut cache: Option<ResMut<crate::game::body_mesh::BodyMeshCache>>,
    editor: Res<CharacterEditor>,
    builds: Res<ClassBuilds>,
) {
    for entity in studio.entities.drain(..) {
        commands.entity(entity).despawn();
    }
    studio.body = None;
    studio.built_from = None;
    studio.dropped = None;
    // Freed a frame later, once the cameras drawing into them are despawned.
    let retiring: Vec<Handle<Image>> = studio.images.iter_mut().filter_map(Option::take).collect();
    studio.retired.extend(retiring);
    if let Some((_, _, clip)) = studio.clip.take() {
        clip_assets.remove(&clip);
    }
    if let Some(cache) = cache.as_deref_mut() {
        forget_unless_a_class(cache, &editor.build, &builds);
    }
}

/// Ungated, since it runs in whichever mode comes next.
fn free_retired_images(mut studio: ResMut<Studio>, mut images: ResMut<Assets<Image>>, mut waited: Local<bool>) {
    if studio.retired.is_empty() {
        *waited = false;
        return;
    }
    // The frame `close_the_studio` ran in still had its cameras.
    if !std::mem::replace(&mut *waited, true) {
        return;
    }
    for image in studio.retired.drain(..) {
        images.remove(&image);
    }
    *waited = false;
}

/// A class's build is shared with every body of that class, so it stays cached.
fn forget_unless_a_class(cache: &mut crate::game::body_mesh::BodyMeshCache, build: &Build, builds: &ClassBuilds) {
    if !builds.builds.values().any(|of| of == build) {
        cache.forget(build);
    }
}

/// Whether two rigs differ in their constraints, which constraint a bone names, or `[ragdoll]`, and
/// nothing else: none of it shapes a part.
fn differs_only_in_limits(a: &RigFile, b: &RigFile) -> bool {
    let without = |rig: &RigFile| {
        let mut rig = rig.clone();
        rig.constraints.clear();
        rig.ragdoll = Default::default();
        for bone in &mut rig.bones {
            bone.constraint.clear();
        }
        rig
    };
    without(a) == without(b)
}

#[derive(Debug, Clone, PartialEq)]
enum Showing<'a> {
    /// The rig's rest pose, with no animator.
    Rest,
    /// Every joint at its constraint's center, with no animator.
    Natural,
    /// Played by the animator, whose legs come from the gait.
    State(AnimationState),
    /// A clip played by name over a forced idle, so the legs stand planted beneath it.
    Clip(&'a str),
}

fn showing(clip: Option<&str>, natural: bool) -> Showing<'_> {
    match clip {
        None if natural => Showing::Natural,
        None => Showing::Rest,
        Some(name) => match BodyClips::rig_and_state(name) {
            Some((_, state)) => Showing::State(state),
            None => Showing::Clip(name),
        },
    }
}

/// The layer a clip played by name goes on, as the game plays it.
fn layer_of(name: &str) -> Layer {
    match shown_name(name) {
        stem if stem.starts_with("flinch_") => Layer::Flinch,
        "humiliated" => Layer::Humiliation,
        "recoil" | "reload" => Layer::Weapon,
        _ => Layer::Locomotion,
    }
}

/// Before the game's pose chain: the build, the weapon, and what plays.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn pose_the_body(
    mut commands: Commands,
    mut editor: ResMut<CharacterEditor>,
    builds: Res<ClassBuilds>,
    clips: Res<BodyClips>,
    claims: Option<Res<crate::common::skeleton::play::LayerClaims>>,
    time: Res<Time>,
    mut studio: ResMut<Studio>,
    mut clip_assets: ResMut<Assets<Clip>>,
    mut cache: Option<ResMut<crate::game::body_mesh::BodyMeshCache>>,
    forget: Option<ResMut<crate::game::skeleton::ForgetPoses>>,
    mut bodies: Query<
        (Entity, &mut Skeleton, &mut Class, &mut Equipped, &mut ClipStack, &mut Pose, &mut Transform, Option<&ForcedAnimation>),
        With<CharacterBody>,
    >,
) {
    let Some((body, mut skeleton, mut class, mut held, mut stack, mut pose, mut transform, forced)) =
        studio.body.and_then(|body| bodies.get_mut(body).ok())
    else {
        return;
    };
    class.set_if_neq(editor.class);
    let build_changed = *skeleton.build() != editor.build;
    if build_changed || studio.built_from.as_ref() != Some(&editor.rig) {
        let only_limits = !build_changed && studio.built_from.as_ref().is_some_and(|was| differs_only_in_limits(was, &editor.rig));
        let rebuilt = editor.skeleton(&builds);
        if only_limits {
            // Limits shape no part, and a changed `Skeleton` is a body whose parts are rebuilt, on
            // every frame of a drag.
            *skeleton.bypass_change_detection() = rebuilt;
            // The IK reads the limits, and the pose cache sees no changed `Skeleton`.
            if let Some(mut forget) = forget {
                forget.set_changed();
            }
        } else {
            if let Some(cache) = cache.as_deref_mut() {
                forget_unless_a_class(cache, skeleton.build(), &builds);
            }
            commands.entity(body).insert(rebuilt);
        }
        studio.built_from = Some(editor.rig.clone());
        editor.dropping = false;
    }

    let Studio { dropped, floor, .. } = &mut *studio;
    match (editor.dropping, dropped.is_some(), floor.as_ref()) {
        (true, false, Some(floor)) => {
            *dropped = Some(drop::Dropped::start(&skeleton, &pose, &Transform::from_translation(STUDIO), floor, editor.shove));
        }
        (false, true, _) => *dropped = None,
        _ => {}
    }
    if let (Some(falling), Some(floor)) = (dropped.as_mut(), floor.as_ref()) {
        // The solver owns a corpse's pose, so nothing else may write it: no animator, clip or grip.
        if forced.is_some() {
            commands.entity(body).remove::<(SkeletonAnimator, ForcedAnimation)>();
        }
        if !stack.0.is_empty() {
            stack.0.clear();
        }
        held.set_if_neq(Equipped::default());
        falling.advance(&skeleton, floor, time.delta_secs());
        let (root, lying) = falling.pose(&skeleton);
        *pose.bypass_change_detection() = lying;
        transform.set_if_neq(root);
        return;
    }
    transform.set_if_neq(Transform::from_translation(STUDIO));

    let showing = showing(editor.clip.as_deref(), editor.natural);
    // A match hides the weapon through the taunting body's condition, which this body has none of.
    let hides_the_weapon = match showing {
        Showing::Clip(name) => taunt_playing(clips.taunts(), name)
            .is_some_and(|taunt| taunt.weapon == crate::common::taunt::TauntWeapon::Hidden),
        _ => false,
    };
    held.set_if_neq(equipped(editor.weapon.filter(|_| !hides_the_weapon)));
    let wanted_state = match showing {
        Showing::Rest | Showing::Natural => None,
        Showing::State(state) => Some(state),
        Showing::Clip(_) => Some(AnimationState::Idle),
    };
    match wanted_state {
        // With no animator nothing else rewrites the pose, so the clips and grip would compose
        // onto last frame's. `commit_poses`, at the end of the chain, says whether it changed.
        None => {
            if forced.is_some() {
                commands.entity(body).remove::<(SkeletonAnimator, ForcedAnimation)>();
            }
            let pose = pose.bypass_change_detection();
            pose.reset_to_rest();
            if showing == Showing::Natural {
                crate::common::skeleton::rig_file::RigFile::natural_pose_into(&skeleton, pose);
            }
        }
        Some(state) if forced.map(|forced| forced.0) != Some(state) => {
            commands.entity(body).insert((ForcedAnimation(state), SkeletonAnimator::default()));
        }
        Some(_) => {}
    }

    let named = match showing {
        Showing::Clip(name) => clips
            .get(name)
            .or_else(|| clips.get(&crate::anim::body::variant_name(name, 0)))
            .map(|clip| (name, clip)),
        _ => None,
    };
    let Some((name, clip)) = named else {
        if let Some((_, _, handle)) = studio.clip.take() {
            clip_assets.remove(&handle);
        }
        if !stack.0.is_empty() {
            stack.0.clear();
        }
        return;
    };
    let fresh = !matches!(&studio.clip, Some((shown, generation, _)) if shown == name && *generation == clips.generation());
    if fresh {
        let time = match &studio.clip {
            Some((shown, _, _)) if shown == name => stack.0.first().map_or(0.0, |playing| playing.time),
            _ => 0.0,
        };
        if let Some((_, _, old)) = studio.clip.take() {
            clip_assets.remove(&old);
        }
        let handle = clip_assets.add(clip.clone());
        let playing = match taunt_playing(clips.taunts(), name) {
            Some(taunt) => Playing {
                claims: skeleton.anatomy().claims(taunt.claims.iter().map(String::as_str)),
                ..Playing::new(Layer::Taunt, handle.clone(), time)
            },
            None => {
                let layer = layer_of(name);
                let claims = match (layer, claims.as_deref()) {
                    (Layer::Humiliation, Some(claims)) => claims.of(layer),
                    _ => layer.claims(),
                };
                Playing { claims, ..Playing::new(layer, handle.clone(), time) }
            }
        };
        stack.0 = vec![playing];
        studio.clip = Some((name.to_owned(), clips.generation(), handle));
    }
    if let Some(playing) = stack.0.first_mut() {
        playing.time += time.delta_secs();
        if clip.length > 0.0 {
            playing.time %= clip.length;
        }
        playing.weight = 1.0;
        playing.leaving = false;
    }
}

/// The body's phase is this mode's own time, and a state that steps moves its feet as if covering
/// ground at the chosen speed.
fn walk_in_place(
    time: Res<Time>,
    editor: Res<CharacterEditor>,
    mut elapsed: Local<f32>,
    mut bodies: Query<(&Skeleton, &SkeletonAnimator, &mut Gait, &mut AnimationPhase), With<CharacterBody>>,
) {
    let dt = time.delta_secs();
    *elapsed += dt;
    for (skeleton, animator, mut gait, mut phase) in &mut bodies {
        phase.0 = *elapsed;
        let state = animator.state();
        if !state.uses_gait() {
            gait.reset();
            continue;
        }
        let leg = leg_length(skeleton);
        let moved = direction_of(state) * editor.speed.meters_per_second() * dt;
        gait.advance_stepping(moved, leg, dt, |gait| {
            let inputs = PoseInputs { speed: gait.speed(), travel: gait.travel(), ..default() };
            let (stepped, travel) = stepping(skeleton, state, &inputs);
            (stepped.stride_shape(&inputs), travel)
        });
    }
}

/// Each image the size its rect is drawn at, and only the cameras whose view shows drawing. An
/// image's scale factor is egui's, so a label laid out in it is as big as the panels' text.
fn size_the_views(
    rects: Res<ViewRects>,
    editor: Res<CharacterEditor>,
    studio: Res<Studio>,
    mut images: ResMut<Assets<Image>>,
    mut cameras: Query<(&CharacterCamera, &mut Camera, &mut RenderTarget, Has<constraints::RegionCamera>)>,
) {
    let scale = rects.pixels_per_point.max(1.0);
    let regions_shown = constraints::any_shown(&editor);
    for (CharacterCamera(pane), mut camera, mut target, draws_regions) in &mut cameras {
        if let RenderTarget::Image(image) = &mut *target
            && image.scale_factor != scale
        {
            image.scale_factor = scale;
        }
        let rect = rects.rects[pane.index()].filter(|_| editor.layout.shows(*pane));
        let active = rect.is_some() && (regions_shown || !draws_regions);
        if camera.is_active != active {
            camera.is_active = active;
        }
        let (Some(rect), Some(handle)) = (rect, studio.images[pane.index()].as_ref()) else { continue };
        let size = rect.size() * rects.pixels_per_point.max(1.0);
        let (width, height) = (size.x.round().max(1.0) as u32, size.y.round().max(1.0) as u32);
        let current = images.get(handle).map(|image| (image.width(), image.height()));
        if current.is_some_and(|current| current != (width, height))
            && let Some(mut image) = images.get_mut(handle)
        {
            *image = Image::new_target_texture(width, height, TextureFormat::Rgba8UnormSrgb, None);
        }
    }
}

fn tint_the_labels(editor: Res<CharacterEditor>, mut labels: Query<&mut TextColor, With<ViewLabel>>) {
    let color = if editor.layout == Layout::Both { Color::WHITE } else { SOLO_LABEL_COLOR };
    for mut text in &mut labels {
        text.set_if_neq(TextColor(color));
    }
}

fn measure_the_labels(mut rects: ResMut<ViewRects>, labels: Query<(&ViewLabel, &ComputedNode)>) {
    for (ViewLabel(pane), computed) in &labels {
        let size = computed.size() * computed.inverse_scale_factor();
        if rects.labels[pane.index()] != size {
            rects.labels[pane.index()] = size;
        }
    }
}

fn place_the_cameras(
    orbit: Res<Orbit>,
    editor: Res<CharacterEditor>,
    studio: Res<Studio>,
    mut cameras: Query<&mut Transform, With<CharacterCamera>>,
) {
    // A shove can throw a dropped body meters away, so the views follow it.
    let pivot = studio.dropped_middle().unwrap_or(STUDIO + Vec3::Y * TALLEST_CLASS_HEIGHT * 0.5 * editor.build.scale);
    let placed = orbit.transform(pivot);
    for mut transform in &mut cameras {
        transform.set_if_neq(placed);
    }
}

fn draw_the_hitboxes(
    editor: Res<CharacterEditor>,
    mut gizmos: Gizmos<CharacterGizmos>,
    bodies: Query<(&Skeleton, &Pose, &GlobalTransform, Option<&ForcedAnimation>), With<CharacterBody>>,
) {
    if !editor.show_controller && !editor.show_hitboxes {
        return;
    }
    let mut cube = |hitbox: Box3, color: Color| {
        gizmos.cube(Transform::from_translation(hitbox.center).with_scale(hitbox.half_extents * 2.0), color);
    };
    for (skeleton, pose, global, forced) in &bodies {
        // As `update_hitboxes` does for a body shown rather than simulated.
        let stance = match forced.is_some_and(|forced| forced.0.ducks()) {
            true => Stance::Crouched,
            false => Stance::Standing,
        };
        let boxes = hitboxes(skeleton, pose, &global.compute_transform(), stance);
        if editor.show_controller {
            cube(boxes.body, CONTROLLER_COLOR);
        }
        if editor.show_hitboxes {
            cube(boxes.body, BODY_BOX_COLOR);
            if let Some(head) = boxes.head {
                cube(head, HEAD_BOX_COLOR);
            }
        }
    }
}

/// `--character`.
#[derive(Resource, Debug, Clone, Copy, Default)]
pub struct StartInCharacterEditor(pub bool);

fn start_in_the_character_editor(start: Res<StartInCharacterEditor>, mut next: ResMut<NextState<AppMode>>, mut done: Local<bool>) {
    if !start.0 || *done {
        return;
    }
    info!("Opening the character editor, as the command line asked");
    next.set(AppMode::Character);
    *done = true;
}

/// Renders and draws gizmos, so it is added in `launch.rs` rather than inside `GamePlugin`.
pub struct CharacterEditorPlugin;

impl Plugin for CharacterEditorPlugin {
    fn build(&self, app: &mut App) {
        crate::game::phases::ensure(app);
        lineup::illustrated::install(app);
        let mut gizmos = GizmoConfig { render_layers: RenderLayers::layer(render_layers::CHARACTER_VIEW), ..default() };
        // Over the body, which the boxes surround.
        gizmos.depth_bias = -1.0;
        app.init_resource::<CharacterEditor>()
            .init_resource::<lineup::Lineup>()
            .add_systems(OnExit(AppMode::Character), lineup::close)
            .add_systems(Update, lineup::draw.run_if(in_state(AppMode::Character)))
            .init_resource::<Orbit>()
            .init_resource::<ViewRects>()
            .init_resource::<Studio>()
            .init_resource::<model::CharacterModel>()
            .init_resource::<BodyClips>()
            .init_resource::<StartInCharacterEditor>()
            .insert_gizmo_config(CharacterGizmos, gizmos)
            // Ungated: it has to run in whatever mode the process started in.
            .add_systems(Update, (start_in_the_character_editor, free_retired_images))
            .add_systems(OnEnter(AppMode::Character), (open_the_studio, model::forget_the_model))
            .add_systems(OnExit(AppMode::Character), (close_the_studio, constraints::clear_the_marks, model::clear_the_model))
            .add_systems(
                Update,
                (
                    (pose_the_body, walk_in_place).chain().in_set(crate::game::phases::AnimationSystems::Start),
                    (size_the_views, place_the_cameras, measure_the_labels, tint_the_labels),
                    (know_the_rig_on_disk, carry_renames_into_clips, answer_file_requests, note_the_clips).chain(),
                    (model::read_the_model, model::pick_in_the_view, model::hide_the_body_while_modeling).chain(),
                    bones::drag_the_handle.after(place_the_cameras),
                )
                    .run_if(in_state(AppMode::Character)),
            )
            .add_systems(
                PostUpdate,
                (
                    draw_the_hitboxes.after(TransformSystems::Propagate),
                    (constraints::build_the_marks, constraints::place_the_marks).chain().before(TransformSystems::Propagate),
                    model::draw_the_model.before(TransformSystems::Propagate),
                )
                    .run_if(in_state(AppMode::Character)),
            )
            .add_plugins(ui::CharacterUiPlugin);
        crate::common::assets::ensure_packs_changed(app);
        constraints::configure(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_isolates_its_view_and_a_second_click_brings_both_back() {
        assert_eq!(Layout::Both.clicked(Pane::Silhouette), Layout::Silhouette);
        assert_eq!(Layout::Silhouette.clicked(Pane::Silhouette), Layout::Both);
        assert_eq!(Layout::Both.clicked(Pane::View), Layout::View);
        assert_eq!(Layout::View.clicked(Pane::View), Layout::Both);
        assert!(Layout::View.shows(Pane::View) && !Layout::View.shows(Pane::Silhouette));
        assert!(Pane::BOTH.iter().all(|pane| Layout::Both.shows(*pane)));
    }

    /// Fails if a renamed bone leaves the rig's clips naming the old bone, or undoing and redoing
    /// the rename leaves the clips and the rig apart.
    #[test]
    fn a_bone_rename_carries_into_the_clips_and_back() {
        let assets = crate::common::assets::Assets::default();
        let mut clips = BodyClips::default();
        clips.ensure_loaded(&assets);
        let mut editor = CharacterEditor::default();
        let carry = |editor: &mut CharacterEditor, clips: &mut BodyClips| {
            for rename in std::mem::take(&mut editor.clip_renames) {
                bones::rename_in_clips(clips, &rename.rig, &rename.from, &rename.to);
            }
        };
        let missing = |editor: &CharacterEditor, clips: &BodyClips| {
            let names = clips_for_rig(&clips.names(), HUMANOID);
            let played: Vec<(&str, &Clip)> =
                names.iter().filter_map(|name| Some((name.as_str(), clips.get(name).or_else(|| clips.get(&crate::anim::body::variant_name(name, 0)))?))).collect();
            bones::clips_missing_bones(&editor.rig, played).len()
        };
        assert_eq!(missing(&editor, &clips), 0, "a shipped clip names a bone the humanoid lacks");
        let keyed = clips.names().into_iter().filter_map(|name| clips.get(&name).cloned()).filter(|clip| bones::bones_in(clip).contains(&"shin.l")).count();
        assert!(keyed > 0, "no shipped clip keys the left shin");

        editor.rename_bone("shin.l", "calf.l").unwrap();
        carry(&mut editor, &mut clips);
        assert_eq!(missing(&editor, &clips), 0, "a clip still names shin.l");
        editor.undo();
        carry(&mut editor, &mut clips);
        assert!(editor.rig.bones.iter().any(|bone| bone.name == "shin.l"));
        assert_eq!(missing(&editor, &clips), 0, "the undo left the clips renamed");
        editor.redo();
        carry(&mut editor, &mut clips);
        assert!(editor.rig.bones.iter().any(|bone| bone.name == "calf.l"));
        assert_eq!(missing(&editor, &clips), 0, "the redo left the clips as they were");
    }

    /// Fails if a rig is offered another rig's clips, which name bones it does not have.
    /// Fails if the panels' clip notes are kept past a rename, so a clip keying a bone the rig no
    /// longer has goes unreported.
    #[test]
    fn the_clip_notes_follow_a_rename() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        let mut clips = BodyClips::default();
        clips.ensure_loaded(&crate::common::assets::Assets::default());
        world.insert_resource(clips);
        world.insert_resource(CharacterEditor::default());
        world.run_system_once(note_the_clips).unwrap();
        let notes = &world.resource::<CharacterEditor>().notes;
        assert!(!notes.played.is_empty() && notes.missing.is_empty(), "{:?}", notes.missing);

        // Renamed in the rig, with the clips not yet carried along.
        world.resource_mut::<CharacterEditor>().rename_bone("shin.l", "calf.l").unwrap();
        world.run_system_once(note_the_clips).unwrap();
        let notes = &world.resource::<CharacterEditor>().notes;
        assert!(notes.missing.iter().any(|(_, bones)| bones.contains(&"shin.l")), "{:?}", notes.missing);
    }

    #[test]
    fn each_rig_lists_only_its_own_clips() {
        let names: Vec<String> = ["idle", "run_forward#0", "run_forward#1", "raptor/idle", "raptor/taunt_wag"].map(String::from).into();
        assert_eq!(clips_for_rig(&names, HUMANOID), ["idle", "run_forward"]);
        assert_eq!(clips_for_rig(&names, "raptor"), ["raptor/idle", "raptor/taunt_wag"]);
        let borrowing = crate::common::skeleton::rig::ClipRigs { own: "raptor", from: Some(HUMANOID) };
        assert_eq!(clips_played_by(&names, borrowing), ["raptor/idle", "raptor/taunt_wag", "run_forward"], "a borrowed clip the rig has its own of was listed");
        assert_eq!(shown_name("raptor/taunt_wag"), "taunt_wag");
    }

    /// Fails if a state is not played by the animator.
    #[test]
    fn a_state_is_played_by_the_animator_and_other_clips_over_idle() {
        assert_eq!(showing(None, false), Showing::Rest);
        assert_eq!(showing(None, true), Showing::Natural);
        assert_eq!(showing(Some("run_forward"), true), Showing::State(AnimationState::RunForward));
        assert_eq!(showing(Some("raptor/idle"), false), Showing::State(AnimationState::Idle));
        assert_eq!(showing(Some("taunt_wave"), false), Showing::Clip("taunt_wave"));
        assert_eq!(layer_of("raptor/flinch_back"), Layer::Flinch);
        assert_eq!(layer_of("humiliated"), Layer::Humiliation);
    }

    #[test]
    fn a_taunt_is_found_by_its_clip_on_each_rig() {
        let mut wave = TauntSpec::new("taunt_wave".into());
        wave.rigs.insert("raptor".into(), "taunt_wag".into());
        let taunts = vec![("wave".to_owned(), wave)];
        assert!(taunt_playing(&taunts, "taunt_wave").is_some());
        assert!(taunt_playing(&taunts, "raptor/taunt_wag").is_some());
        assert!(taunt_playing(&taunts, "idle").is_none());
    }

    /// Fails if a drag is more than one step, or undo and redo do not walk the steps back and forth.
    #[test]
    fn a_drag_is_one_undo_step_taken_when_it_is_let_go() {
        let builds = ClassBuilds::shipped();
        let mut editor = CharacterEditor::default();
        editor.start_from(Class::Scout, &builds);
        let start = editor.build.clone();
        assert!(!editor.can_undo());
        for frame in 1..=40 {
            editor.build.scale = start.scale + frame as f32 * 0.01;
            editor.checkpoint_when_idle(false);
        }
        assert!(editor.undo.is_empty(), "a step was taken while the slider was held");
        editor.checkpoint_when_idle(true);
        editor.checkpoint_when_idle(true);
        assert_eq!(editor.undo.len(), 1);
        let dragged = editor.build.clone();

        editor.choose_class(Class::Raptor, &builds);
        editor.checkpoint_when_idle(true);
        editor.undo();
        assert_eq!((editor.class, &editor.build), (Class::Scout, &dragged));
        editor.undo();
        assert_eq!(editor.build, start);
        assert!(!editor.can_undo());
        editor.redo();
        editor.redo();
        assert_eq!(editor.class, Class::Raptor);
        assert!(!editor.can_redo());
    }

    /// Fails if undo skips an edit still held: the slider is put back rather than the step before.
    #[test]
    fn undo_takes_back_an_edit_not_yet_let_go() {
        let mut editor = CharacterEditor::default();
        editor.start_from(Class::Scout, &ClassBuilds::shipped());
        let start = editor.build.clone();
        editor.build.girth = 3.0;
        assert!(editor.can_undo());
        editor.undo();
        assert_eq!(editor.build, start);
    }

    /// Fails if a clip both classes have is dropped on switching between them.
    #[test]
    fn switching_class_keeps_the_clip_and_joint_unless_the_rig_changes() {
        let builds = ClassBuilds::shipped();
        let mut editor = CharacterEditor::default();
        editor.start_from(Class::Scout, &builds);
        editor.clip = Some("run_forward".into());
        editor.joint = Some("thigh.l".into());
        editor.choose_class(Class::Heavy, &builds);
        assert_eq!(editor.clip.as_deref(), Some("run_forward"));
        assert_eq!(editor.joint.as_deref(), Some("thigh.l"));
        editor.choose_class(Class::Raptor, &builds);
        assert_eq!(editor.clip, None);
        assert_eq!(editor.joint, None);
    }

    fn edit_the_knee(rig: &mut RigFile, center: f32) {
        rig.constraints.iter_mut().find(|entry| entry.name == "knee").unwrap().flex.as_mut().unwrap().center = center;
    }

    /// Fails if undo does not take back an edit to the draft rig, or the editor does not see it as
    /// unsaved.
    #[test]
    fn undo_takes_back_a_rig_edit_and_it_reads_as_unsaved() {
        let builds = ClassBuilds::shipped();
        let mut editor = CharacterEditor::default();
        editor.start_from(Class::Scout, &builds);
        editor.rig_on_disk = Some(RigOnDisk { name: HUMANOID.into(), pack: "assets/default".into(), rig: editor.rig.clone() });
        assert!(!editor.unsaved(&builds), "a fresh class reads as unsaved");
        let saved = editor.rig.clone();
        edit_the_knee(&mut editor.rig, -50.0);
        editor.checkpoint_when_idle(true);
        assert!(editor.unsaved(&builds));
        editor.undo();
        assert_eq!(editor.rig, saved);
        assert!(!editor.unsaved(&builds));
    }

    /// Fails if a limit edit is not told apart from one that changes a part's shape.
    #[test]
    fn only_a_limit_edit_keeps_the_bodys_parts() {
        let rig = crate::common::skeleton::rig::humanoid_file().clone();
        let mut limits = rig.clone();
        edit_the_knee(&mut limits, -50.0);
        limits.bones[1].constraint = "neck".into();
        assert!(differs_only_in_limits(&rig, &limits));
        let mut longer = rig.clone();
        longer.lengths[0].length += 0.1;
        assert!(!differs_only_in_limits(&rig, &longer));
    }

    fn a_pack_like_the_default() -> std::path::PathBuf {
        let folder = std::env::temp_dir().join(format!("grackle_character_pack_{}_{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(folder.join("rigs")).unwrap();
        std::fs::create_dir_all(folder.join("bodies")).unwrap();
        std::fs::copy("assets/default/bodies/scout.toml", folder.join("bodies/scout.toml")).unwrap();
        std::fs::copy("assets/default/rigs/humanoid.toml", folder.join("rigs/humanoid.toml")).unwrap();
        folder
    }

    /// Fails if a save does not write the build and the rig into the pack each came from.
    #[test]
    fn a_save_writes_the_build_and_rig_where_they_came_from() {
        let pack = a_pack_like_the_default();
        let mut builds = ClassBuilds::shipped();
        builds.build_packs.insert("scout".into(), pack.clone());
        let mut editor = CharacterEditor::default();
        editor.start_from(Class::Scout, &builds);
        editor.rig_on_disk = Some(RigOnDisk { name: HUMANOID.into(), pack: pack.clone(), rig: editor.rig.clone() });
        editor.build.girth = 0.8;
        edit_the_knee(&mut editor.rig, -50.0);

        save_the_character(&mut editor, &mut builds, &crate::common::assets::Assets::default()).unwrap();
        let body = crate::common::class_file::body_in(&std::fs::read_to_string(pack.join("bodies/scout.toml")).unwrap()).unwrap();
        assert_eq!(body.girth, 0.8);
        let rig: RigFile = toml::from_str(&std::fs::read_to_string(pack.join("rigs/humanoid.toml")).unwrap()).unwrap();
        assert_eq!(rig, editor.rig);
        let _ = std::fs::remove_dir_all(&pack);
    }

    /// Fails if a build taller than spawns are checked for is written.
    #[test]
    fn a_build_too_tall_for_a_spawn_is_not_saved() {
        let pack = a_pack_like_the_default();
        let before = std::fs::read_to_string(pack.join("bodies/scout.toml")).unwrap();
        let mut builds = ClassBuilds::shipped();
        builds.build_packs.insert("scout".into(), pack.clone());
        let mut editor = CharacterEditor::default();
        editor.start_from(Class::Scout, &builds);
        editor.rig_on_disk = Some(RigOnDisk { name: HUMANOID.into(), pack: pack.clone(), rig: editor.rig.clone() });
        editor.build.scale = 1.5;
        assert!(save_the_character(&mut editor, &mut builds, &crate::common::assets::Assets::default()).is_err());
        assert_eq!(std::fs::read_to_string(pack.join("bodies/scout.toml")).unwrap(), before);
        let _ = std::fs::remove_dir_all(&pack);
    }

    fn studio_world(clip: Option<&str>) -> (World, Entity) {
        let builds = ClassBuilds::shipped();
        let mut world = World::new();
        let mut editor = CharacterEditor::default();
        editor.start_from(Class::Mercenary, &builds);
        editor.clip = clip.map(String::from);
        let body = world
            .spawn((
                CharacterBody,
                editor.class,
                builds.skeleton(&editor.build),
                Pose::rest(),
                ClipStack::default(),
                Gait::default(),
                AnimationPhase::default(),
                Equipped::default(),
                Transform::from_translation(STUDIO),
            ))
            .id();
        world.insert_resource(editor);
        world.insert_resource(builds);
        world.insert_resource(Studio { body: Some(body), ..default() });
        world.init_resource::<BodyClips>();
        world.init_resource::<Assets<Clip>>();
        world.init_resource::<Time>();
        (world, body)
    }

    /// Fails if a state does not reach the animator and its gait, which leaves the legs at rest.
    #[test]
    fn a_state_drives_the_animator_and_its_gait() {
        use bevy::ecs::system::RunSystemOnce;
        let (mut world, body) = studio_world(Some("run_forward"));
        world.run_system_once(pose_the_body).unwrap();
        assert_eq!(world.get::<ForcedAnimation>(body).map(|forced| forced.0), Some(AnimationState::RunForward));
        assert!(world.get::<SkeletonAnimator>(body).is_some());

        world.resource_mut::<Time>().advance_by(std::time::Duration::from_millis(50));
        // The animator blends into the forced state as `advance_animators` would.
        world.get_mut::<SkeletonAnimator>(body).unwrap().force(AnimationState::RunForward, 1.0);
        world.run_system_once(walk_in_place).unwrap();
        assert!(world.get::<Gait>(body).unwrap().speed() > 0.0, "the run covers no ground, so its legs stand still");
    }

    /// Fails if A-Pose keeps an animator, which idles, or leaves last frame's pose to compose onto.
    #[test]
    fn a_pose_takes_the_animator_away_and_stands_at_rest() {
        use bevy::ecs::system::RunSystemOnce;
        let (mut world, body) = studio_world(Some("idle"));
        world.run_system_once(pose_the_body).unwrap();
        assert!(world.get::<SkeletonAnimator>(body).is_some());

        world.resource_mut::<CharacterEditor>().clip = None;
        let skeleton = world.get::<Skeleton>(body).unwrap().clone();
        skeleton.set_joint(&mut world.get_mut::<Pose>(body).unwrap(), 1, Quat::from_rotation_x(1.0));
        world.run_system_once(pose_the_body).unwrap();
        assert!(world.get::<SkeletonAnimator>(body).is_none() && world.get::<ForcedAnimation>(body).is_none());
        let pose = world.get::<Pose>(body).unwrap();
        assert!((0..skeleton.bones().len()).all(|bone| skeleton.joint(pose, bone) == Quat::IDENTITY));
    }

    /// Fails if the speeds stop being the match's, or come out of order.
    #[test]
    fn the_speeds_are_a_matchs_and_run_is_the_default() {
        assert_eq!(CharacterEditor::default().speed, GaitSpeed::Run);
        let speeds = GaitSpeed::ALL.map(GaitSpeed::meters_per_second);
        assert!(speeds.windows(2).all(|pair| pair[0] < pair[1]), "{speeds:?}");
        assert_eq!(GaitSpeed::Crouch.meters_per_second(), crate::game::player::CROUCH_SPEED);
    }

    /// Both cameras are placed from one orbit, and zoom never reaches the pivot.
    #[test]
    fn the_orbit_looks_at_its_pivot_from_its_distance() {
        let mut orbit = Orbit::default();
        let pivot = Vec3::new(1.0, 2.0, 3.0);
        let placed = orbit.transform(pivot);
        assert!((placed.translation.distance(pivot) - orbit.distance).abs() < 1e-4);
        let looking = placed.rotation * Vec3::NEG_Z;
        assert!(looking.dot((pivot - placed.translation).normalize()) > 0.9999);
        for _ in 0..200 {
            orbit.zoom(1.0);
        }
        assert!(orbit.distance >= NEAREST);
        let front = Orbit { yaw: std::f32::consts::PI, pitch: 0.0, ..default() }.transform(Vec3::ZERO);
        assert!(front.translation.z < 0.0, "the default yaw does not face a body that faces -Z");
    }
}
