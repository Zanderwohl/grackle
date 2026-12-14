//! The First-Person layout's inset: the prop as the viewmodel camera frames it. It renders into an
//! image egui shows, since the viewports share one main texture and clearing the inset would clear
//! all of it.
//!
//! The eye is placed from where the hold puts the weapon before any clip moves it, so a clip that
//! kicks or lowers the weapon moves it across this view as the viewmodel's clips do in a match.
//! The prop is drawn ([`render_layers::FIRST_PERSON`]) with the figure's forearms and hands, solved
//! onto it as a match's viewmodel solves them: the rest of the body would be round the eye.

use bevy::camera::visibility::RenderLayers;
use bevy::camera::RenderTarget;
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::window::PrimaryWindow;
use bevy_egui::{egui, EguiContexts, EguiPrimaryContextPass, EguiTextureHandle};

use crate::common::air_lit::LitMaterial;
use crate::common::app_mode::AppMode;
use crate::common::class::{Class, ClassBuilds};
use crate::common::skeleton::ik::Reach;
use crate::common::skeleton::rig::Build;
use crate::common::skeleton::Skeleton;
use crate::game::body_mesh::{body_look, BodyMaterials, BodyMeshCache, BodyModels};
use crate::game::viewmodel::stand_and_grip;
use crate::prop::archetype::Archetype;
use crate::prop::figure::{ScaleFigure, ScaleFigureMarker};
use crate::common::render_layers;
use crate::editor::multicam::{MulticamState, ViewLayout, LABEL_INSET};
use crate::game::viewmodel::{VIEWMODEL_FOV, VIEWMODEL_NEAR};
use crate::get;
use crate::prop::camera::ViewmodelPreview;
use crate::prop::figure::{FigureReadings, FigureWeapon};
use crate::prop::PropEditor;

/// Of the viewport area's width and height.
const INSET_SHARE: f32 = 1.0 / 3.0;

/// Below this, in physical pixels, the inset is not drawn.
const SMALLEST_SIDE: u32 = 16;

#[derive(Component)]
struct FirstPersonCamera;

#[derive(Component, Clone, Copy)]
struct InsetArm {
    bone: usize,
    hand: usize,
}

/// The build the inset's arms were made for, and which camera holds them.
#[derive(Resource, Default)]
struct InsetArms(Option<(Entity, Build)>);

#[derive(Resource, Default)]
struct Inset {
    image: Option<Handle<Image>>,
    /// Where egui drew it this frame, in physical pixels. `None` while it is not up.
    size: Option<UVec2>,
}

pub struct FirstPersonPlugin;

impl Plugin for FirstPersonPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Inset>()
            .init_resource::<InsetArms>()
            .init_resource::<BodyMeshCache>()
            .init_resource::<BodyMaterials>()
            .add_systems(EguiPrimaryContextPass, show_the_inset)
            .add_systems(
                PostUpdate,
                (aim_the_camera, arm_the_inset).chain().before(TransformSystems::Propagate),
            );
    }
}

fn wanted(mode: AppMode, layout: ViewLayout) -> bool {
    layout == ViewLayout::FirstPerson && mode.shows_a_prop() && mode.shows_the_viewports()
}

/// The top right share of the viewport area, in window logical pixels.
fn inset_rect(window: Vec2, start: Vec2, end: Vec2) -> Rect {
    let area = Rect::from_corners(start.clamp(Vec2::ZERO, Vec2::ONE) * window, end.clamp(Vec2::ZERO, Vec2::ONE) * window);
    let size = area.size() * INSET_SHARE;
    Rect::from_corners(Vec2::new(area.max.x - size.x, area.min.y), Vec2::new(area.max.x, area.min.y + size.y))
}

/// Where the inset's eye looks at the weapon from, and where the weapon is drawn. In the prop
/// editor the prop stands at its origin; in the animation editor the figure carries it, and the
/// eye is framed from the weapon at rest so a clip moves the weapon across the view.
fn weapon_placements(mode: AppMode, readings: Option<&FigureReadings>, held: Option<&FigureWeapon>) -> (Transform, Transform) {
    match mode {
        AppMode::Animation => (
            readings.and_then(|readings| readings.weapon_at_rest).unwrap_or_default(),
            held.map(|held| held.0).unwrap_or_default(),
        ),
        _ => (Transform::IDENTITY, Transform::IDENTITY),
    }
}

fn eye_for(weapon: Transform, framing_in_view: Transform) -> Transform {
    Transform::from_matrix(weapon.to_matrix() * framing_in_view.to_matrix().inverse())
}

fn show_the_inset(
    mut contexts: EguiContexts,
    mode: Res<State<AppMode>>,
    state: Res<MulticamState>,
    window: Single<&Window, With<PrimaryWindow>>,
    mut inset: ResMut<Inset>,
    mut images: ResMut<Assets<Image>>,
) {
    if !wanted(*mode.get(), state.layout) {
        inset.size = None;
        return;
    }
    let image = inset
        .image
        .get_or_insert_with(|| images.add(Image::new_target_texture(64, 64, TextureFormat::Rgba8UnormSrgb, None)))
        .clone();
    let texture = contexts.add_image(EguiTextureHandle::Weak(image.id()));
    let Ok(ctx) = contexts.ctx_mut() else {
        warn!("first_person::show_the_inset: no egui context");
        return;
    };
    let rect = inset_rect(window.size(), state.start, state.end);
    let physical = (rect.size() * window.scale_factor()).round().as_uvec2();
    if physical.x < SMALLEST_SIDE || physical.y < SMALLEST_SIDE {
        inset.size = None;
        return;
    }
    if images.get(&image).is_some_and(|had| had.size() != physical)
        && let Some(mut had) = images.get_mut(&image)
    {
        *had = Image::new_target_texture(physical.x, physical.y, TextureFormat::Rgba8UnormSrgb, None);
    }
    inset.size = Some(physical);

    // Window logical pixels to egui points, which differ under egui zoom.
    let to_points = window.scale_factor() / ctx.pixels_per_point();
    let min = egui::pos2(rect.min.x * to_points, rect.min.y * to_points);
    let size = egui::vec2(rect.width() * to_points, rect.height() * to_points);
    egui::Area::new(egui::Id::new("first_person_inset")).fixed_pos(min).constrain(false).show(ctx, |ui| {
        let (shown, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        ui.painter().image(texture, shown, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
        ui.painter().rect_stroke(shown, 0.0, ui.visuals().window_stroke, egui::StrokeKind::Inside);
        let inset = LABEL_INSET * to_points;
        ui.painter().text(
            shown.min + egui::vec2(inset, inset),
            egui::Align2::LEFT_TOP,
            get!("viewport.first_person"),
            egui::FontId::proportional(14.0),
            egui::Color32::WHITE,
        );
    });
}

#[allow(clippy::too_many_arguments)]
fn aim_the_camera(
    mut commands: Commands,
    inset: Res<Inset>,
    mode: Res<State<AppMode>>,
    editor: Option<Res<PropEditor>>,
    preview: Option<Res<ViewmodelPreview>>,
    readings: Option<Res<FigureReadings>>,
    mut cameras: Query<(&mut Camera, &mut Transform, &mut RenderTarget), With<FirstPersonCamera>>,
) {
    let (Some(image), Some(size), Some(editor)) = (inset.image.as_ref(), inset.size, editor) else {
        for (mut camera, ..) in &mut cameras {
            if camera.is_active {
                camera.is_active = false;
            }
        }
        return;
    };
    let framing = match preview.is_some_and(|preview| preview.on && preview.sighted) {
        true => editor.doc().viewmodel.sighted_framing(),
        false => editor.doc().viewmodel.framing(),
    };
    let in_view = framing.transform(VIEWMODEL_FOV, size.x as f32 / size.y as f32);
    let (at_rest, _) = weapon_placements(*mode.get(), readings.as_deref(), None);
    let eye = eye_for(at_rest, in_view);

    let Ok((mut camera, mut transform, mut target)) = cameras.single_mut() else {
        commands.spawn((
            FirstPersonCamera,
            Camera3d::default(),
            Camera { order: -30, ..default() },
            RenderTarget::Image(image.clone().into()),
            Projection::Perspective(PerspectiveProjection { fov: VIEWMODEL_FOV, near: VIEWMODEL_NEAR, ..default() }),
            Tonemapping::TonyMcMapface,
            RenderLayers::layer(render_layers::FIRST_PERSON),
            eye,
            Name::new("First-Person inset camera"),
        ));
        return;
    };
    if !camera.is_active {
        camera.is_active = true;
    }
    if *transform != eye {
        *transform = eye;
    }
    if !matches!(&*target, RenderTarget::Image(had) if had.handle == *image) {
        *target = RenderTarget::Image(image.clone().into());
    }
}

/// The figure's rig while one stands, else the class the stand-in names, else the Mercenary.
fn the_rig(figure: Option<&Skeleton>, choice: ScaleFigure, builds: &ClassBuilds) -> Skeleton {
    figure.cloned().unwrap_or_else(|| builds.rig_for(choice.0.unwrap_or(Class::Mercenary)))
}

#[allow(clippy::too_many_arguments)]
fn arm_the_inset(
    mut commands: Commands,
    mode: Res<State<AppMode>>,
    editor: Option<Res<PropEditor>>,
    preview: Option<Res<ViewmodelPreview>>,
    readings: Option<Res<FigureReadings>>,
    held: Option<Res<FigureWeapon>>,
    choice: Option<Res<ScaleFigure>>,
    builds: Option<Res<ClassBuilds>>,
    figures: Query<&Skeleton, With<ScaleFigureMarker>>,
    cameras: Query<(Entity, &Camera, &Transform, &Projection), With<FirstPersonCamera>>,
    mut armed: ResMut<InsetArms>,
    mut arms: Query<(Entity, &InsetArm, &mut Transform, &mut Visibility), Without<FirstPersonCamera>>,
    performance: Option<Res<crate::prop::figure::FigurePerformance>>,
    (mut cache, mut palette, mut meshes, mut materials, mut models): (
        ResMut<BodyMeshCache>,
        ResMut<BodyMaterials>,
        ResMut<Assets<Mesh>>,
        ResMut<Assets<LitMaterial>>,
        BodyModels,
    ),
) {
    let active = cameras.single().ok().filter(|(_, camera, ..)| camera.is_active);
    let (Some((camera, _, eye, Projection::Perspective(perspective))), Some(editor), Some(builds)) =
        (active, editor, builds)
    else {
        for (_, _, _, mut visibility) in &mut arms {
            visibility.set_if_neq(Visibility::Hidden);
        }
        return;
    };
    let choice = choice.as_deref().copied().unwrap_or_default();
    let skeleton = the_rig(figures.iter().next(), choice, &builds);

    if armed.0.as_ref() != Some(&(camera, skeleton.build().clone())) {
        for (entity, ..) in &arms {
            commands.entity(entity).despawn();
        }
        let material = palette.get(body_look(None, None, None, None), &mut materials);
        let model = models.model(skeleton.build(), &mut meshes, &mut materials);
        let handles = cache.handles(&skeleton, model, &mut meshes).clone();
        commands.entity(camera).with_children(|camera| {
            for &(bone, hand) in &skeleton.anatomy().viewmodel {
                let Some(handle) = handles.get(bone) else { continue };
                camera.spawn((
                    InsetArm { bone, hand },
                    Mesh3d(handle.clone()),
                    MeshMaterial3d(material.clone()),
                    RenderLayers::layer(render_layers::FIRST_PERSON),
                    Transform::IDENTITY,
                    // Hidden until placed, so a rest-posed arm is never drawn for a frame.
                    Visibility::Hidden,
                ));
            }
        });
        armed.0 = Some((camera, skeleton.build().clone()));
        return;
    }

    let doc = editor.doc();
    let hold = doc.hold.for_class(choice.0);
    let holds_it = doc.archetype == Archetype::Held;
    let framing = match preview.is_some_and(|preview| preview.on && preview.sighted) {
        true => doc.viewmodel.sighted_framing(),
        false => doc.viewmodel.framing(),
    };
    let in_view = framing.transform(perspective.fov, perspective.aspect_ratio);
    let (_, drawn) = weapon_placements(*mode.get(), readings.as_deref(), held.as_deref());
    let weapon = Transform::from_matrix(eye.to_matrix().inverse() * drawn.to_matrix());
    let grips = readings.as_deref().map(|readings| readings.grips).unwrap_or_default();
    let stood = stand_and_grip(
        &skeleton,
        &hold,
        &weapon,
        &in_view,
        grips,
        performance.as_deref().map(|performance| &performance.0).zip(models.clips()),
    );
    let (reached, posed) = (stood.reached, stood.arm_bones(&skeleton));

    for (_, arm, mut transform, mut visibility) in &mut arms {
        // An arm that did not reach is left where it was: across the screen in front of the eye.
        let wanted = match holds_it && reached[arm.hand] == Reach::Reached {
            true => Visibility::Inherited,
            false => Visibility::Hidden,
        };
        visibility.set_if_neq(wanted);
        let Some(bone) = posed[arm.hand].get(arm.bone) else { continue };
        transform.set_if_neq(Transform { translation: bone.head, rotation: bone.rotation, ..default() });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_inset_is_the_top_right_third_of_the_viewport_area() {
        let rect = inset_rect(Vec2::new(1200.0, 900.0), Vec2::new(0.1, 0.0), Vec2::new(1.0, 0.9));
        assert!((rect.min - Vec2::new(840.0, 0.0)).length() < 1e-3);
        assert!((rect.max - Vec2::new(1200.0, 270.0)).length() < 1e-3);
    }

    #[test]
    fn the_eye_sees_the_weapon_where_the_framing_puts_it() {
        let weapon = Transform::from_xyz(0.3, 1.4, -0.2).with_rotation(Quat::from_rotation_y(0.7));
        let in_view = Transform::from_xyz(0.2, -0.15, -0.5).with_rotation(Quat::from_rotation_x(0.1));
        let eye = eye_for(weapon, in_view);
        let seen = Transform::from_matrix(eye.to_matrix().inverse() * weapon.to_matrix());
        assert!((seen.translation - in_view.translation).length() < 1e-4);
        assert!(seen.rotation.angle_between(in_view.rotation) < 1e-4);
    }

    /// Fails if the inset draws no forearms or hands where a match's viewmodel would: on the
    /// shotgun, held in both hands, both are drawn.
    #[test]
    fn the_inset_draws_both_hands_on_a_two_handed_weapon() {
        use bevy::ecs::system::RunSystemOnce;

        let mut world = World::new();
        world.insert_resource(State::new(AppMode::Prop));
        let mut editor = PropEditor::default();
        let doc = crate::prop::document::parse(include_str!("../../assets/default/props/shotgun.gpp")).unwrap();
        editor.open(doc, None);
        world.insert_resource(editor);
        world.insert_resource(ClassBuilds::shipped());
        world.insert_resource(ScaleFigure(Some(Class::Mercenary)));
        world.init_resource::<InsetArms>();
        world.init_resource::<BodyMeshCache>();
        world.init_resource::<BodyMaterials>();
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<LitMaterial>>();
        world.spawn((
            FirstPersonCamera,
            Camera::default(),
            Transform::IDENTITY,
            Projection::Perspective(PerspectiveProjection {
                fov: VIEWMODEL_FOV,
                aspect_ratio: 16.0 / 9.0,
                ..default()
            }),
        ));

        // The first run makes the arms, the second places them.
        world.run_system_once(arm_the_inset).unwrap();
        world.run_system_once(arm_the_inset).unwrap();

        let mut shown = [false; 2];
        let mut query = world.query::<(&InsetArm, &Visibility)>();
        for (arm, visibility) in query.iter(&world) {
            shown[arm.hand] |= *visibility == Visibility::Inherited;
        }
        assert_eq!(shown, [true; 2], "trigger and support hands drawn");
    }

    #[test]
    fn it_is_up_only_in_the_first_person_layout_of_a_prop_mode() {
        assert!(wanted(AppMode::Animation, ViewLayout::FirstPerson));
        assert!(wanted(AppMode::Prop, ViewLayout::FirstPerson));
        assert!(!wanted(AppMode::Animation, ViewLayout::Single));
        assert!(!wanted(AppMode::Editor, ViewLayout::FirstPerson));
    }
}
