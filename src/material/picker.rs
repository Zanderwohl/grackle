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
use crate::common::material_ref::{MaterialRef, ParamSetting, ParamSettings};
use crate::common::palette::Palette;
use crate::common::picker::{every_in_packs, picker_button, Choice, PickerKind};
use crate::common::sky::SKYBOX;
use crate::get;

/// Two kinds, because a role resolves only to a material: the palette's own pickers offer none.
const MATERIALS_AND_ROLES: PickerKind = PickerKind::new("material_or_role");
const MATERIALS: PickerKind = PickerKind::new("material");

/// `None` is the default material. True when a choice was made or a value changed.
pub fn material_button(ui: &mut egui::Ui, current: &mut Option<MaterialRef>, offer_roles: bool) -> bool {
    ui.vertical(|ui| {
        let plain = get!("editor.material_picker.plain");
        let kind = if offer_roles { MATERIALS_AND_ROLES } else { MATERIALS };
        let mut changed = false;
        if let Some(pick) = picker_button(ui, kind, current.as_ref().map(|paint| paint.name.as_str()), Some(&plain))
            && current.as_ref().map(|paint| &paint.name) != pick.as_ref()
        {
            let kept = current.take().map(|paint| paint.params).unwrap_or_default();
            *current = pick.map(|name| {
                let params = kept_for(ui.ctx(), &name, kept);
                MaterialRef { name, params }
            });
            changed = true;
        }
        if let Some(paint) = current {
            changed |= params_ui(ui, &paint.name, &mut paint.params, true);
        }
        changed
    })
    .inner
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

fn problem_of(param: &str, setting: ParamSetting, settings: &ParamSettings) -> Option<String> {
    let ParamSetting::Expression(source) = setting else { return None };
    match source.read() {
        Err(problem) => Some(problem.message(source.text())),
        Ok(Reading::Constant(_)) => None,
        Ok(Reading::Varies(_)) => {
            let paint = MaterialRef { name: String::new(), params: settings.clone() };
            let varies = paint.varying().iter().any(|(varying, _)| *varying == param);
            (!varies).then(|| get!("editor.material_picker.problem.too_many", "n", MOST_AXES))
        }
    }
}

/// A number that a drag moves, or after `=` an expression of the position. `None` when unchanged.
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
        Edit::Typed(text) => match text.trim().strip_prefix('=') {
            Some(expression) => Source::new(expression).map(ParamSetting::Expression),
            None => text.trim().parse::<f32>().ok().filter(|n| n.is_finite()).map(|n| ParamSetting::Number(n.clamp(*range.start(), *range.end()))),
        },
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
        if on_the_map && let Some(problem) = problem_of(&decl.name, value, settings) {
            ui.colored_label(ui.visuals().warn_fg_color, problem);
        }
        if value != before {
            changed = true;
            if value == default {
                settings.remove(&decl.name);
            } else {
                settings.insert(decl.name.clone(), value);
            }
        }
    }
    changed
}

fn params_id(name: &str) -> egui::Id {
    egui::Id::new(("material_params", name))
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
    mut known: Local<(Option<u64>, HashSet<String>)>,
) {
    let Ok(ctx) = contexts.ctx_mut() else { return };
    let mut wanted = ctx.data_mut(|data| std::mem::take(&mut data.get_temp_mut_or_default::<WantedParams>(wanted_params_id()).0));
    if known.0 != Some(library.generation()) {
        known.0 = Some(library.generation());
        wanted.extend(known.1.drain());
    }
    for name in wanted {
        let decls: Vec<texture_graph_core::ParamDecl> = match palette.as_ref().is_some_and(|palette| palette.is_role(&name)) {
            true => Vec::new(),
            false => super::library::read_graph(&name, &packs)
                .map(|(graph, _)| graph.params.into_values().collect())
                .unwrap_or_default(),
        };
        ctx.data_mut(|data| data.insert_temp(params_id(&name), decls));
        known.1.insert(name);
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
    registered: HashMap<String, AssetId<Image>>,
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
) {
    let Ok(ctx) = contexts.ctx_mut() else { return };
    // Both taken every frame, so a flag left by one does not outlive its frame.
    let with_roles = MATERIALS_AND_ROLES.take_open(ctx);
    if !(MATERIALS.take_open(ctx) | with_roles) {
        state.open = false;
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
    let keys: Vec<MaterialRef> = state.materials.iter().map(|name| MaterialRef::named(name.as_str())).collect();
    for key in &keys {
        library.request(key);
    }

    let state = &mut *state;
    let mut previews = HashMap::new();
    for (name, key) in state.materials.iter().zip(&keys) {
        let Some(entry) = library.get(key) else { continue };
        let asset = entry.color_map();
        if let Some(old) = state.registered.insert(name.clone(), asset)
            && old != asset
        {
            contexts.remove_image(old);
        }
        previews.insert(name.as_str(), contexts.add_image(EguiTextureHandle::Weak(asset)));
    }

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
                .find_map(|material| previews.get(material.name.as_str()).copied()),
            ..Choice::named(name.clone())
        })
        .collect();
    let mut materials = vec![Choice {
        preview: Some(contexts.add_image(EguiTextureHandle::Weak(sky.preview.id()))),
        ..Choice::named(SKYBOX)
    }];
    materials.push(Choice {
        preview: Some(contexts.add_image(EguiTextureHandle::Weak(pit.preview.id()))),
        ..Choice::named(PIT)
    });
    materials.extend(state.materials.iter().filter(|name| *name != SKYBOX && *name != PIT).map(|name| Choice {
        preview: previews.get(name.as_str()).copied(),
        ..Choice::named(name.clone())
    }));

    let Ok(ctx) = contexts.ctx_mut() else { return };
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
}
