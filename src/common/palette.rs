//! A map's palette: what a **role** is painted with on each side. A room slot names either a
//! material or a role, and a role is resolved by the room's [`Side`] — which is the Mirror's
//! answer, not the room's — so one half of a map is authored and the copy comes out in the other
//! team's colors. See "Team-coded paint is a role" in documentation/surfaces.md.
//!
//! Part of the map's metadata, so it saves with the blueprint and reaches clients with the rest of
//! the settings. [`publish_palette`] is the only writer of the [`Palette`] resource; nothing reads
//! `MapMetadata` for it.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use crate::common::map_materials::MapMaterials;
use crate::common::material_ref::MaterialRef;
use crate::common::team::{Side, Team};
use crate::editor::map_metadata::MapMetadata;
use crate::tool::room::{RoomSlot, RoomSurfaces};

/// Keyed by role name. A slot's name is looked up here first, so a role shadows a material of the
/// same name.
#[derive(Resource, Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct Palette {
    pub roles: BTreeMap<String, RolePaint>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct RolePaint {
    #[serde(default)]
    pub sides: BTreeMap<Team, MaterialRef>,
    /// For a room no Mirror claims, or a side the role does not name. `None` draws the slot's default.
    #[serde(default)]
    pub unsided: Option<MaterialRef>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoleNameRefused {
    /// Another of the map's roles has it.
    Taken,
    Material,
}

/// Roles every map has without saying so, so a map with no art pass can still show whose side a
/// room is on. A map's own role of the same name shadows one.
static BUILT_IN: LazyLock<BTreeMap<String, RolePaint>> = LazyLock::new(|| {
    let per_team = |prefix: &str, unsided: &str| RolePaint {
        sides: [(Team::Red, "red"), (Team::Blue, "blue"), (Team::Yellow, "yellow"), (Team::Green, "green")]
            .into_iter()
            .map(|(team, color)| (team, MaterialRef::named(format!("{prefix}{color}"))))
            .collect(),
        unsided: Some(MaterialRef::named(unsided)),
    };
    BTreeMap::from([
        (TEAM_GRID.to_owned(), per_team("grid_", "orange")),
        (TEAM_BRICK.to_owned(), per_team("painted_brick_", "painted_brick_orange")),
        (TEAM_TILES.to_owned(), per_team("tiles_", "tiles_orange")),
        (TEAM_LINOLEUM.to_owned(), per_team("linoleum_", "linoleum_orange")),
        (TEAM_LINOLEUM_LARGE.to_owned(), per_team("linoleum_large_", "linoleum_large_orange")),
        (
            TEAM_CLADDING.to_owned(),
            RolePaint {
                sides: BTreeMap::from([
                    (Team::Red, MaterialRef::named("wooden_fence")),
                    (Team::Blue, MaterialRef::named("corrugated_steel")),
                    (Team::Yellow, MaterialRef::named("stripes_yellow")),
                    (Team::Green, MaterialRef::named("stripes_green")),
                ]),
                unsided: Some(MaterialRef::named("stripes_orange")),
            },
        ),
    ])
});

/// The default grid in each team's color.
pub const TEAM_GRID: &str = "team_grid";
/// Painted brick in each team's color, orange where no Mirror claims the room.
pub const TEAM_BRICK: &str = "team_brick";
/// Glazed tiles in each team's color, orange where no Mirror claims the room.
pub const TEAM_TILES: &str = "team_tiles";
/// Checkered vinyl tiles in two shades of each team's color, orange where no Mirror claims the room.
pub const TEAM_LINOLEUM: &str = "team_linoleum";
/// [`TEAM_LINOLEUM`] in 500 mm tiles rather than 333 mm.
pub const TEAM_LINOLEUM_LARGE: &str = "team_linoleum_large";
/// A different cladding per team: Red's wooden fence, Blue's corrugated steel, Yellow's and Green's
/// stripes, orange stripes where no Mirror claims the room.
pub const TEAM_CLADDING: &str = "team_cladding";

impl Palette {
    /// The map's roles, then the built-in ones it does not shadow.
    pub fn every_role(&self) -> impl Iterator<Item = (&String, &RolePaint)> {
        self.roles.iter().chain(BUILT_IN.iter().filter(|(name, _)| !self.roles.contains_key(*name)))
    }

    /// A material's name is refused, since the role would shadow that material on every slot
    /// naming it.
    pub fn may_name_a_role(&self, name: &str, is_material: impl Fn(&str) -> bool) -> Result<(), RoleNameRefused> {
        if self.roles.contains_key(name) {
            Err(RoleNameRefused::Taken)
        } else if is_material(name) {
            Err(RoleNameRefused::Material)
        } else {
            Ok(())
        }
    }

    /// Every material a role paints with on any side; `None` when `name` is not a role.
    pub fn materials_of_role(&self, name: &str) -> Option<Vec<&str>> {
        let role = self.roles.get(name).or_else(|| BUILT_IN.get(name))?;
        Some(role.sides.values().chain(role.unsided.as_ref()).map(|paint| paint.name.as_str()).collect())
    }

    pub fn is_role(&self, name: &str) -> bool {
        self.roles.contains_key(name) || BUILT_IN.contains_key(name)
    }

    /// What `defined` gives for `paint`'s name, with the definition's values. Else a role's material
    /// for `side`, which may itself be defined, with the role's values. Else `paint` itself. `None`
    /// draws the slot's default.
    pub fn resolve<'a>(&'a self, paint: &'a MaterialRef, side: Option<Side>, defined: &'a MapMaterials) -> Option<&'a MaterialRef> {
        let name = paint.name.as_str();
        if let Some(definition) = defined.get(name) {
            return definition.as_ref();
        }
        let Some(role) = self.roles.get(name).or_else(|| BUILT_IN.get(name)) else { return Some(paint) };
        let paint = side.and_then(|Side(team)| role.sides.get(&team)).or(role.unsided.as_ref())?;
        defined.get(&paint.name).map_or(Some(paint), Option::as_ref)
    }

    /// The names [`Palette::resolve`] may find defined for something painted with `name`, on any side.
    pub fn defined_names<'a>(&'a self, name: &'a str, is_defined: impl Fn(&str) -> bool) -> Vec<&'a str> {
        if is_defined(name) {
            return vec![name];
        }
        self.materials_of_role(name).unwrap_or_default().into_iter().filter(|material| is_defined(material)).collect()
    }

    /// What a room's slot is painted with. The one resolution: drawing it and baking its light
    /// both ask this.
    pub fn paint<'a>(&'a self, surfaces: &'a RoomSurfaces, slot: RoomSlot, side: Option<Side>) -> Option<&'a MaterialRef> {
        self.resolve(surfaces.of(slot)?, side, &surfaces.defined)
    }

    /// In [`RoomSlot::ALL`] order.
    pub fn paint_slots<'a>(&'a self, surfaces: Option<&'a RoomSurfaces>, side: Option<Side>) -> [Option<&'a MaterialRef>; 3] {
        RoomSlot::ALL.map(|slot| surfaces.and_then(|surfaces| self.paint(surfaces, slot, side)))
    }
}

/// Ungated, as [`publish_movement_rules`](crate::editor::map_metadata::publish_movement_rules) is:
/// a client is handed settings at any time.
pub fn publish_palette(metadata: Res<MapMetadata>, mut palette: ResMut<Palette>) {
    if metadata.is_changed() && *palette != metadata.palette {
        *palette = metadata.palette.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name_of(palette: &Palette, name: &str, side: Option<Side>) -> Option<String> {
        let paint = MaterialRef::named(name);
        palette.resolve(&paint, side, &MapMaterials::default()).map(|found| found.name.clone())
    }

    fn spawn_walls() -> Palette {
        let mut palette = Palette::default();
        palette.roles.insert(
            "spawn_walls".into(),
            RolePaint {
                sides: BTreeMap::from([(Team::Red, "plaster_red".into()), (Team::Blue, "plaster_blue".into())]),
                unsided: Some("plaster".into()),
            },
        );
        palette
    }

    #[test]
    fn a_role_is_painted_by_side() {
        let palette = spawn_walls();
        assert_eq!(name_of(&palette, "spawn_walls", Some(Side(Team::Red))).as_deref(), Some("plaster_red"));
        assert_eq!(name_of(&palette, "spawn_walls", Some(Side(Team::Blue))).as_deref(), Some("plaster_blue"));
    }

    /// A side the role does not name, and a room no Mirror claims, both fall back.
    #[test]
    fn a_role_falls_back_to_its_unsided_paint() {
        let palette = spawn_walls();
        assert_eq!(name_of(&palette, "spawn_walls", Some(Side(Team::Green))).as_deref(), Some("plaster"));
        assert_eq!(name_of(&palette, "spawn_walls", None).as_deref(), Some("plaster"));
    }

    /// On a map that never mentions it, and shadowed by a map role of the same name.
    #[test]
    fn every_map_has_the_team_grid() {
        let mut palette = Palette::default();
        assert_eq!(name_of(&palette, TEAM_GRID, Some(Side(Team::Yellow))).as_deref(), Some("grid_yellow"));
        assert_eq!(name_of(&palette, TEAM_GRID, None).as_deref(), Some("orange"));
        assert_eq!(palette.every_role().filter(|(name, _)| *name == TEAM_GRID).count(), 1);

        palette.roles.insert(TEAM_GRID.into(), RolePaint { sides: BTreeMap::new(), unsided: Some("concrete".into()) });
        assert_eq!(name_of(&palette, TEAM_GRID, Some(Side(Team::Yellow))).as_deref(), Some("concrete"));
        assert_eq!(palette.every_role().filter(|(name, _)| *name == TEAM_GRID).count(), 1);
    }

    #[test]
    fn every_map_has_the_team_brick() {
        let palette = Palette::default();
        assert_eq!(name_of(&palette, TEAM_BRICK, Some(Side(Team::Blue))).as_deref(), Some("painted_brick_blue"));
        assert_eq!(name_of(&palette, TEAM_BRICK, None).as_deref(), Some("painted_brick_orange"));
    }

    #[test]
    fn every_map_has_the_team_linoleum() {
        let palette = Palette::default();
        assert_eq!(name_of(&palette, TEAM_LINOLEUM, Some(Side(Team::Green))).as_deref(), Some("linoleum_green"));
        assert_eq!(name_of(&palette, TEAM_LINOLEUM, None).as_deref(), Some("linoleum_orange"));
        assert_eq!(name_of(&palette, TEAM_LINOLEUM_LARGE, Some(Side(Team::Red))).as_deref(), Some("linoleum_large_red"));
        assert_eq!(name_of(&palette, TEAM_LINOLEUM_LARGE, None).as_deref(), Some("linoleum_large_orange"));
    }

    #[test]
    fn every_map_has_the_team_tiles() {
        let palette = Palette::default();
        assert_eq!(name_of(&palette, TEAM_TILES, Some(Side(Team::Yellow))).as_deref(), Some("tiles_yellow"));
        assert_eq!(name_of(&palette, TEAM_TILES, None).as_deref(), Some("tiles_orange"));
    }

    #[test]
    fn every_map_has_the_team_cladding() {
        let palette = Palette::default();
        assert_eq!(name_of(&palette, TEAM_CLADDING, Some(Side(Team::Red))).as_deref(), Some("wooden_fence"));
        assert_eq!(name_of(&palette, TEAM_CLADDING, Some(Side(Team::Blue))).as_deref(), Some("corrugated_steel"));
        assert_eq!(name_of(&palette, TEAM_CLADDING, Some(Side(Team::Green))).as_deref(), Some("stripes_green"));
        assert_eq!(name_of(&palette, TEAM_CLADDING, None).as_deref(), Some("stripes_orange"));
    }

    /// Every material a built-in role names is one the default pack ships.
    #[test]
    fn every_built_in_role_paints_with_shipped_materials() {
        use crate::material::{FILE_EXTENSION, MATERIALS_DIR};
        let dir = std::path::Path::new("assets/default").join(MATERIALS_DIR);
        for (role, paint) in BUILT_IN.iter() {
            for name in paint.sides.values().chain(&paint.unsided).map(|paint| &paint.name) {
                let path = dir.join(format!("{name}.{FILE_EXTENSION}"));
                assert!(path.exists(), "{role} paints with {name}, which {} does not hold", dir.display());
            }
        }
    }

    #[test]
    fn a_role_may_not_take_a_materials_name() {
        let palette = spawn_walls();
        let is_material = |name: &str| ["plaster", "concrete"].contains(&name);
        assert_eq!(palette.may_name_a_role("plaster", is_material), Err(RoleNameRefused::Material));
        assert_eq!(palette.may_name_a_role("spawn_walls", is_material), Err(RoleNameRefused::Taken));
        assert_eq!(palette.may_name_a_role("team_plaster", is_material), Ok(()));
    }

    /// Breaks if a definition does not win over a role, or a role's own material skips the lookup.
    #[test]
    fn a_definition_shadows_a_role_and_what_a_role_paints_with() {
        let palette = spawn_walls();
        let mut defined = MapMaterials::default();
        defined.define("plaster_red", Some("brick".into()));
        let paint = MaterialRef::named("spawn_walls");
        let name = |defined: &MapMaterials, team| palette.resolve(&paint, Some(Side(team)), defined).map(|found| found.name.clone());
        assert_eq!(name(&defined, Team::Red).as_deref(), Some("brick"));
        assert_eq!(name(&defined, Team::Blue).as_deref(), Some("plaster_blue"));
        defined.define("spawn_walls", Some("concrete".into()));
        assert_eq!(name(&defined, Team::Red).as_deref(), Some("concrete"));
        defined.define("spawn_walls", None);
        assert_eq!(name(&defined, Team::Red), None, "the slot's default");
    }

    #[test]
    fn a_name_that_is_no_role_is_a_material() {
        let palette = spawn_walls();
        assert_eq!(name_of(&palette, "concrete", Some(Side(Team::Red))).as_deref(), Some("concrete"));
    }

    /// The palette crosses the wire inside the blueprint's text.
    #[test]
    fn a_palette_survives_the_blueprints_text() {
        use crate::common::material_ref::ParamSetting;
        let mut palette = spawn_walls();
        palette.roles.insert("bare".into(), RolePaint::default());
        palette.roles.insert(
            "shale".into(),
            RolePaint {
                sides: BTreeMap::new(),
                unsided: Some(MaterialRef::named("bright_angel_sandstone").with("brightness", ParamSetting::Number(0.8))),
            },
        );
        let text = ron::to_string(&palette).expect("encodes");
        let back: Palette = ron::from_str(&text).expect("decodes");
        assert_eq!(back, palette);
    }
}
