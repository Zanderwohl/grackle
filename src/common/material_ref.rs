//! A material named with values for the parameters its graph declares
//! (texture-graph's `Graph::params`). A parameter given no value bakes at the graph's default, so a
//! reference with no values is the material as authored, and is written as its bare name.

use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::sync::{Mutex, OnceLock};

use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use texture_graph_core::{ParamDecl, ParamKind, ParamValue};

/// A value for one parameter. A color is sRGB with channels in 0–1, as the color buttons edit it.
/// Written as each `f32`'s shortest decimal.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub enum ParamSetting {
    Number(#[serde(with = "crate::prop::nice_f32::scalar")] f32),
    Color(#[serde(with = "crate::prop::nice_f32::array")] [f32; 3]),
}

impl ParamSetting {
    /// `None` when the kinds differ.
    pub fn value_for(self, kind: &ParamKind) -> Option<ParamValue> {
        match (self, kind) {
            (ParamSetting::Number(n), ParamKind::Scalar { .. }) => Some(ParamValue::Scalar(n)),
            (ParamSetting::Color(srgb), ParamKind::Color) => Some(ParamValue::Color(oklch_of(srgb))),
            _ => None,
        }
    }

    /// What a picker shows for a parameter given no value.
    pub fn of_default(decl: &ParamDecl) -> ParamSetting {
        match decl.default {
            ParamValue::Scalar(n) => ParamSetting::Number(n),
            ParamValue::Color(color) => ParamSetting::Color(srgb_of(color)),
        }
    }

    fn bits(self) -> (u8, [u32; 3]) {
        match self {
            ParamSetting::Number(n) => (0, [n.to_bits(), 0, 0]),
            ParamSetting::Color(c) => (1, c.map(f32::to_bits)),
        }
    }
}

// By bits, so a setting can key a bake. `-0.0` and `0.0` key two bakes of one look, which costs a
// bake and nothing else.
impl PartialEq for ParamSetting {
    fn eq(&self, other: &Self) -> bool {
        self.bits() == other.bits()
    }
}

impl Eq for ParamSetting {}

impl Hash for ParamSetting {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.bits().hash(state);
    }
}

fn oklch_of(srgb: [f32; 3]) -> texture_graph_core::Color {
    let c = bevy::color::Oklcha::from(bevy::color::Srgba::rgb(srgb[0], srgb[1], srgb[2]));
    texture_graph_core::color::oklcha(c.lightness, c.chroma, c.hue, 1.0)
}

fn srgb_of(color: texture_graph_core::Color) -> [f32; 3] {
    let c = bevy::color::Srgba::from(bevy::color::Oklcha::new(
        color.l,
        color.chroma,
        color.hue.into_positive_degrees(),
        1.0,
    ));
    [c.red, c.green, c.blue].map(|channel| channel.clamp(0.0, 1.0))
}

pub type ParamSettings = BTreeMap<String, ParamSetting>;

/// Values a graph would read, from `settings`. A setting naming no parameter, or of the wrong kind,
/// is left out, so the bake takes the default.
pub fn bindings(settings: &ParamSettings, decls: &BTreeMap<String, ParamDecl>) -> BTreeMap<String, ParamValue> {
    settings
        .iter()
        .filter_map(|(name, setting)| Some((name.clone(), setting.value_for(&decls.get(name)?.kind)?)))
        .collect()
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct MaterialRef {
    pub name: String,
    pub params: ParamSettings,
}

impl MaterialRef {
    pub fn named(name: impl Into<String>) -> Self {
        Self { name: name.into(), params: ParamSettings::new() }
    }

    pub fn with(mut self, param: impl Into<String>, setting: ParamSetting) -> Self {
        self.params.insert(param.into(), setting);
        self
    }
}

impl From<&str> for MaterialRef {
    fn from(name: &str) -> Self {
        MaterialRef::named(name)
    }
}

impl From<String> for MaterialRef {
    fn from(name: String) -> Self {
        MaterialRef::named(name)
    }
}

impl PartialEq<str> for MaterialRef {
    fn eq(&self, other: &str) -> bool {
        self.params.is_empty() && self.name == other
    }
}

impl Serialize for MaterialRef {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.params.is_empty() {
            self.name.serialize(serializer)
        } else {
            #[derive(Serialize)]
            struct Given<'a> {
                name: &'a str,
                params: &'a ParamSettings,
            }
            Given { name: &self.name, params: &self.params }.serialize(serializer)
        }
    }
}

/// A bare name in the file when no value is given, so maps written before parameters read
/// unchanged. Read by a visitor rather than an untagged enum: an untagged enum buffers the value
/// first, and a map file's RON, written with struct names, buffers `Given(name: …)` as a newtype
/// it then cannot match. Only self-describing formats read it: the map's RON and a prop's TOML.
impl<'de> Deserialize<'de> for MaterialRef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(MaterialRefVisitor)
    }
}

struct MaterialRefVisitor;

impl<'de> Visitor<'de> for MaterialRefVisitor {
    type Value = MaterialRef;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a material's name, or its name and params")
    }

    fn visit_str<E: de::Error>(self, name: &str) -> Result<MaterialRef, E> {
        Ok(MaterialRef::named(name))
    }

    fn visit_string<E: de::Error>(self, name: String) -> Result<MaterialRef, E> {
        Ok(MaterialRef::named(name))
    }

    /// RON's `Given(…)`.
    fn visit_newtype_struct<D: Deserializer<'de>>(self, inner: D) -> Result<MaterialRef, D::Error> {
        inner.deserialize_any(self)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<MaterialRef, A::Error> {
        let mut name = None;
        let mut params = None;
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "name" => name = Some(map.next_value()?),
                "params" => params = Some(map.next_value()?),
                other => return Err(de::Error::unknown_field(other, &["name", "params"])),
            }
        }
        Ok(MaterialRef {
            name: name.ok_or_else(|| de::Error::missing_field("name"))?,
            params: params.unwrap_or_default(),
        })
    }
}

/// Settings interned, so a prop's [`Surface`](crate::prop::surface::Surface) stays `Copy` for the
/// kernel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct InternedParams(&'static ParamSettings);

impl Default for InternedParams {
    fn default() -> Self {
        InternedParams::new(&ParamSettings::new())
    }
}

impl InternedParams {
    pub fn new(settings: &ParamSettings) -> Self {
        static KNOWN: OnceLock<Mutex<Vec<&'static ParamSettings>>> = OnceLock::new();
        let mut known = KNOWN.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
        if let Some(found) = known.iter().find(|found| **found == settings) {
            return InternedParams(found);
        }
        let leaked: &'static ParamSettings = Box::leak(Box::new(settings.clone()));
        known.push(leaked);
        InternedParams(leaked)
    }

    pub fn get(self) -> &'static ParamSettings {
        self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl Serialize for InternedParams {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for InternedParams {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        ParamSettings::deserialize(deserializer).map(|settings| InternedParams::new(&settings))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Serialize, Deserialize, Debug, PartialEq)]
    struct Slot {
        floor: Option<MaterialRef>,
    }

    #[test]
    fn a_reference_with_no_values_is_written_as_its_name() {
        let slot = Slot { floor: Some(MaterialRef::named("dirt_path")) };
        let text = ron::to_string(&slot).unwrap();
        assert_eq!(text, r#"(floor:Some("dirt_path"))"#);
        assert_eq!(ron::from_str::<Slot>(&text).unwrap(), slot);
    }

    #[test]
    fn values_survive_ron_and_toml() {
        let slot = Slot {
            floor: Some(
                MaterialRef::named("bright_angel_sandstone")
                    .with("brightness", ParamSetting::Number(1.25))
                    .with("tint", ParamSetting::Color([0.8, 0.7, 0.6])),
            ),
        };
        let text = ron::ser::to_string_pretty(&slot, Default::default()).unwrap();
        assert_eq!(ron::from_str::<Slot>(&text).unwrap(), slot, "{text}");
        // A map file is written with struct names, so the values read back as `Given(…)`.
        let text = ron::ser::to_string_pretty(&slot, ron::ser::PrettyConfig::new().struct_names(true)).unwrap();
        assert_eq!(ron::from_str::<Slot>(&text).unwrap(), slot, "{text}");
        let text = toml::to_string(&slot).unwrap();
        assert_eq!(toml::from_str::<Slot>(&text).unwrap(), slot, "{text}");
    }

    #[test]
    fn a_color_comes_back_from_oklch_as_it_went() {
        for srgb in [[0.8, 0.7, 0.6], [1.0, 1.0, 1.0], [0.1, 0.4, 0.2]] {
            let back = srgb_of(oklch_of(srgb));
            for channel in 0..3 {
                assert!((back[channel] - srgb[channel]).abs() < 1e-3, "{srgb:?} came back as {back:?}");
            }
        }
    }

    #[test]
    fn a_setting_of_the_wrong_kind_binds_nothing() {
        let decls = BTreeMap::from([("brightness".to_owned(), ParamDecl::scalar("brightness", 0.5, 1.5, 1.0))]);
        let settings = ParamSettings::from([
            ("brightness".to_owned(), ParamSetting::Color([1.0, 0.0, 0.0])),
            ("missing".to_owned(), ParamSetting::Number(2.0)),
        ]);
        assert!(bindings(&settings, &decls).is_empty());
    }
}
