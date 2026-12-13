//! Choosing a room slot's material: every pack's materials as previews, and the palette's roles
//! beside them. The widget is [`crate::common::picker`].

use std::collections::{BTreeSet, HashMap, HashSet};

use bevy::prelude::*;
use bevy_egui::{egui, EguiContexts, EguiTextureHandle};

use bevy::tasks::{futures_lite::future, Task};

use super::library::MaterialLibrary;
use super::pit::{Pit, PIT};
use super::sky::Sky;
use super::{FILE_EXTENSION, MATERIALS_DIR};
use crate::common::assets::Assets as PackAssets;
use crate::common::field_edit::{number_box, number_text, Edit, Look};
use crate::common::varied::{Reading, Source, MOST_AXES};
use crate::common::map_materials::MapMaterials;
use crate::common::material_ref::{MaterialRef, ParamSetting, ParamSettings};
use crate::common::palette::Palette;
use crate::common::picker::{every_in_packs, picker_button_with, Choice, PickerKind};
use crate::common::sky::SKYBOX;
use crate::editor::editable::{FeatureTimeline, BROKEN};
use crate::get;

/// Two kinds, because a role resolves only to a material: the palette's own pickers offer none.
const MATERIALS_AND_ROLES: PickerKind = PickerKind::new("material_or_role");
const MATERIALS: PickerKind = PickerKind::new("material");

/// Round a Material feature's tile.
const FEATURE_OUTLINE: egui::Color32 = egui::Color32::from_rgb(255, 140, 0);

/// `None` is the default material. `defined` is offered too; what it defines has its values set by
/// its Material feature, so they are not shown here. True when a choice was made or a value changed.
pub fn material_button(ui: &mut egui::Ui, current: &mut Option<MaterialRef>, offer_roles: bool, defined: &MapMaterials) -> bool {
    ui.vertical(|ui| {
        let plain = get!("editor.material_picker.plain");
        let kind = if offer_roles { MATERIALS_AND_ROLES } else { MATERIALS };
        let mut changed = false;
        let own = defined_choices(ui.ctx(), defined);
        if let Some(pick) = picker_button_with(ui, kind, current.as_ref().map(|paint| paint.name.as_str()), Some(&plain), own)
            && current.as_ref().map(|paint| &paint.name) != pick.as_ref()
        {
            let kept = current.take().map(|paint| paint.params).unwrap_or_default();
            *current = pick.map(|name| {
                let params = if defined.defines(&name) { ParamSettings::new() } else { kept_for(ui.ctx(), &name, kept) };
                MaterialRef { name, params }
            });
            changed = true;
        }
        if let Some(paint) = current
            && !defined.defines(&paint.name)
        {
            changed |= params_ui(ui, &paint.name, &mut paint.params, true);
            if ui.data(|data| data.get_temp::<bool>(missing_id(&paint.name))) == Some(true) {
                ui.colored_label(BROKEN, get!("editor.material_picker.missing", "name", &paint.name));
            }
        }
        changed
    })
    .inner
}

/// The previews of every Material feature's material, by the material.
#[derive(Clone, Default)]
struct DefinedPreviews(HashMap<MaterialRef, egui::TextureId>);

fn defined_previews_id() -> egui::Id {
    egui::Id::new("defined_material_previews")
}

fn defined_choices(ctx: &egui::Context, defined: &MapMaterials) -> Vec<Choice> {
    let previews = ctx.data(|data| data.get_temp::<DefinedPreviews>(defined_previews_id())).unwrap_or_default();
    defined
        .iter()
        .map(|(name, material)| Choice {
            preview: material.as_ref().and_then(|material| previews.0.get(material).copied()),
            tooltip: Some(match material {
                Some(material) => get!("editor.material_picker.feature_named", "name", name, "material", &material.name),
                None => get!("editor.material_picker.feature_plain", "name", name),
            }),
            outline: Some(FEATURE_OUTLINE),
            ..Choice::named(name.clone())
        })
        .collect()
}

/// The values `name` declares, of the same kind. Before its declarations are read, all of them,
/// which [`params_ui`] prunes later.
pub fn kept_for(ctx: &egui::Context, name: &str, mut kept: ParamSettings) -> ParamSettings {
    if let Some(decls) = params_of(ctx, name) {
        prune(&mut kept, &decls);
    }
    kept
}

/// True when any were removed.
fn prune(settings: &mut ParamSettings, decls: &[texture_graph_core::ParamDecl]) -> bool {
    let before = settings.len();
    settings.retain(|param, setting| decls.iter().any(|decl| &decl.name == param && setting.fits(&decl.kind)));
    settings.len() != before
}

/// The lang file's label, else the graph's description, else the name.
fn param_label(decl: &texture_graph_core::ParamDecl) -> String {
    crate::common::lang::get_maybe(&["editor", "material_picker", "params", &decl.name])
        .or_else(|| decl.description.clone())
        .unwrap_or_else(|| decl.name.clone())
}

/// `None` for an expression of the position in the prop editor, which draws it at the default.
fn problem_of(param: &str, setting: ParamSetting, settings: &ParamSettings, on_the_map: bool) -> Option<String> {
    let ParamSetting::Expression(source) = setting else { return None };
    match source.read() {
        Err(problem) => Some(problem.message(source.text())),
        Ok(Reading::Varies(_)) if on_the_map => {
            let paint = MaterialRef { name: String::new(), params: settings.clone() };
            let varies = paint.varying().iter().any(|(varying, _)| *varying == param);
            (!varies).then(|| get!("editor.material_picker.problem.too_many", "n", MOST_AXES))
        }
        Ok(_) => None,
    }
}

/// A number that a drag moves, or an expression of the position. Text that is neither is kept as an
/// expression, so its problem is shown. `None` when unchanged.
fn number_or_expression(ui: &mut egui::Ui, id: egui::Id, value: ParamSetting, range: std::ops::RangeInclusive<f32>) -> Option<ParamSetting> {
    let (text, number) = match value {
        ParamSetting::Expression(source) => (format!("={}", source.text()), None),
        ParamSetting::Number(n) => (number_text(n as f64), Some(n as f64)),
        ParamSetting::Color(_) => return None,
    };
    let finest = ((range.end() - range.start()) as f64 / 100.0).clamp(0.001, 0.1);
    let look = Look::default().within(range.clone()).finest(finest);
    match number_box(ui, id, &text, number, false, &look, false)? {
        Edit::Dragged(n) => Some(ParamSetting::Number(n as f32)),
        Edit::Typed(text) => {
            let setting = read_typed(text.trim(), range);
            if setting.is_none() {
                let at = ui.input(|input| input.time);
                ui.data_mut(|data| data.insert_temp(id, Refused { at }));
            }
            setting
        }
    }
}

/// Kept under a field's id when text typed in it is refused. `at` is egui's time, in seconds.
#[derive(Clone)]
struct Refused {
    at: f64,
}

/// How long a refusal is shown. The field is back at its old value, so nothing else ends it.
const REFUSED_SECONDS: f64 = 5.0;

/// `None` for text too long to keep.
fn read_typed(text: &str, range: std::ops::RangeInclusive<f32>) -> Option<ParamSetting> {
    match text.parse::<f32>() {
        Ok(n) if n.is_finite() => Some(ParamSetting::Number(n.clamp(*range.start(), *range.end()))),
        _ => Source::new(text.strip_prefix('=').unwrap_or(text)).map(ParamSetting::Expression),
    }
}

/// A value equal to the default is not stored. `on_the_map` takes expressions of the position.
pub fn params_ui(ui: &mut egui::Ui, name: &str, settings: &mut ParamSettings, on_the_map: bool) -> bool {
    let Some(decls) = params_of(ui.ctx(), name) else { return false };
    // Values a new pick carried over before its declarations were read.
    let mut changed = prune(settings, &decls);
    for decl in &decls {
        let default = ParamSetting::of_default(decl);
        let mut value = settings.get(&decl.name).copied().filter(|setting| setting.fits(&decl.kind)).unwrap_or(default);
        let before = value;
        let id = ui.unique_id().with(("param", &decl.name));
        ui.horizontal(|ui| {
            ui.label(param_label(decl));
            match (&mut value, decl.kind) {
                (number, texture_graph_core::ParamKind::Scalar { min, max })
                    if on_the_map || matches!(number, ParamSetting::Expression(_)) =>
                {
                    *number = number_or_expression(ui, id, *number, min.min(max)..=max.max(min)).unwrap_or(*number);
                }
                (ParamSetting::Number(n), texture_graph_core::ParamKind::Scalar { min, max }) => {
                    ui.add(egui::Slider::new(n, min.min(max)..=max.max(min)));
                }
                (ParamSetting::Color(srgb), texture_graph_core::ParamKind::Color) => {
                    crate::common::color_edit::srgb_button(ui, srgb);
                }
                _ => {}
            }
            if value != default && ui.small_button(get!("editor.material_picker.reset")).clicked() {
                value = default;
            }
        });
        if value != before {
            changed = true;
            if value == default {
                settings.remove(&decl.name);
            } else {
                settings.insert(decl.name.clone(), value);
            }
        }
        let now = ui.input(|input| input.time);
        let refused = ui.data(|data| data.get_temp::<Refused>(id)).is_some_and(|refused| now - refused.at < REFUSED_SECONDS);
        let problem = problem_of(&decl.name, value, settings, on_the_map)
            .or_else(|| refused.then(|| get!("editor.material_picker.problem.too_long")));
        if let Some(problem) = problem {
            ui.colored_label(ui.visuals().warn_fg_color, problem);
        }
    }
    changed
}

fn params_id(name: &str) -> egui::Id {
    egui::Id::new(("material_params", name))
}

/// Whether [`publish_params`] found no graph, role or material drawn by code of this name.
fn missing_id(name: &str) -> egui::Id {
    egui::Id::new(("material_missing", name))
}

fn wanted_params_id() -> egui::Id {
    egui::Id::new("material_params_wanted")
}

#[derive(Clone, Default)]
struct WantedParams(BTreeSet<String>);

/// `None` until [`publish_params`] has read `name`'s graph; asking makes it read it.
pub fn params_of(ctx: &egui::Context, name: &str) -> Option<Vec<texture_graph_core::ParamDecl>> {
    let found = ctx.data(|data| data.get_temp::<Vec<texture_graph_core::ParamDecl>>(params_id(name)));
    if found.is_none() {
        ctx.data_mut(|data| data.get_temp_mut_or_default::<WantedParams>(wanted_params_id()).0.insert(name.to_owned()));
    }
    found
}

/// Reads the graphs [`params_of`] asked about, and all of them again after a save. A role has none.
pub(super) fn publish_params(
    mut contexts: EguiContexts,
    library: Res<MaterialLibrary>,
    packs: Res<PackAssets>,
    palette: Option<Res<Palette>>,
    // Each name read, and whether it was a role then.
    mut known: Local<(Option<u64>, HashMap<String, bool>)>,
) {
    let Ok(ctx) = contexts.ctx_mut() else { return };
    let mut wanted = ctx.data_mut(|data| std::mem::take(&mut data.get_temp_mut_or_default::<WantedParams>(wanted_params_id()).0));
    if known.0 != Some(library.generation()) {
        known.0 = Some(library.generation());
        wanted.extend(known.1.drain().map(|(name, _)| name));
    }
    if let Some(palette) = palette.as_ref().filter(|palette| palette.is_changed()) {
        wanted.extend(known.1.iter().filter(|(name, was_role)| palette.is_role(name) != **was_role).map(|(name, _)| name.clone()));
    }
    for name in wanted {
        let role = palette.as_ref().is_some_and(|palette| palette.is_role(&name));
        let no_graph = role || name == SKYBOX || name == PIT;
        let graph = if no_graph { None } else { super::library::read_graph(&name, &packs) };
        let missing = !no_graph && graph.is_none();
        let decls: Vec<texture_graph_core::ParamDecl> = graph.map(|(graph, _)| graph.params.into_values().collect()).unwrap_or_default();
        ctx.data_mut(|data| {
            data.insert_temp(params_id(&name), decls);
            data.insert_temp(missing_id(&name), missing);
        });
        known.1.insert(name, role);
    }
}

/// Reads every pack's folder.
pub fn material_names() -> BTreeSet<String> {
    let mut names: BTreeSet<String> = every_in_packs(MATERIALS_DIR, FILE_EXTENSION).into_iter().collect();
    names.extend([SKYBOX.to_owned(), PIT.to_owned()]);
    names
}

#[derive(Default)]
pub(super) struct PickerState {
    open: bool,
    materials: Vec<String>,
    /// The folders, read again on opening; the list before stands until it lands.
    listing: Option<Task<Vec<String>>>,
    /// So a material baked again after a save frees the preview it had.
    registered: HashMap<MaterialRef, AssetId<Image>>,
}

/// [`publish_choices`] does not run outside the map editor to see its picker closed.
pub(super) fn forget_previewed(mut library: ResMut<MaterialLibrary>) {
    library.bypass_change_detection().previewed.clear();
}

/// The directory is read again each time a picker opens, so a material saved since is there.
/// Previews are baked off the main thread ([`super::library::run_bakes`]) and shown as each lands.
pub(super) fn publish_choices(
    mut contexts: EguiContexts,
    mut state: Local<PickerState>,
    mut library: ResMut<MaterialLibrary>,
    palette: Res<Palette>,
    sky: Res<Sky>,
    pit: Res<Pit>,
    features: Option<Res<FeatureTimeline>>,
) {
    let Ok(ctx) = contexts.ctx_mut() else { return };
    // Both taken every frame, so a flag left by one does not outlive its frame.
    let with_roles = MATERIALS_AND_ROLES.take_open(ctx);
    if !(MATERIALS.take_open(ctx) | with_roles) {
        state.open = false;
        if !library.previewed.is_empty() {
            library.bypass_change_detection().previewed.clear();
        }
        return;
    }
    if !state.open {
        state.open = true;
        state.listing = Some(super::uses::list_offered(|uses| uses.maps));
    }
    if let Some(listing) = &mut state.listing
        && let Some(names) = future::block_on(future::poll_once(listing))
    {
        state.materials = names;
        state.listing = None;
    }
    // Drawn by code, so there is nothing to bake.
    let sky_image = contexts.add_image(EguiTextureHandle::Weak(sky.preview.id()));
    let pit_image = contexts.add_image(EguiTextureHandle::Weak(pit.preview.id()));
    let drawn_by_code = |key: &MaterialRef| match key.name.as_str() {
        SKYBOX => Some(sky_image),
        PIT => Some(pit_image),
        _ => None,
    };
    let defined: HashSet<MaterialRef> = features
        .iter()
        .flat_map(|features| features.features_map().values())
        .filter_map(|feature| feature.object().defines_material()?.clone())
        .collect();
    let mut keys: Vec<MaterialRef> = state.materials.iter().map(|name| MaterialRef::named(name.as_str())).collect();
    // A definition with no values is the pack's material, already listed.
    keys.extend(defined.iter().filter(|material| !material.params.is_empty() || !state.materials.contains(&material.name)).cloned());
    keys.retain(|key| drawn_by_code(key).is_none());
    for key in &keys {
        library.request(key);
    }
    library.previewed.clone_from(&defined);

    let state = &mut *state;
    state.registered.retain(|key, asset| {
        let kept = keys.contains(key);
        if !kept {
            contexts.remove_image(*asset);
        }
        kept
    });
    let mut previews: HashMap<MaterialRef, egui::TextureId> = HashMap::new();
    for key in &keys {
        let Some(entry) = library.get(key) else { continue };
        let asset = entry.color_map();
        if let Some(old) = state.registered.insert(key.clone(), asset)
            && old != asset
        {
            contexts.remove_image(old);
        }
        previews.insert(key.clone(), contexts.add_image(EguiTextureHandle::Weak(asset)));
    }
    let defined_previews = defined
        .into_iter()
        .filter_map(|material| {
            let preview = drawn_by_code(&material).or_else(|| previews.get(&material).copied())?;
            Some((material, preview))
        })
        .collect();

    let role = get!("editor.material_picker.role");
    let roles: Vec<Choice> = palette
        .every_role()
        .map(|(name, paint)| Choice {
            badge: Some(role.clone()),
            tooltip: Some(get!("editor.material_picker.role_named", "name", name)),
            preview: paint
                .unsided
                .iter()
                .chain(paint.sides.values())
                .find_map(|material| previews.get(&MaterialRef::named(material.name.as_str())).copied()),
            ..Choice::named(name.clone())
        })
        .collect();
    let mut materials = vec![Choice {
        preview: Some(sky_image),
        ..Choice::named(SKYBOX)
    }];
    materials.push(Choice {
        preview: Some(pit_image),
        ..Choice::named(PIT)
    });
    materials.extend(state.materials.iter().filter(|name| *name != SKYBOX && *name != PIT).map(|name| Choice {
        preview: previews.get(&MaterialRef::named(name.as_str())).copied(),
        ..Choice::named(name.clone())
    }));

    let Ok(ctx) = contexts.ctx_mut() else { return };
    ctx.data_mut(|data| data.insert_temp(defined_previews_id(), DefinedPreviews(defined_previews)));
    if with_roles {
        MATERIALS_AND_ROLES.publish(ctx, roles.into_iter().chain(materials.iter().cloned()).collect());
    }
    MATERIALS.publish(ctx, materials);
}

/// Previews are baked off the main thread and shown as each lands.
pub(super) fn show_material_library(
    mut contexts: EguiContexts,
    mut library: ResMut<crate::common::library::Library>,
    mut materials: ResMut<MaterialLibrary>,
    // So a material baked again after a save frees the preview it had.
    mut registered: Local<HashMap<String, AssetId<Image>>>,
) {
    let names: Vec<String> = library.entries().iter().map(|entry| entry.name.clone()).collect();
    for name in &names {
        materials.request(&MaterialRef::named(name.as_str()));
    }
    let pictures: HashMap<String, AssetId<Image>> = names
        .iter()
        .filter_map(|name| Some((name.clone(), materials.get(&MaterialRef::named(name.as_str()))?.color_map())))
        .collect();
    for (name, asset) in &pictures {
        if let Some(old) = registered.insert(name.clone(), *asset)
            && old != *asset
        {
            contexts.remove_image(old);
        }
    }
    let pictures: HashMap<String, egui::TextureId> = pictures
        .into_iter()
        .map(|(name, asset)| (name, contexts.add_image(EguiTextureHandle::Weak(asset))))
        .collect();
    let Ok(ctx) = contexts.ctx_mut() else { return };
    library.show(ctx, &mut |entry| pictures.get(&entry.name).copied(), &|_| None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn material_names_hold_the_shipped_ones_and_the_fileless_ones() {
        let names = material_names();
        assert!(names.contains("plaster"));
        assert!(names.contains(SKYBOX));
        assert!(names.contains(PIT));
        assert!(!names.contains("team_plaster"));
    }

    /// Every shape `material_button` draws for `paint`, the last of a few frames, clicked open first
    /// when `open`.
    fn drawn(paint: &str, defined: &MapMaterials, open: bool) -> Vec<egui::Shape> {
        let ctx = egui::Context::default();
        // A popup fading in is drawn in fainter colors.
        ctx.all_styles_mut(|style| style.animation_time = 0.0);
        let decl = texture_graph_core::ParamDecl {
            name: "brightness".into(),
            kind: texture_graph_core::ParamKind::Scalar { min: 0.0, max: 2.0 },
            default: texture_graph_core::ParamValue::Scalar(1.0),
            description: None,
        };
        ctx.data_mut(|data| {
            data.insert_temp(params_id("brick"), vec![decl]);
            data.insert_temp(params_id("gone"), Vec::<texture_graph_core::ParamDecl>::new());
            data.insert_temp(missing_id("gone"), true);
        });
        let mut current = Some(MaterialRef::named(paint));
        let mut at = egui::Pos2::ZERO;
        let mut shapes = Vec::new();
        for frame in 0..6 {
            let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: default() };
            let events = match frame {
                1 if open => vec![egui::Event::PointerMoved(at), button(true)],
                2 if open => vec![button(false)],
                _ => Vec::new(),
            };
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 800.0))),
                events,
                ..default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let top = ui.next_widget_position();
                material_button(ui, &mut current, true, defined);
                at = top + egui::vec2(10.0, 5.0);
            });
            output.textures_delta.clear();
            shapes = output.shapes.into_iter().map(|clipped| clipped.shape).collect();
        }
        shapes
    }

    fn writes(shapes: &[egui::Shape], text: &str) -> bool {
        shapes.iter().any(|shape| match shape {
            egui::Shape::Text(shape) => shape.galley.text().contains(text),
            egui::Shape::Vec(shapes) => writes(shapes, text),
            _ => false,
        })
    }

    #[test]
    fn text_that_is_no_number_is_kept_as_an_expression() {
        let read = |text: &str| read_typed(text, 0.0..=2.0);
        let expression = |text| Some(ParamSetting::Expression(Source::new(text).unwrap()));
        assert_eq!(read("5"), Some(ParamSetting::Number(2.0)));
        assert_eq!(read("=sin(y)"), expression("sin(y)"));
        assert_eq!(read("1 + sin(y)"), expression("1 + sin(y)"));
        assert_eq!(read("inf"), expression("inf"));
        assert_eq!(read(&"y".repeat(5000)), None);
        let settings = ParamSettings::new();
        assert!(problem_of("brightness", read("nope").unwrap(), &settings, true).is_some());
    }

    #[test]
    fn a_feature_material_shows_no_parameters() {
        let mut defined = MapMaterials::default();
        assert!(writes(&drawn("brick", &defined, false), "Brightness"));
        defined.define("brick", Some("brick".into()));
        assert!(!writes(&drawn("brick", &defined, false), "Brightness"));
    }

    #[test]
    fn a_name_that_is_nothing_says_so() {
        let mut defined = MapMaterials::default();
        assert!(writes(&drawn("gone", &defined, false), "no material named gone"));
        assert!(!writes(&drawn("brick", &defined, false), "no material named"));
        defined.define("gone", Some("brick".into()));
        assert!(!writes(&drawn("gone", &defined, false), "no material named"));
    }

    #[test]
    fn a_feature_material_is_outlined_in_the_grid() {
        let outlines = |defined: &MapMaterials| {
            let drawn = drawn("brick", defined, true);
            assert!(writes(&drawn, "Default"), "the grid did not open");
            drawn.iter().filter(|shape| matches!(shape, egui::Shape::Rect(rect) if rect.stroke.color == FEATURE_OUTLINE)).count()
        };
        let mut defined = MapMaterials::default();
        assert_eq!(outlines(&defined), 0);
        defined.define("cliff", Some("brick".into()));
        assert_eq!(outlines(&defined), 1);
    }
}
