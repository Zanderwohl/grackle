//! The character editor: one class's body under sliders for its build, posed by any clip and
//! holding any weapon, seen through a lit View and a black Silhouette that orbit together. Nothing
//! is saved yet.
//!
//! The game's animation clock and gait run only in a round, so [`pose_the_body`] and
//! [`walk_in_place`] drive this body themselves, before the game's pose chain.

pub mod constraints;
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
const FLOOR_RADIUS: f32 = 1.5;
const FLOOR_THICKNESS: f32 = 0.02;
const FLOOR_COLOR: Color = Color::srgb(0.42, 0.42, 0.40);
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

/// What undo walks: the class and its build. The clip, weapon and views are view state.
type Shape = (Class, Build);

const UNDO_DEPTH: usize = 256;

#[derive(Resource, Debug)]
pub struct CharacterEditor {
    pub class: Class,
    pub build: Build,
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
    pub show_all_constraints: bool,
    pub show_bones: bool,
    pub layout: Layout,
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
            clip: None,
            natural: false,
            weapon: None,
            speed: GaitSpeed::default(),
            show_controller: false,
            show_hitboxes: false,
            joint: None,
            show_all_constraints: false,
            show_bones: false,
            layout: Layout::default(),
            loaded: false,
            undo: Vec::new(),
            redo: Vec::new(),
            checkpoint: (Class::Mercenary, Build::default()),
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
        }
        self.class = class;
        self.build = build;
    }

    fn shape(&self) -> Shape {
        (self.class, self.build.clone())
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

    fn restore(&mut self, (class, build): Shape) -> Shape {
        if build.kind() != self.build.kind() {
            self.clip = None;
            self.joint = None;
        }
        let was = self.shape();
        self.class = class;
        self.build = build;
        self.checkpoint = self.shape();
        was
    }

    /// The class table's build, with no history before it.
    fn start_from(&mut self, class: Class, builds: &ClassBuilds) {
        self.choose_class(class, builds);
        self.checkpoint = self.shape();
        self.undo.clear();
        self.redo.clear();
    }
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

/// A clip's name as listed, without its rig's folder.
pub fn shown_name(name: &str) -> &str {
    name.split_once('/').map_or(name, |(_, stem)| stem)
}

/// The taunt whose clip on this rig is `name`.
fn taunt_playing<'a>(taunts: &'a [(String, TauntSpec)], name: &str, kind: &str) -> Option<&'a TauntSpec> {
    let (state, _) = crate::anim::body::address(name);
    let stem = shown_name(state);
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
    let lit = RenderLayers::from_layers(&[render_layers::CHARACTER, render_layers::CHARACTER_VIEW]);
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
        let camera = commands
            .spawn((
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
            ))
            .id();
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
            builds.skeleton(&editor.build),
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
    editor: Res<CharacterEditor>,
    builds: Res<ClassBuilds>,
    clips: Res<BodyClips>,
    claims: Option<Res<crate::common::skeleton::play::LayerClaims>>,
    time: Res<Time>,
    mut studio: ResMut<Studio>,
    mut clip_assets: ResMut<Assets<Clip>>,
    mut cache: Option<ResMut<crate::game::body_mesh::BodyMeshCache>>,
    mut bodies: Query<
        (Entity, &Skeleton, &mut Class, &mut Equipped, &mut ClipStack, &mut Pose, Option<&ForcedAnimation>),
        With<CharacterBody>,
    >,
) {
    let Some((body, skeleton, mut class, mut held, mut stack, mut pose, forced)) =
        studio.body.and_then(|body| bodies.get_mut(body).ok())
    else {
        return;
    };
    class.set_if_neq(editor.class);
    if *skeleton.build() != editor.build {
        if let Some(cache) = cache.as_deref_mut() {
            forget_unless_a_class(cache, skeleton.build(), &builds);
        }
        commands.entity(body).insert(builds.skeleton(&editor.build));
    }

    let showing = showing(editor.clip.as_deref(), editor.natural);
    // A match hides the weapon through the taunting body's condition, which this body has none of.
    let hides_the_weapon = match showing {
        Showing::Clip(name) => taunt_playing(clips.taunts(), name, skeleton.kind())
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
            *pose.bypass_change_detection() = match showing {
                Showing::Natural => crate::common::skeleton::rig_file::RigFile::natural_pose(skeleton),
                _ => Pose::rest(),
            };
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
        let playing = match taunt_playing(clips.taunts(), name, skeleton.kind()) {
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
    mut cameras: Query<&mut Transform, With<CharacterCamera>>,
) {
    let pivot = STUDIO + Vec3::Y * TALLEST_CLASS_HEIGHT * 0.5 * editor.build.scale;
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
        let mut gizmos = GizmoConfig { render_layers: RenderLayers::layer(render_layers::CHARACTER_VIEW), ..default() };
        // Over the body, which the boxes surround.
        gizmos.depth_bias = -1.0;
        app.init_resource::<CharacterEditor>()
            .init_resource::<Orbit>()
            .init_resource::<ViewRects>()
            .init_resource::<Studio>()
            .init_resource::<BodyClips>()
            .init_resource::<StartInCharacterEditor>()
            .insert_gizmo_config(CharacterGizmos, gizmos)
            // Ungated: it has to run in whatever mode the process started in.
            .add_systems(Update, (start_in_the_character_editor, free_retired_images))
            .add_systems(OnEnter(AppMode::Character), open_the_studio)
            .add_systems(OnExit(AppMode::Character), (close_the_studio, constraints::clear_the_marks))
            .add_systems(
                Update,
                (
                    (pose_the_body, walk_in_place).chain().before(crate::game::skeleton::advance_animators),
                    (size_the_views, place_the_cameras, measure_the_labels, tint_the_labels),
                )
                    .run_if(in_state(AppMode::Character)),
            )
            .add_systems(
                PostUpdate,
                (
                    draw_the_hitboxes.after(TransformSystems::Propagate),
                    (constraints::build_the_marks, constraints::place_the_marks).chain().before(TransformSystems::Propagate),
                )
                    .run_if(in_state(AppMode::Character)),
            )
            .add_plugins(ui::CharacterUiPlugin);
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

    /// Fails if a rig is offered another rig's clips, which name bones it does not have.
    #[test]
    fn each_rig_lists_only_its_own_clips() {
        let names: Vec<String> = ["idle", "run_forward#0", "run_forward#1", "raptor/idle", "raptor/taunt_wag"].map(String::from).into();
        assert_eq!(clips_for_rig(&names, HUMANOID), ["idle", "run_forward"]);
        assert_eq!(clips_for_rig(&names, "raptor"), ["raptor/idle", "raptor/taunt_wag"]);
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
        assert!(taunt_playing(&taunts, "taunt_wave", HUMANOID).is_some());
        assert!(taunt_playing(&taunts, "raptor/taunt_wag", "raptor").is_some());
        assert!(taunt_playing(&taunts, "idle", HUMANOID).is_none());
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
