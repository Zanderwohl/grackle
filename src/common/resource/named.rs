//! What a pack file names, read by the loader that owns its format, so the formats and this list
//! cannot drift apart.

use crate::common::resource::{LogicalPath, ResourceKind};

/// A name as a file writes it, before it is a path.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Named {
    Prop(String),
    /// A weapon key: a file stem under `weapons/`.
    Weapon(String),
    /// A material, not a role: roles are resolved by whoever reads the palette.
    Material(String),
    /// A file name under `decals/`, extension included.
    Decal(String),
    Icon(String),
    /// A rig file's stem, which also names its own clip folder.
    Rig(String),
    /// A clip's path under `animations/` without its extension: `taunt_wave`, `raptor/taunt_wag`.
    Clip(String),
    Music(String),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reference {
    /// Missing is reported unless `optional`.
    File { path: LogicalPath, optional: bool },
    /// Every file with the extension directly in the folder, in every pack.
    Folder { folder: String, extension: &'static str },
}

impl Named {
    /// `Err` with the name for one that makes no valid path, such as `../x` from a hostile file.
    pub fn references(&self) -> Result<Vec<Reference>, String> {
        let file = |path: String| -> Result<Reference, String> {
            LogicalPath::new(&path).map(|path| Reference::File { path, optional: false }).map_err(|e| format!("{path}: {e}"))
        };
        Ok(match self {
            Named::Prop(stem) => vec![file(format!("{}/{stem}.gpp", ResourceKind::Prop.folder()))?],
            Named::Weapon(key) => vec![file(crate::common::weapon_file::weapon_file(key))?],
            // No file stands behind these; they are drawn by code.
            Named::Material(name) if name == crate::common::sky::SKYBOX || name == crate::material::pit::PIT => Vec::new(),
            Named::Material(name) => {
                vec![file(format!("{}/{name}.{}", ResourceKind::Material.folder(), crate::material::FILE_EXTENSION))?]
            }
            Named::Decal(name) => vec![file(format!("{}/{name}", ResourceKind::Decal.folder()))?],
            Named::Icon(stem) => vec![file(format!("{}/{stem}.svg", ResourceKind::Icon.folder()))?],
            Named::Rig(stem) => {
                let rig = file(format!("{}/{stem}.toml", ResourceKind::Rig.folder()))?;
                let clips = format!("{}/{stem}", ResourceKind::Clip.folder());
                LogicalPath::new(&format!("{clips}/x.gpa")).map_err(|e| format!("{clips}: {e}"))?;
                vec![rig, Reference::Folder { folder: clips, extension: "gpa" }]
            }
            Named::Clip(path) => vec![file(format!("{}/{path}.gpa", ResourceKind::Clip.folder()))?],
            Named::Music(path) => {
                let mut references = vec![file(path.clone())?];
                // A track in a folder of its own is credited by that folder's file.
                if let Some((folder, _)) = path.rsplit_once('/').filter(|(folder, _)| folder.contains('/')) {
                    if let Ok(path) = LogicalPath::new(&format!("{folder}/attribution.txt")) {
                        references.push(Reference::File { path, optional: true });
                    }
                }
                references
            }
        })
    }
}

/// What a file names and who wrote it, where its format says.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Described {
    pub named: Vec<Named>,
    pub authors: Vec<String>,
}

/// `Err` for a file its loader will not read.
pub fn describe(path: &LogicalPath, bytes: &[u8]) -> Result<Described, String> {
    let text = || std::str::from_utf8(bytes).map_err(|e| format!("not UTF-8: {e}"));
    match path.kind() {
        ResourceKind::Blueprint => crate::editor::save::resources_named_in(text()?),
        ResourceKind::Weapon => {
            let entry = crate::common::weapon_file::parse_weapon(text()?)?;
            let named = entry.model.map(Named::Prop).into_iter().chain(entry.icon.map(Named::Icon)).collect();
            Ok(Described { named, authors: Vec::new() })
        }
        ResourceKind::Table => describe_table(path, text()?),
        ResourceKind::Body => {
            let (rig, model) = crate::common::class_file::named_in_body(text()?)?;
            let named = std::iter::once(Named::Rig(rig)).chain(model.map(Named::Prop)).collect();
            Ok(Described { named, authors: Vec::new() })
        }
        ResourceKind::Rig => {
            // The rig a file borrows clips from, so a client is sent those clips too.
            let file: crate::common::skeleton::rig_file::RigFile = toml::from_str(text()?).map_err(|e| e.to_string())?;
            Ok(Described { named: file.clips_from.into_iter().map(Named::Rig).collect(), authors: Vec::new() })
        }
        ResourceKind::Clip
        | ResourceKind::Material
        | ResourceKind::Decal
        | ResourceKind::Icon
        | ResourceKind::Music
        | ResourceKind::Attribution
        | ResourceKind::Lightmap
        | ResourceKind::Cells
        | ResourceKind::Postcard => Ok(Described::default()),
        ResourceKind::Prop => {
            let doc = crate::prop::document::parse(text()?).map_err(|e| e.to_string())?;
            let mut textures: Vec<&str> = doc
                .features
                .iter()
                .filter_map(|feature| feature.op.surface()?.texture.map(|texture| texture.name.as_str()))
                .collect();
            textures.sort();
            textures.dedup();
            let mut named: Vec<_> = textures.into_iter().map(|name| Named::Material(name.to_owned())).collect();
            for feature in &doc.features {
                if let crate::prop::feature::FeatureOp::Decal { picture, .. } = &feature.op {
                    let decal = Named::Decal(picture.clone());
                    if !picture.is_empty() && !named.contains(&decal) { named.push(decal); }
                }
            }
            Ok(Described { named, authors: Vec::new() })
        }
    }
}

fn check_toml(text: &str) -> Result<&str, String> {
    toml::from_str::<toml::Table>(text).map(|_| text).map_err(|e| e.to_string())
}

fn describe_table(path: &LogicalPath, text: &str) -> Result<Described, String> {
    let named = match path.as_str() {
        "loadouts.toml" => crate::common::weapon_file::resources_named_in_loadouts(text)?,
        // `taunt_specs_in` logs a file that will not parse and reads it as empty.
        "taunts.toml" => crate::common::taunt::taunt_specs_in(&check_toml(text)?)
            .into_iter()
            .flat_map(|(_, spec)| {
                let clips = std::iter::once(spec.clip).chain(spec.rigs.into_values()).map(Named::Clip);
                clips.chain(spec.icon.map(Named::Icon)).collect::<Vec<_>>()
            })
            .collect(),
        _ => Vec::new(),
    };
    Ok(Described { named, authors: Vec::new() })
}
