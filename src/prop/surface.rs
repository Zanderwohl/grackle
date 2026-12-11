//! A style (how light comes off a surface) and a tint (its color), kept
//! apart so red plastic and red-painted metal differ. A style is a few
//! `StandardMaterial` numbers, not a texture — except
//! [`Style::ForwardCamera`], which in the viewmodel shows what is ahead; see
//! [`crate::game::forward_camera`].
//!
//! A surface may instead name a material feature ([`FeatureOp::Material`](crate::prop::feature::FeatureOp::Material)),
//! whose surface replaces its own when the prop is evaluated. Its own style and tint are kept, so
//! going back to them loses nothing.

use crate::common::material_ref::InternedParams;
use bevy::prelude::*;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use strum_macros::EnumIter;

use crate::get;
use crate::prop::feature::PropFeatureId;

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, EnumIter, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Style {
    #[default]
    Metal,
    /// Paint over metal: the paint is what light comes off, so it is not metallic.
    PaintedMetal,
    Plastic,
    Wood,
    /// Glass everywhere but the viewmodel, where it is the forward camera's
    /// view, tinted.
    ForwardCamera,
    /// [`Surface::finish`]'s numbers.
    Custom,
}

impl Style {
    pub const ALL: [Style; 6] = [Style::Metal, Style::PaintedMetal, Style::Plastic, Style::Wood, Style::ForwardCamera, Style::Custom];

    pub fn name(self) -> String {
        match self {
            Style::Metal => get!("prop.styles.metal"),
            Style::PaintedMetal => get!("prop.styles.painted_metal"),
            Style::Plastic => get!("prop.styles.plastic"),
            Style::Wood => get!("prop.styles.wood"),
            Style::ForwardCamera => get!("prop.styles.forward_camera"),
            Style::Custom => get!("prop.styles.custom"),
        }
    }

    /// `None` for [`Style::Custom`], whose numbers the surface holds.
    pub fn preset(self) -> Option<Finish> {
        Some(match self {
            Style::Metal => Finish { metallic: 1.0, roughness: 0.35, reflectance: 0.5 },
            Style::PaintedMetal => Finish { metallic: 0.0, roughness: 0.5, reflectance: 0.5 },
            Style::Plastic => Finish { metallic: 0.0, roughness: 0.55, reflectance: 0.35 },
            Style::Wood => Finish { metallic: 0.0, roughness: 0.85, reflectance: 0.15 },
            Style::ForwardCamera => Finish { metallic: 0.0, roughness: 0.05, reflectance: 0.6 },
            Style::Custom => return None,
        })
    }
}

/// How light comes off a surface, each in `0..=1`: `StandardMaterial`'s `metallic`,
/// `perceptual_roughness` and `reflectance`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Finish {
    #[serde(with = "crate::prop::nice_f32::scalar")]
    pub metallic: f32,
    #[serde(with = "crate::prop::nice_f32::scalar")]
    pub roughness: f32,
    #[serde(with = "crate::prop::nice_f32::scalar")]
    pub reflectance: f32,
}

impl Default for Finish {
    fn default() -> Self {
        Style::Plastic.preset().expect("a preset")
    }
}

/// sRGB channels in `0..=1`. Not a Bevy [`Color`], which serializes as
/// whichever representation it happens to hold.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tint(#[serde(with = "crate::prop::nice_f32::array")] pub [f32; 3]);

impl Default for Tint {
    fn default() -> Self {
        // Gunmetal rather than white, so a new solid already looks like a prop.
        Tint([0.42, 0.44, 0.47])
    }
}

impl Tint {
    pub fn color(self) -> Color {
        Color::srgb(self.0[0], self.0[1], self.0[2])
    }
}

/// A texture-graph material under a pack's `materials/`, by name. Interned, so a [`Surface`] stays
/// `Copy` for the kernel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextureName(&'static str);

impl TextureName {
    pub fn new(name: &str) -> Self {
        TextureName(crate::common::skeleton::rig::intern(name))
    }

    pub fn as_str(self) -> &'static str {
        self.0
    }
}

impl Serialize for TextureName {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for TextureName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(|name| TextureName::new(&name))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PropTexture {
    pub name: TextureName,
    /// Meters of surface one repeat of the texture covers.
    #[serde(default = "PropTexture::default_tile", with = "crate::prop::nice_f32::scalar")]
    pub tile: f32,
    #[serde(default, skip_serializing_if = "PlaneTurns::is_default")]
    pub turns: PlaneTurns,
    #[serde(default, skip_serializing_if = "InternedParams::is_empty")]
    pub params: InternedParams,
}

/// How far the texture is turned on each of the three planes it is laid on from, in prop space, so
/// a mapper can line a pattern up across the faces of one shape.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaneTurns {
    #[serde(default, skip_serializing_if = "QuarterTurn::is_none")]
    pub xy: QuarterTurn,
    #[serde(default, skip_serializing_if = "QuarterTurn::is_none")]
    pub xz: QuarterTurn,
    #[serde(default, skip_serializing_if = "QuarterTurn::is_none")]
    pub yz: QuarterTurn,
}

impl PlaneTurns {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Two bits a plane, in the shader's order: the plane facing X (yz), Y (xz), then Z (xy).
    pub fn packed(self) -> u32 {
        self.yz as u32 | (self.xz as u32) << 2 | (self.xy as u32) << 4
    }
}

/// Written as degrees.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u16", into = "u16")]
pub enum QuarterTurn {
    #[default]
    None = 0,
    Quarter = 1,
    Half = 2,
    ThreeQuarters = 3,
}

impl QuarterTurn {
    pub const ALL: [QuarterTurn; 4] = [QuarterTurn::None, QuarterTurn::Quarter, QuarterTurn::Half, QuarterTurn::ThreeQuarters];

    fn is_none(&self) -> bool {
        *self == QuarterTurn::None
    }

    pub fn degrees(self) -> u16 {
        self as u16 * 90
    }
}

impl From<QuarterTurn> for u16 {
    fn from(turn: QuarterTurn) -> u16 {
        turn.degrees()
    }
}

impl TryFrom<u16> for QuarterTurn {
    type Error = String;
    fn try_from(degrees: u16) -> Result<Self, String> {
        QuarterTurn::ALL.into_iter().find(|turn| turn.degrees() == degrees).ok_or_else(|| format!("{degrees}° is not a quarter turn"))
    }
}

impl PropTexture {
    pub const MIN_TILE: f32 = 0.01;

    fn default_tile() -> f32 {
        0.5
    }

    pub fn named(name: &str) -> Self {
        Self { name: TextureName::new(name), tile: Self::default_tile(), turns: PlaneTurns::default(), params: InternedParams::default() }
    }

    pub fn material(&self) -> crate::common::material_ref::MaterialRef {
        crate::common::material_ref::MaterialRef { name: self.name.as_str().to_owned(), params: self.params.get().clone() }
    }
}

/// Carried by every polygon and copied onto both halves of a cut. Scalars
/// before tables, as TOML needs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Surface {
    pub style: Style,
    /// A material feature whose surface replaces this one's style, tint, finish and texture when
    /// the prop is evaluated. A polygon keeps it, so a picture can name where it came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<PropFeatureId>,
    pub tint: Tint,
    /// Read while the style is [`Style::Custom`]; kept when it is not, so switching back loses
    /// nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish: Option<Finish>,
    /// Only a material feature offers one; see [`crate::material::uses`] for which are offered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture: Option<PropTexture>,
}

impl Surface {
    pub fn new(style: Style, tint: Tint) -> Self {
        Self { style, tint, ..default() }
    }

    /// What light does off it: the style's preset, or its own numbers when custom.
    pub fn finish(self) -> Finish {
        self.style.preset().unwrap_or(self.finish.unwrap_or_default())
    }

    /// Without its texture, which [`crate::material`] lays on once baked: its maps then decide
    /// metallic and roughness in place of these, and the tint multiplies its color. Until then,
    /// or if it never bakes, the surface is drawn with its own finish.
    pub fn material(self) -> StandardMaterial {
        let finish = self.finish();
        StandardMaterial {
            base_color: self.tint.color(),
            metallic: finish.metallic,
            perceptual_roughness: finish.roughness,
            reflectance: finish.reflectance,
            ..default()
        }
    }

    /// This surface as a material feature's `surface` paints it, keeping which material it was.
    pub fn from_material(id: PropFeatureId, material: Surface) -> Surface {
        Surface { material: Some(id), ..material }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plane_turns_are_written_as_degrees_and_only_when_turned() {
        #[derive(Serialize, Deserialize)]
        struct Wrapper {
            texture: PropTexture,
        }
        let plain = toml::to_string(&Wrapper { texture: PropTexture::named("red_brick") }).unwrap();
        assert!(!plain.contains("turns"), "{plain}");
        let mut texture = PropTexture::named("red_brick");
        texture.turns.xz = QuarterTurn::Quarter;
        let text = toml::to_string(&Wrapper { texture }).unwrap();
        assert!(text.contains("xz = 90") && !text.contains("xy"), "{text}");
        assert_eq!(toml::from_str::<Wrapper>(&text).unwrap().texture, texture);
        assert!(toml::from_str::<Wrapper>("[texture]\nname = \"a\"\n[texture.turns]\nxy = 45\n").is_err());
        assert_eq!(PlaneTurns { xy: QuarterTurn::ThreeQuarters, xz: QuarterTurn::Half, yz: QuarterTurn::Quarter }.packed(), 0b11_10_01);
    }

    #[test]
    fn a_plain_surface_writes_only_its_style_and_tint() {
        #[derive(Serialize, Deserialize)]
        struct Wrapper {
            surface: Surface,
        }
        let text = toml::to_string(&Wrapper { surface: Surface::new(Style::Wood, Tint([0.5, 0.25, 0.125])) }).unwrap();
        assert!(!text.contains("material") && !text.contains("finish") && !text.contains("texture"), "{text}");
    }

    #[test]
    fn every_field_survives_a_round_trip() {
        #[derive(Serialize, Deserialize)]
        struct Wrapper {
            surface: Surface,
        }
        let surface = Surface {
            style: Style::Custom,
            material: Some(PropFeatureId(4)),
            tint: Tint([0.5, 0.25, 0.125]),
            finish: Some(Finish { metallic: 0.25, roughness: 0.75, reflectance: 0.5 }),
            texture: Some(PropTexture { name: TextureName::new("plaster"), tile: 0.25, turns: PlaneTurns::default(), params: InternedParams::default() }),
        };
        let text = toml::to_string(&Wrapper { surface }).unwrap();
        let back: Wrapper = toml::from_str(&text).unwrap();
        assert_eq!(back.surface, surface, "{text}");
    }

    #[test]
    fn a_custom_style_reads_its_own_numbers() {
        let finish = Finish { metallic: 0.25, roughness: 0.75, reflectance: 0.5 };
        let surface = Surface { style: Style::Custom, finish: Some(finish), ..default() };
        assert_eq!(surface.finish(), finish);
        let metal = Surface { style: Style::Metal, ..surface };
        assert_eq!(metal.finish(), Style::Metal.preset().unwrap(), "a preset ignores the kept numbers");
    }
}
