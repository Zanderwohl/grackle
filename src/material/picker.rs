//! Choosing a room slot's material: every pack's materials as previews, and the palette's roles
//! beside them. The widget is [`crate::common::picker`].

use std::collections::{BTreeSet, HashMap};

use bevy::prelude::*;
use bevy_egui::{egui, EguiContexts, EguiTextureHandle};

use bevy::tasks::{futures_lite::future, Task};

use super::library::MaterialLibrary;
use super::pit::{Pit, PIT};
use super::sky::Sky;
use super::{FILE_EXTENSION, MATERIALS_DIR};
use crate::common::palette::Palette;
use crate::common::picker::{every_in_packs, picker_button, Choice, PickerKind};
use crate::common::sky::SKYBOX;
use crate::get;

/// Two kinds, because a role resolves only to a material: the palette's own pickers offer none.
const MATERIALS_AND_ROLES: PickerKind = PickerKind::new("material_or_role");
const MATERIALS: PickerKind = PickerKind::new("material");

/// `None` is the default material. True when a choice was made.
pub fn material_button(ui: &mut egui::Ui, current: &mut Option<String>, offer_roles: bool) -> bool {
    let plain = get!("editor.material_picker.plain");
    let kind = if offer_roles { MATERIALS_AND_ROLES } else { MATERIALS };
    let Some(pick) = picker_button(ui, kind, current.as_deref(), Some(&plain)) else { return false };
    let changed = *current != pick;
    *current = pick;
    changed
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
    for name in &state.materials {
        library.request(name);
    }

    let state = &mut *state;
    let mut previews = HashMap::new();
    for name in &state.materials {
        let Some(entry) = library.get(name) else { continue };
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
                .find_map(|material| previews.get(material.as_str()).copied()),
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
        materials.request(name);
    }
    let pictures: HashMap<String, AssetId<Image>> =
        names.iter().filter_map(|name| Some((name.clone(), materials.get(name)?.color_map()))).collect();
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
