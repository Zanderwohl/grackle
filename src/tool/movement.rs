 use bevy::app::App;
 use bevy::prelude::*;
use crate::common::app_mode::AppMode;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};
use bevy_egui::{egui, EguiPrimaryContextPass, EguiContexts};
use crate::editor::input::{CurrentKeyboardInput, CurrentMouseInput};
use crate::common::ray::ray_aabb_distance;
use crate::common::world_surface;
use crate::editor::multicam::Multicam;
use crate::editor::scroll::{self, ratio, Scroll};
use crate::tool::bakes::BakedRoomGeometry;
use crate::get;

/// Camera flying speed with Shift held.
const FAST_MULTIPLIER: f32 = 3.0;

/// World units per pixel in the orthographic views.
const ORTHO_SCALE_RANGE: std::ops::RangeInclusive<f32> = 0.001..=0.1;

/// Meters to what the free camera looks at, as a scroll takes it. The floor is what carries it
/// through a wall instead of slowing to a stop in front of it.
const AHEAD_RANGE: std::ops::RangeInclusive<f32> = 2.0..=100.0;

/// Meters, for a map with nothing baked.
const AHEAD_OF_NOTHING: f32 = 10.0;

pub struct MovementPlugin;

impl Plugin for MovementPlugin {
    fn build(&self, app: &mut App) {
        app
            .init_resource::<MovementSettings>()
            .add_systems(Update, Self::handle.run_if(in_state(AppMode::Editor)))
            .add_systems(EguiPrimaryContextPass, Self::debug_window.run_if(in_state(AppMode::Editor)))
        ;
    }
}

impl MovementPlugin {
    fn handle(
        mut cursor_options: Single<&mut CursorOptions, With<PrimaryWindow>>,
        settings: Res<MovementSettings>,
        mouse_input: Res<CurrentMouseInput>,
        keyboard_input: Res<CurrentKeyboardInput>,
        mut cameras: Query<(&mut Transform, &mut Projection), With<Multicam>>,
        views: Query<(Entity, &Multicam)>,
        mut scroll: Scroll,
        baked: Query<&BakedRoomGeometry>,
        tool: Option<Res<State<crate::tool::Tools>>>,
    ) {
        let notches = scroll.notches(keyboard_input.modify);
        // The Floating Path tool's wheel raises and lowers its next point, so the
        // camera takes the wheel only with the modifier, as it would without one.
        // A side view, where the wheel does not lift, keeps it.
        let lifting = crate::tool::tool_helpers::lifts_with_the_wheel(mouse_input.scrolled_view(), &views);
        let (wheel_ours, modify) = match tool.as_deref().map(State::get) {
            Some(crate::tool::Tools::FloatingPath) if lifting => (keyboard_input.modify, false),
            _ => (true, keyboard_input.modify),
        };
        if notches != 0.0
            && wheel_ours
            && let Some((mut transform, mut projection)) = mouse_input.scrolled_view().and_then(|view| cameras.get_mut(view).ok())
        {
            Self::scroll(&mut transform, &mut projection, notches, modify, &baked);
        }

        let Some(cam_id) = mouse_input.started_in_camera else {
            Self::set_cursor(&mut *cursor_options, CursorGrabMode::None, true);
            return;
        };
        // Middle always pans; right turns, or pans with the modifier held.
        let pan = match mouse_input.pressed {
            Some(MouseButton::Right) => keyboard_input.modify,
            Some(MouseButton::Middle) => true,
            _ => return,
        };

        Self::set_cursor(&mut *cursor_options, CursorGrabMode::Locked, false);

        let Ok((mut transform, projection)) = cameras.get_mut(cam_id) else {
            return;
        };
        let delta = mouse_input.delta_pos;
        match &*projection {
            Projection::Perspective(_) => {
                Self::perspective_move(&mut transform, delta, pan, &settings, &keyboard_input);
            }
            Projection::Orthographic(ortho) => {
                Self::ortho_move(&mut transform, delta, ortho, &settings, &keyboard_input);
            }
            Projection::Custom(_) => {}
        }
    }

    fn scroll(transform: &mut Transform, projection: &mut Projection, notches: f32, modify: bool, baked: &Query<&BakedRoomGeometry>) {
        match projection {
            Projection::Perspective(perspective) if modify => scroll::narrow(perspective, notches),
            Projection::Perspective(_) => {
                let ahead = distance_ahead(Ray3d::new(transform.translation, transform.forward()), baked.iter());
                let forward = transform.forward();
                transform.translation += forward * ahead * (1.0 - ratio(notches));
            }
            Projection::Orthographic(ortho) if modify => scroll::move_in_depth(transform, ortho.scale, notches),
            Projection::Orthographic(ortho) => {
                ortho.scale = (ortho.scale * ratio(notches)).clamp(*ORTHO_SCALE_RANGE.start(), *ORTHO_SCALE_RANGE.end());
            }
            Projection::Custom(_) => {}
        }
    }

    /// Writes the cursor only when it differs. Any write marks `CursorOptions`
    /// changed, and bevy_winit answers every change by re-issuing the OS grab
    /// call — so assigning the same values each frame is an OS call per frame
    /// for nothing.
    fn set_cursor(cursor_options: &mut Mut<CursorOptions>, grab_mode: CursorGrabMode, visible: bool) {
        if cursor_options.grab_mode != grab_mode {
            cursor_options.grab_mode = grab_mode;
        }
        if cursor_options.visible != visible {
            cursor_options.visible = visible;
        }
    }

    fn perspective_move(transform: &mut Mut<Transform>, delta: Vec2, pan: bool, movement_settings: &Res<MovementSettings>, keyboard_input: &Res<CurrentKeyboardInput>) {
        if pan {
            let pan_scaled_x = delta.x * movement_settings.perspective_pan;
            let pan_scaled_y = delta.y * movement_settings.perspective_pan;

            let local_x = transform.local_x();
            transform.translation -= local_x * pan_scaled_x;
            let local_y = transform.local_y();
            transform.translation += local_y * pan_scaled_y;
        } else {
            transform.rotate_y(-delta.x * movement_settings.perspective_rotate);
            transform.rotate_local_x(-delta.y * movement_settings.perspective_rotate);
        }
        // Panning too: Shift is both the pan modifier and the speed boost.
        Self::fly(transform, movement_settings.perspective_speed, keyboard_input);
    }

    /// WASD along the ground under the camera's heading, Q/E straight down and up.
    fn fly(transform: &mut Mut<Transform>, speed: f32, keyboard_input: &Res<CurrentKeyboardInput>) {
        let speed = if keyboard_input.modify { speed * FAST_MULTIPLIER } else { speed };
        let pi_halves = std::f32::consts::FRAC_PI_2;
        let (ry, _, _) = transform.rotation.to_euler(EulerRot::YXZ);
        let local_dx = keyboard_input.backward() * speed;
        let local_dz = keyboard_input.right() * speed;
        let dx = local_dx * f32::sin(ry) + local_dz * f32::sin(ry + pi_halves);
        let dz = local_dx * f32::cos(ry) + local_dz * f32::cos(ry + pi_halves);
        let dy = keyboard_input.up() * speed;

        transform.translation += Vec3::new(dx, dy, dz);
    }

    fn ortho_move(transform: &mut Mut<Transform>, delta: Vec2, projection: &OrthographicProjection, movement_settings: &Res<MovementSettings>, keyboard_input: &Res<CurrentKeyboardInput>) {
        let pan_scaled_x = delta.x * projection.scale;
        let pan_scaled_y = delta.y * projection.scale;

        let local_x = transform.local_x();
        transform.translation -= local_x * pan_scaled_x;
        let local_y = transform.local_y();
        transform.translation += local_y * pan_scaled_y;

        Self::fly(transform, movement_settings.orthographic_speed, keyboard_input);
    }
    
    fn debug_window(
        mut contexts: EguiContexts,
        mut settings: ResMut<MovementSettings>,
    ) {
        let ctx = contexts.ctx_mut();
        if ctx.is_err() { warn!("movement::debug_window: no egui context: {}", ctx.unwrap_err()); return; }
        let ctx = ctx.unwrap();
        
        if !settings.debug_window {
            return;
        }
        
        egui::Window::new(get!("debug.movement.title")).show(ctx, |ui| {
            ui.heading(get!("debug.movement.perspective.title"));
            ui.add(egui::Slider::new(&mut settings.perspective_pan, 0.0..=1.0).text(get!("debug.movement.perspective.pan")));
            ui.add(egui::Slider::new(&mut settings.perspective_rotate, 0.0..=0.1).text(get!("debug.movement.perspective.rotate")));
            ui.add(egui::Slider::new(&mut settings.perspective_speed, 0.0..=10.0).text(get!("debug.movement.perspective.speed")));
        });
    }
}

/// Meters to the first wall seen from its front, else to the middle of the map.
fn distance_ahead<'a>(ray: Ray3d, baked: impl Iterator<Item = &'a BakedRoomGeometry> + Clone) -> f32 {
    let wall = world_surface::ray_from_inside(
        baked
            .clone()
            .filter(|room| room.bounds.is_some_and(|(min, max)| ray_aabb_distance(&ray, min, max).is_some()))
            .flat_map(|room| &room.faces),
        &ray,
    );
    let middle = || {
        let (min, max) = baked.filter_map(|room| room.bounds).reduce(|(min, max), (a, b)| (min.min(a), max.max(b)))?;
        Some(ray.origin.distance((min + max) / 2.0))
    };
    wall.map(|(distance, _)| distance)
        .or_else(middle)
        .unwrap_or(AHEAD_OF_NOTHING)
        .clamp(*AHEAD_RANGE.start(), *AHEAD_RANGE.end())
}

#[derive(Resource)]
pub struct MovementSettings {
    debug_window: bool,
    perspective_pan: f32,
    perspective_rotate: f32,
    perspective_speed: f32,
    orthographic_speed: f32,
}

impl Default for MovementSettings {
    fn default() -> Self {
        Self {
            debug_window: false,
            perspective_pan: 0.1,
            perspective_rotate: 0.01,
            perspective_speed: 0.2,
            orthographic_speed: 0.2,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::schedule::Schedule;
    use crate::editor::multicam::CameraAxis;
    use bevy::input::mouse::{MouseScrollUnit, MouseWheel};

    #[derive(Resource, Default)]
    struct CursorChanged(bool);

    #[derive(Resource, Default)]
    struct CameraChanged {
        transform: bool,
        projection: bool,
    }

    fn note_changes(
        cursor: Query<(), (Changed<CursorOptions>, With<PrimaryWindow>)>,
        transforms: Query<(), (Changed<Transform>, With<Multicam>)>,
        projections: Query<(), (Changed<Projection>, With<Multicam>)>,
        mut cursor_seen: ResMut<CursorChanged>,
        mut camera_seen: ResMut<CameraChanged>,
    ) {
        cursor_seen.0 = !cursor.is_empty();
        camera_seen.transform = !transforms.is_empty();
        camera_seen.projection = !projections.is_empty();
    }

    /// A world with a window, one editor camera, and the input resources
    /// `handle` reads, plus a schedule that runs it and then records whether
    /// it touched the cursor. One schedule throughout, so change detection
    /// measures from the previous frame rather than from the system's birth.
    fn setup() -> (World, Schedule, Entity) {
        let mut world = World::new();
        world.init_resource::<MovementSettings>();
        world.init_resource::<CurrentMouseInput>();
        world.init_resource::<CurrentKeyboardInput>();
        world.init_resource::<Messages<MouseWheel>>();
        world.init_resource::<CursorChanged>();
        world.init_resource::<CameraChanged>();
        world.spawn((CursorOptions::default(), PrimaryWindow));
        let camera = world
            .spawn((
                Transform::default(),
                Projection::Perspective(PerspectiveProjection::default()),
                Multicam { name: String::new(), screen_pos: UVec2::ZERO, id: 0, axis: CameraAxis::None, flipped: false },
            ))
            .id();

        let mut schedule = Schedule::default();
        schedule.add_systems((MovementPlugin::handle, note_changes).chain());
        (world, schedule, camera)
    }

    #[test]
    fn an_idle_frame_leaves_the_cursor_alone() {
        let (mut world, mut schedule, _) = setup();
        // The first frame counts the window's own insertion as a change.
        schedule.run(&mut world);
        schedule.run(&mut world);
        assert!(!world.resource::<CursorChanged>().0);
        schedule.run(&mut world);
        assert!(!world.resource::<CursorChanged>().0);
    }

    #[test]
    fn starting_a_right_drag_grabs_the_cursor_once() {
        let (mut world, mut schedule, camera) = setup();
        schedule.run(&mut world);
        schedule.run(&mut world);

        {
            let mut mouse = world.resource_mut::<CurrentMouseInput>();
            mouse.started_in_camera = Some(camera);
            mouse.pressed = Some(MouseButton::Right);
        }
        schedule.run(&mut world);
        assert!(world.resource::<CursorChanged>().0);
        let mut windows = world.query_filtered::<&CursorOptions, With<PrimaryWindow>>();
        let cursor = windows.single(&world).unwrap();
        assert_eq!(cursor.grab_mode, CursorGrabMode::Locked);
        assert!(!cursor.visible);

        // Holding the drag is not a second grab.
        schedule.run(&mut world);
        assert!(!world.resource::<CursorChanged>().0);
    }

    /// The camera after scrolling `notches` over it, with no button held.
    fn scrolled(projection: Projection, notches: f32, modify: bool) -> (Transform, Projection) {
        let (mut world, mut schedule, camera) = setup();
        *world.get_mut::<Projection>(camera).unwrap() = projection;
        world.resource_mut::<CurrentMouseInput>().in_camera = Some(camera);
        world.resource_mut::<CurrentKeyboardInput>().modify = modify;
        world.write_message(MouseWheel {
            unit: MouseScrollUnit::Line,
            x: 0.0,
            y: notches,
            window: Entity::PLACEHOLDER,
            phase: bevy::input::touch::TouchPhase::Moved,
        });
        schedule.run(&mut world);
        (*world.get::<Transform>(camera).unwrap(), world.get::<Projection>(camera).unwrap().clone())
    }

    fn ortho(scale: f32) -> Projection {
        Projection::Orthographic(OrthographicProjection { scale, ..OrthographicProjection::default_3d() })
    }

    fn scale_of(projection: &Projection) -> f32 {
        let Projection::Orthographic(ortho) = projection else { panic!("not an ortho view") };
        ortho.scale
    }

    #[test]
    fn a_notch_zooms_an_ortho_view_by_the_same_share_at_any_scale() {
        let share = |scale: f32| scale_of(&scrolled(ortho(scale), 1.0, false).1) / scale;
        assert!((share(0.05) - share(0.002)).abs() < 1e-4);
        assert!(share(0.05) < 1.0);
    }

    #[test]
    fn the_modifier_moves_an_ortho_view_in_depth_and_leaves_its_scale() {
        let (at, projection) = scrolled(ortho(0.01), 1.0, true);
        assert!(at.translation.z < 0.0 && at.translation.truncate() == Vec2::ZERO);
        assert_eq!(scale_of(&projection), 0.01);
        let (closer, _) = scrolled(ortho(0.001), 1.0, true);
        assert!(closer.translation.z > at.translation.z, "a closer view should take shorter steps");
    }

    #[test]
    fn the_modifier_narrows_the_free_camera_without_moving_it() {
        let before = PerspectiveProjection::default().fov;
        let (at, projection) = scrolled(Projection::Perspective(PerspectiveProjection::default()), 1.0, true);
        assert_eq!(at.translation, Vec3::ZERO);
        let Projection::Perspective(after) = projection else { panic!("not the free camera") };
        assert!(after.fov < before);
        let (moved, _) = scrolled(Projection::Perspective(PerspectiveProjection::default()), 1.0, false);
        assert!(moved.translation.z < 0.0);
    }

    /// Fails if a wall seen from behind, which is not drawn, sets the speed.
    #[test]
    fn the_free_camera_is_paced_by_the_wall_it_sees() {
        let room = crate::tool::room::Room::new(Vec3::ZERO, Vec3::splat(20.0));
        let faces = world_surface::of_rooms(std::slice::from_ref(&room));
        let baked = BakedRoomGeometry { room: Entity::PLACEHOLDER, faces_hash: 0, bounds: Some(room.bounds()), air: None, faces };
        let ahead = |z: f32| distance_ahead(Ray3d::new(Vec3::new(10.3, 10.2, z), Dir3::NEG_Z), std::iter::once(&baked));
        assert!((ahead(15.0) - 15.0).abs() < 1e-3);
        assert!((ahead(30.0) - 30.0).abs() < 1e-3);
        assert_eq!(ahead(0.5), *AHEAD_RANGE.start());
        assert_eq!(distance_ahead(Ray3d::new(Vec3::ZERO, Dir3::NEG_Z), std::iter::empty::<&BakedRoomGeometry>()), AHEAD_OF_NOTHING);
    }

    fn drag_with(button: MouseButton) -> Transform {
        let (mut world, mut schedule, camera) = setup();
        {
            let mut mouse = world.resource_mut::<CurrentMouseInput>();
            mouse.started_in_camera = Some(camera);
            mouse.pressed = Some(button);
            mouse.delta_pos = Vec2::new(3.0, 2.0);
        }
        schedule.run(&mut world);
        *world.get::<Transform>(camera).unwrap()
    }

    /// Fails if a middle drag turns the free camera instead of panning it.
    #[test]
    fn a_middle_drag_pans_the_perspective_view() {
        let moved = drag_with(MouseButton::Middle);
        assert_eq!(moved.rotation, Quat::IDENTITY);
        assert_ne!(moved.translation, Vec3::ZERO);

        let turned = drag_with(MouseButton::Right);
        assert_ne!(turned.rotation, Quat::IDENTITY);
    }

    #[test]
    fn a_perspective_drag_does_not_touch_the_projection() {
        let (mut world, mut schedule, camera) = setup();
        {
            let mut mouse = world.resource_mut::<CurrentMouseInput>();
            mouse.started_in_camera = Some(camera);
            mouse.pressed = Some(MouseButton::Right);
            mouse.delta_pos = Vec2::new(3.0, 2.0);
        }
        // The first frame counts the camera's own insertion as a change.
        schedule.run(&mut world);
        schedule.run(&mut world);
        let seen = world.resource::<CameraChanged>();
        assert!(seen.transform, "the drag should still move the camera");
        assert!(!seen.projection);
    }
}
