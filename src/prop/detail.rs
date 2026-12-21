//! Prop-local printing. Each piece belongs to the body it landed on, including its bone.
use super::baked::{SurfaceMaterials, in_use};
use super::feature::{Evaluated, FeatureOp, Lettering};
use crate::common::air_lit::{LitMaterial, lit};
use crate::common::assets::Assets as Packs;
use crate::common::decal::{Projection, cut_faces, overlaps};
use crate::common::postcard_print::{TYPEWRITER_FONT, text_layer};
use crate::common::resource::{LogicalPath, ResourceKind};
use bevy::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Ink {
    Text {
        text: String,
        font: Lettering,
        color: [u8; 3],
        pixels: [u32; 2],
    },
    Picture(String),
}

pub(super) fn parts(built: &Evaluated) -> Vec<(usize, Ink, Mesh)> {
    let mut parts = Vec::new();
    for feature in built.resolved.iter().filter(|f| f.enabled) {
        let (size, depth, placement) = match &feature.op {
            FeatureOp::Text {
                size,
                depth,
                placement,
                ..
            }
            | FeatureOp::Decal {
                size,
                depth,
                placement,
                ..
            } => (Vec2::from(*size), *depth, placement),
            _ => continue,
        };
        if !size.is_finite() || size.min_element() <= 0.0 || !depth.is_finite() || depth <= 0.0 {
            continue;
        }
        let ink = match &feature.op {
            FeatureOp::Text { text, font, ink, .. } => {
                let text = text.get();
                if text.trim().is_empty() {
                    continue;
                }
                let pixels = ((size / size.max_element()) * 512.)
                    .round()
                    .max(Vec2::ONE)
                    .as_uvec2()
                    .to_array();
                Ink::Text {
                    text,
                    font: *font,
                    color: *ink,
                    pixels,
                }
            }
            FeatureOp::Decal { picture, .. } if !picture.is_empty() => {
                Ink::Picture(picture.clone())
            }
            _ => continue,
        };
        let rotation = placement.rotation();
        let projection = Projection {
            center: placement.origin(),
            normal: rotation * Vec3::Z,
            up: rotation * Vec3::Y,
            size,
            depth,
        };
        let bounds = projection.bounds();
        for (body, (_, solid)) in built.bodies.iter().enumerate() {
            if !solid.bounds().is_some_and(|b| overlaps(b, bounds)) {
                continue;
            }
            let faces = solid
                .polygons()
                .iter()
                .enumerate()
                .map(|(i, p)| (i, p.plane.normal, p.vertices.as_slice()));
            let piece = cut_faces(&projection, faces, |_, _| Vec2::ZERO);
            if !piece.is_empty() {
                parts.push((body, ink.clone(), piece.mesh()));
            }
        }
    }
    parts
}

#[derive(Default)]
pub(super) struct InkMaterials(std::collections::HashMap<Ink, (Handle<LitMaterial>, bool)>);

impl InkMaterials {
    pub fn get(&mut self, ink: Ink, materials: &mut Assets<LitMaterial>) -> Handle<LitMaterial> {
        self.0
            .entry(ink)
            .or_insert_with(|| {
                let material = lit(StandardMaterial {
                    base_color: Color::NONE,
                    alpha_mode: AlphaMode::Blend,
                    perceptual_roughness: 0.9,
                    depth_bias: crate::game::decal::DEPTH_BIAS,
                    ..default()
                });
                (materials.add(material), false)
            })
            .0
            .clone()
    }
}

/// Baking a prop only needs mesh and material stores. Fill its ink handles before rendering,
/// including when a server mounts a different pack with the same picture name.
pub(super) fn prepare_images(
    packs: Res<Packs>,
    mut surfaces: ResMut<SurfaceMaterials>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<LitMaterial>>,
    mut fonts: Local<std::collections::HashMap<Lettering, Option<ab_glyph::FontVec>>>,
) {
    if packs.is_changed() { fonts.clear(); }
    if surfaces.ink.0.is_empty() { return; }
    surfaces.ink.0.retain(|_, (handle, _)| in_use(handle));
    for (ink, (handle, ready)) in &mut surfaces.ink.0 {
        if *ready && !packs.is_changed() {
            continue;
        }
        *ready = true;
        let image = match ink {
            Ink::Picture(name) => LogicalPath::new(&format!("decals/{name}"))
                .ok()
                .filter(|p| p.kind() == ResourceKind::Decal)
                .and_then(|p| packs.read_from_packs(p.as_str()))
                .and_then(|bytes| crate::game::decal::decal_image(&bytes).ok()),
            Ink::Text {
                text,
                pixels: [w, h],
                color, font,
            } => {
                let font = fonts.entry(*font).or_insert_with(|| {
                    let file = match font {
                        Lettering::Typewriter => TYPEWRITER_FONT,
                        Lettering::Slab => "fonts/Alfa_Slab_One/AlfaSlabOne-Regular.ttf",
                    };
                    packs.read_from_packs(file).and_then(|bytes| ab_glyph::FontVec::try_from_vec(bytes).ok())
                });
                font.as_ref().map(|font| {
                    let (layer, _) = text_layer(font, text, *w, *h, (*h as f32, 1.), *color);
                    crate::game::decal::with_mips(*w, *h, layer.into_raw())
                })
            }
        };
        if let Some(mut material) = materials.get_mut(handle.id()) {
            if image.is_none() {
                warn!("Could not load prop marking {ink:?}");
            }
            material.base.base_color = if image.is_some() {
                Color::WHITE
            } else {
                Color::NONE
            };
            material.base.base_color_texture = image.map(|im| images.add(im));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prop::document::{parse, to_text};

    #[test]
    fn saved_parcel_marks_clip_to_their_respective_bodies() {
        let doc = parse(include_str!(
            "../../assets/default/props/relay_parcel_skid.gpp"
        ))
        .unwrap();
        let mut reopened = parse(&to_text(&doc).unwrap()).unwrap();
        let built = reopened.evaluate();
        let marks = parts(&built);
        assert_eq!(marks.len(), 4);
        let names: Vec<_> = marks
            .iter()
            .map(|(index, _, mesh)| {
                let id = built.bodies[*index].0.feature;
                assert!(mesh.count_vertices() >= 4);
                reopened.feature(id).unwrap().name.as_str()
            })
            .collect();
        assert_eq!(names, ["Paper waybill", "Consignment", "Consignment", "Consignment"]);
        assert!(matches!(&marks[0].1, Ink::Text { text, .. } if text == "LR 47"));
        assert!(matches!(&marks[1].1, Ink::Picture(name) if name == "relay_freight_border.png"));
        assert!(matches!(&marks[2].1, Ink::Text { text, .. } if text == "L.R. • LOT 47"));
        let parameters = reopened.parameters();
        assert_eq!(parameters.len(), 2);
        assert!(matches!(&marks[3].1, Ink::Text { text, font: Lettering::Slab, .. } if text == "EXPRESS"));
        assert_eq!(parameters[0].name, "lot_number");
        assert_eq!(parameters[0].expression, "47");
        for (given, printed) in [(82.75, 82), (112.0, 99), (-4.0, 0)] {
            let values = [("lot_number".to_owned(), birdbrain::Value::Number(given)),
                          ("heading".to_owned(), birdbrain::Value::Text("OVERNIGHT".into()))].into();
            let built = crate::prop::feature::evaluate_with(&reopened.features, &[], &values);
            let marks = parts(&built);
            assert!(matches!(&marks[3].1, Ink::Text { text, .. } if text == "OVERNIGHT"));
            assert!(
                matches!(&marks[0].1, Ink::Text { text, .. } if text == &format!("LR {printed}"))
            );
            assert!(
                matches!(&marks[2].1, Ink::Text { text, .. } if text == &format!("L.R. • LOT {printed}"))
            );
        }
        for feature in &mut reopened.features {
            match &mut feature.op {
                FeatureOp::Text { .. } => feature.enabled = false,
                FeatureOp::Decal { placement, .. } => placement.set_origin(Vec3::splat(12.0)),
                _ => {}
            }
        }
        let revised = reopened.evaluate();
        assert!(parts(&revised).is_empty());
        assert_eq!(built.bodies.len(), revised.bodies.len());
        assert_eq!(built.colliders.len(), revised.colliders.len());
    }
}
