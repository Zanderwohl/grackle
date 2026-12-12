//! The materials a map's Material features define above some feature, by name. A name is looked up
//! here first, so a definition shadows a palette role or a pack's material of the same name for the
//! features below it. See "Materials as features" in documentation/surfaces.md.

use std::collections::BTreeMap;

use crate::common::material_ref::MaterialRef;

/// `None` is the default material of whichever slot it is put on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MapMaterials(BTreeMap<String, Option<MaterialRef>>);

impl MapMaterials {
    /// Replaces an earlier definition of the same name.
    pub fn define(&mut self, name: &str, material: Option<MaterialRef>) {
        self.0.insert(name.to_owned(), material);
    }

    pub fn get(&self, name: &str) -> Option<&Option<MaterialRef>> {
        self.0.get(name)
    }

    pub fn defines(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &Option<MaterialRef>)> {
        self.0.iter()
    }
}
