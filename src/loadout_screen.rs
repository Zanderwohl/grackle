//! The loadout screen, opened from the title screen. It edits [`PlayerLoadouts`]. See
//! [the plan](../documentation/loadouts.md).
//!
//! The nodes are spawned once and written in place when [`Shown`] changes. A respawned plate
//! is hidden for the frame its panel takes to be laid out. The hat gallery replaces the panel while it is open.
//!

use std::path::PathBuf;

use bevy::camera::visibility::RenderLayers;
use bevy::camera::{RenderTarget, ScalingMode};
use bevy::input::keyboard::KeyboardInput;
use bevy::input_focus::tab_navigation::TabIndex;
use bevy::input_focus::{FocusedInput, InputFocus};
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::text::EditableText;
use bevy::ui::Checked;
use bevy::ui_widgets::popover::{Popover, PopoverAlign, PopoverPlacement, PopoverSide};
use bevy::ui_widgets::{RadioButton, RadioGroup, TextInput};

use crate::common::air_lit::LitMaterial;
use crate::common::app_mode::AppMode;
use crate::common::assets::{default_packs, Assets as PackAssets};
use crate::common::class::{Class, ClassBuilds};
use crate::common::fonts::DisplayFont;
use crate::common::keybind::{self, Action, Actions, Input, Keymap};
use crate::common::player_loadouts::{Choice, ChosenLoadout, PlayerLoadouts, LOADOUTS, NAME_LIMIT};
use crate::common::render_layers;
use crate::common::skeleton::clip::Clip;
use crate::common::skeleton::state::{AnimationPhase, BodyRequests, SkeletonAnimator};
use crate::common::skeleton::Pose;
use crate::common::swatch::Swatch;
use crate::common::weapon::{Equipped, Slot, WeaponCatalog, WeaponId};
use crate::game::class_picker::{fitting_scale, framing, PortraitBody};
use crate::game::hat::Cosmetics;
use crate::game::hud::{hud_text, LEAN, WINDOW_MARGIN, ZONE_DROP, ZONE_STROKE};
use crate::game::menu::{menu_panel, panel_swatch, ITEM_SIZE};
use crate::game::plate::{plate_row_node, plate_text, Plate, PlateRow};
use crate::game::plate_button::{plate_button_node, ButtonActivated, PlateButton};
use crate::get;
use crate::prop::baked::{PropCache, SurfaceMaterials};
use crate::prop::thumbnail::{Thumbnails, AMBIENT, BACK_FROM, BACK_LUX, FILL_FROM, FILL_LUX, KEY_FROM, KEY_LUX};

/// Over the main menu's blocker.
const SCREEN_LAYER: i32 = 12;
const PICKER_LAYER: i32 = 13;
const COLUMN_GAP: f32 = 28.0;
const ROW_GAP: f32 = 8.0;
/// Logical pixels right of the class list, whose top buttons stand right of where layout put them.
const LIST_ROOM: f32 = 36.0;
/// Logical pixels between the panel's slanted side and a button that follows it.
const EDGE_GAP: f32 = 18.0;
/// Logical pixels right of the slot rows, where the panel's right side slants in past its padding.
const RIGHT_ROOM: f32 = 44.0;
const CLASS_WIDTH: f32 = 220.0;
const LABEL_WIDTH: f32 = 130.0;
const SLOT_WIDTH: f32 = 330.0;
const NAME_WIDTH: f32 = 250.0;
const TEXT_SIZE: f32 = 22.0;
const ROW_PICTURE: f32 = 40.0;
const TILE_PICTURE: f32 = 72.0;
const HAT_COLUMNS: usize = 5;
const HATS_PER_PAGE: usize = HAT_COLUMNS * 3;
const TILE_WIDTH: f32 = 130.0;
const PICKER_WIDTH: f32 = 4.0 * TILE_WIDTH + 60.0;
/// Logical pixels; the image is drawn at twice this.
const PORTRAIT: Vec2 = Vec2::new(240.0, 336.0);
const VIEW_HEIGHT: f32 = 2.4;
const FLOOR_MARGIN: f32 = 0.08;
/// Beside the class picker's studio, which is never up with this screen.
const STUDIO: Vec3 = Vec3::new(20_000.0, -10_000.0, 20_400.0);
const CAMERA_DISTANCE: f32 = 6.0;
const TURN: f32 = -0.45;
const CAMERA_ORDER: isize = -40;

/// OKLCH lightness a button that is not the chosen one is below the chosen one's cream.
const UNCHOSEN: f32 = -0.2;

fn swatch_of(chosen: bool) -> Swatch {
    match chosen {
        true => Swatch::neutral(),
        false => Swatch::neutral().lightened(UNCHOSEN),
    }
}

#[derive(Resource, Debug, Clone, PartialEq)]
pub struct LoadoutScreen {
    pub open: bool,
    class: Class,
    /// The weapon row last clicked. The portrait carries its weapon.
    carried: Option<Slot>,
    picking: Option<Row>,
    /// None opens the gallery on the equipped hat.
    hat_page: Option<usize>,
    /// Every `hat` prop in this machine's packs, listed as the screen opens.
    hats: Vec<String>,
}

impl Default for LoadoutScreen {
    fn default() -> Self {
        Self { open: false, class: Class::SHIPPED[0], carried: None, picking: None, hat_page: None, hats: Vec::new() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Weapons,
    Cosmetics,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    Weapon(Slot),
    Hat,
}

impl Row {
    fn kind(self) -> Kind {
        match self {
            Row::Weapon(_) => Kind::Weapons,
            Row::Hat => Kind::Cosmetics,
        }
    }
}

#[derive(Component, Debug, Clone, PartialEq)]
enum Item {
    Class(Class),
    Back,
    Tab(Kind, usize),
    Row(Row),
    HatPage(usize),
    Tile(Row, Choice),
}

#[derive(Component)]
struct ScreenRoot;

#[derive(Component)]
struct ScreenPanel;

#[derive(Component, Clone, Copy)]
struct NameField(Kind);

#[derive(Component, PartialEq)]
struct PictureOf(Option<String>);

#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
enum Says {
    Class,
    Stats,
    Row(Row),
    DefaultName(Kind),
}

#[derive(Component)]
struct PortraitPicture;

#[derive(Component)]
struct RowLine(Row);

#[derive(Component)]
struct RowPicture(Row);

#[derive(Component)]
struct Picker;

/// A button kept `EDGE_GAP` from the panel's slanted side at its own height.
#[derive(Component, Clone, Copy, PartialEq, Eq)]
#[require(UiTransform)]
enum HugsTheEdge {
    Left,
    Right,
}

#[derive(Component, Clone, Copy)]
struct DefaultName(Kind);

#[derive(Debug, Clone, PartialEq)]
struct Tile {
    choice: Choice,
    name: String,
    model: Option<String>,
    chosen: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct ShownRow {
    row: Row,
    label: String,
    name: String,
    model: Option<String>,
    /// The picker's tiles, for the row being picked.
    tiles: Vec<Tile>,
}

#[derive(Debug, Clone, PartialEq)]
struct HatPage {
    index: usize,
    count: usize,
    tiles: Vec<Tile>,
    bare: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct Shown {
    hats: Option<HatPage>,
    classes: Vec<Class>,
    class: Class,
    stats: String,
    in_use: [usize; 2],
    names: [String; 2],
    default_names: [String; 2],
    rows: Vec<ShownRow>,
    portrait: Option<Handle<Image>>,
}

#[derive(Resource, Default)]
struct Portrait {
    class: Option<Class>,
    entities: Vec<Entity>,
    body: Option<Entity>,
    image: Option<Handle<Image>>,
    spin: Spin,
}

#[derive(Default)]
struct Spin {
    dragging: bool,
    pending: f32,
    speed: f32,
}

impl Spin {
    fn drag(&mut self, dx: f32, width: f32) {
        self.dragging = true;
        self.pending += std::f32::consts::PI * dx / width;
    }

    /// Return this frame's yaw in radians. Sample all pointer moves together, including
    /// the last move when the button goes up in the same frame.
    fn step(&mut self, dt: f32) -> f32 {
        const SAMPLE_TIME: f32 = 0.04;
        const MAX_SPEED: f32 = 18.0;
        const FRICTION: f32 = 3.0;
        const STOP: f32 = 0.1;

        let turn = std::mem::take(&mut self.pending);
        if self.dragging || turn != 0.0 {
            if dt > 0.0 {
                let weight = 1.0 - (-dt / SAMPLE_TIME).exp();
                self.speed += (turn / dt - self.speed) * weight;
                self.speed = self.speed.clamp(-MAX_SPEED, MAX_SPEED);
            }
            return turn;
        }
        if self.speed.abs() < STOP {
            self.speed = 0.0;
            return 0.0;
        }
        // Integrate exponential friction over the frame, stopping at the cutoff.
        let before = self.speed;
        self.speed *= (-FRICTION * dt).exp();
        if self.speed.abs() < STOP {
            self.speed = 0.0;
            return (before - STOP.copysign(before)) / FRICTION;
        }
        (before - self.speed) / FRICTION
    }
}

pub struct LoadoutScreenPlugin;

impl Plugin for LoadoutScreenPlugin {
    fn build(&self, app: &mut App) {
        keybind::ensure(app);
        crate::game::plate::ensure_sets(app);
        app.init_resource::<LoadoutScreen>()
            .init_resource::<Portrait>()
            .init_resource::<DisplayFont>()
            .init_resource::<PlayerLoadouts>()
            .add_observer(click)
            .add_observer(leave_the_field)
            .add_systems(
                Update,
                (open_or_close, stand_the_portrait, turn_the_portrait, dress_the_portrait, show_or_hide, want_pictures, fill_the_pictures, take_the_names).chain(),
            )
            .add_systems(PostUpdate, (fit_the_panel, hug_the_edges).chain().in_set(crate::game::plate::PlateSystems::Fit))
            .add_systems(OnExit(AppMode::MainMenu), close);
    }
}

fn close(mut screen: ResMut<LoadoutScreen>) {
    if screen.open {
        screen.open = false;
    }
}

fn as_words(key: &str) -> String {
    let words = key.replace('_', " ");
    let mut letters = words.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

/// Reads the top-level `archetype` key without parsing the file, whose feature list may be long.
fn is_a_hat_file(file: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(file) else { return false };
    let top_level = text.lines().map(str::trim).take_while(|line| !line.starts_with('['));
    let archetype = top_level.filter_map(|line| line.strip_prefix("archetype")).find_map(|rest| rest.trim_start().strip_prefix('='));
    archetype.is_some_and(|value| value.trim() == "\"hat\"")
}

fn hats_in(packs: &PackAssets) -> Vec<String> {
    let mut hats: Vec<String> = default_packs()
        .iter()
        .flat_map(|pack| {
            packs
                .stems(pack, "props", "gpp")
                .into_iter()
                .filter(|stem| packs.read(pack, &format!("props/{stem}.gpp")).is_ok_and(|file| is_a_hat_file(&file)))
        })
        .collect();
    hats.sort();
    hats.dedup();
    hats
}

fn open_or_close(
    mut screen: ResMut<LoadoutScreen>,
    actions: Res<Actions>,
    packs: Option<Res<PackAssets>>,
    loadouts: Res<PlayerLoadouts>,
    focus: Option<ResMut<InputFocus>>,
    mut was_open: Local<bool>,
    mut warned: Local<std::collections::BTreeSet<String>>,
) {
    if screen.open && !*was_open {
        let hats = packs.as_deref().map(hats_in).unwrap_or_default();
        for (class, chosen) in loadouts.all_in_use() {
            if let Choice::Named(hat) = &chosen.hat
                && !hats.contains(hat)
                && warned.insert(hat.clone())
            {
                warn!("{class}'s loadout asks for the hat {hat}, and no pack has a hat prop by that name; the head is bare");
            }
        }
        if !Class::known().contains(&screen.class) {
            screen.class = Class::SHIPPED[0];
        }
        screen.hats = hats;
        screen.picking = None;
        screen.carried = None;
    }
    if screen.open && actions.just_pressed(Action::Cancel) {
        match screen.picking {
            Some(_) => screen.picking = None,
            None => screen.open = false,
        }
    }
    if !screen.open && *was_open && let Some(mut focus) = focus {
        focus.clear();
    }
    *was_open = screen.open;
}

fn rows_of(catalog: &WeaponCatalog, class: Class) -> Vec<Row> {
    let weapons = Slot::ALL
        .into_iter()
        .filter(|slot| catalog.loadout(class).and_then(|loadout| loadout.at(*slot)).is_some_and(|choices| !choices.permitted.is_empty()))
        .map(Row::Weapon);
    weapons.chain([Row::Hat]).collect()
}

fn weapon_tile(catalog: &WeaponCatalog, id: WeaponId, chosen: bool) -> Option<Tile> {
    let weapon = catalog.get(id)?;
    Some(Tile { choice: Choice::Named(weapon.key.clone()), name: get!(weapon.name_key), model: weapon.model.clone(), chosen })
}

fn hat_tile(hat: &str, chosen: bool) -> Tile {
    Tile { choice: Choice::Named(hat.to_owned()), name: as_words(hat), model: Some(hat.to_owned()), chosen }
}

fn empty_tile(chosen: bool) -> Tile {
    Tile { choice: Choice::Empty, name: get!("loadouts.empty"), model: None, chosen }
}

fn shown_rows(screen: &LoadoutScreen, catalog: &WeaponCatalog, chosen: &ChosenLoadout) -> Vec<ShownRow> {
    let class = screen.class;
    let loadout = catalog.loadout(class);
    let resolved = loadout.map(|loadout| loadout.resolve(chosen, |hat| screen.hats.iter().any(|known| known == hat))).unwrap_or_default();
    rows_of(catalog, class)
        .into_iter()
        .map(|row| {
            let picking = screen.picking == Some(row);
            let (label, current, tiles) = match row {
                Row::Weapon(slot) => {
                    let held = resolved.weapons.iter().find(|(at, _)| *at == slot).map(|(_, id)| *id);
                    let permitted = loadout.and_then(|loadout| loadout.at(slot)).map(|choices| choices.permitted.as_slice()).unwrap_or_default();
                    let tiles = permitted.iter().filter_map(|id| weapon_tile(catalog, *id, held == Some(*id)));
                    let current = held.and_then(|id| weapon_tile(catalog, id, true));
                    (slot.name(), current, tiles.chain([empty_tile(held.is_none())]).collect::<Vec<_>>())
                }
                Row::Hat => {
                    let worn = resolved.hat.as_deref();
                    let current = worn.map(|hat| hat_tile(hat, true));
                    (get!("loadouts.hat"), current, Vec::new())
                }
            };
            let current = current.unwrap_or_else(|| empty_tile(true));
            ShownRow { row, label, name: current.name, model: current.model, tiles: if picking { tiles } else { Vec::new() } }
        })
        .collect()
}

fn source_of(name: &str) -> Option<PathBuf> {
    default_packs().iter().rev().map(|pack| pack.join("props").join(format!("{name}.gpp"))).find(|path| path.exists())
}

/// A cached picture is read from disk; without one a prop is baked, at most one a frame.
#[allow(clippy::too_many_arguments)]
fn want_pictures(
    screen: Res<LoadoutScreen>,
    pictures: Query<&PictureOf>,
    thumbnails: Option<ResMut<Thumbnails>>,
    packs: Option<Res<PackAssets>>,
    cache: Option<ResMut<PropCache>>,
    surfaces: Option<ResMut<SurfaceMaterials>>,
    meshes: Option<ResMut<Assets<Mesh>>>,
    materials: Option<ResMut<Assets<LitMaterial>>>,
    clips: Option<ResMut<Assets<Clip>>>,
    mut sources: Local<std::collections::HashMap<String, Option<PathBuf>>>,
) {
    if !screen.open {
        return;
    }
    let (Some(mut thumbnails), Some(packs), Some(mut cache)) = (thumbnails, packs, cache) else { return };
    let (Some(mut surfaces), Some(mut meshes), Some(mut materials), Some(mut clips)) = (surfaces, meshes, materials, clips) else { return };
    let mut to_bake = None;
    for name in pictures.iter().filter_map(|picture| picture.0.as_ref()) {
        if thumbnails.prop(name).is_some() || cache.knows(name) {
            continue;
        }
        let Some(source) = sources.entry(name.clone()).or_insert_with(|| source_of(name)).clone() else { continue };
        if !thumbnails.look_on_disk(name, source) && to_bake.is_none() {
            to_bake = Some(name.clone());
        }
    }
    if let Some(name) = to_bake {
        cache.ensure(&name, &packs, &mut meshes, &mut materials, &mut surfaces, &mut clips);
    }
}

fn take_the_portrait_down(commands: &mut Commands, portrait: &mut Portrait, images: Option<&mut Assets<Image>>) {
    for entity in portrait.entities.drain(..) {
        commands.entity(entity).despawn();
    }
    portrait.spin = Spin::default();
    portrait.body = None;
    portrait.class = None;
    if let (Some(images), Some(image)) = (images, portrait.image.take()) {
        images.remove(&image);
    }
}

fn stand_the_portrait(
    mut commands: Commands,
    screen: Res<LoadoutScreen>,
    builds: Option<Res<ClassBuilds>>,
    mut images: Option<ResMut<Assets<Image>>>,
    mut portrait: ResMut<Portrait>,
) {
    let wanted = screen.open.then_some(screen.class);
    if portrait.class == wanted {
        return;
    }
    take_the_portrait_down(&mut commands, &mut portrait, images.as_deref_mut());
    let (Some(class), Some(builds), Some(images)) = (wanted, builds, images.as_deref_mut()) else { return };

    let layer = RenderLayers::layer(render_layers::PORTRAIT);
    let looking = Transform::default().looking_to(Vec3::Z, Vec3::Y).rotation;
    for (from, lux) in [(KEY_FROM, KEY_LUX), (FILL_FROM, FILL_LUX), (BACK_FROM, BACK_LUX)] {
        let light = commands.spawn((
            DirectionalLight { illuminance: lux, shadow_maps_enabled: false, ..default() },
            Transform::default().looking_to(-(looking * from), Vec3::Y),
            layer.clone(),
            Name::new("Loadout portrait light"),
        ));
        portrait.entities.push(light.id());
    }

    let turned = Quat::from_rotation_y(TURN);
    let (middle, floor) = framing(&builds, class, turned);
    // Rigged here, as the class picker's are, so it has no hitboxes.
    let body = commands
        .spawn((
            PortraitBody,
            class,
            builds.rig_for(class),
            Pose::rest(),
            SkeletonAnimator::default(),
            BodyRequests::default(),
            AnimationPhase::default(),
            Transform::from_translation(STUDIO).with_rotation(turned),
            Visibility::default(),
            layer.clone(),
            Name::new("Loadout portrait"),
        ))
        .id();
    let view = Vec2::new(VIEW_HEIGHT * PORTRAIT.x / PORTRAIT.y, VIEW_HEIGHT);
    let image = images.add(Image::new_target_texture((PORTRAIT.x * 2.0) as u32, (PORTRAIT.y * 2.0) as u32, TextureFormat::Rgba8UnormSrgb, None));
    let eye = STUDIO + Vec3::new(middle, floor - FLOOR_MARGIN + view.y * 0.5, -CAMERA_DISTANCE);
    let camera = commands
        .spawn((
            Camera3d::default(),
            Camera { order: CAMERA_ORDER, clear_color: ClearColorConfig::Custom(Color::NONE), ..default() },
            RenderTarget::Image(image.clone().into()),
            Projection::Orthographic(OrthographicProjection {
                scaling_mode: ScalingMode::Fixed { width: view.x, height: view.y },
                near: 0.0,
                far: CAMERA_DISTANCE * 3.0,
                ..OrthographicProjection::default_3d()
            }),
            AmbientLight { brightness: AMBIENT, ..default() },
            Transform::from_translation(eye).with_rotation(looking),
            layer,
            Name::new("Loadout portrait camera"),
        ))
        .id();
    portrait.entities.extend([body, camera]);
    portrait.body = Some(body);
    portrait.image = Some(image);
    portrait.class = Some(class);
}

fn drag_portrait(drag: On<PointerDrag>, pictures: Query<(&ComputedNode, &UiGlobalTransform), With<PortraitPicture>>, mut portrait: ResMut<Portrait>) {
    if drag.button != PointerButton::Primary {
        return;
    }
    let Ok((node, transform)) = pictures.single() else { return };
    let width = node.size().x * node.inverse_scale_factor() * transform.to_scale_angle_translation().0.x.abs();
    if width > 0.0 {
        portrait.spin.drag(drag.delta.x, width);
    }
}

fn turn_the_portrait(time: Res<Time<Real>>, mut portrait: ResMut<Portrait>, mut bodies: Query<&mut Transform, With<PortraitBody>>) {
    let Some(body) = portrait.body else { return };
    let turn = portrait.spin.step(time.delta_secs());
    if turn != 0.0 && let Ok(mut transform) = bodies.get_mut(body) {
        transform.rotate_y(turn);
    }
}

fn dress_the_portrait(
    mut commands: Commands,
    screen: Res<LoadoutScreen>,
    portrait: Res<Portrait>,
    loadouts: Res<PlayerLoadouts>,
    catalog: Option<Res<WeaponCatalog>>,
    bodies: Query<(Option<&Cosmetics>, Option<&Equipped>), With<PortraitBody>>,
) {
    let (Some(body), Some(catalog)) = (portrait.body, catalog) else { return };
    let Ok((cosmetics, equipped)) = bodies.get(body) else { return };
    let chosen = loadouts.in_use(screen.class);
    let resolved = catalog
        .loadout(screen.class)
        .map(|loadout| loadout.resolve(&chosen, |hat| screen.hats.iter().any(|known| known == hat)))
        .unwrap_or_default();
    let in_slot = |slot: Slot| resolved.weapons.iter().find(|(at, _)| *at == slot).map(|(_, id)| *id);
    let carried = screen.carried.and_then(in_slot).or_else(|| Slot::ALL.into_iter().find_map(in_slot));
    let wearing = Cosmetics::wearing(resolved.hat);
    let carrying = Equipped::carrying(carried);
    if cosmetics != Some(&wearing) {
        commands.entity(body).insert(wearing);
    }
    if equipped != Some(&carrying) {
        commands.entity(body).insert(carrying);
    }
}

fn shown(screen: &LoadoutScreen, loadouts: &PlayerLoadouts, catalog: &WeaponCatalog, portrait: &Portrait) -> Shown {
    let class = screen.class;
    let of_class = loadouts.of(class);
    let armor = catalog.loadout(class).and_then(|loadout| loadout.armor).unwrap_or(crate::common::damage::DEFAULT_MAX_ARMOR);
    let rows = shown_rows(screen, catalog, &of_class.in_use());
    let hats = (screen.picking == Some(Row::Hat)).then(|| {
        let worn = rows.iter().find(|row| row.row == Row::Hat).and_then(|row| row.model.as_ref());
        let count = screen.hats.len().div_ceil(HATS_PER_PAGE).max(1);
        let index = screen.hat_page.unwrap_or_else(|| {
            screen.hats.iter().position(|hat| Some(hat) == worn).unwrap_or(0) / HATS_PER_PAGE
        }).min(count - 1);
        let tiles = screen.hats[index * HATS_PER_PAGE..].iter().take(HATS_PER_PAGE).map(|hat| hat_tile(hat, worn == Some(hat))).collect();
        HatPage { index, count, tiles, bare: worn.is_none() }
    });
    Shown {
        hats,
        classes: Class::known(),
        class,
        stats: get!("loadouts.stats", "health", catalog.health_of(class), "armor", armor),
        in_use: [of_class.weapons_in_use(), of_class.cosmetics_in_use()],
        names: [of_class.weapons[of_class.weapons_in_use()].name.clone(), of_class.cosmetics[of_class.cosmetics_in_use()].name.clone()],
        default_names: [of_class.weapons_in_use(), of_class.cosmetics_in_use()].map(|index| get!("loadouts.default_name", "number", index + 1)),
        rows,
        portrait: portrait.image.clone(),
    }
}

fn kind_index(kind: Kind) -> usize {
    match kind {
        Kind::Weapons => 0,
        Kind::Cosmetics => 1,
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn show_or_hide(
    mut commands: Commands,
    screen: Res<LoadoutScreen>,
    loadouts: Res<PlayerLoadouts>,
    catalog: Option<Res<WeaponCatalog>>,
    portrait: Res<Portrait>,
    font: Res<DisplayFont>,
    camera: Query<Entity, With<bevy_egui::PrimaryEguiContext>>,
    existing: Query<Entity, With<ScreenRoot>>,
    mut buttons: Query<(Entity, &Item, &mut PlateButton, Has<Checked>)>,
    mut texts: Query<(&Says, &mut Text)>,
    mut lines: Query<(Entity, &RowLine, &mut Node)>,
    mut pictures: Query<(&RowPicture, &mut PictureOf)>,
    mut portraits: Query<&mut ImageNode, With<PortraitPicture>>,
    mut fields: Query<(&NameField, &mut EditableText)>,
    pickers: Query<Entity, With<Picker>>,
    mut last: Local<Option<Shown>>,
) {
    let fallback = WeaponCatalog::default();
    let catalog = catalog.as_deref().unwrap_or(&fallback);
    let wanted = screen.open.then(|| shown(&screen, &loadouts, catalog, &portrait));
    if *last == wanted {
        return;
    }
    let before = std::mem::replace(&mut *last, wanted.clone());
    let Some(shown) = wanted else {
        for root in &existing {
            commands.entity(root).despawn();
        }
        return;
    };
    if before.as_ref().is_none_or(|before| before.classes != shown.classes || before.hats != shown.hats) {
        for root in &existing {
            commands.entity(root).despawn();
        }
        spawn_the_screen(&mut commands, camera.single().ok(), &font.0, &shown);
        return;
    }

    for (entity, item, mut button, checked) in &mut buttons {
        let chosen = match item {
            Item::Class(class) => *class == shown.class,
            Item::Tab(kind, index) => shown.in_use[kind_index(*kind)] == *index,
            Item::Back | Item::HatPage(_) | Item::Row(_) | Item::Tile(..) => continue,
        };
        if button.swatch != swatch_of(chosen) {
            button.swatch = swatch_of(chosen);
        }
        if let Item::Tab(..) = item
            && chosen != checked
        {
            match chosen {
                true => commands.entity(entity).insert(Checked),
                false => commands.entity(entity).remove::<Checked>(),
            };
        }
    }
    for (says, mut text) in &mut texts {
        let words = match says {
            Says::Class => shown.class.name(),
            Says::Stats => shown.stats.clone(),
            Says::Row(row) => shown.rows.iter().find(|shown| shown.row == *row).map(|shown| shown.name.clone()).unwrap_or_default(),
            Says::DefaultName(kind) => shown.default_names[kind_index(*kind)].clone(),
        };
        if text.0 != words {
            text.0 = words;
        }
    }
    for (row, mut picture) in &mut pictures {
        let model = shown.rows.iter().find(|shown| shown.row == row.0).and_then(|shown| shown.model.clone());
        if picture.0 != model {
            picture.0 = model;
        }
    }
    for mut picture in &mut portraits {
        let image = shown.portrait.clone().map(ImageNode::new).unwrap_or_default().image;
        if picture.image != image {
            picture.image = image;
        }
    }
    // Set before `take_the_names` runs, which would copy the last loadout's name into this one.
    for (field, mut text) in &mut fields {
        let name = &shown.names[kind_index(field.0)];
        if text.value().to_string() != *name {
            text.pending_edits.clear();
            text.editor.set_text(name);
            text.queue_edit(bevy::text::TextEdit::TextEnd(false));
        }
    }

    let picked = |shown: &Shown| shown.rows.iter().find(|row| !row.tiles.is_empty()).cloned();
    let picker_changed = before.as_ref().and_then(picked) != picked(&shown);
    if picker_changed {
        for picker in &pickers {
            commands.entity(picker).despawn();
        }
    }
    for (entity, line, mut node) in &mut lines {
        let row = shown.rows.iter().find(|row| row.row == line.0);
        let display = match row {
            Some(_) => Display::Flex,
            None => Display::None,
        };
        if node.display != display {
            node.display = display;
        }
        if picker_changed && let Some(row) = row.filter(|row| !row.tiles.is_empty()) {
            commands.entity(entity).with_children(|line| spawn_the_picker(line, &font.0, row));
        }
    }
}

fn button(item: Item, chosen: bool, node: Node) -> impl Bundle {
    let swatch = swatch_of(chosen);
    (item, PlateButton::new(swatch), Plate::new(swatch), Pickable::default(), node)
}

/// [`fill_the_pictures`] sets the picture.
fn picture_node(model: &Option<String>, size: f32) -> impl Bundle {
    (PictureOf(model.clone()), ImageNode::default(), Node { width: Val::Px(size), height: Val::Px(size), ..default() }, Pickable::IGNORE)
}

fn fill_the_pictures(thumbnails: Option<Res<Thumbnails>>, mut pictures: Query<(&PictureOf, &mut ImageNode)>) {
    let Some(thumbnails) = thumbnails else { return };
    for (of, mut node) in &mut pictures {
        let picture = of.0.as_deref().and_then(|model| thumbnails.prop(model)).cloned().unwrap_or_else(|| ImageNode::default().image);
        if node.image != picture {
            node.image = picture;
        }
    }
}

fn row_button_node() -> Node {
    Node {
        width: Val::Px(SLOT_WIDTH),
        flex_direction: FlexDirection::Row,
        align_items: AlignItems::Center,
        column_gap: Val::Px(12.0),
        padding: UiRect { left: Val::Px(ZONE_STROKE + 14.0), ..plate_button_node().padding },
        ..plate_button_node()
    }
}

fn spawn_the_screen(commands: &mut Commands, camera: Option<Entity>, font: &Handle<Font>, shown: &Shown) {
    let ink = panel_swatch().text();
    let mut root = commands.spawn((
        ScreenRoot,
        GlobalZIndex(SCREEN_LAYER),
        Node {
            position_type: PositionType::Absolute,
            width: Val::Percent(100.0),
            height: Val::Percent(100.0),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            ..default()
        },
    ));
    if let Some(camera) = camera {
        root.insert(UiTargetCamera(camera));
    }
    root.with_children(|root| {
        root.spawn((menu_panel(), ScreenPanel)).with_children(|panel| {
            if let Some(page) = &shown.hats {
                spawn_hat_page(panel, font, page);
                return;
            }
            panel.spawn(Node { flex_direction: FlexDirection::Row, column_gap: Val::Px(COLUMN_GAP), ..default() }).with_children(|columns| {
                columns
                    .spawn(Node { flex_direction: FlexDirection::Column, row_gap: Val::Px(ROW_GAP), margin: UiRect::right(Val::Px(LIST_ROOM)), ..default() })
                    .with_children(|list| {
                        for &class in &shown.classes {
                            let node = Node { width: Val::Px(CLASS_WIDTH), ..plate_button_node() };
                            list.spawn((button(Item::Class(class), class == shown.class, node), HugsTheEdge::Left))
                                .with_child(plate_text(font, class.name(), TEXT_SIZE));
                        }
                    });

                columns
                    .spawn(Node { flex_direction: FlexDirection::Column, align_items: AlignItems::Center, row_gap: Val::Px(ROW_GAP), ..default() })
                    .with_children(|middle| {
                        let image = shown.portrait.clone().map(ImageNode::new).unwrap_or_default();
                        middle
                            .spawn((PortraitPicture, image, Node { width: Val::Px(PORTRAIT.x), height: Val::Px(PORTRAIT.y), ..default() }))
                            .observe(|press: On<PointerPress>, mut portrait: ResMut<Portrait>| {
                                if press.button == PointerButton::Primary {
                                    portrait.spin = Spin::default();
                                }
                            })
                            .observe(drag_portrait)
                            .observe(|end: On<PointerDragEnd>, mut portrait: ResMut<Portrait>| {
                                if end.button == PointerButton::Primary {
                                    portrait.spin.dragging = false;
                                }
                            })
                            .observe(|_: On<PointerCancel>, mut portrait: ResMut<Portrait>| portrait.spin = Spin::default());
                        middle.spawn((Says::Class, hud_text(font, shown.class.name(), ITEM_SIZE, ink)));
                        let no_wrap = TextLayout { linebreak: bevy::text::LineBreak::NoWrap, ..default() };
                        middle.spawn((Says::Stats, hud_text(font, shown.stats.clone(), TEXT_SIZE, ink), no_wrap));
                    });

                columns.spawn(Node { flex_direction: FlexDirection::Column, row_gap: Val::Px(ROW_GAP), margin: UiRect::right(Val::Px(RIGHT_ROOM)), ..default() }).with_children(|right| {
                    for (kind, title) in [(Kind::Weapons, get!("loadouts.weapons")), (Kind::Cosmetics, get!("loadouts.cosmetics"))] {
                        let in_use = shown.in_use[kind_index(kind)];
                        right.spawn(hud_text(font, title, ITEM_SIZE, ink));
                        right.spawn(Node { flex_direction: FlexDirection::Row, align_items: AlignItems::Center, column_gap: Val::Px(16.0), ..default() }).with_children(|line| {
                            line.spawn((PlateRow, RadioGroup, plate_row_node())).with_children(|tabs| {
                                for index in 0..LOADOUTS {
                                    let mut tab = tabs.spawn((button(Item::Tab(kind, index), index == in_use, plate_button_node()), RadioButton));
                                    if index == in_use {
                                        tab.insert(Checked);
                                    }
                                    tab.with_child(plate_text(font, (index + 1).to_string(), TEXT_SIZE));
                                }
                            });
                            name_field(line, font, kind, &shown.default_names[kind_index(kind)], &shown.names[kind_index(kind)]);
                        });
                        let rows = match kind {
                            Kind::Weapons => Slot::ALL.map(Row::Weapon).to_vec(),
                            Kind::Cosmetics => vec![Row::Hat],
                        };
                        for row in rows {
                            slot_row(right, font, ink, row, shown.rows.iter().find(|shown| shown.row == row));
                        }
                    }
                });
            });
            panel.spawn(Node { justify_content: JustifyContent::FlexEnd, margin: UiRect::top(Val::Px(ROW_GAP)), ..default() }).with_children(|foot| {
                foot.spawn((button(Item::Back, true, Node { width: Val::Px(CLASS_WIDTH), ..plate_button_node() }), HugsTheEdge::Right))
                    .with_child(plate_text(font, get!("loadouts.back"), TEXT_SIZE));
            });
        });
    });
}

fn name_field(line: &mut ChildSpawnerCommands, font: &Handle<Font>, kind: Kind, default_name: &str, name: &str) {
    let swatch = Swatch::neutral();
    let text_font = TextFont { font: font.into(), font_size: bevy::text::FontSize::Px(TEXT_SIZE), ..default() };
    line.spawn((
        Plate::new(swatch),
        Node {
            width: Val::Px(NAME_WIDTH),
            padding: UiRect {
                left: Val::Px(ZONE_STROKE + 16.0),
                right: Val::Px(ZONE_STROKE + ZONE_DROP.x + 16.0),
                top: Val::Px(ZONE_STROKE + 8.0),
                bottom: Val::Px(ZONE_STROKE + ZONE_DROP.y + 8.0),
            },
            ..default()
        },
    ))
    .with_children(|plate| {
        plate.spawn((
            DefaultName(kind),
            Says::DefaultName(kind),
            Text::new(default_name),
            text_font.clone(),
            TextColor(swatch.text().with_alpha(0.45)),
            Node { position_type: PositionType::Absolute, ..default() },
            Pickable::IGNORE,
            match name.is_empty() {
                true => Visibility::Inherited,
                false => Visibility::Hidden,
            },
        ));
        plate.spawn((
            NameField(kind),
            TextInput,
            EditableText { max_characters: Some(NAME_LIMIT), ..EditableText::new(name) },
            text_font,
            TextColor(swatch.text()),
            TabIndex(0),
            Pickable::default(),
            Node { width: Val::Percent(100.0), ..default() },
        ));
    });
}

fn label_of(row: Row) -> String {
    match row {
        Row::Weapon(slot) => slot.name(),
        Row::Hat => get!("loadouts.hat"),
    }
}

fn slot_row(right: &mut ChildSpawnerCommands, font: &Handle<Font>, ink: Color, row: Row, shown: Option<&ShownRow>) {
    let display = match shown {
        Some(_) => Display::Flex,
        None => Display::None,
    };
    right.spawn((RowLine(row), Node { display, flex_direction: FlexDirection::Row, align_items: AlignItems::Center, ..default() })).with_children(|line| {
        line.spawn((hud_text(font, label_of(row), TEXT_SIZE, ink), Node { width: Val::Px(LABEL_WIDTH), ..default() }));
        line.spawn(button(Item::Row(row), true, row_button_node())).with_children(|button| {
            button.spawn((RowPicture(row), picture_node(&shown.and_then(|shown| shown.model.clone()), ROW_PICTURE)));
            button.spawn((Says::Row(row), plate_text(font, shown.map(|shown| shown.name.clone()).unwrap_or_default(), TEXT_SIZE)));
        });
        if let Some(shown) = shown.filter(|shown| !shown.tiles.is_empty()) {
            spawn_the_picker(line, font, shown);
        }
    });
}

fn spawn_hat_page(panel: &mut ChildSpawnerCommands, font: &Handle<Font>, page: &HatPage) {
    let ink = panel_swatch().text();
    let side = UiRect::horizontal(Val::Px(46.0));
    let line = || Node {
        margin: side, align_items: AlignItems::Center, justify_content: JustifyContent::SpaceBetween, ..default()
    };
    panel.spawn(line()).with_children(|header| {
        header.spawn(hud_text(font, get!("loadouts.hats"), ITEM_SIZE, ink));
        header.spawn(hud_text(font, format!("{} / {}", page.index + 1, page.count), TEXT_SIZE, ink));
    });
    // Keep the controls in place even on a nearly empty last page.
    for start in (0..HATS_PER_PAGE).step_by(HAT_COLUMNS) {
        panel.spawn(Node {
            margin: side, width: Val::Px(1060.0), height: Val::Px(174.0), column_gap: Val::Px(10.0), ..default()
        }).with_children(|line| {
            for tile in page.tiles.iter().skip(start).take(HAT_COLUMNS) {
                let node = Node {
                    width: Val::Px(204.0), height: Val::Px(174.0), padding: UiRect::all(Val::Px(18.0)),
                    overflow: Overflow::clip(), ..plate_button_node()
                };
                line.spawn(button(Item::Tile(Row::Hat, tile.choice.clone()), tile.chosen, node)).with_children(|card| {
                    card.spawn(picture_node(&tile.model, 96.0));
                    card.spawn((plate_text(font, tile.name.clone(), 18.0), TextLayout { justify: Justify::Center, ..default() }));
                });
            }
        });
    }
    panel.spawn(line()).with_children(|foot| {
        let mut action = |item, label, chosen| {
            foot.spawn(button(item, chosen, Node { width: Val::Px(204.0), ..plate_button_node() }))
                .with_child(plate_text(font, label, TEXT_SIZE));
        };
        action(Item::Back, get!("loadouts.back"), true);
        if page.count > 1 {
            action(Item::HatPage((page.index + page.count - 1) % page.count), get!("loadouts.previous"), true);
            action(Item::HatPage((page.index + 1) % page.count), get!("loadouts.next"), true);
        }
        action(Item::Tile(Row::Hat, Choice::Empty), get!("loadouts.empty"), page.bare);
    });
}

fn spawn_the_picker(line: &mut ChildSpawnerCommands, font: &Handle<Font>, row: &ShownRow) {
    line.spawn((
        Picker,
        Plate::new(panel_swatch()),
        // Over the plate's own `IGNORE`, so a click between tiles does not reach a row beneath.
        Pickable::default(),
        GlobalZIndex(PICKER_LAYER),
        Popover {
            positions: [PopoverSide::Bottom, PopoverSide::Top].map(|side| PopoverPlacement { side, align: PopoverAlign::End, gap: 4.0 }).into(),
            window_margin: WINDOW_MARGIN,
        },
        Node {
            position_type: PositionType::Absolute,
            max_width: Val::Px(PICKER_WIDTH),
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::Wrap,
            column_gap: Val::Px(ROW_GAP),
            row_gap: Val::Px(ROW_GAP),
            padding: UiRect {
                left: Val::Px(ZONE_STROKE + 22.0),
                right: Val::Px(ZONE_STROKE + ZONE_DROP.x + 22.0),
                top: Val::Px(ZONE_STROKE + 12.0),
                bottom: Val::Px(ZONE_STROKE + ZONE_DROP.y + 12.0),
            },
            ..default()
        },
    ))
    .with_children(|picker| {
        for tile in &row.tiles {
            let padding = UiRect { left: Val::Px(ZONE_STROKE + 8.0), right: Val::Px(ZONE_STROKE + ZONE_DROP.x + 8.0), bottom: Val::Px(ZONE_STROKE + ZONE_DROP.y + 14.0), ..plate_button_node().padding };
            let node = Node { width: Val::Px(TILE_WIDTH), row_gap: Val::Px(4.0), padding, ..plate_button_node() };
            picker.spawn(button(Item::Tile(row.row, tile.choice.clone()), tile.chosen, node)).with_children(|button| {
                button.spawn(picture_node(&tile.model, TILE_PICTURE));
                button.spawn((plate_text(font, tile.name.clone(), 16.0), TextLayout { justify: Justify::Center, ..default() }));
            });
        }
    });
}

fn use_tab(screen: &mut LoadoutScreen, loadouts: &mut PlayerLoadouts, kind: Kind, index: usize) {
    let class = screen.class;
    let of_class = loadouts.of(class);
    let in_use = match kind {
        Kind::Weapons => of_class.weapons_in_use(),
        Kind::Cosmetics => of_class.cosmetics_in_use(),
    };
    if in_use == index {
        return;
    }
    match kind {
        Kind::Weapons => loadouts.edit(class).use_weapons(index),
        Kind::Cosmetics => loadouts.edit(class).use_cosmetics(index),
    }
    screen.picking = None;
}

/// A tile equal to the class default is `Default`, so the slot follows a later change to it.
fn chosen_by(catalog: Option<&WeaponCatalog>, class: Class, row: Row, tile: Choice) -> Choice {
    let Some(loadout) = catalog.and_then(|catalog| catalog.loadout(class)) else { return tile };
    let default = match row {
        Row::Weapon(slot) => loadout.at(slot).and_then(|choices| choices.default).and_then(|id| Some(catalog?.get(id)?.key.clone())),
        Row::Hat => loadout.hat.clone(),
    };
    let is_default = match (&tile, &default) {
        (Choice::Named(key), Some(default)) => key == default,
        (Choice::Empty, None) => true,
        _ => false,
    };
    match is_default {
        true => Choice::Default,
        false => tile,
    }
}

fn click(
    activated: On<ButtonActivated>,
    items: Query<&Item>,
    catalog: Option<Res<WeaponCatalog>>,
    mut screen: ResMut<LoadoutScreen>,
    mut loadouts: ResMut<PlayerLoadouts>,
) {
    let Ok(item) = items.get(activated.entity) else { return };
    match item.clone() {
        Item::Class(class) => {
            if screen.class != class {
                screen.class = class;
                screen.picking = None;
                screen.carried = None;
            }
        }
        Item::Back if screen.picking == Some(Row::Hat) => screen.picking = None,
        Item::Back => screen.open = false,
        Item::HatPage(index) => screen.hat_page = Some(index),
        Item::Tab(kind, index) => use_tab(&mut screen, &mut loadouts, kind, index),
        Item::Row(row) => {
            screen.hat_page = None;
            screen.picking = (screen.picking != Some(row)).then_some(row);
            if let Row::Weapon(slot) = row {
                screen.carried = Some(slot);
            }
        }
        Item::Tile(row, choice) => {
            let class = screen.class;
            let choice = chosen_by(catalog.as_deref(), class, row, choice);
            let of_class = loadouts.edit(class);
            match row {
                Row::Weapon(slot) => {
                    let in_use = of_class.weapons_in_use();
                    of_class.weapons[in_use].set(slot, choice);
                }
                Row::Hat => {
                    let in_use = of_class.cosmetics_in_use();
                    of_class.cosmetics[in_use].hat = choice;
                }
            }
            screen.picking = None;
        }
    }
}

/// Read from the keymap, since no action fires while a field has the keyboard.
fn leave_the_field(input: On<FocusedInput<KeyboardInput>>, fields: Query<(), With<NameField>>, keymap: Res<Keymap>, mut focus: ResMut<InputFocus>) {
    let pressed = Input::Key(input.input.key_code);
    let leaves = [Action::Confirm, Action::Cancel].into_iter().any(|action| keymap.chords(action).iter().any(|chord| chord.input == pressed));
    if leaves && fields.contains(input.focused_entity) {
        focus.clear();
    }
}

/// A typed name goes to the loadout in use. Compared first, so a still field saves nothing.
fn take_the_names(
    screen: Res<LoadoutScreen>,
    mut loadouts: ResMut<PlayerLoadouts>,
    fields: Query<(&NameField, &EditableText)>,
    mut defaults: Query<(&DefaultName, &mut Visibility)>,
) {
    if !screen.open {
        return;
    }
    for (field, text) in &fields {
        let typed: String = text.value().to_string();
        let of_class = loadouts.of(screen.class);
        let held = match field.0 {
            Kind::Weapons => &of_class.weapons[of_class.weapons_in_use()].name,
            Kind::Cosmetics => &of_class.cosmetics[of_class.cosmetics_in_use()].name,
        };
        if *held != typed {
            let of_class = loadouts.edit(screen.class);
            match field.0 {
                Kind::Weapons => of_class.weapons[of_class.weapons_in_use()].name = typed.clone(),
                Kind::Cosmetics => of_class.cosmetics[of_class.cosmetics_in_use()].name = typed.clone(),
            }
        }
        let wanted = match typed.is_empty() {
            true => Visibility::Inherited,
            false => Visibility::Hidden,
        };
        for (default, mut visibility) in &mut defaults {
            if default.0 as u8 == field.0 as u8 && *visibility != wanted {
                *visibility = wanted;
            }
        }
    }
}

fn fit_the_panel(windows: Query<&Window, With<bevy::window::PrimaryWindow>>, mut panels: Query<(&ComputedNode, &mut UiTransform), With<ScreenPanel>>) {
    let Ok(window) = windows.single() else { return };
    for (computed, mut transform) in &mut panels {
        let size = computed.size() * computed.inverse_scale_factor();
        if size == Vec2::ZERO {
            continue;
        }
        let scale = Vec2::splat(fitting_scale(size, window.size()));
        if transform.scale != scale {
            transform.scale = scale;
        }
    }
}

/// The panel's left side is at its box's edge at the bottom, and its right side at the top. Each
/// is `LEAN` further in per pixel toward the other end.
fn hug_the_edges(
    panels: Query<(&UiGlobalTransform, &ComputedNode), With<ScreenPanel>>,
    mut buttons: Query<(&HugsTheEdge, &UiGlobalTransform, &ComputedNode, &mut UiTransform), Without<ScreenPanel>>,
) {
    let Ok((panel_at, panel)) = panels.single() else { return };
    let to_logical = panel.inverse_scale_factor() / panel_at.to_scale_angle_translation().0.y.abs().max(f32::EPSILON);
    let half = panel.size() * 0.5 * panel.inverse_scale_factor();
    if half == Vec2::ZERO {
        return;
    }
    for (side, at, computed, mut transform) in &mut buttons {
        let from_center = (at.translation - panel_at.translation) * to_logical;
        let half_width = computed.size().x * 0.5 * computed.inverse_scale_factor();
        let moved = match transform.translation.x {
            Val::Px(moved) => moved,
            _ => 0.0,
        };
        let wanted = match side {
            HugsTheEdge::Left => -half.x + LEAN * (half.y - from_center.y) + EDGE_GAP + half_width,
            HugsTheEdge::Right => half.x - LEAN * (half.y + from_center.y) - EDGE_GAP - half_width,
        };
        let x = Val::Px((moved + wanted - from_center.x).round());
        if transform.translation.x != x {
            transform.translation.x = x;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((bevy::state::app::StatesPlugin, bevy::input::InputPlugin));
        app.init_resource::<Time<Real>>().insert_state(AppMode::MainMenu);
        app.insert_resource(crate::common::weapon_file::default_catalog());
        app.insert_resource(PackAssets::new(Box::new(crate::common::assets::NativeFiles)));
        app.add_plugins(LoadoutScreenPlugin);
        app.world_mut().resource_mut::<LoadoutScreen>().open = true;
        app.update();
        app
    }

    #[test]
    fn dragging_the_picture_turns_the_body_and_a_pause_stops_the_flick() {
        use bevy::camera::NormalizedRenderTarget;
        use bevy::picking::events::Pointer;
        use bevy::picking::pointer::{Location, PointerId};
        use std::time::Duration;

        let mut app = app();
        app.insert_resource(ClassBuilds::shipped()).init_resource::<Assets<Image>>();
        app.update();
        let world = app.world_mut();
        let picture = world.query_filtered::<Entity, With<PortraitPicture>>().single(world).unwrap();
        let body = world.resource::<Portrait>().body.unwrap();
        let mut node = world.get_mut::<ComputedNode>(picture).unwrap();
        node.size = PORTRAIT * 2.0;
        node.inverse_scale_factor = 0.5;
        let target = NormalizedRenderTarget::None { width: 800, height: 600 };
        let pointer = Pointer::new(PointerId::Mouse, Location { target, position: Vec2::ZERO });
        let delta = Vec2::new(PORTRAIT.x / 2.0, 110.0);
        let button = PointerButton::Primary;
        world.resource_mut::<Time<Real>>().advance_by(Duration::from_millis(16));
        world.trigger(PointerDrag { entity: picture, pointer: pointer.clone(), button, distance: delta, delta });
        app.update();
        let expected = Quat::from_rotation_y(TURN + std::f32::consts::FRAC_PI_2);
        assert!(app.world().get::<Transform>(body).unwrap().rotation.abs_diff_eq(expected, 1e-5));
        for _ in 0..20 {
            app.update();
        }
        app.world_mut().trigger(PointerDragEnd { entity: picture, pointer, button, distance: delta });
        app.update();
        assert_eq!(app.world().resource::<Portrait>().spin.speed, 0.0);
        assert!(app.world().get::<Transform>(body).unwrap().rotation.abs_diff_eq(expected, 1e-5));
    }

    #[test]
    fn a_flick_coasts_in_either_direction_and_stops_at_the_same_angle_across_frame_rates() {
        let coast = |dx: f32, hz: usize| {
            let mut spin = Spin::default();
            spin.drag(dx, PORTRAIT.x);
            spin.dragging = false;
            assert_eq!(spin.step(0.016).signum(), dx.signum());
            let mut angle = 0.0;
            for _ in 0..2 * hz {
                let speed = spin.speed.abs();
                angle += spin.step(1.0 / hz as f32);
                assert!(spin.speed.abs() <= speed);
            }
            assert_eq!(spin.speed, 0.0);
            angle
        };
        let right = coast(60.0, 30);
        assert!(right > 1.0);
        assert!((right + coast(-60.0, 144)).abs() < 1e-4);
    }

    fn item(app: &mut App, wanted: Item) -> Entity {
        let mut items = app.world_mut().query::<(Entity, &Item)>();
        items.iter(app.world()).find(|(_, item)| **item == wanted).map(|(entity, _)| entity).unwrap_or_else(|| panic!("no {wanted:?} on the screen"))
    }

    fn press(app: &mut App, wanted: Item) {
        let entity = item(app, wanted);
        app.world_mut().trigger(ButtonActivated { entity });
        app.update();
    }

    #[test]
    fn a_tab_click_changes_the_number_in_use() {
        let mut app = app();
        press(&mut app, Item::Tab(Kind::Weapons, 2));
        press(&mut app, Item::Tab(Kind::Cosmetics, 4));
        let of_class = app.world().resource::<PlayerLoadouts>().of(Class::SHIPPED[0]);
        assert_eq!((of_class.weapons_in_use(), of_class.cosmetics_in_use()), (2, 4));
        let tab = item(&mut app, Item::Tab(Kind::Weapons, 2));
        assert!(app.world().get::<Checked>(tab).is_some(), "the tab in use is not the checked one");
    }

    #[test]
    fn a_press_respawns_no_node_and_a_class_without_a_slot_lays_no_row_out() {
        let mut app = app();
        let root = app.world_mut().query_filtered::<Entity, With<ScreenRoot>>().single(app.world()).unwrap();
        let primary = item(&mut app, Item::Row(Row::Weapon(Slot::Primary)));
        press(&mut app, Item::Tab(Kind::Weapons, 3));
        press(&mut app, Item::Class(Class::Scout));
        assert_eq!(app.world_mut().query_filtered::<Entity, With<ScreenRoot>>().single(app.world()).unwrap(), root);
        assert_eq!(item(&mut app, Item::Row(Row::Weapon(Slot::Primary))), primary);

        let mut lines = app.world_mut().query::<(&RowLine, &Node)>();
        let laid_out: Vec<Row> = lines.iter(app.world()).filter(|(_, node)| node.display != Display::None).map(|(line, _)| line.0).collect();
        assert_eq!(laid_out, rows_of(app.world().resource::<WeaponCatalog>(), Class::Scout));
        let scout = item(&mut app, Item::Class(Class::Scout));
        assert_eq!(app.world().get::<PlateButton>(scout).unwrap().swatch, swatch_of(true));
    }

    #[test]
    fn a_name_field_shows_the_name_of_the_loadout_in_use() {
        let mut app = app();
        let class = Class::SHIPPED[0];
        app.world_mut().resource_mut::<PlayerLoadouts>().edit(class).weapons[2].name = "Rockets".into();
        press(&mut app, Item::Tab(Kind::Weapons, 2));
        let mut fields = app.world_mut().query::<(&NameField, &EditableText)>();
        let shown: Vec<String> = fields.iter(app.world()).filter(|(field, _)| field.0 == Kind::Weapons).map(|(_, text)| text.value().to_string()).collect();
        assert_eq!(shown, vec!["Rockets".to_owned()]);
        press(&mut app, Item::Tab(Kind::Weapons, 0));
        let of_class = app.world().resource::<PlayerLoadouts>().of(class);
        assert_eq!((of_class.weapons[0].name.as_str(), of_class.weapons[2].name.as_str()), ("", "Rockets"), "a name followed the tab");
    }

    #[test]
    fn a_slot_with_nothing_permitted_has_no_row() {
        let catalog = crate::common::weapon_file::default_catalog();
        assert_eq!(rows_of(&catalog, Class::Scout), vec![Row::Weapon(Slot::Secondary), Row::Weapon(Slot::Melee), Row::Hat]);
    }

    #[test]
    fn hat_pages_are_bounded_and_reopen_at_the_worn_hat() {
        let mut app = app();
        app.world_mut().resource_mut::<LoadoutScreen>().hats = (0..=2 * HATS_PER_PAGE).map(|i| format!("hat_{i}")).collect();
        press(&mut app, Item::Row(Row::Hat));
        let mut items = app.world_mut().query::<&Item>();
        let mut count = |app: &App| items.iter(app.world()).filter(|item| matches!(item, Item::Tile(Row::Hat, Choice::Named(_)))).count();
        assert_eq!(count(&app), HATS_PER_PAGE);
        press(&mut app, Item::HatPage(1));
        press(&mut app, Item::HatPage(2));
        assert_eq!(count(&app), 1);
        let last = Item::Tile(Row::Hat, Choice::Named(format!("hat_{}", 2 * HATS_PER_PAGE)));
        press(&mut app, last.clone());
        press(&mut app, Item::Row(Row::Hat));
        item(&mut app, last);
        press(&mut app, Item::Back);
        item(&mut app, Item::Row(Row::Hat));
    }

    #[test]
    fn a_tile_sets_the_slot_and_empty_empties_it() {
        let mut app = app();
        press(&mut app, Item::Class(Class::Mercenary));
        press(&mut app, Item::Row(Row::Weapon(Slot::Primary)));
        press(&mut app, Item::Tile(Row::Weapon(Slot::Primary), Choice::Named("shotgun".into())));
        press(&mut app, Item::Row(Row::Hat));
        press(&mut app, Item::Tile(Row::Hat, Choice::Named("top_hat".into())));
        let chosen = app.world().resource::<PlayerLoadouts>().in_use(Class::Mercenary);
        assert_eq!(*chosen.at(Slot::Primary), Choice::Named("shotgun".into()));
        assert_eq!(chosen.hat, Choice::Named("top_hat".into()));

        press(&mut app, Item::Row(Row::Weapon(Slot::Secondary)));
        press(&mut app, Item::Tile(Row::Weapon(Slot::Secondary), Choice::Named("rocket_launcher".into())));
        press(&mut app, Item::Row(Row::Hat));
        press(&mut app, Item::Tile(Row::Hat, Choice::Empty));
        let chosen = app.world().resource::<PlayerLoadouts>().in_use(Class::Mercenary);
        assert_eq!((chosen.at(Slot::Secondary).clone(), chosen.hat), (Choice::Default, Choice::Default), "a tile for the class's default wrote a choice");
        assert_eq!(app.world().resource::<LoadoutScreen>().picking, None, "the picker stayed up after a choice");
    }

    #[test]
    fn the_screen_goes_with_back_and_with_the_main_menu() {
        let mut app = app();
        press(&mut app, Item::Back);
        assert!(app.world_mut().query::<&ScreenRoot>().iter(app.world()).next().is_none());

        app.world_mut().resource_mut::<LoadoutScreen>().open = true;
        app.world_mut().resource_mut::<NextState<AppMode>>().set(AppMode::Editor);
        app.update();
        app.update();
        assert!(!app.world().resource::<LoadoutScreen>().open);
    }

    #[test]
    fn a_hat_is_told_by_its_top_level_archetype() {
        assert!(is_a_hat_file(b"name = \"x\"\narchetype = \"hat\"\n[[features]]\n"));
        assert!(!is_a_hat_file(b"name = \"x\"\n[[features]]\narchetype = \"hat\"\n"));
        assert!(!is_a_hat_file(b"archetype = \"pickup\"\n"));
        let packs = PackAssets::new(Box::new(crate::common::assets::NativeFiles));
        assert_eq!(hats_in(&packs).iter().filter(|hat| *hat == "top_hat").count(), 1);
    }

    #[test]
    fn the_panel_fits_the_window_safe_zone() {
        let window = Vec2::new(1280.0, 720.0);
        let panel = Vec2::new(2000.0, 1500.0);
        let fitted = panel * fitting_scale(panel, window);
        assert!(fitted.x <= window.x - 2.0 * WINDOW_MARGIN + 0.5 && fitted.y <= window.y - 2.0 * WINDOW_MARGIN + 0.5);
        assert_eq!(fitting_scale(Vec2::new(600.0, 400.0), window), 1.0);
    }
}
