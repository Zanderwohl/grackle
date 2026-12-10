//! Choosing a prop by name: every pack's props, as the pictures [`thumbnail`](super::thumbnail)
//! takes of them. The widget is [`crate::common::picker`].

use std::path::PathBuf;

use bevy::ecs::system::SystemParam;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;

use crate::common::air_lit::LitMaterial;
use bevy_egui::{egui, EguiContexts, EguiTextureHandle};

use super::baked::{PropCache, SurfaceMaterials};
use super::archetype::Archetype;
use super::document::{load, prop_path, PROPS_DIR, PROP_EXTENSION};
use super::thumbnail::Thumbnails;
use crate::common::assets::{default_packs, Assets as PackAssets};
use crate::common::picker::{every_in_packs, picker_button, Choice, PickerKind};
use crate::common::skeleton::clip::Clip;

const PROPS: PickerKind = PickerKind::new("prop");

/// `None` is no model.
pub fn prop_button(ui: &mut egui::Ui, current: Option<&str>, plain: &str) -> Option<Option<String>> {
    picker_button(ui, PROPS, current, Some(plain))
}

/// Pictures of props as egui textures: read off the thumbnail cache where it has a fresh one, and
/// baked so they are photographed where it does not.
#[derive(SystemParam)]
pub struct PropPreviews<'w, 's> {
    contexts: EguiContexts<'w, 's>,
    cache: ResMut<'w, PropCache>,
    packs: Res<'w, PackAssets>,
    surfaces: ResMut<'w, SurfaceMaterials>,
    meshes: ResMut<'w, Assets<Mesh>>,
    materials: ResMut<'w, Assets<LitMaterial>>,
    clips: ResMut<'w, Assets<Clip>>,
    thumbnails: Option<ResMut<'w, Thumbnails>>,
    /// The file each name is read from, `None` when no pack has one.
    sources: Local<'s, HashMap<String, Option<PathBuf>>>,
}

impl PropPreviews<'_, '_> {
    pub fn ctx(&mut self) -> Option<&mut egui::Context> {
        self.contexts.ctx_mut().ok()
    }

    /// Bakes at most one a frame, so opening onto a big pack does not stall.
    pub fn want_pictures<'a>(&mut self, names: impl IntoIterator<Item = &'a str>) {
        let Some(thumbnails) = self.thumbnails.as_mut() else { return };
        let mut to_bake = None;
        for name in names {
            if thumbnails.prop(name).is_some() || self.cache.knows(name) {
                continue;
            }
            let source = self.sources.entry(name.to_owned()).or_insert_with(|| source_of(name));
            let Some(source) = source.clone() else { continue };
            if !thumbnails.look_on_disk(name, source) {
                to_bake.get_or_insert(name);
            }
        }
        if let Some(name) = to_bake {
            self.cache.ensure(name, &self.packs, &mut self.meshes, &mut self.materials, &mut self.surfaces, &mut self.clips);
        }
    }

    /// A thumbnail's handle is kept across a retake, so registering it once is enough.
    pub fn picture(&mut self, name: &str) -> Option<egui::TextureId> {
        let handle = self.thumbnails.as_ref()?.prop(name)?.id();
        Some(self.contexts.add_image(EguiTextureHandle::Weak(handle)))
    }

    /// Changes whenever a picture arrives.
    pub fn pictures(&self) -> usize {
        self.thumbnails.as_ref().map_or(0, |thumbnails| thumbnails.len())
    }

    /// Parsed rather than baked: reading the file is cheap, evaluating it is not.
    fn archetype(&self, name: &str) -> Option<Archetype> {
        if let Some(baked) = self.cache.get(name) {
            return Some(baked.archetype);
        }
        let pack = default_packs().into_iter().rev().find(|pack| prop_path(pack, name).exists())?;
        load(&self.packs, &pack, name).ok().map(|doc| doc.archetype)
    }
}

/// The file a prop is read from: highest priority last, as [`PropCache`] reads them, so an
/// overriding pack wins.
pub fn source_of(name: &str) -> Option<PathBuf> {
    default_packs().iter().rev().map(|pack| prop_path(pack, name)).find(|path| path.exists())
}

/// A model's parameter as a map's placement offers it: its default expression, and the value
/// that default resolved to, whose type a value given must have.
#[derive(Clone, Debug)]
pub struct ParameterInfo {
    pub name: String,
    pub default: String,
    pub value: Option<birdbrain::Value>,
}

fn parameters_id(model: &str) -> egui::Id {
    egui::Id::new(("prop_parameters", model))
}

/// `None` until [`publish_prop_parameters`] has read the model.
pub fn parameters_of(ctx: &egui::Context, model: &str) -> Option<Vec<ParameterInfo>> {
    ctx.data(|data| data.get_temp::<Vec<ParameterInfo>>(parameters_id(model)))
}

/// Parsed and resolved, never baked. Read again whenever the cache replaces a prop, as a save does.
pub(super) fn publish_prop_parameters(
    mut contexts: EguiContexts,
    models: Query<&crate::editor::prop::PropModel>,
    packs: Res<PackAssets>,
    cache: Res<PropCache>,
    mut known: Local<(Option<u64>, HashMap<String, Vec<ParameterInfo>>)>,
) {
    let Ok(ctx) = contexts.ctx_mut() else { return };
    if known.0 != Some(cache.generation()) {
        known.1.clear();
        known.0 = Some(cache.generation());
    }
    for crate::editor::prop::PropModel(name) in &models {
        if name.is_empty() || known.1.contains_key(name) {
            continue;
        }
        let parameters = read_parameters(&packs, name);
        ctx.data_mut(|data| data.insert_temp(parameters_id(name), parameters.clone()));
        known.1.insert(name.clone(), parameters);
    }
}

fn read_parameters(packs: &PackAssets, name: &str) -> Vec<ParameterInfo> {
    let Some(pack) = default_packs().into_iter().rev().find(|pack| prop_path(pack, name).exists()) else { return Vec::new() };
    let Ok(doc) = load(packs, &pack, name) else { return Vec::new() };
    let values = crate::prop::feature::resolve(&doc.features, &[]).parameters;
    doc.parameters()
        .into_iter()
        .map(|row| ParameterInfo {
            name: row.name.clone(),
            default: row.expression.clone(),
            value: values.iter().find(|(found, _)| *found == row.name).and_then(|(_, value)| value.clone()),
        })
        .collect()
}

/// The directory is read again each time a picker opens, so a prop saved since is there.
pub(super) fn publish_prop_choices(
    mut previews: PropPreviews,
    mut props: Local<Option<Vec<(String, Option<String>)>>>,
) {
    let Some(ctx) = previews.ctx() else { return };
    if !PROPS.take_open(ctx) {
        *props = None;
        return;
    }
    let props = props.get_or_insert_with(|| {
        every_in_packs(PROPS_DIR, PROP_EXTENSION)
            .into_iter()
            .map(|name| {
                let archetype = previews.archetype(&name).map(Archetype::name);
                (name, archetype)
            })
            .collect()
    });
    previews.want_pictures(props.iter().map(|(name, _)| name.as_str()));

    let choices = props
        .iter()
        .map(|(name, archetype)| Choice {
            preview: previews.picture(name),
            badge: archetype.clone(),
            ..Choice::named(name.clone())
        })
        .collect();
    let Some(ctx) = previews.ctx() else { return };
    PROPS.publish(ctx, choices);
}

pub(super) fn show_prop_library(mut previews: PropPreviews, mut library: ResMut<crate::common::library::Library>) {
    let names: Vec<String> = library.entries().iter().map(|entry| entry.name.clone()).collect();
    previews.want_pictures(names.iter().map(String::as_str));
    let Some(ctx) = previews.ctx().cloned() else { return };
    library.show(&ctx, &mut |entry| previews.picture(&entry.name), &|_| None);
}
