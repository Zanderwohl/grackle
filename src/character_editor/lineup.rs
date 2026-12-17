//! Cast studies. Reuse the View texture while both editing panes are inactive.
pub(crate) mod cast;
mod costumes;
pub(super) mod illustrated;
mod skinning;
mod skirt;
use super::eyes::{Look, PIECES, Piece};
use super::heads::{self, Geometry, STUDIES, Study};
use super::*;
use super::{
    bodies::{Body, Shape},
    studies::{Draft, Parameters},
};
use crate::common::assets::Assets as PackAssets;
use crate::common::skeleton::state::AIRBORNE_PERIOD;
use crate::common::skeleton::{ik::ducked_pose, mesh::body_meshes, state::ClipLibrary};
use crate::get;
use crate::prop::{archetype::hat_transform, baked, document, feature, surface::Surface};
use bevy_egui::egui;
use std::f32::consts::{PI, TAU};

const STAND_INS: [Class; 5] = [
    Class::Sniper,
    Class::Medic,
    Class::Spy,
    Class::Heavy,
    Class::Raptor,
];
// Move the strongman's hip down while keeping his feet and crown in place.
fn lineup_rig(builds: &ClassBuilds, class: Class) -> Skeleton {
    let mut build = builds.of(class);
    if class == Class::Heavy
        && let (Some(&leg), Some(&torso)) = (build.lengths.get("leg"), build.lengths.get("torso"))
    {
        let shift = leg * 0.22;
        build = build
            .with_length("leg", leg - shift)
            .with_length("torso", torso + shift);
    }
    builds.skeleton(&build)
}

fn lift_kick(rig: &Skeleton, pose: &mut Pose, seconds: f32) {
    let wave = (TAU * seconds / AIRBORNE_PERIOD).sin();
    for (name, amount) in [("thigh.l", 1. + wave), ("thigh.r", 1. - wave)] {
        if let Some(i) = rig.index_of(name) {
            let rotation = Quat::from_rotation_x(0.33 * amount) * rig.joint(pose, i);
            rig.set_joint(pose, i, rotation);
        }
    }
}

const SPACING: f32 = 2.5;
const COUNT: usize = STAND_INS.len() + 1;

#[derive(Default, PartialEq, Clone, Copy)]
enum Finish {
    #[default]
    Illustrated,
    Shaded,
    Flat,
    Clay,
    Ink,
}

#[derive(Resource)]
pub(super) struct Lineup {
    pub open: bool,
    heads_tall: [f32; 2],
    cowboy_levels: Option<usize>,
    sculpt: bool,
    portrait: bool,
    looks: [Look; 4],
    loaded: bool,
    body: bool,
    wardrobe: bool,
    skirt: bool,
    petticoat: bool,
    bodies: [Draft<Body>; 4],
    drafts: [Draft<Study>; STUDIES.len()],
    dragging: Option<usize>,
    hats: bool,
    finish: Finish,
    visible: [bool; COUNT],
    yaw: f32,
    pitch: f32,
    distance: Option<f32>,
    pixels: UVec2,
    playing: bool,
    seconds: f32,
    motion: AnimationState,
    scene: Option<Scene>,
}

impl Default for Lineup {
    fn default() -> Self {
        Self {
            open: false,
            heads_tall: [6.3; 2],
            cowboy_levels: Some(2),
            sculpt: true,
            portrait: false,
            looks: [Look::default(); 4],
            loaded: false,
            body: false,
            wardrobe: true,
            skirt: true,
            petticoat: true,
            bodies: Body::PRESETS.map(Draft::new),
            drafts: STUDIES.map(Draft::new),
            dragging: None,
            hats: true,
            finish: default(),
            visible: [true; COUNT],
            yaw: 0.,
            pitch: 0.06,
            distance: None,
            pixels: UVec2::ONE,
            playing: true,
            seconds: 0.,
            motion: AnimationState::Idle,
            scene: None,
        }
    }
}

impl Lineup {
    pub fn panel(&mut self, ui: &mut egui::Ui, texture: Option<egui::TextureId>) {
        use std::f32::consts::{FRAC_PI_2, FRAC_PI_4};
        if !self.loaded {
            self.bodies = std::array::from_fn(Draft::load);
            self.drafts = std::array::from_fn(Draft::load);
            self.loaded = true;
        }
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(
                &mut self.visible,
                [true; COUNT],
                get!("character_editor.lineup.all"),
            );
            for (i, name) in [
                get!("character_editor.lineup.cowboy"),
                get!("character_editor.lineup.lady"),
                get!("character_editor.lineup.businessman"),
                get!("character_editor.lineup.performer"),
                Class::Raptor.name(),
                get!("character_editor.lineup.spider"),
            ]
            .into_iter()
            .enumerate()
            {
                let all = self.visible == [true; COUNT];
                if ui.selectable_label(!all && self.visible[i], name).clicked() {
                    if ui.input(|input| input.modifiers.shift) {
                        self.visible[i] = !self.visible[i];
                        if !self.visible.contains(&true) {
                            self.visible.fill(true);
                        }
                    } else {
                        self.visible.fill(false);
                        self.visible[i] = true;
                    }
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.hats, get!("character_editor.lineup.hats"));
            ui.checkbox(&mut self.wardrobe, get!("character_editor.lineup.wardrobe"));
            if self.wardrobe && self.visible[1] {
                ui.checkbox(&mut self.skirt, get!("character_editor.lineup.skirt"));
                ui.checkbox(
                    &mut self.petticoat,
                    get!("character_editor.lineup.petticoat"),
                );
            }
            ui.toggle_value(
                &mut self.sculpt,
                get!("character_editor.lineup.heads_sculpt"),
            );
            ui.toggle_value(
                &mut self.body,
                get!("character_editor.lineup.bodies_sculpt"),
            );
            let single = self.visible.iter().filter(|v| **v).count() == 1
                && self.visible[..4].contains(&true);
            if !single {
                self.portrait = false;
            }
            ui.add_enabled_ui(single, |ui| {
                ui.toggle_value(&mut self.portrait, get!("character_editor.lineup.portrait"));
            });
            ui.separator();
            for (mode, label) in [
                (
                    Finish::Illustrated,
                    get!("character_editor.lineup.illustrated"),
                ),
                (Finish::Shaded, get!("character_editor.lineup.shaded")),
                (Finish::Flat, get!("character_editor.lineup.flat")),
                (Finish::Clay, get!("character_editor.lineup.clay")),
                (Finish::Ink, get!("character_editor.views.silhouette")),
            ] {
                ui.selectable_value(&mut self.finish, mode, label);
            }
            ui.separator();
            for (angle, label) in [
                (0., get!("character_editor.lineup.front")),
                (FRAC_PI_4, "¾".into()),
                (FRAC_PI_2, get!("character_editor.lineup.side")),
                (PI, get!("character_editor.lineup.back")),
            ] {
                if ui.button(label).clicked() {
                    self.yaw = angle;
                    self.pitch = 0.;
                }
            }
            ui.separator();
            ui.add_enabled_ui(!self.portrait, |ui| {
                ui.selectable_value(
                    &mut self.distance,
                    None,
                    get!("character_editor.lineup.fit"),
                );
                for d in [5., 10., 20.] {
                    ui.selectable_value(&mut self.distance, Some(d), format!("{d} m"));
                }
            });
        });
        ui.horizontal_wrapped(|ui| {
            for state in [
                AnimationState::Idle,
                AnimationState::RunForward,
                AnimationState::Crouch,
                AnimationState::Airborne,
            ] {
                ui.selectable_value(&mut self.motion, state, state.name());
            }
            ui.separator();
            ui.toggle_value(&mut self.playing, get!("character_editor.lineup.play"));
            if ui
                .add(egui::Slider::new(&mut self.seconds, 0.0..=4.0).suffix(" s"))
                .changed()
            {
                self.playing = false;
            }
            ui.weak(get!("character_editor.lineup.note"));
        });
        if self.sculpt && self.visible[0] {
            ui.horizontal_wrapped(|ui| {
                ui.label(get!("character_editor.lineup.cowboy_mesh"));
                ui.selectable_value(
                    &mut self.cowboy_levels,
                    None,
                    get!("character_editor.lineup.volume"),
                );
                ui.selectable_value(
                    &mut self.cowboy_levels,
                    Some(0),
                    get!("character_editor.lineup.cage"),
                );
                ui.selectable_value(
                    &mut self.cowboy_levels,
                    Some(1),
                    get!("character_editor.lineup.once"),
                );
                ui.selectable_value(
                    &mut self.cowboy_levels,
                    Some(2),
                    get!("character_editor.lineup.twice"),
                );
            });
        }
        self.dragging = None;
        if (self.sculpt || self.body)
            && self.visible.iter().filter(|v| **v).count() == 1
            && let Some(slot) = self.visible[..STUDIES.len()].iter().position(|v| *v)
        {
            egui::Panel::right("head_study")
                .resizable(true)
                .default_size(225.)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.push_id(slot, |ui| {
                            if self.sculpt {
                                if let Some(ratio) = self.heads_tall.get_mut(slot) {
                                    ui.add(
                                        egui::Slider::new(ratio, 5.5..=9.0)
                                            .step_by(0.1)
                                            .text(get!("character_editor.lineup.heads_tall")),
                                    );
                                }
                                let look = &mut self.looks[slot];
                                ui.heading(get!("character_editor.lineup.eyes"));
                                ui.checkbox(&mut look.blink, get!("character_editor.lineup.blink"));
                                ui.add_enabled(
                                    !look.blink,
                                    egui::Slider::new(&mut look.closure, 0.0..=1.)
                                        .text(get!("character_editor.lineup.lids")),
                                );
                                ui.add(
                                    egui::Slider::new(&mut look.horizontal, -0.38..=0.38)
                                        .text(get!("character_editor.lineup.look_side")),
                                );
                                ui.add(
                                    egui::Slider::new(&mut look.vertical, -0.26..=0.26)
                                        .text(get!("character_editor.lineup.look_up")),
                                );
                                if ui
                                    .button(get!("character_editor.lineup.look_reset"))
                                    .clicked()
                                {
                                    *look = Look::default();
                                }
                                ui.weak(get!("character_editor.lineup.look_preview"));
                                ui.separator();
                            }
                            if self.sculpt && self.drafts[slot].controls(ui, slot) {
                                self.dragging = Some(slot);
                            }
                            if self.body {
                                ui.separator();
                                ui.push_id("body", |ui| self.bodies[slot].controls(ui, slot));
                            }
                        });
                    });
                });
        }
        let rect = ui.available_rect_before_wrap();
        self.pixels = (Vec2::new(rect.width(), rect.height()) * ui.ctx().pixels_per_point())
            .max(Vec2::ONE)
            .round()
            .as_uvec2();
        let response = ui.interact(rect, ui.id().with("cast"), egui::Sense::drag());
        if response.dragged() {
            let d = response.drag_delta();
            self.yaw += d.x * 0.01;
            self.pitch = (self.pitch + d.y * 0.01).clamp(-1.3, 1.3);
        }
        if let Some(id) = texture {
            ui.painter().image(
                id,
                rect,
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
                egui::Color32::WHITE,
            );
        }
    }
}

struct Head {
    id: Entity,
    slot: usize,
    bone: usize,
    neck: Option<heads::Neck>,
    chin: f32,
    crown: f32,
    scale: f32,
    original: Handle<Mesh>,
    hair: Option<Entity>,
    tucked: bool,
    brows: Entity,
    generated: Option<(Study, Geometry, Handle<Mesh>)>,
}

struct Section {
    id: Entity,
    slot: usize,
    bone: usize,
    original: Handle<Mesh>,
    generated: Option<(Shape, Handle<Mesh>)>,
}

struct Scene {
    skirts: Vec<skirt::Piece>,
    shoes: skirt::Shoes,
    skins: [Option<skinning::Skin>; 4],
    sections: Vec<Section>,
    dressed: [Vec<bool>; 4],
    outfit_body: [Body; 4],
    outfit_entities: [Vec<Entity>; 4],
    body: bool,
    heads: Vec<Head>,
    sculpt: bool,
    camera: Entity,
    shadow_light: Option<(Entity, f32)>,
    rigs: Vec<Skeleton>,
    parts: Vec<(Entity, usize, Part)>,
    paints: Vec<Handle<StandardMaterial>>,
    cowboy_hat: bool,
    hat_paints: Vec<(Surface, Handle<StandardMaterial>)>,
    finish: Finish,
}

enum Part {
    Skinned,
    Skirt(bool),
    Eye(usize, f32, Piece),
    Hair(usize),
    Bone(usize),
    Globe,
    Gear(Transform),
    Hat(usize, Transform),
    Costume(usize, Transform),
    Link(usize, usize),
}

pub(super) fn skin(slot: usize) -> usize {
    if slot == 3 { 15 } else { 7 }
}

fn paint(index: usize, finish: Finish) -> StandardMaterial {
    let colors = [
        (170, 85, 48),
        (43, 119, 123),
        (70, 80, 110),
        (185, 52, 43),
        (105, 134, 75),
        (185, 129, 48),
        (139, 213, 238),
        (236, 192, 140),
        (91, 49, 30),
        (163, 64, 27),
        (244, 233, 208), // sclera
        (62, 110, 137),  // blue iris
        (116, 70, 41),   // hazel iris
        (40, 25, 23),    // pupils and lash line
        (255, 253, 243), // catchlight
        (111, 59, 43),   // performer skin
        (36, 21, 22),    // performer brows
    ];
    let (r, g, b) = if index < colors.len() {
        colors[index]
    } else {
        costumes::COLORS[index - colors.len()]
    };
    let glass = index == 6 && matches!(finish, Finish::Illustrated | Finish::Shaded | Finish::Flat);
    let base_color = match finish {
        Finish::Ink => Color::BLACK,
        Finish::Clay => Color::srgb(0.7, 0.66, 0.6),
        _ if glass => Color::srgba(0.35, 0.8, 0.95, 0.32),
        _ => Color::srgb_u8(r, g, b),
    };
    StandardMaterial {
        base_color,
        unlit: matches!(finish, Finish::Ink | Finish::Flat),
        alpha_mode: if glass {
            AlphaMode::Blend
        } else {
            AlphaMode::Opaque
        },
        ..default()
    }
}

fn hat_paint(surface: Surface, finish: Finish) -> StandardMaterial {
    match finish {
        Finish::Clay | Finish::Ink => paint(0, finish),
        _ => StandardMaterial {
            unlit: finish == Finish::Flat,
            ..surface.material()
        },
    }
}

impl Scene {
    fn spawn(
        commands: &mut Commands,
        builds: &ClassBuilds,
        packs: &PackAssets,
        image: Handle<Image>,
        meshes: &mut Assets<Mesh>,
        materials: &mut Assets<StandardMaterial>,
        finish: Finish,
    ) -> Self {
        let layer = RenderLayers::layer(render_layers::LINEUP);
        let camera = commands
            .spawn((
                Camera3d::default(),
                Camera {
                    order: -45,
                    ..default()
                },
                RenderTarget::Image(image.into()),
                AmbientLight {
                    brightness: AMBIENT,
                    ..default()
                },
                layer.clone(),
            ))
            .id();
        let rigs: Vec<_> = STAND_INS.map(|c| lineup_rig(builds, c)).into();
        let paints: Vec<_> = (0..17 + costumes::COLORS.len())
            .map(|i| materials.add(paint(i, finish)))
            .collect();
        let mut parts = Vec::new();
        let mut heads = Vec::new();
        let eyes = PIECES.map(|piece| (piece, meshes.add(piece.mesh())));
        let mut sections = Vec::new();
        let mut spawn =
            |slot: usize, part: Part, mesh: Handle<Mesh>, material: Handle<StandardMaterial>| {
                let id = commands
                    .spawn((Mesh3d(mesh), MeshMaterial3d(material), layer.clone()))
                    .id();
                parts.push((id, slot, part));
                id
            };
        let mut cowboy_hat = false;
        let mut hat_paints = Vec::new();
        for (slot, name) in [(0, "cowboy_hat"), (1, "society_lady_hat")] {
            let Some((doc, _)) = document::from_the_packs(packs, name, document::load) else {
                warn!("Missing lineup prop {name}");
                continue;
            };
            let rig = &rigs[slot];
            let fit = doc.hat.for_class(Some(STAND_INS[slot]));
            let pose = Pose::rest();
            let Some(placed) = hat_transform(rig, &pose, &Transform::IDENTITY, &fit) else {
                continue;
            };
            // Store the game's crown fit in the head bone's local frame.
            let i = rig.anatomy().head.unwrap();
            let head = rig.posed_bone(&pose, &Transform::IDENTITY, i);
            let inverse = head.rotation.inverse();
            let offset = Transform {
                translation: inverse * (placed.translation - head.head),
                rotation: inverse * placed.rotation,
                scale: placed.scale,
            };
            let built = feature::evaluate(&doc.features);
            for problem in &built.problems {
                warn!("{name}: {}", problem.message);
            }
            for (surface, mesh) in baked::parts(&built) {
                cowboy_hat |= slot == 0;
                let material = materials.add(hat_paint(surface, finish));
                spawn(
                    slot,
                    Part::Hat(i, offset),
                    meshes.add(mesh),
                    material.clone(),
                );
                hat_paints.push((surface, material));
            }
        }
        let mut add =
            |slot, part, mesh, color: usize| spawn(slot, part, mesh, paints[color].clone());
        for (slot, rig) in rigs.iter().enumerate() {
            for (i, mesh) in body_meshes(rig).into_iter().enumerate() {
                let name = rig.bones()[i].name;
                let face =
                    slot < 4 && (matches!(name, "head" | "neck") || name.starts_with("hand."));
                let mesh = if matches!(slot, 0 | 1 | 3) && name.starts_with("hand.") {
                    crate::game::hands::relaxed(slot, usize::from(name == "hand.l"))
                } else if slot < 4 && name == "pelvis" {
                    let b = &rig.bones()[i];
                    Body::PRESETS[slot]
                        .shape(slot, rig, b)
                        .unwrap()
                        .mesh(b.length)
                } else {
                    mesh
                };
                let original = meshes.add(mesh);
                let id = add(
                    slot,
                    Part::Bone(i),
                    original.clone(),
                    if face { skin(slot) } else { slot },
                );
                if slot < 4
                    && Body::PRESETS[slot]
                        .shape(slot, rig, &rig.bones()[i])
                        .is_some()
                {
                    sections.push(Section {
                        id,
                        slot,
                        bone: i,
                        original,
                        generated: None,
                    });
                } else if face && name == "head" {
                    let hair =
                        (slot < 2).then(|| add(slot, Part::Hair(i), Handle::default(), 8 + slot));
                    for side in [-1., 1.] {
                        for (piece, mesh) in &eyes {
                            add(
                                slot,
                                Part::Eye(i, side, *piece),
                                mesh.clone(),
                                piece.paint(slot),
                            );
                        }
                    }
                    let brows = add(
                        slot,
                        Part::Hair(i),
                        Handle::default(),
                        match slot {
                            1 => 9,
                            3 => 16,
                            _ => 8,
                        },
                    );
                    heads.push(Head {
                        neck: None,
                        chin: 0.,
                        crown: 0.,
                        scale: 1.,
                        brows,
                        hair,
                        tucked: false,
                        id,
                        slot,
                        bone: i,
                        original,
                        generated: None,
                    });
                }
            }
        }
        let outfit_body = Body::PRESETS;
        let mut outfit_entities: [Vec<Entity>; 4] = default();
        let mut shoes = skirt::Shoes::default();
        let dressed = std::array::from_fn(|slot| {
            let outfit = costumes::Outfit::fit(slot, &rigs[slot], outfit_body[slot]);
            if slot == 1 {
                shoes = skirt::Shoes::from_outfit(&rigs[slot], &outfit);
            }
            for (i, color, mesh) in outfit.pieces {
                let id = add(
                    slot,
                    Part::Costume(i, Transform::IDENTITY),
                    meshes.add(mesh),
                    color,
                );
                outfit_entities[slot].push(id);
            }
            outfit.covered
        });
        let skins = std::array::from_fn(|slot| {
            if !matches!(slot, 0 | 1 | 3) {
                return None;
            }
            let skin = skinning::fit(slot, &rigs[slot], outfit_body[slot], meshes)?;
            for (color, mesh) in &skin.pieces {
                add(slot, Part::Skinned, mesh.clone(), *color);
            }
            Some(skin)
        });
        let skirts = if skins[1].is_some() {
            skirt::build(meshes)
        } else {
            vec![]
        };
        for piece in &skirts {
            add(1, Part::Skirt(piece.inner), piece.mesh.clone(), piece.color);
        }
        // Temporary costume masses follow the posed bones. They never enter a class build.
        {
            let (slot, brim, crown, height) = (2, 0.2, 0.145, 0.26);
            let rig = &rigs[slot];
            if let Some(i) = rig.index_of("head") {
                let y = rig.bones()[i].length * 0.84;
                add(
                    slot,
                    Part::Hat(i, Transform::from_xyz(0., y, 0.)),
                    meshes.add(Cylinder::new(brim, 0.024)),
                    slot,
                );
                add(
                    slot,
                    Part::Hat(i, Transform::from_xyz(0., y + height * 0.5, 0.)),
                    meshes.add(Cylinder::new(crown, height)),
                    slot,
                );
            }
        }
        if let Some(i) = rigs[3].anatomy().head {
            add(
                3,
                Part::Costume(i, Transform::IDENTITY),
                meshes.add(costumes::handlebar(heads::dimensions(
                    3,
                    &rigs[3].bones()[i],
                ))),
                16,
            );
        }
        let spider = STAND_INS.len();
        add(spider, Part::Globe, meshes.add(Sphere::new(0.43)), 6);
        let rim = Transform::from_rotation(Quat::from_rotation_x(PI * 0.5));
        add(
            spider,
            Part::Gear(rim),
            meshes.add(Torus::new(0.21, 0.27)),
            5,
        );
        add(
            spider,
            Part::Gear(rim),
            meshes.add(Cylinder::new(0.08, 0.18)),
            5,
        );
        let spoke = meshes.add(Cuboid::new(0.033, 0.46, 0.045));
        let tooth = meshes.add(Cuboid::new(0.055, 0.07, 0.055));
        for i in 0..12 {
            let turn = Quat::from_rotation_z(i as f32 * TAU / 12.);
            if i < 3 {
                add(
                    spider,
                    Part::Gear(Transform::from_rotation(turn * turn)),
                    spoke.clone(),
                    5,
                );
            }
            add(
                spider,
                Part::Gear(Transform::from_translation(turn * Vec3::Y * 0.28).with_rotation(turn)),
                tooth.clone(),
                5,
            );
        }
        let rod = meshes.add(Cylinder::new(0.035, 1.));
        for leg in 0..8 {
            for link in 0..3 {
                add(spider, Part::Link(leg, link), rod.clone(), 5);
            }
        }
        Self {
            camera,
            shadow_light: None,
            sections,
            skins,
            skirts,
            shoes,
            dressed,
            outfit_body,
            outfit_entities,
            body: false,
            heads,
            sculpt: false,
            rigs,
            parts,
            paints,
            cowboy_hat,
            hat_paints,
            finish,
        }
    }
    fn remove(self, commands: &mut Commands) {
        commands.entity(self.camera).despawn();
        for (entity, ..) in self.parts {
            commands.entity(entity).despawn();
        }
    }
}

fn leg_points(leg: usize, phase: f32, motion: AnimationState) -> [Vec3; 4] {
    let radial = Quat::from_rotation_y((leg as f32 + 0.5) * TAU / 8.) * Vec3::X;
    let step = phase + PI * (leg % 2) as f32;
    if motion == AnimationState::Airborne {
        // Rotate each rigid link in the leg's vertical plane. Adjacent legs
        // fold in opposite phases so every foot clears the ground.
        let axis = radial.cross(Vec3::Y);
        let shoulder = Vec3::Y * 1.18 + radial * 0.16;
        let elbow = Vec3::Y * 1.48 + radial * 0.5;
        let knee = elbow
            + Quat::from_axis_angle(axis, 0.25 + 0.32 * step.sin())
                * (radial * 0.36 - Vec3::Y * 0.58);
        let toe = knee
            + Quat::from_axis_angle(axis, -0.84 + 0.38 * step.cos())
                * (radial * 0.18 - Vec3::Y * 0.9);
        return [shoulder, elbow, knee, toe];
    }
    let running = motion == AnimationState::RunForward;
    let lift = step.sin().max(0.) * if running { 0.18 } else { 0. };
    [
        Vec3::Y * 1.18 + radial * 0.16,
        Vec3::Y * 1.48 + radial * 0.5,
        Vec3::Y * (0.9 + lift) + radial * 0.86,
        Vec3::Y * lift + radial * 1.04 + Vec3::Z * if running { 0.16 * step.cos() } else { 0. },
    ]
}

pub(super) fn close(mut commands: Commands, mut lineup: ResMut<Lineup>) {
    if let Some(scene) = lineup.scene.take() {
        scene.remove(&mut commands);
    }
    lineup.open = false;
}

pub(super) fn draw(
    mut commands: Commands,
    mut lineup: ResMut<Lineup>,
    studio: Res<Studio>,
    builds: Res<ClassBuilds>,
    packs: Res<PackAssets>,
    clips: Option<Res<ClipLibrary>>,
    time: Res<Time>,
    settings: Option<Res<crate::common::player_settings::PlayerSettings>>,
    mut cameras: Query<(&mut Camera, &mut Projection)>,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let l = &mut *lineup;
    if !l.open {
        if let Some(scene) = l.scene.take() {
            scene.remove(&mut commands);
        }
        return;
    }
    let Some(image) = studio.images[0].as_ref() else {
        return;
    };
    let size = l.pixels;
    if images.get(image).is_some_and(|i| i.size() != size) {
        *images.get_mut(image).unwrap() =
            Image::new_target_texture(size.x, size.y, TextureFormat::Rgba8UnormSrgb, None);
    }
    let scene = l.scene.get_or_insert_with(|| {
        Scene::spawn(
            &mut commands,
            &builds,
            &packs,
            image.clone(),
            &mut meshes,
            &mut materials,
            l.finish,
        )
    });
    // Costume pieces keep their handles and assignments across body edits.
    for slot in 0..scene.dressed.len() {
        let fit = if l.body {
            l.bodies[slot].shown(slot)
        } else {
            Body::PRESETS[slot]
        };
        if l.wardrobe && fit != scene.outfit_body[slot] {
            let outfit = costumes::Outfit::fit(slot, &scene.rigs[slot], fit);
            let entities = &scene.outfit_entities[slot];
            assert_eq!(entities.len(), outfit.pieces.len());
            // A changed Mesh3d also refreshes its separate outline in Illustrated.
            for (&id, (_, _, mesh)) in entities.iter().zip(outfit.pieces) {
                commands.entity(id).insert(Mesh3d(meshes.add(mesh)));
            }
            if let Some(skin) = &mut scene.skins[slot] {
                skin.refit(&scene.rigs[slot], fit);
            }
            scene.outfit_body[slot] = fit;
        }
    }
    if l.body || scene.body {
        for section in &mut scene.sections {
            if !l.body {
                commands
                    .entity(section.id)
                    .insert(Mesh3d(section.original.clone()));
                continue;
            }
            let slot = section.slot;
            let rig = &scene.rigs[slot];
            let bone = &rig.bones()[section.bone];
            let shape = l.bodies[slot]
                .shown(slot)
                .shape(slot, rig, bone)
                .expect("registered body section");
            let changed = section
                .generated
                .as_ref()
                .is_none_or(|(old, _)| *old != shape);
            if changed {
                section.generated = Some((shape, meshes.add(shape.mesh(bone.length))));
            }
            if changed || !scene.body {
                commands
                    .entity(section.id)
                    .insert(Mesh3d(section.generated.as_ref().unwrap().1.clone()));
            }
        }
        scene.body = l.body;
    }
    for head in &mut scene.heads {
        head.scale = 1.;
        if l.sculpt {
            let study = l.drafts[head.slot].shown(head.slot);
            let geometry = match (head.slot, l.cowboy_levels) {
                (0, Some(2)) if l.dragging == Some(0) => Geometry::Subdivision(1),
                (0, Some(levels)) => Geometry::Subdivision(levels),
                (1 | 3, _) => {
                    Geometry::Subdivision(if l.dragging == Some(head.slot) { 1 } else { 2 })
                }
                _ if l.dragging == Some(head.slot) => Geometry::Volume(24),
                (0, _) => Geometry::Volume(56),
                _ => Geometry::Volume(36),
            };
            let unchanged = head
                .generated
                .as_ref()
                .is_some_and(|(previous, n, _)| *previous == study && *n == geometry);
            let bone = &scene.rigs[head.slot].bones()[head.bone];
            let tucked = head.slot == 0 && l.hats && scene.cowboy_hat;
            if let Some(id) = head.hair
                && (head.tucked != tucked
                    || head
                        .generated
                        .as_ref()
                        .is_none_or(|(old, _, _)| old.temple != study.temple))
            {
                head.tucked = tucked;
                commands.entity(id).insert(Mesh3d(
                    meshes.add(heads::hair(head.slot, study, bone, tucked)),
                ));
            }
            if !unchanged {
                let (face, brows, attached) = heads::build(head.slot, study, bone, geometry);
                commands
                    .entity(head.brows)
                    .insert(Mesh3d(meshes.add(brows)));
                // Measure the bare sculpt only when its geometry changes.
                let Some(bevy::mesh::VertexAttributeValues::Float32x3(points)) =
                    face.attribute(Mesh::ATTRIBUTE_POSITION)
                else {
                    unreachable!()
                };
                head.neck = if let Some((neck, chin)) = attached {
                    head.chin = chin;
                    Some(neck)
                } else {
                    head.chin = points.iter().map(|p| p[1]).fold(f32::INFINITY, f32::min);
                    None
                };
                head.crown = points
                    .iter()
                    .map(|p| p[1])
                    .fold(f32::NEG_INFINITY, f32::max);
                head.generated = Some((study, geometry, meshes.add(face)));
            }
            if let Some(&ratio) = l.heads_tall.get(head.slot) {
                let rig = &scene.rigs[head.slot];
                let neck = rig
                    .posed_bone(&Pose::rest(), &Transform::IDENTITY, head.bone)
                    .head
                    .y;
                // Scaling about the neck also raises the crown, so solve for both heights.
                head.scale = neck / (ratio * (head.crown - head.chin) - head.crown);
            }
            if !scene.sculpt || !unchanged {
                commands
                    .entity(head.id)
                    .insert(Mesh3d(head.generated.as_ref().unwrap().2.clone()));
            }
        } else if scene.sculpt {
            commands
                .entity(head.id)
                .insert(Mesh3d(head.original.clone()));
        }
    }
    scene.sculpt = l.sculpt;
    if l.finish != scene.finish {
        for (i, h) in scene.paints.iter().enumerate() {
            *materials.get_mut(h).unwrap() = paint(i, l.finish);
        }
        for (surface, h) in &scene.hat_paints {
            *materials.get_mut(h).unwrap() = hat_paint(*surface, l.finish);
        }
        scene.finish = l.finish;
    }
    let airborne = l.motion == AnimationState::Airborne;
    if l.playing {
        // Wrap on whole pedal cycles even though the scrubber spans four seconds.
        let period = if airborne { 2. * AIRBORNE_PERIOD } else { 4. };
        l.seconds = (l.seconds + time.delta_secs()) % period;
    }
    let running = l.motion == AnimationState::RunForward;
    let inputs = PoseInputs {
        seconds: l.seconds,
        stride: (l.seconds * 2.).fract(),
        travel: if running { Vec2::Y } else { Vec2::ZERO },
        speed: if running { 6. } else { 0. },
        ..default()
    };
    let spider_phase = TAU
        * if airborne {
            l.seconds / AIRBORNE_PERIOD
        } else {
            inputs.stride
        };
    let bones: Vec<_> = scene
        .rigs
        .iter()
        .enumerate()
        .map(|(slot, rig)| {
            let mut pose = ducked_pose(
                rig,
                l.motion,
                &inputs,
                &Transform::IDENTITY,
                clips.as_deref(),
                None,
            );
            if slot == 3 && airborne {
                lift_kick(rig, &mut pose, l.seconds);
            }
            rig.posed_bones(&pose, &Transform::IDENTITY)
        })
        .collect();
    for (slot, skin) in scene.skins.iter_mut().enumerate() {
        if l.visible[slot]
            && l.wardrobe
            && let Some(skin) = skin
        {
            if skin.pose(&bones[slot], &mut meshes) && slot == 1 {
                skirt::pose(
                    &scene.skirts,
                    &scene.rigs[1],
                    scene.outfit_body[1],
                    &bones[1],
                    skin.leg_positions(),
                    &scene.shoes,
                    airborne,
                    &mut meshes,
                );
            }
        }
    }
    let count = l.visible.iter().filter(|v| **v).count();
    let width = count as f32 * SPACING;
    let aspect = size.x as f32 / size.y as f32;
    let portrait = scene
        .heads
        .iter()
        .find(|h| l.portrait && count == 1 && l.visible[h.slot]);
    let fov = if l.distance.is_some() && portrait.is_none() {
        crate::game::player::our_field_of_view(settings.as_deref())
    } else {
        FOV
    };
    let distance = l
        .distance
        .unwrap_or(1.3 + 0.5 * (width / aspect).max(2.5) / (fov * 0.5).tan());
    let (pivot, distance) = if let Some(head) = portrait {
        let b = &bones[head.slot][head.bone];
        let center = Quat::from_rotation_y(l.yaw) * b.head.lerp(b.tail, 0.55 * head.scale);
        (
            STUDIO + center,
            0.35 + 0.42 * head.scale.max(1.) / aspect.min(1.) / (FOV * 0.5).tan(),
        )
    } else {
        (STUDIO + Vec3::Y, distance)
    };
    illustrated::light(&mut commands, scene, distance);
    let eye = pivot + Quat::from_rotation_x(l.pitch) * Vec3::NEG_Z * distance;
    let background = if l.finish == Finish::Illustrated {
        Color::srgb(0.77, 0.785, 0.78)
    } else if l.finish == Finish::Ink {
        Color::srgb(0.88, 0.87, 0.84)
    } else {
        VIEW_BACKGROUND
    };
    commands
        .entity(scene.camera)
        .insert(Transform::from_translation(eye).looking_at(pivot, Vec3::Y));
    if let Ok((mut camera, mut projection)) = cameras.get_mut(scene.camera) {
        camera.clear_color = ClearColorConfig::Custom(background);
        if let Projection::Perspective(p) = &mut *projection {
            p.fov = fov;
        }
    } else {
        commands
            .entity(scene.camera)
            .insert(Projection::Perspective(PerspectiveProjection {
                fov,
                ..default()
            }));
    }
    let mut scales = [1.; COUNT];
    let mut joined = [None; COUNT];
    for head in &mut scene.heads {
        scales[head.slot] = head.scale;
        let slot = head.slot;
        if l.sculpt
            && let Some(neck) = &mut head.neck
            && let Some(i) = scene.rigs[slot].index_of("neck")
        {
            joined[slot] = Some(i);
            let b = &bones[slot][head.bone];
            let parent = &bones[slot][i];
            let relative =
                b.rotation.inverse() * parent.rotation * scene.rigs[slot].bones()[head.bone].rest;
            neck.pose(
                &mut meshes,
                &head.generated.as_ref().unwrap().2,
                relative,
                head.scale,
                parent.length,
            );
        }
    }
    for &(id, slot, ref part) in &scene.parts {
        let scale = scales[slot];
        if !l.visible[slot]
            || matches!(part,Part::Bone(i) if joined[slot]==Some(*i))
            || (!l.sculpt && matches!(part, Part::Hair(..) | Part::Eye(..)))
            || (l.wardrobe
                && slot < scene.dressed.len()
                && matches!(part, Part::Bone(i) if scene.dressed[slot][*i]))
            || (!l.wardrobe && matches!(part, Part::Costume(..) | Part::Skinned))
            || matches!(part,Part::Skirt(inner) if !l.wardrobe || !(if *inner{l.petticoat}else{l.skirt}))
            || (!l.hats && matches!(part, Part::Hat(..)))
        {
            commands.entity(id).insert(Visibility::Hidden);
            continue;
        }
        let column = l.visible[..slot].iter().filter(|v| **v).count();
        let x = ((count - 1) as f32 * 0.5 - column as f32) * SPACING;
        let root = Transform::from_translation(STUDIO + Vec3::X * x)
            .with_rotation(Quat::from_rotation_y(l.yaw));
        let local = match *part {
            Part::Eye(i, side, piece) => {
                let b = &bones[slot][i];
                let local = piece.local(
                    slot,
                    side,
                    l.drafts[slot].shown(slot),
                    &scene.rigs[slot].bones()[i],
                    l.looks[slot],
                    l.seconds,
                );
                Transform::from_translation(b.head)
                    .with_rotation(b.rotation)
                    .with_scale(Vec3::splat(scale))
                    .mul_transform(local)
            }
            Part::Bone(i) | Part::Hair(i) => {
                let b = &bones[slot][i];
                let size = if scene.rigs[slot].anatomy().head == Some(i) {
                    Vec3::splat(scale)
                } else {
                    Vec3::ONE
                };
                Transform::from_translation(b.head)
                    .with_rotation(b.rotation)
                    .with_scale(size)
            }
            Part::Skinned | Part::Skirt(_) => Transform::IDENTITY,
            Part::Globe => Transform::from_xyz(0., 0.8, 0.),
            Part::Hat(i, offset) | Part::Costume(i, offset) => {
                let b = &bones[slot][i];
                // Lift the hat with the skull, preserving the prop size and fit offset.
                let lift = if matches!(part, Part::Hat(..)) {
                    // Seat the cowboy hat below the crown along the posed head axis.
                    let seat = if slot == 0 && l.sculpt {
                        heads::COWBOY_SEAT
                    } else {
                        1.
                    };
                    (b.tail - b.head) * (scale * seat - 1.)
                } else {
                    Vec3::ZERO
                };
                let size = if matches!(part, Part::Costume(..))
                    && scene.rigs[slot].anatomy().head == Some(i)
                {
                    scale
                } else {
                    1.
                };
                Transform::from_translation(b.head + lift)
                    .with_scale(Vec3::splat(size))
                    .with_rotation(b.rotation)
                    .mul_transform(offset)
            }
            Part::Gear(offset) => Transform::from_xyz(0., 0.8, 0.)
                .with_rotation(Quat::from_rotation_z(l.seconds * PI))
                .mul_transform(offset),
            Part::Link(leg, i) => {
                let p = leg_points(leg, spider_phase, l.motion);
                let delta = p[i + 1] - p[i];
                Transform::from_translation(p[i] + 0.5 * delta)
                    .with_rotation(Quat::from_rotation_arc(Vec3::Y, delta.normalize()))
                    .with_scale(Vec3::new(1., delta.length(), 1.))
            }
        };
        commands
            .entity(id)
            .insert((Visibility::Inherited, root.mul_transform(local)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    #[test]
    fn joined_neck_follows_the_shoulders_when_the_head_turns_or_grows() {
        use bevy::mesh::VertexAttributeValues::Float32x3;
        let builds = ClassBuilds::shipped();
        for slot in [0, 1, 3] {
            let rig = builds.rig_for(STAND_INS[slot]);
            let i = rig.index_of("head").unwrap();
            let j = rig.index_of("neck").unwrap();
            let (mesh, _, joined) = heads::build(
                slot,
                STUDIES[slot],
                &rig.bones()[i],
                Geometry::Subdivision(2),
            );
            let (mut neck, chin) = joined.unwrap();
            let Some(Float32x3(points)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION) else {
                unreachable!()
            };
            let base = points
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| a[1].total_cmp(&b[1]))
                .unwrap()
                .0;
            let crown = points
                .iter()
                .enumerate()
                .max_by(|(_, a), (_, b)| a[1].total_cmp(&b[1]))
                .unwrap()
                .0;
            let top = points[crown];
            assert!(chin > -0.04);
            let mut meshes = Assets::default();
            let handle = meshes.add(mesh);
            let mut reference = None;
            for (angle, scale) in [(0., 1.), (-0.45, 1.35), (0.45, 0.96)] {
                let pose = Pose::rest().with("neck", Quat::from_rotation_x(0.2)).with(
                    "head",
                    Quat::from_rotation_x(angle) * Quat::from_rotation_y(angle),
                );
                let bones = rig.posed_bones(&pose, &Transform::IDENTITY);
                let (b, parent) = (&bones[i], &bones[j]);
                neck.pose(
                    &mut meshes,
                    &handle,
                    b.rotation.inverse() * parent.rotation * rig.bones()[i].rest,
                    scale,
                    parent.length,
                );
                let Some(Float32x3(p)) = meshes
                    .get(&handle)
                    .unwrap()
                    .attribute(Mesh::ATTRIBUTE_POSITION)
                else {
                    unreachable!()
                };
                assert_eq!(p[crown], top);
                let foot = b.head + b.rotation * (Vec3::from(p[base]) * scale);
                assert!(foot.y < parent.head.y);
                assert!(foot.abs_diff_eq(*reference.get_or_insert(foot), 0.00001));
            }
        }
    }

    #[test]
    fn sculpted_noses_point_forward_in_the_rest_pose() {
        use bevy::mesh::VertexAttributeValues;
        let builds = ClassBuilds::shipped();
        for (slot, class) in STAND_INS[..4].iter().copied().enumerate() {
            let rig = builds.rig_for(class);
            let i = rig.index_of("head").unwrap();
            let head = rig.posed_bone(&Pose::rest(), &Transform::IDENTITY, i);
            let mesh = heads::generate(slot, STUDIES[slot], &rig.bones()[i], 36);
            let Some(VertexAttributeValues::Float32x3(points)) =
                mesh.attribute(Mesh::ATTRIBUTE_POSITION)
            else {
                panic!("missing head positions")
            };
            // The nose extends farther from the bone axis than the back of the skull.
            let tip = points
                .iter()
                .map(|p| head.rotation * Vec3::from_array(*p))
                .max_by(|a, b| a.z.abs().total_cmp(&b.z.abs()))
                .unwrap();
            assert!(tip.z < 0., "{class:?} faces backward");
        }
    }

    #[test]
    fn strongman_lowers_hips_and_raises_the_leading_knee() {
        let builds = ClassBuilds::shipped();
        let rig = lineup_rig(&builds, Class::Heavy);
        let base = builds.rig_for(Class::Heavy);
        assert!(rig.anatomy().hip < base.anatomy().hip - 0.15);
        let seconds = AIRBORNE_PERIOD * 0.25;
        let mut pose = ducked_pose(
            &rig,
            AnimationState::Airborne,
            &PoseInputs {
                seconds,
                ..default()
            },
            &Transform::IDENTITY,
            None,
            None,
        );
        let knee = |pose: &Pose| {
            rig.posed_bone(pose, &Transform::IDENTITY, rig.index_of("thigh.l").unwrap())
                .tail
                .y
        };
        let before = knee(&pose);
        lift_kick(&rig, &mut pose, seconds);
        assert!(knee(&pose) > before + 0.1);
    }

    #[test]
    fn airborne_cycle_moves_each_rig_and_keeps_spider_links_rigid() {
        use crate::common::clip_file::{load_body_clips_at_startup, load_clips_for_new_rigs};
        let mut world = World::new();
        world.insert_resource(PackAssets::default());
        world.insert_resource(ClassBuilds::shipped());
        world.run_system_once(load_body_clips_at_startup).unwrap();
        world.run_system_once(load_clips_for_new_rigs).unwrap();
        let clips = world.resource::<ClipLibrary>();
        let builds = world.resource::<ClassBuilds>();
        for class in STAND_INS {
            let rig = builds.rig_for(class);
            let sample = |seconds| {
                let pose = ducked_pose(
                    &rig,
                    AnimationState::Airborne,
                    &PoseInputs {
                        seconds,
                        ..default()
                    },
                    &Transform::IDENTITY,
                    Some(clips),
                    None,
                );
                rig.posed_bones(&pose, &Transform::IDENTITY)
            };
            let a = sample(0.);
            let b = sample(AIRBORNE_PERIOD * 0.25);
            assert!(
                rig.bones()
                    .iter()
                    .enumerate()
                    .any(|(i, bone)| bone.name.starts_with("foot")
                        && a[i].tail.distance(b[i].tail) > 0.01),
                "{class:?}"
            );
        }
        for leg in 0..8 {
            let sample = |phase| leg_points(leg, phase, AnimationState::Airborne);
            let rest = sample(0.);
            assert!(rest[3].distance(sample(PI)[3]) > 0.2);
            for tick in 0..64 {
                let p = sample(TAU * tick as f32 / 64.);
                assert!(p[3].y > 0.);
                for i in 0..3 {
                    assert!((p[i].distance(p[i + 1]) - rest[i].distance(rest[i + 1])).abs() < 1e-5);
                }
            }
        }
    }

    #[test]
    fn spider_alternates_support_without_crossing_the_floor() {
        for tick in 0..64 {
            let phase = tick as f32 * TAU / 64.;
            let mut planted = 0;
            for leg in 0..8 {
                let p = leg_points(leg, phase, AnimationState::RunForward);
                assert!(p[1].y > p[0].y && p[2].y < p[1].y);
                assert!(p[3].y >= 0.);
                if p[3].y < 1e-5 {
                    planted += 1;
                }
                for pair in p.windows(2) {
                    assert!(pair[0].distance(pair[1]) > 0.1);
                }
            }
            assert!(planted >= 4);
        }
    }

    #[test]
    fn society_hat_builds_without_skipping_features() {
        let doc = document::parse(include_str!(
            "../../assets/default/props/society_lady_hat.gpp"
        ))
        .unwrap();
        let built = feature::evaluate(&doc.features);
        if let Some(problem) = built.problems.first() {
            panic!("{}", problem.message);
        }
        assert!(!baked::parts(&built).is_empty());
    }

    #[test]
    fn paused_lineup_can_isolate_a_study_and_release_the_view() {
        let mut world = World::new();
        let mut images = Assets::<Image>::default();
        let mut studio = Studio::default();
        studio.images[0] = Some(images.add(Image::new_target_texture(
            64,
            64,
            TextureFormat::Rgba8UnormSrgb,
            None,
        )));
        world.insert_resource(images);
        world.insert_resource(studio);
        world.init_resource::<PackAssets>();
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<StandardMaterial>>();
        world.insert_resource(ClassBuilds::shipped());
        let mut time = Time::<()>::default();
        time.advance_by(std::time::Duration::from_millis(100));
        world.insert_resource(time);
        world.insert_resource(Lineup {
            open: true,
            playing: false,
            seconds: 0.25,
            motion: AnimationState::RunForward,
            ..default()
        });
        world.run_system_once(draw).unwrap();
        let l = world.resource::<Lineup>();
        assert_eq!(l.seconds, 0.25);
        let scene = l.scene.as_ref().unwrap();
        let hats: Vec<_> = scene
            .parts
            .iter()
            .filter_map(|&(id, slot, ref part)| {
                (slot < 2 && matches!(part, Part::Hat(..))).then_some((id, slot))
            })
            .collect();
        for slot in [0, 1] {
            assert!(hats.iter().any(|&(_, s)| s == slot));
        }
        let camera = scene.camera;
        let parts: Vec<_> = scene
            .parts
            .iter()
            .map(|(id, slot, _)| (*id, *slot))
            .collect();
        world.resource_mut::<Lineup>().wardrobe = false;
        world.run_system_once(draw).unwrap();
        let scene = world.resource::<Lineup>().scene.as_ref().unwrap();
        for &(id, slot, ref part) in &scene.parts {
            if slot < scene.dressed.len() {
                let hidden = *world.get::<Visibility>(id).unwrap() == Visibility::Hidden;
                match part {
                    Part::Costume(..) | Part::Skinned | Part::Skirt(_) => assert!(hidden),
                    Part::Bone(i) if scene.dressed[slot][*i] => assert!(!hidden),
                    Part::Hat(..) => assert!(!hidden),
                    _ => {}
                }
            }
        }
        world.resource_mut::<Lineup>().wardrobe = true;
        world.resource_mut::<Lineup>().hats = false;
        world.run_system_once(draw).unwrap();
        for &(id, _) in &hats {
            assert_eq!(*world.get::<Visibility>(id).unwrap(), Visibility::Hidden);
        }
        world.resource_mut::<Lineup>().hats = true;
        for slot in 0..6 {
            assert!(parts.iter().any(|(_, s)| *s == slot));
        }
        {
            let mut l = world.resource_mut::<Lineup>();
            l.visible = [false, false, false, false, false, true];
            l.sculpt = true;
            l.body = true;
            l.finish = Finish::Ink;
            l.playing = true;
        }
        world.run_system_once(draw).unwrap();
        assert!(world.resource::<Lineup>().seconds > 0.25);
        for &(id, slot) in &parts {
            assert_eq!(
                *world.get::<Visibility>(id).unwrap() == Visibility::Hidden,
                slot != 5
            );
            assert!(world.get::<Transform>(id).unwrap().translation.is_finite());
        }
        world.resource_mut::<Lineup>().visible[0] = true;
        world.run_system_once(draw).unwrap();
        let scene = world.resource::<Lineup>().scene.as_ref().unwrap();
        for &(id, slot, ref part) in &scene.parts {
            let covered = slot == 0 && matches!(part,Part::Bone(i) if scene.dressed[slot][*i]);
            let old_neck = slot == 0
                && matches!(part, Part::Bone(i) if scene.rigs[0].bones()[*i].name=="neck");
            assert_eq!(
                *world.get::<Visibility>(id).unwrap() == Visibility::Hidden,
                covered || old_neck || (slot != 0 && slot != 5)
            );
        }
        let heads = &world.resource::<Lineup>().scene.as_ref().unwrap().heads;
        assert_eq!(heads.len(), 4);
        let scene = world.resource::<Lineup>().scene.as_ref().unwrap();
        for h in &heads[..2] {
            let rig = &scene.rigs[h.slot];
            let neck = rig
                .posed_bone(&Pose::rest(), &Transform::IDENTITY, h.bone)
                .head
                .y;
            let height = neck + h.scale * h.crown;
            assert!((height / ((h.crown - h.chin) * h.scale) - 6.3).abs() < 0.001);
        }
        assert_eq!(
            world.get::<Transform>(heads[0].id).unwrap().scale,
            Vec3::splat(heads[0].scale)
        );
        for &(id, slot) in &hats {
            if slot == 0 {
                assert_eq!(world.get::<Transform>(id).unwrap().scale, Vec3::ONE);
            }
        }
        let originals: Vec<_> = heads
            .iter()
            .map(|h| {
                assert_eq!(
                    world.get::<Mesh3d>(h.id).unwrap().0,
                    h.generated.as_ref().unwrap().2
                );
                (h.id, h.original.clone())
            })
            .collect();
        let hair = heads[0].hair.unwrap();
        let tucked = world.get::<Mesh3d>(hair).unwrap().clone();
        let initial: Vec<_> = heads
            .iter()
            .map(|h| h.generated.as_ref().unwrap().2.clone())
            .collect();
        {
            let mut lineup = world.resource_mut::<Lineup>();
            lineup.hats = false;
        }
        world.run_system_once(draw).unwrap();
        assert_ne!(world.get::<Mesh3d>(hair).unwrap().0, tucked.0);
        assert_eq!(
            world.resource::<Lineup>().scene.as_ref().unwrap().heads[0]
                .generated
                .as_ref()
                .unwrap()
                .2,
            initial[0]
        );
        {
            let mut lineup = world.resource_mut::<Lineup>();
            lineup.hats = true;
            lineup.drafts[0].value = STUDIES[1];
            lineup.cowboy_levels = None;
            lineup.dragging = Some(0);
        }
        world.run_system_once(draw).unwrap();
        let current = &world.resource::<Lineup>().scene.as_ref().unwrap().heads;
        for (head, old) in current.iter().zip(initial) {
            let (_, cells, new) = head.generated.as_ref().unwrap();
            assert_eq!(old == *new, head.slot != 0);
            assert_eq!(
                *cells,
                match head.slot {
                    0 => Geometry::Volume(24),
                    1 | 3 => Geometry::Subdivision(2),
                    _ => Geometry::Volume(36),
                }
            );
        }
        world.resource_mut::<Lineup>().dragging = None;
        world.run_system_once(draw).unwrap();
        let updated = world.resource::<Lineup>().scene.as_ref().unwrap().heads[0]
            .generated
            .as_ref()
            .unwrap();
        assert_eq!((updated.0, updated.1), (STUDIES[1], Geometry::Volume(56)));
        world.resource_mut::<Lineup>().sculpt = false;
        world.run_system_once(draw).unwrap();
        for (id, mesh) in originals {
            assert_eq!(world.get::<Mesh3d>(id).unwrap().0, mesh);
        }
        let sections = &world.resource::<Lineup>().scene.as_ref().unwrap().sections;
        assert_eq!(sections.len(), 40);
        let originals: Vec<_> = sections
            .iter()
            .map(|s| {
                assert_eq!(
                    world.get::<Mesh3d>(s.id).unwrap().0,
                    s.generated.as_ref().unwrap().1
                );
                (s.id, s.original.clone())
            })
            .collect();
        world.resource_mut::<Lineup>().body = false;
        world.run_system_once(draw).unwrap();
        for (id, mesh) in originals {
            assert_eq!(world.get::<Mesh3d>(id).unwrap().0, mesh);
        }
        world.resource_mut::<Lineup>().open = false;
        world.run_system_once(draw).unwrap();
        assert!(world.get_entity(camera).is_err());
        assert!(parts.iter().all(|(id, _)| world.get_entity(*id).is_err()));
    }
}
