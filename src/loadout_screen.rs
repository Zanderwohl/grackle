//! The loadout screen, opened from the title screen's Loadouts plate: a class list, a portrait,
//! and the class's five weapon loadouts and five cosmetic loadouts, each with a name and a row
//! per slot. It edits [`PlayerLoadouts`], which [`PlayerLoadoutsFilePlugin`] saves. See
//! [the plan](../documentation/loadouts.md).
//!
//! The nodes are rebuilt whenever what they show changes ([`Shown`]). A loadout's name is left
//! out of that, so typing one does not replace the field being typed in.
//!
//! [`PlayerLoadoutsFilePlugin`]: crate::common::player_loadouts::PlayerLoadoutsFilePlugin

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
use crate::game::hud::{hud_text, WINDOW_MARGIN, ZONE_DROP, ZONE_STROKE};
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
/// Logical pixels the columns start right of the panel's padding: the panel is tall, and its left
/// side slants in by about this much from bottom to top.
const SLANT_ROOM: f32 = 64.0;
const CLASS_WIDTH: f32 = 220.0;
const LABEL_WIDTH: f32 = 130.0;
const SLOT_WIDTH: f32 = 330.0;
const NAME_WIDTH: f32 = 250.0;
const TEXT_SIZE: f32 = 22.0;
const ROW_PICTURE: f32 = 40.0;
const TILE_PICTURE: f32 = 72.0;
const TILE_WIDTH: f32 = 130.0;
const PICKER_WIDTH: f32 = 4.0 * TILE_WIDTH + 60.0;
/// Logical pixels; the image is drawn at twice this.
const PORTRAIT: Vec2 = Vec2::new(240.0, 336.0);
/// Meters of the body shown top to bottom, as the class picker's portraits show.
const VIEW_HEIGHT: f32 = 2.4;
const FLOOR_MARGIN: f32 = 0.08;
/// Beside the class picker's studio, which is never up with this screen.
const STUDIO: Vec3 = Vec3::new(20_000.0, -10_000.0, 20_400.0);
const CAMERA_DISTANCE: f32 = 6.0;
const TURN: f32 = -0.45;
/// Below the class picker's portrait cameras.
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
    /// The weapon row last clicked, whose weapon the portrait carries.
    carried: Option<Slot>,
    picking: Option<Row>,
    /// Every `hat` prop in this machine's packs, listed as the screen opens.
    hats: Vec<String>,
}

impl Default for LoadoutScreen {
    fn default() -> Self {
        Self { open: false, class: Class::SHIPPED[0], carried: None, picking: None, hats: Vec::new() }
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
    Tile(Row, Choice),
}

#[derive(Component)]
struct ScreenRoot;

/// The plate everything stands on, scaled down to stay inside the window safe zone.
#[derive(Component)]
struct ScreenPanel;

#[derive(Component, Clone, Copy)]
struct NameField(Kind);

/// A node showing the thumbnail of this prop, once there is one.
#[derive(Component)]
struct PictureOf(Option<String>);

/// "Loadout 3", shown in a name field that is blank.
#[derive(Component, Clone, Copy)]
struct DefaultName(Kind);

#[derive(Debug, Clone, PartialEq)]
struct Tile {
    /// What clicking it chooses.
    choice: Choice,
    name: String,
    /// The prop pictured.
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

/// Everything the nodes are built from, compared to decide a rebuild.
#[derive(Debug, Clone, PartialEq)]
struct Shown {
    classes: Vec<Class>,
    class: Class,
    stats: String,
    in_use: [usize; 2],
    rows: Vec<ShownRow>,
    portrait: Option<Handle<Image>>,
}

/// The body, camera, lights and image of the portrait, stood while the screen is open.
#[derive(Resource, Default)]
struct Portrait {
    class: Option<Class>,
    entities: Vec<Entity>,
    body: Option<Entity>,
    image: Option<Handle<Image>>,
}

pub struct LoadoutScreenPlugin;

impl Plugin for LoadoutScreenPlugin {
    fn build(&self, app: &mut App) {
        keybind::ensure(app);
        app.init_resource::<LoadoutScreen>()
            .init_resource::<Portrait>()
            .init_resource::<DisplayFont>()
            .init_resource::<PlayerLoadouts>()
            .add_observer(click)
            .add_observer(leave_the_field)
            .add_systems(
                Update,
                (open_or_close, stand_the_portrait, dress_the_portrait, want_pictures, show_or_hide, fill_the_pictures, take_the_names).chain(),
            )
            .add_systems(PostUpdate, fit_the_panel.after(bevy::ui::UiSystems::Layout))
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

/// Lists the hats as the screen opens, and closes the picker, then the screen, on Escape.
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

/// A slot the class permits nothing in has no row.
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
                    let tiles = screen.hats.iter().map(|hat| hat_tile(hat, worn == Some(hat)));
                    let current = worn.map(|hat| hat_tile(hat, true));
                    (get!("loadouts.hat"), current, tiles.chain([empty_tile(worn.is_none())]).collect::<Vec<_>>())
                }
            };
            let current = current.unwrap_or_else(|| empty_tile(true));
            ShownRow { row, label, name: current.name, model: current.model, tiles: if picking { tiles } else { Vec::new() } }
        })
        .collect()
}

/// The models whose pictures the class's rows and pickers show.
fn models_shown(screen: &LoadoutScreen, catalog: &WeaponCatalog) -> Vec<String> {
    let weapons = catalog
        .loadout(screen.class)
        .into_iter()
        .flat_map(|loadout| loadout.slots.iter().flat_map(|(_, choices)| choices.permitted.iter()))
        .filter_map(|id| catalog.get(*id)?.model.clone());
    weapons.chain(screen.hats.iter().cloned()).collect()
}

fn source_of(name: &str) -> Option<PathBuf> {
    default_packs().iter().rev().map(|pack| pack.join("props").join(format!("{name}.gpp"))).find(|path| path.exists())
}

/// A cached picture is read from disk; without one a prop is baked, at most one a frame.
#[allow(clippy::too_many_arguments)]
fn want_pictures(
    screen: Res<LoadoutScreen>,
    catalog: Option<Res<WeaponCatalog>>,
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
    let (Some(catalog), Some(mut thumbnails), Some(packs), Some(mut cache)) = (catalog, thumbnails, packs, cache) else { return };
    let (Some(mut surfaces), Some(mut meshes), Some(mut materials), Some(mut clips)) = (surfaces, meshes, materials, clips) else { return };
    let mut to_bake = None;
    for name in models_shown(&screen, &catalog) {
        if thumbnails.prop(&name).is_some() || cache.knows(&name) {
            continue;
        }
        let Some(source) = sources.entry(name.clone()).or_insert_with(|| source_of(&name)).clone() else { continue };
        if !thumbnails.look_on_disk(&name, source) && to_bake.is_none() {
            to_bake = Some(name);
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
    portrait.body = None;
    portrait.class = None;
    if let (Some(images), Some(image)) = (images, portrait.image.take()) {
        images.remove(&image);
    }
}

/// Stood as the class picker stands its portraits, one body at a time.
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

/// The hat of the cosmetic loadout shown, and the weapon of the row last clicked, else the first
/// the weapon loadout gives.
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
    Shown {
        classes: Class::known(),
        class,
        stats: get!("loadouts.stats", "health", catalog.health_of(class), "armor", armor),
        in_use: [of_class.weapons_in_use(), of_class.cosmetics_in_use()],
        rows: shown_rows(screen, catalog, &of_class.in_use()),
        portrait: portrait.image.clone(),
    }
}

#[allow(clippy::too_many_arguments)]
fn show_or_hide(
    mut commands: Commands,
    screen: Res<LoadoutScreen>,
    loadouts: Res<PlayerLoadouts>,
    catalog: Option<Res<WeaponCatalog>>,
    portrait: Res<Portrait>,
    font: Res<DisplayFont>,
    camera: Query<Entity, With<bevy_egui::PrimaryEguiContext>>,
    existing: Query<Entity, With<ScreenRoot>>,
    mut last: Local<Option<Shown>>,
) {
    let fallback = WeaponCatalog::default();
    let catalog = catalog.as_deref().unwrap_or(&fallback);
    let wanted = screen.open.then(|| shown(&screen, &loadouts, catalog, &portrait));
    if *last == wanted {
        return;
    }
    for root in &existing {
        commands.entity(root).despawn();
    }
    *last = wanted.clone();
    let Some(shown) = wanted else { return };
    spawn_the_screen(&mut commands, camera.single().ok(), &font.0, &shown, &loadouts.of(shown.class));
}

fn button(item: Item, chosen: bool, node: Node) -> impl Bundle {
    let swatch = swatch_of(chosen);
    (item, PlateButton::new(swatch), Plate::new(swatch), Pickable::default(), node)
}

/// The picture is set by [`fill_the_pictures`], so one arriving does not rebuild the screen.
fn picture_node(model: &Option<String>, size: f32) -> impl Bundle {
    (PictureOf(model.clone()), ImageNode::default(), Node { width: Val::Px(size), height: Val::Px(size), ..default() }, Pickable::IGNORE)
}

fn fill_the_pictures(thumbnails: Option<Res<Thumbnails>>, mut pictures: Query<(&PictureOf, &mut ImageNode)>) {
    let Some(thumbnails) = thumbnails else { return };
    for (of, mut node) in &mut pictures {
        if let Some(picture) = of.0.as_deref().and_then(|model| thumbnails.prop(model))
            && node.image != *picture
        {
            node.image = picture.clone();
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

fn spawn_the_screen(
    commands: &mut Commands,
    camera: Option<Entity>,
    font: &Handle<Font>,
    shown: &Shown,
    loadouts: &crate::common::player_loadouts::ClassLoadouts,
) {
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
            panel.spawn(Node { flex_direction: FlexDirection::Row, column_gap: Val::Px(COLUMN_GAP), margin: UiRect::left(Val::Px(SLANT_ROOM)), ..default() }).with_children(|columns| {
                columns.spawn(Node { flex_direction: FlexDirection::Column, row_gap: Val::Px(ROW_GAP), ..default() }).with_children(|list| {
                    for &class in &shown.classes {
                        list.spawn(button(Item::Class(class), class == shown.class, Node { width: Val::Px(CLASS_WIDTH), ..plate_button_node() }))
                            .with_child(plate_text(font, class.name(), TEXT_SIZE));
                    }
                });

                columns
                    .spawn(Node { flex_direction: FlexDirection::Column, align_items: AlignItems::Center, row_gap: Val::Px(ROW_GAP), ..default() })
                    .with_children(|middle| {
                        let image = shown.portrait.clone().map(ImageNode::new).unwrap_or_default();
                        middle.spawn((image, Node { width: Val::Px(PORTRAIT.x), height: Val::Px(PORTRAIT.y), ..default() }, Pickable::IGNORE));
                        middle.spawn(hud_text(font, shown.class.name(), ITEM_SIZE, ink));
                        middle.spawn((hud_text(font, shown.stats.clone(), TEXT_SIZE, ink), TextLayout { linebreak: bevy::text::LineBreak::NoWrap, ..default() }));
                        middle
                            .spawn(button(Item::Back, true, Node { width: Val::Px(CLASS_WIDTH), margin: UiRect::top(Val::Px(ROW_GAP)), ..plate_button_node() }))
                            .with_child(plate_text(font, get!("loadouts.back"), TEXT_SIZE));
                    });

                columns.spawn(Node { flex_direction: FlexDirection::Column, row_gap: Val::Px(ROW_GAP), ..default() }).with_children(|right| {
                    for (kind, title, in_use) in [
                        (Kind::Weapons, get!("loadouts.weapons"), shown.in_use[0]),
                        (Kind::Cosmetics, get!("loadouts.cosmetics"), shown.in_use[1]),
                    ] {
                        right.spawn(hud_text(font, title, ITEM_SIZE, ink));
                        let name = match kind {
                            Kind::Weapons => loadouts.weapons[in_use].name.clone(),
                            Kind::Cosmetics => loadouts.cosmetics[in_use].name.clone(),
                        };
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
                            name_field(line, font, kind, in_use, &name);
                        });
                        for row in shown.rows.iter().filter(|row| row.row.kind() == kind) {
                            slot_row(right, font, ink, row);
                        }
                    }
                });
            });
        });
    });
}

fn name_field(line: &mut ChildSpawnerCommands, font: &Handle<Font>, kind: Kind, in_use: usize, name: &str) {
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
            Text::new(get!("loadouts.default_name", "number", in_use + 1)),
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

fn slot_row(right: &mut ChildSpawnerCommands, font: &Handle<Font>, ink: Color, row: &ShownRow) {
    right.spawn(Node { flex_direction: FlexDirection::Row, align_items: AlignItems::Center, ..default() }).with_children(|line| {
        line.spawn((hud_text(font, row.label.clone(), TEXT_SIZE, ink), Node { width: Val::Px(LABEL_WIDTH), ..default() }));
        line.spawn(button(Item::Row(row.row), true, row_button_node())).with_children(|button| {
            button.spawn(picture_node(&row.model, ROW_PICTURE));
            button.spawn(plate_text(font, row.name.clone(), TEXT_SIZE));
        });
        if row.tiles.is_empty() {
            return;
        }
        line.spawn((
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
                let node = Node { width: Val::Px(TILE_WIDTH), row_gap: Val::Px(4.0), padding: UiRect { left: Val::Px(ZONE_STROKE + 8.0), right: Val::Px(ZONE_STROKE + ZONE_DROP.x + 8.0), bottom: Val::Px(ZONE_STROKE + ZONE_DROP.y + 14.0), ..plate_button_node().padding }, ..plate_button_node() };
                picker.spawn(button(Item::Tile(row.row, tile.choice.clone()), tile.chosen, node)).with_children(|button| {
                    button.spawn(picture_node(&tile.model, TILE_PICTURE));
                    button.spawn((plate_text(font, tile.name.clone(), 16.0), TextLayout { justify: Justify::Center, ..default() }));
                });
            }
        });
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

/// A tile for what the class gives anyway is `Default`, so the slot follows the class if a pack
/// later changes it.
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
        Item::Back => screen.open = false,
        Item::Tab(kind, index) => use_tab(&mut screen, &mut loadouts, kind, index),
        Item::Row(row) => {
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

/// The confirm or cancel key in a name field gives the keyboard back. Read from the keymap, since
/// no action fires while the field has the keyboard.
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

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((bevy::state::app::StatesPlugin, bevy::input::InputPlugin));
        app.insert_state(AppMode::MainMenu);
        app.insert_resource(crate::common::weapon_file::default_catalog());
        app.insert_resource(PackAssets::new(Box::new(crate::common::assets::NativeFiles)));
        app.add_plugins(LoadoutScreenPlugin);
        app.world_mut().resource_mut::<LoadoutScreen>().open = true;
        app.update();
        app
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
    fn a_slot_with_nothing_permitted_has_no_row() {
        let catalog = crate::common::weapon_file::default_catalog();
        assert_eq!(rows_of(&catalog, Class::Scout), vec![Row::Weapon(Slot::Secondary), Row::Weapon(Slot::Melee), Row::Hat]);
    }

    #[test]
    fn a_tile_sets_the_slot_and_empty_empties_it() {
        let mut app = app();
        press(&mut app, Item::Class(Class::Mercenary));
        press(&mut app, Item::Row(Row::Weapon(Slot::Primary)));
        press(&mut app, Item::Tile(Row::Weapon(Slot::Primary), Choice::Named("shotgun".into())));
        press(&mut app, Item::Row(Row::Hat));
        press(&mut app, Item::Tile(Row::Hat, Choice::Empty));
        let chosen = app.world().resource::<PlayerLoadouts>().in_use(Class::Mercenary);
        assert_eq!(*chosen.at(Slot::Primary), Choice::Named("shotgun".into()));
        assert_eq!(chosen.hat, Choice::Empty);

        // The Mercenary's default secondary and hat.
        press(&mut app, Item::Row(Row::Weapon(Slot::Secondary)));
        press(&mut app, Item::Tile(Row::Weapon(Slot::Secondary), Choice::Named("rocket_launcher".into())));
        press(&mut app, Item::Row(Row::Hat));
        press(&mut app, Item::Tile(Row::Hat, Choice::Named("top_hat".into())));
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
