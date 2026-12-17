//! Game instances of the lineup studies. Only the rendering client owns these meshes.
use super::*;
use crate::common::{
    air_lit::{LitMaterial, lit},
    rotation::wrap_angle,
    skeleton::{
        clip::Clip,
        play::ClipStack,
        state::{AnimationPhase, SkeletonAnimator},
    },
};
use crate::game::{
    body_mesh::{BURNING_GLOW, BodyLook, FirstPersonHidden},
    held::{HeldModel, WeaponInHand, grip_pose},
    player::Player,
    remote_time::{self, StateBuffer},
    skeleton::{SkeletonRoot, head_pitch, look_weight},
};
use bevy::camera::visibility::RenderLayers;

pub(crate) fn slot(c: Class) -> Option<usize> {
    match c {
        Class::Cowboy => Some(0),
        Class::SocietyLady => Some(1),
        Class::Strongman => Some(3),
        _ => None,
    }
}

#[derive(Component)]
pub(crate) struct Actor {
    slot: usize,
    head: usize,
    scale: f32,
    face: Handle<Mesh>,
    neck: Option<heads::Neck>,
    skin: Option<skinning::Skin>,
    skirts: Vec<skirt::Piece>,
    shoes: skirt::Shoes,
    drape: Option<Box<skirt::Drape>>,
    parts: Vec<(Entity, Part)>,
    paints: Vec<Handle<LitMaterial>>,
    gaze: Option<Gaze>,
    hands: Vec<(usize, crate::game::hands::Hand)>,
}
impl Actor {
    #[cfg(test)]
    pub(crate) fn is_hat(&self, id: Entity) -> bool {
        self.parts
            .iter()
            .any(|(e, part)| *e == id && matches!(part, Part::Hat(..)))
    }

    pub(crate) fn set_fire(&self, on: bool, materials: &mut Assets<LitMaterial>) {
        for h in &self.paints {
            if let Some(mut m) = materials.get_mut(h) {
                m.base.emissive = if on { BURNING_GLOW } else { LinearRgba::BLACK };
            }
        }
    }
}

fn uniform(slot: usize, index: usize, color: Color) -> StandardMaterial {
    let mut m = paint(index, Finish::Shaded);
    match (slot, index) {
        (0 | 3, costumes::RED) | (1, costumes::BLUE) => m.base_color = color,
        (0, costumes::KHAKI) => m.base_color = m.base_color.mix(&color, 0.14),
        _ => {}
    }
    m
}

pub(crate) fn signature_hat(slot: usize) -> Option<&'static str> {
    match slot {
        0 => Some("cowboy_hat"),
        1 => Some("society_lady_hat"),
        _ => None,
    }
}

fn hand_paint(slot: usize) -> usize {
    if slot == 1 {
        costumes::IVORY
    } else {
        super::skin(slot)
    }
}

fn character_material(slot: usize, index: usize, color: Color) -> LitMaterial {
    let mut material = lit(uniform(slot, index, color));
    if index == super::skin(slot) {
        material.extension.filter.y = 1;
        // The skin shader supplies its own broad highlight.
        material.base.perceptual_roughness = 0.9;
        material.base.reflectance = 0.16;
    }
    material
}

/// First-person arm pieces are rigid in their own bone frames. Reuse the
/// character's proportions and the actual cuffs and bands from the outfit.
fn sleeve_meshes(
    slot: usize,
    rig: &Skeleton,
    outfit: &costumes::Outfit,
) -> Vec<(usize, Mesh, usize)> {
    let body = Body::PRESETS[slot];
    let mut parts = Vec::new();
    if !skinning::supports(rig) {
        return parts;
    }
    let sleeve = match slot {
        0 => costumes::DENIM,
        1 => costumes::VELVET,
        _ => super::skin(slot),
    };
    // The support elbow can enter the frame when feeding a round.
    if let Some(upper) = rig.index_of("upper_arm.l") {
        let bone = &rig.bones()[upper];
        if let Some(shape) = body.shape(slot, rig, bone) {
            let mut mesh = shape.mesh(bone.length);
            // Hide the shoulder cap beyond the lower edge even on short arms.
            if let Some(bevy::mesh::VertexAttributeValues::Float32x3(points)) =
                mesh.attribute_mut(Mesh::ATTRIBUTE_POSITION)
            {
                for p in points {
                    p[1] -= 0.17 * (1. - p[1] / (0.55 * bone.length)).clamp(0., 1.);
                }
            }
            parts.push((upper, mesh, sleeve));
        }
    }
    for &(i, side) in &rig.anatomy().viewmodel {
        let bone = &rig.bones()[i];
        if bone.name.starts_with("forearm.")
            && let Some(shape) = body.shape(slot, rig, bone)
        {
            // Only the trigger arm still needs an extended sleeve.
            let mut mesh = shape.mesh(bone.length);
            if side == 0
                && let Some(bevy::mesh::VertexAttributeValues::Float32x3(points)) =
                    mesh.attribute_mut(Mesh::ATTRIBUTE_POSITION)
            {
                for point in points {
                    let stretch = (1. - point[1] / (0.55 * bone.length)).clamp(0., 1.);
                    point[1] -= crate::game::hands::SLEEVE_EXTENSION * stretch;
                }
            }
            parts.push((i, mesh, sleeve));
        }
    }
    for &(i, color, ref mesh) in &outfit.pieces {
        if rig.bones()[i].name.starts_with("forearm.") {
            parts.push((i, mesh.clone(), color));
        }
    }
    // Keep the strongman's cuffs clear of the sights in first person.
    if slot == 3 {
        for (i, mesh, _) in &mut parts {
            let length = rig.bones()[*i].length;
            if let Some(bevy::mesh::VertexAttributeValues::Float32x3(points)) =
                mesh.attribute_mut(Mesh::ATTRIBUTE_POSITION)
            {
                for p in points {
                    let width = if rig.bones()[*i].name == "upper_arm.l" {
                        0.69 + 0.12 * (p[1] / length).clamp(0., 1.)
                    } else {
                        0.86 - 0.18 * (p[1] / length).clamp(0., 1.)
                    };
                    p[0] *= width;
                    p[2] *= width;
                }
            }
        }
    }
    parts
}

pub(crate) fn hand_material(slot: usize, team: Color) -> LitMaterial {
    character_material(slot, hand_paint(slot), team)
}

// One current rig per cast slot. Static meshes are shared by strong handles.
// Deforming templates live only in this CPU store, never in the renderer.
#[derive(Resource, Default)]
pub(crate) struct Wardrobe([Option<Pattern>; 4]);

struct Pattern {
    rig: Skeleton,
    sleeves: Vec<(usize, Handle<Mesh>, usize)>,
    rigid: Vec<(usize, usize, Handle<Mesh>)>,
    shoes: skirt::Shoes,
    skirts: Vec<skirt::Piece>,
    drape: Option<Box<skirt::Drape>>,
    base: Assets<Mesh>,
    skins: Vec<(Vec<bool>, Option<skinning::Skin>)>,
    face: Mesh,
    neck: heads::Neck,
    detached: Handle<Mesh>,
    brows: [Handle<Mesh>; 2],
    hair: [Handle<Mesh>; 2],
    eyes: Vec<(Piece, Handle<Mesh>)>,
    scale: f32,
    hat: Vec<(Surface, Handle<Mesh>, Transform)>,
    hat_generation: Option<u64>,
}

impl Pattern {
    fn matches(&self, rig: &Skeleton) -> bool {
        self.rig.build() == rig.build()
            && self.rig.anatomy().head == rig.anatomy().head
            && self.rig.bones().len() == rig.bones().len()
            && self.rig.bones().iter().zip(rig.bones()).all(|(a, b)| {
                a.name == b.name
                    && a.parent == b.parent
                    && a.head == b.head
                    && a.rest == b.rest
                    && a.length == b.length
                    && a.thickness == b.thickness
                    && a.profile.chamfer == b.profile.chamfer
                    && std::ptr::eq(a.profile.rings, b.profile.rings)
            })
    }

    fn new(slot: usize, rig: &Skeleton, meshes: &mut Assets<Mesh>) -> Option<Self> {
        let head = rig.anatomy().head?;
        let bone = &rig.bones()[head];
        let body = Body::PRESETS[slot];
        let mut base = Assets::default();
        let outfit = costumes::Outfit::fit(slot, rig, body);
        let sleeves = sleeve_meshes(slot, rig, &outfit)
            .into_iter()
            .map(|(i, m, c)| (i, meshes.add(m), c))
            .collect();
        let shoes = if slot == 1 {
            skirt::Shoes::from_outfit(rig, &outfit)
        } else {
            default()
        };
        let skirts = if slot == 1 {
            skirt::build(&mut base)
        } else {
            vec![]
        };
        let mut rigid = Vec::new();
        for (i, mesh) in body_meshes(rig).into_iter().enumerate() {
            let b = &rig.bones()[i];
            if i == head || b.name == "neck" || outfit.covered[i] || b.name.starts_with("hand.") {
                continue;
            }
            let mesh = body.shape(slot, rig, b).map_or(mesh, |s| s.mesh(b.length));
            rigid.push((i, slot, meshes.add(mesh)));
        }
        for (i, c, m) in outfit.pieces {
            if !rig.bones()[i].name.starts_with("hand.") {
                rigid.push((i, c, meshes.add(m)));
            }
        }
        let study = STUDIES[slot];
        let rest = rig.posed_bone(&Pose::rest(), &Transform::IDENTITY, head);
        let (face, brows, attached) = heads::build(slot, study, bone, Geometry::Subdivision(2));
        let (neck, chin) = attached?;
        let crown = face
            .attribute(Mesh::ATTRIBUTE_POSITION)?
            .as_float3()?
            .iter()
            .map(|p| p[1])
            .fold(f32::NEG_INFINITY, f32::max);
        let scale = rest.head.y / (6.3 * (crown - chin) - crown);
        let (detached, loose_brows, _) = heads::build(slot, study, bone, Geometry::Detached(2));
        let hair = if slot == 3 {
            let h = meshes.add(costumes::handlebar(heads::dimensions(slot, bone)));
            [h.clone(), h]
        } else {
            let h = meshes.add(heads::hair(slot, study, bone, false));
            let tucked = if slot == 0 {
                meshes.add(heads::hair(slot, study, bone, true))
            } else {
                h.clone()
            };
            [h, tucked]
        };
        let eyes = PIECES
            .into_iter()
            .map(|p| (p, meshes.add(p.mesh())))
            .collect();
        let mut pattern = Self {
            rig: rig.clone(),
            sleeves,
            rigid,
            shoes,
            skirts,
            base,
            drape: None,
            skins: vec![],
            face,
            neck,
            detached: meshes.add(detached),
            brows: [meshes.add(brows), meshes.add(loose_brows)],
            hair,
            eyes,
            scale,
            hat: vec![],
            hat_generation: None,
        };
        // A new body often spends its first update in rest. Seed the exact
        // pose keys along with the meshes. Other poses still invalidate them.
        let bones = rig.posed_bones(&Pose::rest(), &Transform::IDENTITY);
        if let Some(i) = rig.index_of("neck") {
            let face = pattern.base.add(pattern.face);
            pattern.neck.pose(
                &mut pattern.base,
                &face,
                rest.rotation.inverse() * bones[i].rotation * bone.rest,
                scale,
                bones[i].length,
            );
            pattern.face = pattern.base.remove(face.id()).unwrap();
        }
        pattern.prepare_skin(slot, None);
        if let Some(skin) = &mut pattern.skins[0].1 {
            skin.pose(&bones, &mut pattern.base);
            if !pattern.skirts.is_empty() {
                skirt::pose(
                    &pattern.skirts,
                    rig,
                    body,
                    &bones,
                    skin.leg_positions(),
                    &pattern.shoes,
                    false,
                    &mut pattern.base,
                );
                let mut drape = skirt::Drape::default();
                drape.changed(rig, &bones, false);
                pattern.drape = Some(Box::new(drape));
            }
        }
        // The common explosion splits into the same sets of bones at every pose.
        for piece in crate::game::ragdoll::Ragdoll::torn(
            rig,
            &Pose::rest(),
            &Transform::IDENTITY,
            Vec3::ZERO,
            crate::game::ragdoll::BlownApart::Torso,
        ) {
            pattern.prepare_skin(slot, Some(&piece));
        }
        Some(pattern)
    }

    fn prepare_skin(
        &mut self,
        slot: usize,
        corpse: Option<&crate::game::ragdoll::Ragdoll>,
    ) -> Option<usize> {
        let mask: Vec<_> = (0..self.rig.bones().len())
            .map(|i| corpse.is_none_or(|r| r.keeps(i)))
            .collect();
        if let Some(i) = self.skins.iter().position(|(m, _)| *m == mask) {
            return Some(i);
        }
        // Unusual cuts beyond this bound are built for the corpse alone.
        if self.skins.len() >= 10 {
            return None;
        }
        let skin =
            skinning::fit_piece(slot, &self.rig, Body::PRESETS[slot], &mut self.base, corpse);
        self.skins.push((mask, skin));
        Some(self.skins.len() - 1)
    }

    fn fit_hat(
        &mut self,
        slot: usize,
        packs: &PackAssets,
        generation: u64,
        meshes: &mut Assets<Mesh>,
    ) {
        if self.hat_generation == Some(generation) {
            return;
        }
        self.hat.clear();
        self.hat_generation = Some(generation);
        let Some(name) = signature_hat(slot) else {
            return;
        };
        let Some((doc, _)) = document::from_the_packs(packs, name, document::load) else {
            return;
        };
        let Some(t) = hat_transform(
            &self.rig,
            &Pose::rest(),
            &Transform::IDENTITY,
            &doc.hat.for_class(Some(STAND_INS[slot])),
        ) else {
            return;
        };
        let rest = self.rig.posed_bone(
            &Pose::rest(),
            &Transform::IDENTITY,
            self.rig.anatomy().head.unwrap(),
        );
        let inv = rest.rotation.inverse();
        let offset = Transform {
            translation: inv * (t.translation - rest.head),
            rotation: inv * t.rotation,
            scale: t.scale,
        };
        for (surface, mesh) in baked::parts(&feature::evaluate(&doc.features)) {
            self.hat.push((surface, meshes.add(mesh), offset));
        }
    }
}

impl Wardrobe {
    pub(crate) fn view_arms(
        &mut self,
        slot: usize,
        rig: &Skeleton,
        team: Color,
        meshes: &mut Assets<Mesh>,
    ) -> Vec<(usize, Handle<Mesh>, LitMaterial)> {
        let Some(pattern) = self.pattern(slot, rig, meshes) else {
            return vec![];
        };
        pattern
            .sleeves
            .iter()
            .map(|(i, h, c)| (*i, h.clone(), character_material(slot, *c, team)))
            .collect()
    }

    fn pattern(
        &mut self,
        slot: usize,
        rig: &Skeleton,
        meshes: &mut Assets<Mesh>,
    ) -> Option<&mut Pattern> {
        if !skinning::supports(rig) {
            return None;
        }
        let entry = &mut self.0[slot];
        if entry.as_ref().is_none_or(|p| !p.matches(rig)) {
            *entry = Pattern::new(slot, rig, meshes);
        }
        entry.as_mut()
    }
}

pub(crate) fn prepare_cast(
    builds: Res<ClassBuilds>,
    mut wardrobe: ResMut<Wardrobe>,
    mut meshes: ResMut<Assets<Mesh>>,
    packs: Option<Res<PackAssets>>,
    props: Option<Res<baked::PropCache>>,
) {
    for class in [Class::Cowboy, Class::SocietyLady, Class::Strongman] {
        let slot = slot(class).unwrap();
        if let Some(pattern) = wardrobe.pattern(slot, &builds.rig_for(class), &mut meshes)
            && let Some(packs) = packs.as_deref()
        {
            pattern.fit_hat(
                slot,
                packs,
                props.as_ref().map_or(0, |p| p.generation()),
                &mut meshes,
            );
        }
    }
}

pub(crate) fn build(
    wardrobe: &mut Wardrobe,
    generation: u64,
    slot: usize,
    rig: &Skeleton,
    look: BodyLook,
    packs: Option<&PackAssets>,
    cosmetics: Option<&crate::game::hat::Cosmetics>,
    corpse: Option<&crate::game::ragdoll::Ragdoll>,
    noise: Option<Handle<Image>>,
    layers: Option<&RenderLayers>,
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<LitMaterial>,
) -> Option<(Actor, Vec<Entity>)> {
    let head = rig.anatomy().head?;
    let pattern = wardrobe.pattern(slot, rig, meshes)?;
    let hat_only = corpse.is_some_and(|r| r.hat_only);
    let keeps = |i| !hat_only && corpse.is_none_or(|r| r.keeps(i));
    let skin = if hat_only {
        None
    } else if let Some(i) = pattern.prepare_skin(slot, corpse) {
        pattern.skins[i]
            .1
            .as_ref()
            .map(|s| s.instantiate(&pattern.base, meshes))
    } else {
        skinning::fit_piece(slot, rig, Body::PRESETS[slot], meshes, corpse)
    };
    let mut skirts = if slot == 1 && keeps(rig.index_of("pelvis")?) {
        pattern.skirts.clone()
    } else {
        vec![]
    };
    for p in &mut skirts {
        p.mesh = meshes.add(pattern.base.get(&p.mesh).unwrap().clone());
    }
    let shoes = if skirts.is_empty() {
        default()
    } else {
        pattern.shoes.clone()
    };
    let detached = keeps(head) && rig.index_of("chest").is_some_and(|i| !keeps(i));
    let (face, neck) = if !keeps(head) {
        (Handle::default(), None)
    } else if detached {
        (pattern.detached.clone(), None)
    } else {
        (meshes.add(pattern.face.clone()), Some(pattern.neck.clone()))
    };
    let scale = pattern.scale;
    let mut parts = vec![];
    let mut paints = vec![];
    let mut add = |part, mesh, material: Handle<LitMaterial>| {
        let mut e = commands.spawn((FirstPersonHidden, Mesh3d(mesh), MeshMaterial3d(material)));
        if let Some(layer) = layers {
            e.insert(layer.clone());
        }
        parts.push((e.id(), part));
    };
    let mut tucked = false;
    if let Some(name) = signature_hat(slot)
        && cosmetics.is_none_or(|c| c.hat.as_deref() == Some(name))
        && let Some(packs) = packs
    {
        pattern.fit_hat(slot, packs, generation, meshes);
        for &(surface, ref mesh, offset) in &pattern.hat {
            tucked = slot == 0;
            let [r, _, b] = surface.tint.0;
            let mut m = hat_paint(surface, Finish::Shaded);
            if slot == 1 && b > r + 0.2 {
                m.base_color = look.color.mix(&Color::BLACK, 1. - b);
            }
            let h = materials.add(lit(m));
            paints.push(h.clone());
            add(Part::Hat(head, offset), mesh.clone(), h);
        }
    }
    let mut palette = std::collections::HashMap::new();
    let mut piece = |part, mesh, index| {
        let h = palette.entry(index).or_insert_with(|| {
            let h = materials.add(character_material(slot, index, look.color));
            paints.push(h.clone());
            h
        });
        add(part, mesh, h.clone());
    };
    let flesh = super::skin(slot);
    if keeps(head) {
        piece(Part::Bone(head), face.clone(), flesh);
        piece(
            Part::Hair(head),
            pattern.brows[usize::from(detached)].clone(),
            if slot == 3 { 16 } else { 8 + slot },
        );
        if slot < 2 {
            piece(
                Part::Hair(head),
                pattern.hair[usize::from(tucked)].clone(),
                8 + slot,
            );
        } else {
            piece(
                Part::Costume(head, Transform::IDENTITY),
                pattern.hair[0].clone(),
                16,
            );
        }
        for &(p, ref mesh) in &pattern.eyes {
            for side in [-1., 1.] {
                piece(Part::Eye(head, side, p), mesh.clone(), p.paint(slot));
            }
        }
    }
    let mut hands = Vec::new();
    for (i, b) in rig.bones().iter().enumerate() {
        if keeps(i) && matches!(b.name, "hand.r" | "hand.l") {
            let hand = crate::game::hands::Hand::new(slot, usize::from(b.name == "hand.l"), meshes);
            piece(Part::Bone(i), hand.mesh.clone(), hand_paint(slot));
            hands.push((i, hand));
        }
    }
    for &(i, c, ref mesh) in &pattern.rigid {
        if keeps(i) {
            piece(Part::Bone(i), mesh.clone(), c);
        }
    }
    for (c, m) in skin.iter().flat_map(|s| &s.pieces) {
        piece(Part::Skinned, m.clone(), *c);
    }
    for p in &skirts {
        piece(Part::Skirt(p.inner), p.mesh.clone(), p.color);
    }
    if let Some(cap) = skin.as_ref().and_then(skinning::Skin::cap_mesh) {
        // The shared noise tile is single-channel. UVs stay fixed on the rim.
        let material = materials.add(lit(StandardMaterial {
            base_color: Color::srgb(0.42, 0.035, 0.025),
            base_color_texture: noise,
            perceptual_roughness: 0.96,
            double_sided: true,
            cull_mode: None,
            ..default()
        }));
        add(Part::Skinned, cap.clone(), material);
    }
    let ids = parts.iter().map(|p| p.0).collect();
    let actor = Actor {
        slot,
        head,
        scale,
        face,
        neck,
        skin,
        drape: if corpse.is_none() {
            pattern.drape.clone()
        } else {
            None
        },
        skirts,
        shoes,
        parts,
        paints,
        gaze: None,
        hands,
    };
    if look.burning {
        actor.set_fire(true, materials);
    }
    Some((actor, ids))
}

// World angles. The player's transform already faces the aim, so the mesh
// only needs the residual. Keep rapid reversals within the neck's range.
struct Gaze {
    body: f32,
    head: f32,
    pitch: f32,
}
impl Gaze {
    fn advance(&mut self, yaw: f32, pitch: f32, dt: f32) -> (f32, f32, f32, Look) {
        let follow = |error: f32, free: f32, rate: f32, max: f32| {
            let excess = (error.abs() - free).max(0.);
            (error - error.signum() * excess * (1. - (-rate * dt).exp())).clamp(-max, max)
        };
        let eye = follow(wrap_angle(yaw - self.head), 0.10, 14., 0.38);
        let up = follow(pitch - self.pitch, 0.06, 14., 0.22);
        self.head = wrap_angle(yaw - eye);
        self.pitch = pitch - up;
        let turn = follow(wrap_angle(self.head - self.body), 0.22, 8., 0.48);
        self.body = wrap_angle(self.head - turn);
        (
            -turn - eye,
            turn,
            up,
            Look {
                horizontal: -eye,
                vertical: up,
                ..default()
            },
        )
    }
}

pub(crate) fn animate(
    mut scratch: Local<Vec<crate::common::skeleton::PosedBone>>,
    conditions: Option<Res<crate::game::condition::ConditionClips>>,
    time: Res<Time>,
    mut meshes: ResMut<Assets<Mesh>>,
    clips: Option<Res<Assets<Clip>>>,
    cameras: Query<
        (&GlobalTransform, Option<&bevy::camera::primitives::Frustum>),
        With<crate::game::player::PlayerCamera>,
    >,
    mut actors: Query<(
        &mut Actor,
        Option<&GlobalTransform>,
        &Skeleton,
        &Pose,
        Option<&SkeletonRoot>,
        Option<&Player>,
        Option<&StateBuffer>,
        Option<&AnimationPhase>,
        Option<&SkeletonAnimator>,
        Option<&ClipStack>,
        Option<(&HeldModel, &WeaponInHand)>,
        Option<&crate::game::ragdoll::Ragdoll>,
    )>,
    mut transforms: Query<&mut Transform, With<FirstPersonHidden>>,
) {
    let camera = cameras.single().ok();
    for (mut actor, global, rig, pose, offset, player, remote, phase, anim, stack, armed, corpse) in
        &mut actors
    {
        // Leave the simulation, hitboxes and ragdolls running. Only skip
        // cosmetic posing of live players well outside the last camera view.
        // Allow for movement since transform propagation and extended limbs.
        if player.is_some()
            && corpse.is_none()
            && !actor.is_added()
            && let (Some((_, Some(view))), Some(body)) = (camera, global)
            && !view.intersects_sphere(
                &bevy::camera::primitives::Sphere {
                    center: (body.translation() + Vec3::Y).into(),
                    radius: 3.5,
                },
                false,
            )
        {
            actor.gaze = None;
            continue;
        }
        let distance = camera.zip(global).map_or(0., |((camera, _), body)| {
            camera.translation().distance(body.translation())
        });
        if corpse.is_some_and(|r| r.is_asleep()) && !actor.is_added() {
            for (_, hand) in &mut actor.hands {
                hand.relax(&mut meshes, distance);
            }
            continue;
        }
        let a = &mut *actor;
        let slot = a.slot;
        let mut visual = std::borrow::Cow::Borrowed(pose);
        let mut root = Transform::from_translation(offset.map_or(Vec3::ZERO, |r| r.0));
        let mut look = Look::default();
        if corpse.is_some() {
            look.blink = false;
            look.closure = 1.;
        }
        if let Some(p) = player {
            let yaw = remote_time::drawn_yaw(p, remote);
            let weight = look_weight(stack, clips.as_deref());
            let pitch = head_pitch(remote_time::drawn_pitch(p, remote) * weight);
            let g = a.gaze.get_or_insert(Gaze {
                body: yaw,
                head: yaw,
                pitch,
            });
            let (lag, turn, up, eyes) = g.advance(yaw, pitch, time.delta_secs());
            root.rotation = Quat::from_rotation_y(lag * weight);
            for &(i, share) in &rig.anatomy().look {
                let q = rig.joint(pose, i);
                rig.set_joint(
                    visual.to_mut(),
                    i,
                    Quat::from_rotation_y(turn * weight * share)
                        * q
                        * Quat::from_rotation_x(up * weight * share),
                );
            }
            if lag.abs() > 0.001
                && let Some((model, weapon)) = armed
                && model.is_resolved()
                && model.showing().0.is_some()
                && let Some(clips) = clips.as_deref()
            {
                grip_pose(rig, visual.to_mut(), &root, model, weapon, stack, clips);
            }
            look.horizontal = eyes.horizontal * weight;
            look.vertical = eyes.vertical * weight;
        }
        scratch.clear();
        rig.each_posed_bone(&visual, &Transform::IDENTITY, |b| scratch.push(b));
        let bones = scratch.as_mut_slice();
        let weapon = armed.and_then(|(model, placement)| {
            model
                .is_resolved()
                .then_some((model.showing().0?, model.hold(), placement.0))
        });
        let grips = stack
            .zip(clips.as_deref())
            .map_or(default(), |(stack, clips)| {
                crate::common::skeleton::play::grip_offsets(stack, clips, rig)
            });
        let weapon = weapon.map(|(id, hold, mut t)| {
            t.translation = root.rotation.inverse() * (t.translation - root.translation);
            t.rotation = root.rotation.inverse() * t.rotation;
            (id, hold, t)
        });
        let boxing = conditions
            .as_deref()
            .and_then(|clips| clips.taunt("taunt_shadowbox"));
        for (i, hand) in &mut a.hands {
            let region = rig.anatomy().region_of(*i);
            let taunt = stack.and_then(|stack| {
                stack.0.iter().find(|p| {
                    p.layer == crate::common::skeleton::play::Layer::Taunt
                        && p.claims.overlaps(region)
                        && p.weight > 0.
                })
            });
            if let Some(p) = taunt {
                let guard = if Some(&p.clip) == boxing {
                    p.weight
                        * ((p.time - 0.06) / 0.24)
                            .min((1.9 - p.time) / 0.28)
                            .clamp(0., 1.)
                } else {
                    0.
                };
                hand.gesture(&mut meshes, rig, bones, distance, guard);
            } else {
                hand.pose_arm(&mut meshes, rig, bones, weapon, grips, Some(distance));
            }
        }
        // The skirt solver assumes upright legs. Pose a fallen skirt in the
        // pelvis frame, then rotate it back with the rest of the garment.
        let mut skirt_frame = Transform::IDENTITY;
        if !a.skirts.is_empty() && corpse.is_some() {
            let i = rig.index_of("pelvis").unwrap();
            let rotation = bones[i].rotation * rig.bones()[i].rest.inverse();
            skirt_frame =
                Transform::from_translation(bones[i].head - rotation * rig.bones()[i].head)
                    .with_rotation(rotation);
        }
        let airborne = anim.is_some_and(|v| v.state() == AnimationState::Airborne);
        let moved = a
            .skin
            .as_mut()
            .is_some_and(|skin| skin.pose(bones, &mut meshes));
        if let Some(skin) = &a.skin
            && !a.skirts.is_empty()
            && a.drape
                .as_mut()
                .map_or(moved, |d| d.changed(rig, bones, airborne))
        {
            let mut pose_skirt = |legs: &[crate::common::skeleton::PosedBone],
                                  points: &[[f32; 3]]| {
                skirt::pose(
                    &a.skirts,
                    rig,
                    Body::PRESETS[slot],
                    legs,
                    points,
                    &a.shoes,
                    airborne,
                    &mut meshes,
                );
            };
            if corpse.is_some() {
                let inv = skirt_frame.rotation.inverse();
                let local = |v| inv * (v - skirt_frame.translation);
                let mut legs = bones.to_vec();
                for b in &mut legs {
                    b.head = local(b.head);
                    b.tail = local(b.tail);
                    b.rotation = inv * b.rotation;
                }
                let points: Vec<_> = skin
                    .leg_positions()
                    .iter()
                    .map(|p| local(Vec3::from(*p)).to_array())
                    .collect();
                pose_skirt(&legs, &points);
            } else {
                pose_skirt(bones, skin.leg_positions());
            }
        }
        let h = &bones[a.head];
        if let Some(neck) = &mut a.neck
            && let Some(i) = rig.index_of("neck")
        {
            let parent = &bones[i];
            neck.pose(
                &mut meshes,
                &a.face,
                h.rotation.inverse() * parent.rotation * rig.bones()[a.head].rest,
                a.scale,
                parent.length,
            );
        }
        let seconds = (time.elapsed_secs() + phase.map_or(0., |p| p.0)).rem_euclid(4.);
        let skull = Transform::from_translation(h.head)
            .with_rotation(h.rotation)
            .with_scale(Vec3::splat(a.scale));
        // Eye bones live in head space, outside the gameplay skeleton. Lids
        // rotate independently about the same pivot.
        let local = |side, p: Piece| {
            p.local(
                slot,
                side,
                STUDIES[slot],
                &rig.bones()[a.head],
                look,
                seconds,
            )
        };
        let eyes = [-1., 1.].map(|side| skull.mul_transform(local(side, Piece::Iris)));
        for &(id, ref part) in &a.parts {
            let t = match *part {
                Part::Skinned => Transform::IDENTITY,
                Part::Skirt(_) => skirt_frame,
                Part::Eye(_, side, p) => {
                    let eye = eyes[usize::from(side > 0.)];
                    match p {
                        Piece::Iris | Piece::Pupil => eye,
                        Piece::Glint => eye.mul_transform(Transform::from_rotation(
                            Quat::from_rotation_y(0.115) * Quat::from_rotation_x(0.105),
                        )),
                        _ => skull.mul_transform(local(side, p)),
                    }
                }
                Part::Hat(_, t) => {
                    let seat = if slot == 0 { heads::COWBOY_SEAT } else { 1. };
                    Transform::from_translation(h.head + (h.tail - h.head) * (a.scale * seat - 1.))
                        .with_rotation(h.rotation)
                        .mul_transform(t)
                }
                Part::Bone(i) | Part::Hair(i) | Part::Costume(i, _) => {
                    if i == a.head {
                        skull
                    } else {
                        Transform::from_translation(bones[i].head).with_rotation(bones[i].rotation)
                    }
                }
                _ => unreachable!(),
            };
            if let Ok(mut transform) = transforms.get_mut(id) {
                transform.set_if_neq(root.mul_transform(t));
            }
        }
    }
}

#[test]
fn gaze_leads_and_wraps() {
    let mut g = Gaze {
        body: 0.,
        head: 0.,
        pitch: 0.,
    };
    let (_, turn, _, eyes) = g.advance(0.2, 0.1, 1. / 60.);
    assert!(g.body.abs() < 1e-5 && -eyes.horizontal > turn && turn > 0.);
    for _ in 0..60 {
        g.advance(1., 0., 1. / 60.);
    }
    assert!(g.body > 0.6 && g.head > g.body);
    g.head = PI - 0.01;
    g.body = g.head;
    assert!((g.advance(-PI + 0.01, 0., 0.01).3.horizontal + 0.02).abs() < 0.001);
}

#[test]
fn only_bare_hands_and_forearms_use_skin_lighting() {
    let builds = crate::common::class::ClassBuilds::shipped();
    for slot in [0, 1, 3] {
        let hand = hand_material(slot, Color::WHITE);
        assert_eq!(hand.extension.filter.y != 0, slot != 1);
        let rig = builds.rig_for(STAND_INS[slot]);
        let parts = Wardrobe::default().view_arms(slot, &rig, Color::WHITE, &mut Assets::default());
        assert!(parts.iter().any(|(_, _, m)| m.extension.filter.y == 0));
        assert_eq!(
            parts.iter().any(|(_, _, m)| m.extension.filter.y != 0),
            slot == 3
        );
    }
}
