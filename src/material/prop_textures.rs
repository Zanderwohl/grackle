//! Texture-graph materials on props: the picker a prop material chooses its texture from, the
//! previews the prop editor's material picker shows, and laying a baked texture onto every prop
//! surface that names one.

use std::collections::{BTreeSet, HashMap};

use bevy::prelude::*;
use bevy_egui::{egui, EguiContexts, EguiTextureHandle};

use bevy::tasks::{futures_lite::future, Task};

use super::library::MaterialLibrary;
use crate::common::material_ref::MaterialRef;
use crate::common::air_lit::{LitMaterial, Triplanar};
use crate::common::picker::{picker_button, Choice, PickerKind};
use crate::prop::baked::SurfaceMaterials;
use crate::prop::surface::PropTexture;

const PROP_TEXTURES: PickerKind = PickerKind::new("prop_texture");

/// `None` is no texture. True when a choice was made.
pub fn texture_button(ui: &mut egui::Ui, current: &mut Option<String>) -> bool {
    let plain = crate::get!("prop.inspector.no_texture");
    let Some(pick) = picker_button(ui, PROP_TEXTURES, current.as_deref(), Some(&plain)) else { return false };
    let changed = *current != pick;
    *current = pick;
    changed
}

fn wanted_id() -> egui::Id {
    egui::Id::new("prop_textures_wanted")
}

fn previews_id() -> egui::Id {
    egui::Id::new("prop_texture_previews")
}

#[derive(Clone, Default)]
struct Wanted(BTreeSet<String>);

#[derive(Clone, Default)]
struct Previews(HashMap<String, egui::TextureId>);

/// Asks for `name`'s preview to be baked; [`preview`] has it once it is.
pub fn want_preview(ctx: &egui::Context, name: &str) {
    ctx.data_mut(|data| data.get_temp_mut_or_default::<Wanted>(wanted_id()).0.insert(name.to_owned()));
}

pub fn preview(ctx: &egui::Context, name: &str) -> Option<egui::TextureId> {
    ctx.data(|data| data.get_temp::<Previews>(previews_id())).and_then(|previews| previews.0.get(name).copied())
}

#[derive(Default)]
pub(super) struct PickerState {
    open: bool,
    names: Vec<String>,
    /// The folders, read again on opening; the list before stands until it lands.
    listing: Option<Task<Vec<String>>>,
    /// So a material baked again after a save frees the preview it had.
    registered: HashMap<String, AssetId<Image>>,
}

/// Reads the folders again each time the picker opens; previews are baked off the main thread
/// ([`super::library::run_bakes`]) and shown as each lands.
pub(super) fn publish_choices(mut contexts: EguiContexts, mut state: Local<PickerState>, mut library: ResMut<MaterialLibrary>) {
    let Ok(ctx) = contexts.ctx_mut() else { return };
    let open = PROP_TEXTURES.take_open(ctx);
    let wanted = ctx.data_mut(|data| data.remove_temp::<Wanted>(wanted_id())).unwrap_or_default().0;
    if open && !state.open {
        state.listing = Some(super::uses::list_offered(|uses| uses.props));
    }
    state.open = open;
    if let Some(listing) = &mut state.listing
        && let Some(names) = future::block_on(future::poll_once(listing))
    {
        state.names = names;
        state.listing = None;
    }

    let state = &mut *state;
    let shown: BTreeSet<&String> = state.names.iter().filter(|_| open).chain(&wanted).collect();
    for name in &shown {
        library.request(&MaterialRef::named(name.as_str()));
    }
    let mut previews = HashMap::new();
    for name in shown {
        let Some(entry) = library.get(&MaterialRef::named(name.as_str())) else { continue };
        let asset = entry.color_map();
        if let Some(old) = state.registered.insert(name.clone(), asset)
            && old != asset
        {
            contexts.remove_image(old);
        }
        previews.insert(name.clone(), contexts.add_image(EguiTextureHandle::Weak(asset)));
    }

    let choices: Vec<Choice> = state
        .names
        .iter()
        .filter(|_| open)
        .map(|name| Choice { preview: previews.get(name).copied(), ..Choice::named(name.clone()) })
        .collect();
    let Ok(ctx) = contexts.ctx_mut() else { return };
    ctx.data_mut(|data| data.insert_temp(previews_id(), Previews(previews)));
    if open {
        PROP_TEXTURES.publish(ctx, choices);
    }
}

/// Gives every prop surface with a texture that texture's maps once it is baked, and again after
/// it is baked anew, laid on triplanar in prop space.
pub(super) fn texture_prop_surfaces(
    surfaces: Option<Res<SurfaceMaterials>>,
    mut lit: ResMut<Assets<LitMaterial>>,
    mut library: ResMut<MaterialLibrary>,
    // The color map each material was last given.
    mut given: Local<HashMap<AssetId<LitMaterial>, AssetId<Image>>>,
) {
    let Some(surfaces) = surfaces else { return };
    for (texture, handle) in surfaces.textured() {
        let key = texture.material();
        // Ahead of the pickers' previews: these are being drawn. Not marked changed for a request,
        // or every reader of the library runs again every frame.
        let Some(entry) = library.bypass_change_detection().request_first(&key) else { continue };
        if given.get(&handle.id()) == Some(&entry.color_map()) {
            continue;
        }
        let [color, metallic_roughness, normal] = entry.maps();
        let Some(mut material) = lit.get_mut(handle) else { continue };
        material.extension.set_triplanar(Triplanar {
            tile: texture.tile.max(PropTexture::MIN_TILE),
            turns: texture.turns.packed(),
            color: Some(color),
            metallic_roughness: Some(metallic_roughness),
            normal: Some(normal),
        });
        given.insert(handle.id(), entry.color_map());
    }
    given.retain(|id, _| lit.contains(*id));
}
