//! Fireworks simulator.
//!
//! Realism notes:
//! - Stars are sampled on a 3D sphere and projected to 2D, which produces the
//!   dense-rimmed look of real shell breaks. Mines are a 5-second ground
//!   spray of bright yellow stars from a tap on the ground. Comets are
//!   large rising stars with a thick spark streamer and no aerial break.
//!   Flying fish are self-propelled fuse pieces that dart and zigzag
//!   after a quiet break. Bees are a dense gold swarm that mills and
//!   crackles after the break, like a hive spilling into the sky. Spinners
//!   (tourbillions) corkscrew upward in a spiral of sparks and often spray
//!   at the top.
//! - Colors follow real pyrotechnic emitters (strontium red, barium green,
//!   copper blue, sodium gold...) and evolve white-hot -> color -> ember.
//! - Native HDR rendering + bloom provides the glow; particles use a soft
//!   radial texture so there are no hard sprite edges. The WASM build
//!   keeps bloom off because Bevy 0.19 bloom is not WebGL2-safe.
//! - Physics: gravity, per-star aerodynamic drag, and a slowly wandering wind.
//! - Sound: mortar thump, a break boom delayed by distance, crackle on bees
//!   and strobes, and a sustained hiss while a mine sprays.
//! - Smoke: each break leaves a drifting cloud that later bursts relight.

mod audio;
mod view;

use audio::{AudioUnlock, BreakSound, SoundCue, SoundMuted};
use view::{viewport_to_design, DESIGN_CAMERA_Y, DESIGN_HEIGHT, DESIGN_WIDTH};

use bevy::{
    asset::RenderAssetUsages,
    camera::ScalingMode,
    core_pipeline::tonemapping::Tonemapping,
    diagnostic::{DiagnosticsStore, FrameTimeDiagnosticsPlugin},
    mesh::{Indices, PrimitiveTopology, VertexAttributeValues},
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
    text::FontSize,
    window::{CursorOptions, PrimaryWindow, WindowMode},
};
#[cfg(not(target_arch = "wasm32"))]
use bevy::camera::Hdr;
#[cfg(not(target_arch = "wasm32"))]
use bevy::core_pipeline::tonemapping::DebandDither;
#[cfg(not(target_arch = "wasm32"))]
use bevy::post_process::bloom::Bloom;
#[cfg(not(target_arch = "wasm32"))]
use bevy::window::MonitorSelection;
#[cfg(not(target_arch = "wasm32"))]
use bevy::render::view::screenshot::{save_to_disk, Screenshot, ScreenshotCaptured};
use rand::{rngs::ThreadRng, thread_rng, Rng, SeedableRng};
use std::f32::consts::TAU;
use std::path::PathBuf;
#[cfg(not(target_arch = "wasm32"))]
use std::process;
use std::time::Duration;

const GRAVITY: f32 = -240.0;
const GROUND_Y: f32 = -370.0;
const MINE_DURATION: f32 = 5.0;
/// Sodium/charcoal yellow driven hard into HDR so the spray blooms.
const MINE_YELLOW: Vec3 = Vec3::new(1.0, 0.94, 0.10);
/// Charcoal streamer gold of a rising comet.
const COMET_GOLD: Vec3 = Vec3::new(1.0, 0.58, 0.16);
/// Linear drag on rising shells: `vel *= 1 - SHELL_DRAG * dt`.
const SHELL_DRAG: f32 = 0.12;

/// Stars fill the 1280×800 design view plus the extra sky revealed on tall
/// portrait phones. AutoMin + a bottom-anchored camera keeps world width at
/// 1280 and grows height; a 9:21 viewport reaches about y=2600.
const STAR_MAIN_MAX_Y: f32 = 1000.0;
const STAR_MAX_Y: f32 = 2800.0;
const STAR_COUNT_MAIN: u32 = 520;
const STAR_COUNT_UPPER: u32 = 400;
const MAX_SATELLITES: usize = 5;

fn main() {
    #[cfg(target_arch = "wasm32")]
    console_error_panic_hook::set_once();

    let screenshot = screenshot_path();
    let frame_dir = frame_dir();
    let capturing = screenshot.is_some() || frame_dir.is_some();
    let mode = if capturing {
        WindowMode::Windowed
    } else {
        window_mode()
    };
    let mute_audio = capturing || {
        #[cfg(not(target_arch = "wasm32"))]
        {
            screensaver_mode()
        }
        #[cfg(target_arch = "wasm32")]
        {
            false
        }
    };

    let mut app = App::new();
    app.add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(primary_window(mode)),
            primary_cursor_options: Some(primary_cursor_options()),
            ..default()
        }))
        .add_plugins(FrameTimeDiagnosticsPlugin::default())
        .insert_resource(Launcher {
            timer: Timer::from_seconds(0.8, TimerMode::Once),
            auto: true,
        })
        .insert_resource(Wind {
            current: 0.0,
            target: 8.0,
            retarget: 5.0,
        })
        .insert_resource(SatelliteSpawner {
            timer: Timer::from_seconds(6.0, TimerMode::Once),
        })
        .insert_resource(NativeMode(native_mode_requested()))
        .insert_resource(ParticleBudget::default())
        .insert_resource(FpsOverlay::default())
        .insert_resource(PointerGuard::default())
        .insert_resource(SoundMuted(mute_audio))
        .insert_resource(AudioUnlock {
            // Browsers block audio until a gesture; native playback can start immediately.
            ready: cfg!(not(target_arch = "wasm32")) && !mute_audio,
        })
        .add_systems(
            Startup,
            (
                init_scene_root,
                setup,
                setup_fps_hud,
                audio::setup_audio,
                apply_scene,
            )
                .chain(),
        )
        .add_systems(PostStartup, sync_native_view)
        .add_systems(
            Update,
            (
                sync_native_view,
                handle_input,
                audio::unlock_audio,
                audio::toggle_mute,
                auto_launch,
                update_wind,
                update_shells,
                update_mine_sprays,
                update_sparks,
                update_trails,
                update_flashes,
                update_smoke,
                audio::play_cues,
                audio::play_pending,
                update_fps_hud,
                twinkle_stars,
                light_smoke,
                light_foreground_hills,
                spawn_satellites,
                update_satellites,
            ),
        );

    configure_screenshot(&mut app, screenshot);
    configure_frame_capture(&mut app, frame_dir);

    app.run();
}

fn window_mode() -> WindowMode {
    #[cfg(target_arch = "wasm32")]
    {
        WindowMode::Windowed
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        WindowMode::BorderlessFullscreen(MonitorSelection::Primary)
    }
}

fn primary_window(mode: WindowMode) -> Window {
    Window {
        title: "Fireworks".into(),
        resolution: (DESIGN_WIDTH as u32, DESIGN_HEIGHT as u32).into(),
        mode,
        // Match canvas backing-store size to the browser viewport; native-mode
        // scaling (SceneRoot + ortho) keeps the 1280×800 design proportional.
        #[cfg(target_arch = "wasm32")]
        canvas: Some("#bevy-canvas".into()),
        #[cfg(target_arch = "wasm32")]
        fit_canvas_to_parent: true,
        #[cfg(target_arch = "wasm32")]
        resizable: true,
        ..default()
    }
}

fn primary_cursor_options() -> CursorOptions {
    #[cfg(not(target_arch = "wasm32"))]
    if screensaver_mode() {
        return CursorOptions {
            visible: false,
            ..default()
        };
    }
    CursorOptions::default()
}

#[cfg(not(target_arch = "wasm32"))]
fn capture_mode() -> bool {
    screenshot_path().is_some()
        || frame_dir().is_some()
        || scene_env().is_some()
}

#[cfg(not(target_arch = "wasm32"))]
fn scene_env() -> Option<String> {
    std::env::var("FIREWORKS_SCENE").ok()
}

#[cfg(target_arch = "wasm32")]
fn scene_env() -> Option<String> {
    None
}

fn screenshot_path() -> Option<String> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::env::var("FIREWORKS_SCREENSHOT")
            .ok()
            .or_else(|| std::env::var("FIREWORKS_SHOT").ok())
    }
    #[cfg(target_arch = "wasm32")]
    {
        None
    }
}

fn frame_dir() -> Option<PathBuf> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::env::var("FIREWORKS_FRAME_DIR").ok().map(PathBuf::from)
    }
    #[cfg(target_arch = "wasm32")]
    {
        None
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn screensaver_mode() -> bool {
    std::env::var_os("FIREWORKS_SCREENSAVER").is_some()
}

fn native_mode_requested() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        true
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if capture_mode() {
            return false;
        }
        std::env::var("FIREWORKS_NATIVE")
            .ok()
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    }
}

#[derive(Resource, Clone, Copy)]
struct NativeMode(bool);

#[derive(Resource, Clone, Copy)]
struct SceneRoot {
    entity: Entity,
    scale: f32,
}

#[derive(Component)]
struct SceneRootMarker;

fn scale_for_window(window: &Window) -> f32 {
    let w = window.resolution.physical_width() as f32;
    let h = window.resolution.physical_height() as f32;
    if w <= 0.0 || h <= 0.0 {
        return 1.0;
    }
    (w / DESIGN_WIDTH).min(h / DESIGN_HEIGHT)
}

fn spawn_in_scene(
    commands: &mut Commands,
    scene: Option<&SceneRoot>,
    bundle: impl Bundle,
) -> Entity {
    if let Some(scene) = scene {
        commands.spawn((bundle, ChildOf(scene.entity))).id()
    } else {
        commands.spawn(bundle).id()
    }
}

fn init_scene_root(mut commands: Commands, native: Res<NativeMode>) {
    if !native.0 {
        return;
    }
    let entity = commands
        .spawn((
            Transform::from_scale(Vec3::ONE),
            Visibility::default(),
            SceneRootMarker,
        ))
        .id();
    commands.insert_resource(SceneRoot { entity, scale: 1.0 });
}

fn sync_native_view(
    native: Res<NativeMode>,
    windows: Query<&Window, With<PrimaryWindow>>,
    scene: Option<ResMut<SceneRoot>>,
    mut scene_tf: Query<&mut Transform, With<SceneRootMarker>>,
    mut projections: Query<&mut Projection, With<Camera2d>>,
    mut cameras: Query<
        &mut Transform,
        (With<Camera2d>, Without<SceneRootMarker>),
    >,
    mut last_size: Local<Option<(u32, u32)>>,
) {
    if !native.0 {
        return;
    }
    let Some(mut scene) = scene else {
        return;
    };
    let Ok(window) = windows.single() else {
        return;
    };
    let w = window.resolution.physical_width();
    let h = window.resolution.physical_height();
    if w == 0 || h == 0 {
        return;
    }
    if last_size.as_ref() == Some(&(w, h)) {
        return;
    }
    *last_size = Some((w, h));

    let scale = scale_for_window(window);
    scene.scale = scale;
    info!(
        "Native resolution: {}x{} ({:.2}x the 1280x800 design)",
        w,
        h,
        scale
    );

    for mut tf in &mut scene_tf {
        tf.scale = Vec3::splat(scale);
    }
    for mut projection in &mut projections {
        if let Projection::Orthographic(ref mut ortho) = *projection {
            ortho.scaling_mode = ScalingMode::AutoMin {
                min_width: DESIGN_WIDTH * scale,
                min_height: DESIGN_HEIGHT * scale,
            };
        }
    }
    for mut camera in &mut cameras {
        camera.translation.y = DESIGN_CAMERA_Y * scale;
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Resource)]
struct ScreenshotJob {
    path: PathBuf,
    frame_target: u32,
    frame: u32,
    triggered: bool,
}

#[cfg(not(target_arch = "wasm32"))]
fn configure_screenshot(app: &mut App, path: Option<String>) {
    let Some(path) = path else {
        return;
    };

    let frame_target = std::env::var("FIREWORKS_SCREENSHOT_FRAME")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(120);

    app.insert_resource(ScreenshotJob {
        path: PathBuf::from(path),
        frame_target,
        frame: 0,
        triggered: false,
    })
    .add_systems(Update, capture_screenshot);
}

#[cfg(target_arch = "wasm32")]
fn configure_screenshot(_app: &mut App, _path: Option<String>) {}

#[cfg(not(target_arch = "wasm32"))]
fn capture_screenshot(mut commands: Commands, mut job: ResMut<ScreenshotJob>) {
    job.frame += 1;
    if job.triggered || job.frame < job.frame_target {
        return;
    }

    job.triggered = true;
    let path = job.path.to_string_lossy().into_owned();
    commands
        .spawn(Screenshot::primary_window())
        .observe(save_to_disk(path))
        .observe(|_: On<ScreenshotCaptured>| process::exit(0));
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Message)]
struct FrameSaved;

#[cfg(not(target_arch = "wasm32"))]
#[derive(Resource)]
struct FrameCaptureJob {
    dir: PathBuf,
    sim_frame: u32,
    skip_frames: u32,
    end_frame: u32,
    step: u32,
    index: u32,
    waiting: bool,
    finished: bool,
    opened: bool,
}

#[cfg(not(target_arch = "wasm32"))]
fn configure_frame_capture(app: &mut App, dir: Option<PathBuf>) {
    let Some(dir) = dir else {
        return;
    };

    let end_frame = std::env::var("FIREWORKS_FRAME_END")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(180);
    let step = std::env::var("FIREWORKS_FRAME_STEP")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(2)
        .max(1);
    let skip_frames = std::env::var("FIREWORKS_FRAME_SKIP")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);

    std::fs::create_dir_all(&dir).expect("FIREWORKS_FRAME_DIR must be creatable");

    app.insert_resource(FrameCaptureJob {
        dir,
        sim_frame: 0,
        skip_frames,
        end_frame,
        step,
        index: 0,
        waiting: false,
        finished: false,
        opened: false,
    })
    .add_message::<FrameSaved>()
    .add_systems(Update, (capture_frame_sequence, finish_frame_capture).chain());
}

#[cfg(target_arch = "wasm32")]
fn configure_frame_capture(_app: &mut App, _dir: Option<PathBuf>) {}

#[cfg(not(target_arch = "wasm32"))]
fn capture_frame_sequence(
    mut commands: Commands,
    mut job: ResMut<FrameCaptureJob>,
    tex: Res<ParticleTexture>,
    scene: Option<Res<SceneRoot>>,
    mut budget: ResMut<ParticleBudget>,
) {
    if job.finished || job.waiting {
        return;
    }

    if !job.opened {
        job.opened = true;
        // Open on a salvo so the README GIF does not start on empty sky.
        // Named scene captures keep their own pose.
        if scene_env().is_none() {
            let mut rng = thread_rng();
            launch_finale(
                &mut commands,
                scene.as_deref(),
                &tex.0,
                &mut rng,
                &mut budget,
            );
        }
    }

    job.sim_frame += 1;
    if job.sim_frame <= job.skip_frames {
        return;
    }
    if job.sim_frame > job.skip_frames + job.end_frame {
        job.finished = true;
        return;
    }
    if (job.sim_frame - job.skip_frames) % job.step != 0 {
        return;
    }

    job.waiting = true;
    job.index += 1;
    let path = job
        .dir
        .join(format!("frame_{:04}.png", job.index))
        .to_string_lossy()
        .into_owned();
    commands
        .spawn(Screenshot::primary_window())
        .observe(save_to_disk(path))
        .observe(
            |_: On<ScreenshotCaptured>, mut writer: MessageWriter<FrameSaved>| {
                writer.write(FrameSaved);
            },
        );
}

#[cfg(not(target_arch = "wasm32"))]
fn finish_frame_capture(
    mut job: ResMut<FrameCaptureJob>,
    mut saved: MessageReader<FrameSaved>,
) {
    if saved.read().next().is_some() {
        job.waiting = false;
    }
    if job.finished && !job.waiting {
        process::exit(0);
    }
}

/// Deterministic poses for README captures (`FIREWORKS_SCENE`).
fn apply_scene(
    mut commands: Commands,
    tex: Res<ParticleTexture>,
    scene: Option<Res<SceneRoot>>,
    mut launcher: ResMut<Launcher>,
    mut wind: ResMut<Wind>,
    mut spawner: ResMut<SatelliteSpawner>,
    mut budget: ResMut<ParticleBudget>,
) {
    let Some(scene_name) = scene_env() else {
        return;
    };

    launcher.auto = false;
    wind.current = 0.0;
    wind.target = 0.0;
    wind.retarget = 999.0;
    spawner.timer = Timer::from_seconds(9999.0, TimerMode::Once);

    let mut rng = rand::rngs::StdRng::seed_from_u64(42);

    match scene_name.as_str() {
        "night" => {
            spawn_in_scene(
                &mut commands,
                scene.as_deref(),
                (
                Sprite {
                    image: tex.0.clone(),
                    color: Color::linear_rgba(0.14, 0.14, 0.15, 1.0),
                    custom_size: Some(Vec2::splat(4.5)),
                    ..default()
                },
                Transform::from_xyz(-120.0, 560.0, 0.5),
                Satellite {
                    vel: Vec2::new(42.0, 1.5),
                    base: 0.16,
                    phase: 1.2,
                },
                ),
            );
        }
        "burst" => {
            spawn_burst(
                &mut budget,
                &mut commands,
                scene.as_deref(),
                &tex.0,
                &mut rng,
                Vec2::new(60.0, 230.0),
                BurstKind::Chrysanthemum,
                (COLORS[0], COLORS[2]),
            );
        }
        "finale" => {
            let bursts = [
                (Vec2::new(-280.0, 280.0), BurstKind::Peony, (COLORS[0], COLORS[0])),
                (Vec2::new(120.0, 340.0), BurstKind::Chrysanthemum, (COLORS[3], COLORS[3])),
                (Vec2::new(-60.0, 190.0), BurstKind::Willow, (COLORS[2], COLORS[2])),
                (Vec2::new(320.0, 250.0), BurstKind::Palm, (COLORS[4], COLORS[4])),
                (Vec2::new(-420.0, 210.0), BurstKind::Ring, (COLORS[5], COLORS[5])),
                (Vec2::new(0.0, 300.0), BurstKind::Crossette, (COLORS[1], COLORS[1])),
                (Vec2::new(200.0, 180.0), BurstKind::Strobe, (COLORS[7], COLORS[7])),
                (Vec2::new(80.0, 220.0), BurstKind::FlyingFish, (COLORS[7], COLORS[2])),
                (Vec2::new(-500.0, 80.0), BurstKind::Comet, (COLORS[2], COLORS[2])),
                (Vec2::new(420.0, 150.0), BurstKind::Bees, (COLORS[2], COLORS[1])),
                (Vec2::new(-180.0, 50.0), BurstKind::Spinner, (COLORS[7], COLORS[2])),
            ];
            for (pos, kind, palette) in bursts {
                spawn_burst(
                    &mut budget,
                    &mut commands,
                    scene.as_deref(),
                    &tex.0,
                    &mut rng,
                    pos,
                    kind,
                    palette,
                );
            }
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Resources & components
// ---------------------------------------------------------------------------

#[derive(Resource)]
struct ParticleTexture(Handle<Image>);

#[derive(Resource)]
struct Launcher {
    timer: Timer,
    auto: bool,
}

/// Tracks live particle counts so we can throttle spawning under heavy load.
#[derive(Resource, Default)]
struct ParticleBudget {
    sparks: u32,
    trails: u32,
    flashes: u32,
    smoke: u32,
}

#[cfg(target_arch = "wasm32")]
const MAX_SPARKS: u32 = 1_600;
#[cfg(not(target_arch = "wasm32"))]
const MAX_SPARKS: u32 = 2_800;

#[cfg(target_arch = "wasm32")]
const MAX_TRAILS: u32 = 900;
#[cfg(not(target_arch = "wasm32"))]
const MAX_TRAILS: u32 = 1_400;

const MAX_FLASHES: u32 = 24;

#[cfg(target_arch = "wasm32")]
const MAX_SMOKE: u32 = 180;
#[cfg(not(target_arch = "wasm32"))]
const MAX_SMOKE: u32 = 320;

impl ParticleBudget {
    fn load(&self) -> f32 {
        (self.sparks as f32 / MAX_SPARKS as f32)
            .max(self.trails as f32 / MAX_TRAILS as f32)
    }

    fn burst_scale(&self) -> f32 {
        match self.load() {
            p if p >= 0.9 => 0.35,
            p if p >= 0.7 => 0.55,
            p if p >= 0.5 => 0.75,
            p if p >= 0.3 => 0.9,
            _ => 1.0,
        }
    }

    fn can_spawn_spark(&self) -> bool {
        self.sparks < MAX_SPARKS
    }

    fn can_spawn_trail(&self) -> bool {
        self.trails < MAX_TRAILS
    }

    fn can_spawn_flash(&self) -> bool {
        self.flashes < MAX_FLASHES
    }

    fn can_spawn_smoke(&self) -> bool {
        self.smoke < MAX_SMOKE
    }
}

fn scale_burst_count(n: u32, budget: &ParticleBudget) -> u32 {
    ((n as f32) * budget.burst_scale()).max(1.0) as u32
}

#[derive(Resource)]
struct Wind {
    current: f32,
    target: f32,
    retarget: f32,
}

#[derive(Clone, Copy, PartialEq)]
enum BurstKind {
    Peony,
    Chrysanthemum,
    Willow,
    Palm,
    Ring,
    Crossette,
    Strobe,
    Mine,
    FlyingFish,
    Comet,
    Bees,
    Spinner,
}

#[derive(Component)]
struct Shell {
    vel: Vec2,
    fuse: f32,
    kind: BurstKind,
    palette: (Vec3, Vec3),
    tail_timer: f32,
}

/// Ground mortar that sprays stars for `MINE_DURATION` seconds.
#[derive(Component)]
struct MineSpray {
    life: f32,
    max_life: f32,
    spread: f32,
}

#[derive(Component)]
struct Spark {
    vel: Vec2,
    life: f32,
    max_life: f32,
    /// Linear-space emitter color at full burn.
    color: Vec3,
    drag: f32,
    gravity_mul: f32,
    size: f32,
    /// Seconds between trail particles; 0 = no trail.
    trail_interval: f32,
    trail_timer: f32,
    trail_life: f32,
    /// Strobe flash rate in Hz; 0 = steady burn.
    strobe_hz: f32,
    strobe_phase: f32,
    /// Age fraction (0..1) at which this star breaks into a crossette; 0 = never.
    split_at: f32,
    seed: f32,
    /// Multiplier on HDR intensity; 1 = normal shell star.
    brightness: f32,
    /// Self-propulsion along `heading` (flying fish); 0 = ballistic only.
    thrust: f32,
    heading: f32,
    wiggle_hz: f32,
    wiggle_amp: f32,
    /// Slow heading drift in rad/s, so each fish takes its own path.
    turn: f32,
}

impl Default for Spark {
    fn default() -> Self {
        Spark {
            vel: Vec2::ZERO,
            life: 1.5,
            max_life: 1.5,
            color: Vec3::ONE,
            drag: 1.8,
            gravity_mul: 0.55,
            size: 3.0,
            trail_interval: 0.0,
            trail_timer: 0.0,
            trail_life: 0.35,
            strobe_hz: 0.0,
            strobe_phase: 0.0,
            split_at: 0.0,
            seed: 0.0,
            brightness: 1.0,
            thrust: 0.0,
            heading: 0.0,
            wiggle_hz: 0.0,
            wiggle_amp: 0.0,
            turn: 0.0,
        }
    }
}

#[derive(Component)]
struct TrailBit {
    vel: Vec2,
    life: f32,
    max_life: f32,
    color: Vec3,
}

#[derive(Component)]
struct Flash {
    life: f32,
    max_life: f32,
    color: Vec3,
}

#[derive(Component)]
struct Star {
    phase: f32,
    speed: f32,
    base: f32,
}

#[derive(Resource)]
struct SatelliteSpawner {
    timer: Timer,
}

/// A very faint steady point of light drifting slowly across the sky.
#[derive(Component)]
struct Satellite {
    vel: Vec2,
    base: f32,
    phase: f32,
}

/// Soft lingering puff left after a break; drifts with the wind and picks
/// up color from nearby burst lights.
#[derive(Component)]
struct Smoke {
    vel: Vec2,
    life: f32,
    max_life: f32,
    tint: Vec3,
}

/// Invisible light source left behind by a burst; used to relight the
/// foreground hills while the stars burn.
#[derive(Component)]
struct BurstLight {
    life: f32,
    max_life: f32,
    color: Vec3,
    /// Hold brightness for the full life (mine sprays) instead of a burst decay.
    sustain: bool,
}

#[derive(Resource)]
struct FgHillsLighting {
    mesh: Handle<Mesh>,
    /// Ridge-top vertex position per mesh column.
    columns: Vec<Vec2>,
    /// Unlit vertex color buffer (3 rows per column: top, mid, bottom).
    base_colors: Vec<[f32; 4]>,
    /// Per-column reflectance so firework light reveals surface texture.
    albedo: Vec<f32>,
}

#[derive(Resource, Default)]
struct FpsOverlay {
    visible: bool,
}

#[derive(Component)]
struct FpsHudRoot;

#[derive(Component)]
struct FpsHudText;

/// Ignores synthesized mouse clicks that browsers fire after a touch.
#[derive(Resource, Default)]
struct PointerGuard {
    ignore_mouse_for: f32,
}

fn setup_fps_hud(mut commands: Commands) {
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                top: Val::Px(8.0),
                left: Val::Px(10.0),
                ..default()
            },
            Visibility::Hidden,
            FpsHudRoot,
        ))
        .with_children(|parent| {
            parent.spawn((
                Text::new("FPS: --"),
                TextFont {
                    font_size: FontSize::Px(16.0),
                    ..default()
                },
                TextColor(Color::srgba(0.88, 0.91, 0.96, 0.88)),
                FpsHudText,
            ));
        });
}

fn update_fps_hud(
    overlay: Res<FpsOverlay>,
    diagnostics: Res<DiagnosticsStore>,
    mut roots: Query<&mut Visibility, With<FpsHudRoot>>,
    mut texts: Query<&mut Text, With<FpsHudText>>,
) {
    for mut visibility in &mut roots {
        *visibility = if overlay.visible {
            Visibility::Visible
        } else {
            Visibility::Hidden
        };
    }

    if !overlay.visible {
        return;
    }

    let fps = diagnostics
        .get(&FrameTimeDiagnosticsPlugin::FPS)
        .and_then(|fps| fps.smoothed())
        .unwrap_or(0.0);

    for mut text in &mut texts {
        *text = Text::new(format!("FPS: {fps:.0}"));
    }
}

// ---------------------------------------------------------------------------
// Setup
// ---------------------------------------------------------------------------

fn setup(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<ColorMaterial>>,
    native: Res<NativeMode>,
    scene: Option<Res<SceneRoot>>,
) {
    let view_scale = scene.as_ref().map(|s| s.scale).unwrap_or(1.0);
    let projection = if native.0 {
        ScalingMode::AutoMin {
            min_width: DESIGN_WIDTH * view_scale,
            min_height: DESIGN_HEIGHT * view_scale,
        }
    } else {
        ScalingMode::AutoMin {
            min_width: DESIGN_WIDTH,
            min_height: DESIGN_HEIGHT,
        }
    };

    commands.spawn((
        Camera2d,
        Camera {
            clear_color: ClearColorConfig::Custom(Color::linear_rgb(0.002, 0.003, 0.010)),
            ..default()
        },
        Tonemapping::TonyMcMapface,
        // Bloom/HDR are not WebGL2-compatible in Bevy 0.19; keep them native-only
        // so the WASM build can start.
        #[cfg(not(target_arch = "wasm32"))]
        Hdr,
        #[cfg(not(target_arch = "wasm32"))]
        DebandDither::Enabled,
        #[cfg(not(target_arch = "wasm32"))]
        Bloom {
            intensity: 0.35,
            ..Bloom::NATURAL
        },
        // Fixed virtual resolution: the scene scales uniformly to fill the
        // window. The view is anchored at the bottom (viewport_origin), so
        // aspect ratios taller than 1280x800 reveal extra sky at the top
        // instead of more foreground hillside at the bottom.
        //
        // With FIREWORKS_NATIVE=1 the minimum view matches the monitor so the
        // 1280x800 design space maps 1:1 to pixels (via SceneRoot scaling).
        Projection::Orthographic(OrthographicProjection {
            scaling_mode: projection,
            viewport_origin: Vec2::new(0.5, 0.0),
            ..OrthographicProjection::default_2d()
        }),
        Transform::from_xyz(0.0, DESIGN_CAMERA_Y * view_scale, 0.0),
    ));

    let scene = scene.as_deref();
    let tex = images.add(make_radial_texture(48));
    commands.insert_resource(ParticleTexture(tex.clone()));

    let mut rng = thread_rng();

    // Night-sky stars. The main band covers maximized/fullscreen and
    // ultrawide windows; a second band fills the extra height on portrait
    // phones so the top of the screen is not an empty void.
    for _ in 0..STAR_COUNT_MAIN {
        spawn_sky_star(
            &mut commands,
            scene,
            &tex,
            &mut rng,
            GROUND_Y + 30.0,
            STAR_MAIN_MAX_Y,
        );
    }
    for _ in 0..STAR_COUNT_UPPER {
        spawn_sky_star(
            &mut commands,
            scene,
            &tex,
            &mut rng,
            STAR_MAIN_MAX_Y,
            STAR_MAX_Y,
        );
    }

    // A few satellites already crossing so the sky is not empty at start.
    // Skip when capturing a named scene so those shots stay deterministic.
    if scene_env().is_none() {
        for _ in 0..3 {
            let from_left = rng.gen_bool(0.5);
            let x = rng.gen_range(-600.0..600.0);
            let y = rng.gen_range(180.0..STAR_MAX_Y - 200.0);
            spawn_satellite(
                &mut commands,
                scene,
                &tex,
                &mut rng,
                x,
                y,
                from_left,
            );
        }
    }

    // Moon: crisp cratered disc plus a soft atmospheric halo behind it.
    spawn_in_scene(
        &mut commands,
        scene,
        (
        Sprite {
            image: tex.clone(),
            color: Color::linear_rgba(0.055, 0.060, 0.075, 1.0),
            custom_size: Some(Vec2::splat(300.0)),
            ..default()
        },
        Transform::from_xyz(470.0, 300.0, 0.9),
        ),
    );
    let moon_tex = images.add(make_moon_texture(256));
    spawn_in_scene(
        &mut commands,
        scene,
        (
        Sprite {
            image: moon_tex,
            color: Color::linear_rgba(0.95, 0.93, 0.86, 1.0),
            custom_size: Some(Vec2::splat(88.0)),
            ..default()
        },
        Transform::from_xyz(470.0, 300.0, 1.0),
        ),
    );

    // Faint sky glow hugging the horizon (valley light pollution + airglow),
    // sitting behind the mountains so the ridgeline reads as a silhouette.
    spawn_in_scene(
        &mut commands,
        scene,
        (
        Sprite {
            image: tex.clone(),
            color: Color::linear_rgba(0.018, 0.024, 0.052, 1.0),
            custom_size: Some(Vec2::new(4200.0, 900.0)),
            ..default()
        },
        Transform::from_xyz(0.0, GROUND_Y + 60.0, 1.8),
        ),
    );

    // The Front Range of Colorado. Two layers:
    // the high peaks (Longs/Meeker massif to the southwest, Mummy Range to
    // the north) with faint moonlit snowfields, and the dark hogback
    // foothills in front. Both sit behind the particles (low z), so the
    // fireworks always display in front of the mountains.
    let far = ridge_mesh_from_profile(
        &mut rng,
        FRONT_RANGE_PROFILE,
        false,
        9.0,
        0.85,
        Vec3::new(0.0006, 0.0008, 0.0022),
        Vec3::new(0.0018, 0.0024, 0.0058),
        Some(Snow {
            threshold: 230.0,
            range: 70.0,
            color: Vec3::new(0.0085, 0.0100, 0.0170),
        }),
    );
    spawn_in_scene(
        &mut commands,
        scene,
        (
        Mesh2d(meshes.add(far)),
        MeshMaterial2d(materials.add(ColorMaterial::from_color(Color::WHITE))),
        Transform::from_xyz(0.0, 0.0, 2.0),
        ),
    );

    let foothills = hogback_profile(&mut rng);
    let near = ridge_mesh_from_profile(
        &mut rng,
        &foothills,
        true,
        3.0,
        1.0,
        Vec3::new(0.00015, 0.0002, 0.0006),
        Vec3::new(0.0005, 0.0007, 0.0018),
        None,
    );
    spawn_in_scene(
        &mut commands,
        scene,
        (
        Mesh2d(meshes.add(near)),
        MeshMaterial2d(materials.add(ColorMaterial::from_color(Color::WHITE))),
        Transform::from_xyz(0.0, 0.0, 2.2),
        ),
    );

    // Foreground hills closest to the viewer, drawn in FRONT of the
    // fireworks (z above the particles). Shells launch from the valley
    // floor behind them, so rising tails emerge from behind the ridgeline
    // and falling embers sink out of sight behind it.
    let foreground = foreground_hills_profile(&mut rng);
    let mut front = ridge_mesh_from_profile(
        &mut rng,
        &foreground,
        true,
        2.5,
        1.0,
        Vec3::new(0.00005, 0.00006, 0.00014),
        Vec3::new(0.00022, 0.0003, 0.0007),
        None,
    );

    // Remember the foreground mesh geometry so bursts can relight it.
    let mut columns = Vec::new();
    let mut base_colors = Vec::new();
    if let (
        Some(VertexAttributeValues::Float32x3(pos)),
        Some(VertexAttributeValues::Float32x4(col)),
    ) = (
        front.attribute(Mesh::ATTRIBUTE_POSITION),
        front.attribute(Mesh::ATTRIBUTE_COLOR),
    ) {
        for chunk in pos.chunks(3) {
            columns.push(Vec2::new(chunk[0][0], chunk[0][1]));
        }
        base_colors = col.clone();
    }

    // Mottled per-column albedo (brush, rock, grass patches). Baked into the
    // unlit colors and reused by the burst lighting, so firework light
    // reveals the surface texture instead of a uniform wash.
    let mut albedo = Vec::with_capacity(columns.len());
    for c in &columns {
        let a = 0.55
            + 0.9 * fbm(c.x * 0.012 + 3.7, 0.0)
            + 0.35 * value_noise(c.x * 0.07, 5.0);
        albedo.push(a.clamp(0.35, 1.7));
    }
    for (i, a) in albedo.iter().enumerate() {
        for row in 0..2 {
            let c = &mut base_colors[i * 3 + row];
            c[0] *= a;
            c[1] *= a;
            c[2] *= a;
        }
    }
    front.insert_attribute(Mesh::ATTRIBUTE_COLOR, base_colors.clone());

    let front_handle = meshes.add(front);
    commands.insert_resource(FgHillsLighting {
        mesh: front_handle.clone(),
        columns,
        base_colors,
        albedo,
    });

    spawn_in_scene(
        &mut commands,
        scene,
        (
        Mesh2d(front_handle),
        MeshMaterial2d(materials.add(ColorMaterial::from_color(Color::WHITE))),
        Transform::from_xyz(0.0, 0.0, 8.0),
        ),
    );

    if native.0 {
        info!(
            "Controls: tap/click sky = shell, tap ground = mine, two-finger tap or Space = finale, A = toggle auto-launch, M = mute, F = FPS overlay, Esc = quit"
        );
    } else {
        info!("Controls: tap/click sky = shell, tap ground = mine, two-finger tap or Space = finale, A = toggle auto-launch, M = mute, F = FPS overlay, F11 = fullscreen, Esc = quit");
    }
    #[cfg(target_arch = "wasm32")]
    if native.0 {
        info!("Canvas scales with the browser window.");
    }
}

/// Skyline of the Front Range of Colorado, as
/// (x, height-above-GROUND_Y) control points. Screen left = south.
/// Landmarks, south to north: foothills toward Boulder, Twin Sisters, the
/// Mount Meeker / Longs Peak massif (blocky flat top with the notch between
/// the two summits), the lower Estes Park skyline, then the Mummy Range
/// (Stormy Peaks / Signal Mountain) tapering into the plains far north.
const FRONT_RANGE_PROFILE: &[(f32, f32)] = &[
    (-2400.0, 95.0),
    (-1800.0, 120.0),
    (-1300.0, 150.0),
    (-1000.0, 135.0),
    (-760.0, 155.0),
    (-660.0, 195.0), // Twin Sisters
    (-615.0, 205.0),
    (-585.0, 185.0),
    (-540.0, 150.0), // saddle
    (-475.0, 175.0),
    (-430.0, 255.0), // rising to Meeker
    (-395.0, 301.0), // Mount Meeker summit
    (-360.0, 282.0),
    (-345.0, 286.0), // the notch (Chasm Lake cirque)
    (-330.0, 278.0),
    (-300.0, 322.0), // Longs Peak summit
    (-255.0, 318.0), // the flat "beaver" top
    (-225.0, 312.0),
    (-200.0, 270.0), // steep north face
    (-160.0, 215.0),
    (-120.0, 185.0),
    (-60.0, 160.0), // Estes Park lowlands
    (0.0, 150.0),
    (60.0, 165.0),
    (130.0, 190.0),
    (200.0, 225.0),
    (270.0, 255.0),
    (330.0, 268.0), // Mummy Range, Hagues Peak
    (380.0, 262.0),
    (430.0, 240.0),
    (500.0, 215.0),
    (560.0, 200.0), // Signal Mountain
    (640.0, 185.0),
    (800.0, 160.0),
    (1000.0, 140.0),
    (1300.0, 120.0),
    (1700.0, 105.0),
    (2400.0, 90.0),
];

struct Snow {
    /// Height above GROUND_Y where snowfields begin.
    threshold: f32,
    /// Height span over which snow blends in fully.
    range: f32,
    /// Moonlit snow color (linear).
    color: Vec3,
}

/// Rounded hogback foothills in front of the high peaks: low, gentle,
/// randomly generated each run. Kept well below the high-peak skyline so
/// they never hide Longs Peak or the Mummy Range.
fn hogback_profile(rng: &mut ThreadRng) -> Vec<(f32, f32)> {
    let mut pts = Vec::new();
    let mut x = -2400.0;
    let mut h: f32 = 10.0;
    while x < 2400.0 {
        // Random walk keeps neighboring hills related instead of scattered.
        h = (h + rng.gen_range(-28.0..28.0)).clamp(-15.0, 55.0);
        pts.push((x, h));
        x += rng.gen_range(200.0..380.0);
    }
    pts
}

/// Foreground hills closest to the viewer. Their ridgeline stays at least
/// slightly above GROUND_Y everywhere so the spark-despawn line at the
/// valley floor is always hidden behind them.
fn foreground_hills_profile(rng: &mut ThreadRng) -> Vec<(f32, f32)> {
    let mut pts = Vec::new();
    let mut x = -2400.0;
    let mut h: f32 = 15.0;
    while x < 2400.0 {
        h = (h + rng.gen_range(-13.0..13.0)).clamp(5.0, 34.0);
        pts.push((x, h));
        x += rng.gen_range(60.0..130.0);
    }
    pts
}

/// Mountain silhouette mesh from a skyline profile, filled down past the
/// bottom of the screen. Control points are smoothed with cosine
/// interpolation and roughened with `detail` jitter. Three vertex rows:
/// ridge top, a "snowline" ~110 units below it, and the screen bottom, so
/// optional snow tinting stays confined to a summit band instead of
/// washing down the whole face.
fn ridge_mesh_from_profile(
    rng: &mut ThreadRng,
    profile: &[(f32, f32)],
    rounded: bool,
    detail: f32,
    height_scale: f32,
    base_color: Vec3,
    rim_color: Vec3,
    snow: Option<Snow>,
) -> Mesh {
    const BOTTOM: f32 = GROUND_Y - 1500.0;
    const GRAD_BAND: f32 = 45.0;
    const N: usize = 560;

    let x_min = profile[0].0;
    let x_max = profile[profile.len() - 1].0;

    let mut positions: Vec<[f32; 3]> = Vec::with_capacity(N * 3);
    let mut colors: Vec<[f32; 4]> = Vec::with_capacity(N * 3);
    let mut uvs: Vec<[f32; 2]> = Vec::with_capacity(N * 3);
    let mut normals: Vec<[f32; 3]> = Vec::with_capacity(N * 3);
    let mut indices: Vec<u32> = Vec::with_capacity((N - 1) * 12);

    // Fixed random phases for the small-scale rocky roughness.
    let p1 = rng.gen_range(0.0..TAU);
    let p2 = rng.gen_range(0.0..TAU);

    let deep_color = base_color * 0.35;

    for i in 0..N {
        let t = i as f32 / (N - 1) as f32;
        let x = x_min + t * (x_max - x_min);

        // Linear interpolation keeps rocky summits angular; cosine easing
        // gives rounded, weathered hilltops.
        let seg = profile.windows(2).find(|w| x >= w[0].0 && x <= w[1].0);
        let h = match seg {
            Some(w) => {
                let f = (x - w[0].0) / (w[1].0 - w[0].0);
                let f = if rounded {
                    0.5 - 0.5 * (f * std::f32::consts::PI).cos()
                } else {
                    f
                };
                w[0].1 + (w[1].1 - w[0].1) * f
            }
            None => profile[profile.len() - 1].1,
        };

        // Small-scale rockiness so ridgelines aren't glassy smooth.
        let rough = detail * (0.6 * (x * 0.045 + p1).sin() + 0.4 * (x * 0.13 + p2).sin())
            + rng.gen_range(-0.5..0.5) * detail * 0.06;
        let smooth_top = GROUND_Y + h * height_scale;
        let top = smooth_top + rough;
        // Mid row follows the smooth profile so the face gradient has no
        // per-column streaks from the roughness jitter.
        let mid = (smooth_top - GRAD_BAND).max(BOTTOM + 1.0);

        // Moonlit face near the ridgeline fading into darkness below;
        // high summits blend further into snow.
        let mut top_color = rim_color;
        if let Some(s) = &snow {
            let f = ((h - s.threshold) / s.range).clamp(0.0, 1.0);
            top_color = top_color.lerp(s.color, f);
        }

        positions.push([x, top, 0.0]);
        positions.push([x, mid, 0.0]);
        positions.push([x, BOTTOM, 0.0]);
        colors.push([top_color.x, top_color.y, top_color.z, 1.0]);
        colors.push([base_color.x, base_color.y, base_color.z, 1.0]);
        colors.push([deep_color.x, deep_color.y, deep_color.z, 1.0]);
        uvs.push([t, 0.0]);
        uvs.push([t, 0.5]);
        uvs.push([t, 1.0]);
        normals.push([0.0, 0.0, 1.0]);
        normals.push([0.0, 0.0, 1.0]);
        normals.push([0.0, 0.0, 1.0]);

        if i > 0 {
            let a = (i as u32 - 1) * 3;
            let b = i as u32 * 3;
            indices.extend_from_slice(&[a, a + 1, b, b, a + 1, b + 1]);
            indices.extend_from_slice(&[a + 1, a + 2, b + 1, b + 1, a + 2, b + 2]);
        }
    }

    // MAIN_WORLD kept so vertex colors can be rewritten at runtime
    // (firework light on the foreground hills).
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_indices(Indices::U32(indices));
    mesh
}

fn hash2(ix: i32, iy: i32) -> f32 {
    let mut h = (ix.wrapping_mul(374_761_393) ^ iy.wrapping_mul(668_265_263)) as u32;
    h ^= h >> 13;
    h = h.wrapping_mul(1_274_126_177);
    ((h ^ (h >> 16)) & 0xffff) as f32 / 65535.0
}

/// Smooth 2D value noise in [0, 1].
fn value_noise(x: f32, y: f32) -> f32 {
    let ix = x.floor() as i32;
    let iy = y.floor() as i32;
    let fx = x - x.floor();
    let fy = y - y.floor();
    let sx = fx * fx * (3.0 - 2.0 * fx);
    let sy = fy * fy * (3.0 - 2.0 * fy);
    let a = hash2(ix, iy);
    let b = hash2(ix + 1, iy);
    let c = hash2(ix, iy + 1);
    let d = hash2(ix + 1, iy + 1);
    a + (b - a) * sx + (c - a) * sy + (a - b - c + d) * sx * sy
}

fn fbm(x: f32, y: f32) -> f32 {
    0.5 * value_noise(x, y) + 0.3 * value_noise(x * 2.1, y * 2.1) + 0.2 * value_noise(x * 4.3, y * 4.3)
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Procedural full moon: anti-aliased disc with limb darkening and noise-based
/// maria (the dark basalt plains), clustered off-center like the real near side.
fn make_moon_texture(size: u32) -> Image {
    let mut data = Vec::with_capacity((size * size * 4) as usize);
    let half = (size as f32 - 1.0) / 2.0;
    // Disc fills most of the texture, leaving margin for the soft edge.
    let radius = 0.94;

    for y in 0..size {
        for x in 0..size {
            // Normalized coords, y up.
            let px = (x as f32 - half) / half;
            let py = (half - y as f32) / half;
            let d = (px * px + py * py).sqrt() / radius;

            // Anti-aliased rim.
            let alpha = 1.0 - smoothstep(0.985, 1.015, d);
            if alpha <= 0.0 {
                data.extend_from_slice(&[0, 0, 0, 0]);
                continue;
            }

            let nz = (1.0 - (d * d).min(1.0)).sqrt();
            // Limb darkening: full moons stay bright almost to the edge.
            let mut v = 0.60 + 0.40 * nz.powf(0.55);

            // Maria: darker blotches biased toward the upper-left of the
            // disc (Imbrium/Serenitatis side), like the view from Earth.
            let n = fbm(px * 3.1 + 7.3, py * 3.1 - 2.6);
            let cluster = 1.0 - smoothstep(0.15, 0.95, ((px + 0.22).powi(2) + (py - 0.18).powi(2)).sqrt());
            let maria = smoothstep(0.45, 0.62, n) * cluster;
            v *= 1.0 - 0.45 * maria;

            // Fine grain so the surface isn't airbrushed-smooth.
            let grain = value_noise(px * 14.0 + 31.0, py * 14.0 + 17.0);
            v *= 0.96 + 0.07 * grain;

            // Slightly warm grey, converted to sRGB bytes.
            let (r, g, b) = (v, v * 0.985, v * 0.955);
            let to8 = |c: f32| (c.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8;
            data.extend_from_slice(&[to8(r), to8(g), to8(b), (alpha * 255.0) as u8]);
        }
    }

    Image::new(
        Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    )
}

/// Soft radial gradient used by every particle: bright core, long falloff.
fn make_radial_texture(size: u32) -> Image {
    let mut data = Vec::with_capacity((size * size * 4) as usize);
    let half = (size as f32 - 1.0) / 2.0;
    for y in 0..size {
        for x in 0..size {
            let dx = (x as f32 - half) / half;
            let dy = (y as f32 - half) / half;
            let d = (dx * dx + dy * dy).sqrt().min(1.0);
            // Two-term falloff: tight hot core plus a wide faint halo.
            let a = 0.85 * (1.0 - d).powi(3) + 0.15 * (1.0 - d).powf(1.2);
            let a8 = (a.clamp(0.0, 1.0) * 255.0) as u8;
            data.extend_from_slice(&[255, 255, 255, a8]);
        }
    }
    Image::new(
        Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    )
}

// ---------------------------------------------------------------------------
// Launching
// ---------------------------------------------------------------------------

/// Real pyrotechnic emitter colors (linear RGB).
const COLORS: &[Vec3] = &[
    Vec3::new(1.00, 0.07, 0.04), // strontium red
    Vec3::new(1.00, 0.32, 0.05), // calcium orange
    Vec3::new(1.00, 0.55, 0.12), // sodium gold
    Vec3::new(0.10, 1.00, 0.18), // barium green
    Vec3::new(0.12, 0.35, 1.00), // copper blue
    Vec3::new(0.65, 0.15, 1.00), // strontium+copper purple
    Vec3::new(1.00, 0.25, 0.45), // pink
    Vec3::new(0.90, 0.93, 1.00), // magnesium silver
];

fn random_palette(rng: &mut ThreadRng) -> (Vec3, Vec3) {
    let a = COLORS[rng.gen_range(0..COLORS.len())];
    // Two-tone shells (colored pistil) are common; sometimes mono-color.
    let b = if rng.gen_bool(0.6) {
        COLORS[rng.gen_range(0..COLORS.len())]
    } else {
        a
    };
    (a, b)
}

fn random_kind(rng: &mut ThreadRng) -> BurstKind {
    match rng.gen_range(0..100) {
        0..=18 => BurstKind::Peony,
        19..=35 => BurstKind::Chrysanthemum,
        36..=45 => BurstKind::Willow,
        46..=52 => BurstKind::Palm,
        53..=60 => BurstKind::Ring,
        61..=68 => BurstKind::Crossette,
        69..=77 => BurstKind::Strobe,
        78..=83 => BurstKind::FlyingFish,
        84..=89 => BurstKind::Bees,
        90..=97 => BurstKind::Spinner,
        _ => BurstKind::Comet,
    }
}

fn launch_finale(
    commands: &mut Commands,
    scene: Option<&SceneRoot>,
    tex: &Handle<Image>,
    rng: &mut ThreadRng,
    budget: &mut ParticleBudget,
) {
    for _ in 0..8 {
        let x = rng.gen_range(-580.0..580.0);
        let apex = rng.gen_range(110.0..490.0);
        launch_shell(commands, scene, tex, rng, budget, x, apex);
    }
}

/// Initial speed and time-to-apex so a particle with exponential drag
/// `v *= exp(-drag * dt)` and gravity `GRAVITY * gravity_mul` peaks at `apex_y`.
fn speed_for_apex(start_y: f32, apex_y: f32, drag: f32, gravity_mul: f32) -> (f32, f32) {
    let target = apex_y.max(start_y + 40.0);
    let g = (-GRAVITY * gravity_mul).max(1.0);
    let d = drag.max(0.05);
    let u = g / d;
    let mut v0 = (2.0 * g * (target - start_y)).sqrt().max(40.0);
    for _ in 0..10 {
        let t = ((u / (v0 + u)).ln() / -d).max(0.05);
        let y = start_y + v0 / d - u * t;
        let dy_dv = (v0 / (v0 + u)) / d;
        v0 = (v0 - (y - target) / dy_dv.max(1e-4)).clamp(40.0, 2800.0);
        if (y - target).abs() < 0.75 {
            break;
        }
    }
    let t = ((u / (v0 + u)).ln() / -d).max(0.15);
    (v0, t)
}

fn ridge_y_at(columns: &[Vec2], x: f32) -> f32 {
    if columns.is_empty() {
        return GROUND_Y + 16.0;
    }
    if x <= columns[0].x {
        return columns[0].y;
    }
    for w in columns.windows(2) {
        if x <= w[1].x {
            let span = (w[1].x - w[0].x).max(0.001);
            let t = ((x - w[0].x) / span).clamp(0.0, 1.0);
            return w[0].y + (w[1].y - w[0].y) * t;
        }
    }
    columns[columns.len() - 1].y
}

fn try_launch_at_viewport(
    commands: &mut Commands,
    scene: Option<&SceneRoot>,
    tex: &Handle<Image>,
    rng: &mut ThreadRng,
    budget: &mut ParticleBudget,
    viewport: Vec2,
    viewport_size: Vec2,
    hills: Option<&FgHillsLighting>,
) {
    let pos = viewport_to_design(viewport, viewport_size);
    let ground = hills
        .map(|h| ridge_y_at(&h.columns, pos.x) + 40.0)
        .unwrap_or(GROUND_Y + 80.0);
    if pos.y <= ground {
        spawn_mine_spray(
            commands,
            scene,
            tex,
            rng,
            Vec2::new(pos.x, pos.y.max(GROUND_Y)),
        );
    } else {
        let x = pos.x + rng.gen_range(-15.0..15.0);
        launch_shell(commands, scene, tex, rng, budget, x, pos.y);
    }
}

fn launch_shell(
    commands: &mut Commands,
    scene: Option<&SceneRoot>,
    tex: &Handle<Image>,
    rng: &mut ThreadRng,
    budget: &mut ParticleBudget,
    launch_x: f32,
    apex_y: f32,
) {
    let kind = random_kind(rng);
    let palette = random_palette(rng);

    if kind == BurstKind::Comet {
        spawn_comet(
            budget,
            commands,
            scene,
            tex,
            rng,
            Vec2::new(launch_x, GROUND_Y),
            apex_y,
            palette,
        );
        return;
    }
    if kind == BurstKind::Spinner {
        spawn_spinner(
            budget,
            commands,
            scene,
            tex,
            rng,
            Vec2::new(launch_x, GROUND_Y),
            apex_y,
            palette,
        );
        return;
    }

    let (v0, t_apex) = speed_for_apex(GROUND_Y, apex_y, SHELL_DRAG, 1.0);
    commands.spawn(SoundCue::Launch { x: launch_x });
    spawn_in_scene(
        commands,
        scene,
        (
        Sprite {
            image: tex.clone(),
            color: Color::linear_rgba(9.0, 6.5, 3.5, 1.0),
            custom_size: Some(Vec2::splat(9.0)),
            ..default()
        },
        Transform::from_xyz(launch_x, GROUND_Y, 5.0),
        Shell {
            vel: Vec2::new(rng.gen_range(-24.0..24.0), v0),
            fuse: t_apex * 1.25,
            kind,
            palette,
            tail_timer: 0.0,
        },
        ),
    );
}

fn auto_launch(
    mut commands: Commands,
    time: Res<Time>,
    mut launcher: ResMut<Launcher>,
    tex: Res<ParticleTexture>,
    scene: Option<Res<SceneRoot>>,
    mut budget: ResMut<ParticleBudget>,
) {
    if !launcher.auto {
        return;
    }
    launcher.timer.tick(time.delta());
    if !launcher.timer.is_finished() {
        return;
    }
    let mut rng = thread_rng();
    let count = if rng.gen_bool(0.18) { rng.gen_range(2..4) } else { 1 };
    for _ in 0..count {
        let x = rng.gen_range(-540.0..540.0);
        let apex = rng.gen_range(140.0..470.0);
        launch_shell(
            &mut commands,
            scene.as_deref(),
            &tex.0,
            &mut rng,
            &mut budget,
            x,
            apex,
        );
    }
    launcher
        .timer
        .set_duration(Duration::from_secs_f32(rng.gen_range(0.6..1.8)));
    launcher.timer.reset();
}

fn handle_input(
    mut commands: Commands,
    tex: Res<ParticleTexture>,
    scene: Option<Res<SceneRoot>>,
    mut launcher: ResMut<Launcher>,
    mut overlay: ResMut<FpsOverlay>,
    mut guard: ResMut<PointerGuard>,
    mut budget: ResMut<ParticleBudget>,
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    touches: Res<Touches>,
    mut windows: Query<&mut Window, With<PrimaryWindow>>,
    hills: Option<Res<FgHillsLighting>>,
    mut exit: MessageWriter<AppExit>,
) {
    let mut rng = thread_rng();
    let viewport_size = windows
        .single_mut()
        .ok()
        .map(|w| w.size())
        .unwrap_or(Vec2::new(DESIGN_WIDTH, DESIGN_HEIGHT));

    guard.ignore_mouse_for = (guard.ignore_mouse_for - time.delta_secs()).max(0.0);
    if touches.any_just_pressed() || touches.any_just_released() {
        guard.ignore_mouse_for = 0.45;
    }

    #[cfg(not(target_arch = "wasm32"))]
    let in_screensaver = screensaver_mode();
    #[cfg(target_arch = "wasm32")]
    let in_screensaver = false;

    // Let the OS dismiss the screensaver; Esc must not quit the engine early.
    if !in_screensaver && keys.just_pressed(KeyCode::Escape) {
        exit.write(AppExit::Success);
    }
    if keys.just_pressed(KeyCode::KeyA) {
        launcher.auto = !launcher.auto;
        info!("auto-launch: {}", launcher.auto);
    }
    if keys.just_pressed(KeyCode::KeyF) {
        overlay.visible = !overlay.visible;
        info!("FPS overlay: {}", if overlay.visible { "on" } else { "off" });
    }
    #[cfg(not(target_arch = "wasm32"))]
    if !in_screensaver && keys.just_pressed(KeyCode::F11) {
        if let Ok(mut window) = windows.single_mut() {
            window.mode = match window.mode {
                WindowMode::Windowed => {
                    WindowMode::BorderlessFullscreen(MonitorSelection::Current)
                }
                _ => WindowMode::Windowed,
            };
        }
    }
    if keys.just_pressed(KeyCode::Space) {
        launch_finale(&mut commands, scene.as_deref(), &tex.0, &mut rng, &mut budget);
    }

    if touches.any_just_pressed() {
        if touches.iter().count() >= 2 {
            launch_finale(&mut commands, scene.as_deref(), &tex.0, &mut rng, &mut budget);
        } else if let Some(touch) = touches.iter_just_pressed().next() {
            try_launch_at_viewport(
                &mut commands,
                scene.as_deref(),
                &tex.0,
                &mut rng,
                &mut budget,
                touch.position(),
                viewport_size,
                hills.as_deref(),
            );
        }
    }

    if mouse.just_pressed(MouseButton::Left) && guard.ignore_mouse_for <= 0.0 {
        let Ok(window) = windows.single_mut() else {
            return;
        };
        if let Some(cursor) = window.cursor_position() {
            try_launch_at_viewport(
                &mut commands,
                scene.as_deref(),
                &tex.0,
                &mut rng,
                &mut budget,
                cursor,
                window.size(),
                hills.as_deref(),
            );
        }
    }
}

fn update_wind(time: Res<Time>, mut wind: ResMut<Wind>) {
    let dt = time.delta_secs();
    wind.retarget -= dt;
    if wind.retarget <= 0.0 {
        let mut rng = thread_rng();
        wind.target = rng.gen_range(-18.0..18.0);
        wind.retarget = rng.gen_range(4.0..9.0);
    }
    wind.current += (wind.target - wind.current) * (0.3 * dt).min(1.0);
}

// ---------------------------------------------------------------------------
// Shells
// ---------------------------------------------------------------------------

fn update_shells(
    mut commands: Commands,
    time: Res<Time>,
    wind: Res<Wind>,
    tex: Res<ParticleTexture>,
    scene: Option<Res<SceneRoot>>,
    mut budget: ResMut<ParticleBudget>,
    mut shells: Query<(Entity, &mut Shell, &mut Transform)>,
) {
    let dt = time.delta_secs();
    let mut rng = thread_rng();

    for (entity, mut shell, mut tf) in &mut shells {
        shell.fuse -= dt;
        shell.vel.y += GRAVITY * dt;
        shell.vel *= (1.0 - SHELL_DRAG * dt).max(0.0);
        shell.vel.x += wind.current * 0.3 * dt;
        tf.translation.x += shell.vel.x * dt;
        tf.translation.y += shell.vel.y * dt;

        // Sparky propellant tail (one bit per frame max).
        shell.tail_timer -= dt;
        if shell.tail_timer <= 0.0 {
            shell.tail_timer += 0.012;
            if budget.can_spawn_trail() {
                let jitter = Vec2::new(rng.gen_range(-2.5..2.5), rng.gen_range(-2.5..2.5));
                let pos = tf.translation.truncate() + jitter;
                spawn_trail_bit(
                    &mut budget,
                    &mut commands,
                    scene.as_deref(),
                    &tex.0,
                    pos,
                    -shell.vel * 0.08
                        + Vec2::new(rng.gen_range(-14.0..14.0), rng.gen_range(-20.0..6.0)),
                    Vec3::new(1.0, 0.55, 0.15),
                    rng.gen_range(0.18..0.4),
                    rng.gen_range(1.6..2.6),
                );
            }
        }

        let at_apex = tf.translation.y > GROUND_Y + 80.0 && shell.vel.y <= 0.0;
        if at_apex || shell.fuse <= 0.0 {
            let pos = tf.translation.truncate();
            spawn_burst(
                &mut budget,
                &mut commands,
                scene.as_deref(),
                &tex.0,
                &mut rng,
                pos,
                shell.kind,
                shell.palette,
            );
            commands.entity(entity).despawn();
        }
    }
}

// ---------------------------------------------------------------------------
// Bursts
// ---------------------------------------------------------------------------

/// Uniform direction on a 3D sphere projected to the screen plane.
/// The projected length falls off toward the silhouette edge, giving the
/// characteristic dense rim of a real shell break.
fn shell_dir(rng: &mut impl Rng) -> Vec2 {
    let w: f32 = rng.gen_range(-1.0..1.0);
    let a: f32 = rng.gen_range(0.0..TAU);
    Vec2::from_angle(a) * (1.0 - w * w).sqrt()
}

/// Direction inside an upward 3D cone, projected to the screen.
/// `spread` is the half-angle from vertical in radians. Stars aimed into
/// or out of the screen foreshorten, so the plume reads as a dense cone
/// rather than a flat 2D fan.
fn mine_dir(rng: &mut impl Rng, spread: f32) -> Vec2 {
    let cos_max = spread.cos();
    let cos_theta = rng.gen_range(cos_max..=1.0);
    let sin_theta = (1.0 - cos_theta * cos_theta).max(0.0).sqrt();
    let az = rng.gen_range(0.0..TAU);
    let x = sin_theta * az.cos();
    let y = cos_theta;
    let z = sin_theta * az.sin();
    Vec2::new(x, y) * (1.0 - 0.45 * z * z).max(0.5)
}

fn spawn_spark(
    budget: &mut ParticleBudget,
    commands: &mut Commands,
    scene: Option<&SceneRoot>,
    tex: &Handle<Image>,
    pos: Vec2,
    spark: Spark,
) -> bool {
    spawn_spark_z(budget, commands, scene, tex, pos, spark, 4.0)
}

fn spawn_spark_z(
    budget: &mut ParticleBudget,
    commands: &mut Commands,
    scene: Option<&SceneRoot>,
    tex: &Handle<Image>,
    pos: Vec2,
    spark: Spark,
    z: f32,
) -> bool {
    if !budget.can_spawn_spark() {
        return false;
    }
    budget.sparks += 1;
    let quad = spark.size * 4.2;
    spawn_in_scene(
        commands,
        scene,
        (
        Sprite {
            image: tex.clone(),
            color: Color::linear_rgba(12.0, 12.0, 12.0, 1.0),
            custom_size: Some(Vec2::splat(quad)),
            ..default()
        },
        Transform::from_xyz(pos.x, pos.y, z),
        spark,
        ),
    );
    true
}

fn spawn_flash(
    budget: &mut ParticleBudget,
    commands: &mut Commands,
    scene: Option<&SceneRoot>,
    tex: &Handle<Image>,
    pos: Vec2,
    size: f32,
    life: f32,
    color: Vec3,
) -> bool {
    if !budget.can_spawn_flash() {
        return false;
    }
    budget.flashes += 1;
    spawn_in_scene(
        commands,
        scene,
        (
        Sprite {
            image: tex.clone(),
            color: Color::linear_rgba(color.x * 10.0, color.y * 10.0, color.z * 10.0, 1.0),
            custom_size: Some(Vec2::splat(size)),
            ..default()
        },
        Transform::from_xyz(pos.x, pos.y, 6.0),
        Flash {
            life,
            max_life: life,
            color,
        },
        ),
    );
    true
}

fn spawn_burst(
    budget: &mut ParticleBudget,
    commands: &mut Commands,
    scene: Option<&SceneRoot>,
    tex: &Handle<Image>,
    rng: &mut impl Rng,
    pos: Vec2,
    kind: BurstKind,
    pal: (Vec3, Vec3),
) {
    if kind == BurstKind::Mine {
        spawn_mine_spray(commands, scene, tex, rng, pos);
        return;
    }
    if kind == BurstKind::Comet {
        spawn_comet(budget, commands, scene, tex, rng, pos, pos.y + 240.0, pal);
        return;
    }
    if kind == BurstKind::Spinner {
        spawn_spinner(budget, commands, scene, tex, rng, pos, pos.y + 240.0, pal);
        return;
    }

    // The initial detonation flash that briefly lights the sky.
    // Flying fish are a quiet break — a soft pop, then the school swims off.
    // Bees are a slightly fuller pop, then the swarm spills out.
    let is_fish = kind == BurstKind::FlyingFish;
    let is_bees = kind == BurstKind::Bees;
    let break_sound = if is_fish {
        BreakSound::Quiet
    } else if is_bees || kind == BurstKind::Strobe {
        BreakSound::Crackle
    } else {
        BreakSound::Aerial
    };
    commands.spawn(SoundCue::Break {
        pos,
        kind: break_sound,
    });
    let smoke_count = match kind {
        BurstKind::Willow => rng.gen_range(16..22),
        BurstKind::FlyingFish | BurstKind::Bees => rng.gen_range(7..11),
        BurstKind::Palm => rng.gen_range(10..15),
        _ => rng.gen_range(12..18),
    };
    spawn_smoke_cloud(
        budget,
        commands,
        scene,
        tex,
        rng,
        pos,
        pal.0,
        smoke_count,
        if kind == BurstKind::Willow { 1.25 } else { 1.0 },
    );
    let flash_color = pal.0 * 0.4 + Vec3::splat(0.6);
    spawn_flash(
        budget,
        commands,
        scene,
        tex,
        pos,
        if is_fish {
            rng.gen_range(110.0..170.0)
        } else if is_bees {
            rng.gen_range(140.0..200.0)
        } else {
            rng.gen_range(220.0..340.0)
        },
        if is_fish {
            0.11
        } else if is_bees {
            0.13
        } else {
            0.17
        },
        flash_color,
    );

    // Invisible light that tints the foreground hills while the stars burn.
    let light_life = if is_fish {
        1.5
    } else if is_bees {
        1.7
    } else {
        1.9
    };
    spawn_in_scene(
        commands,
        scene,
        (
        Transform::from_xyz(pos.x, pos.y, 0.0),
        BurstLight {
            life: light_life,
            max_life: light_life,
            color: pal.0 * 0.75 + Vec3::splat(0.25),
            sustain: false,
        },
        ),
    );

    match kind {
        BurstKind::Peony => {
            let n = scale_burst_count(rng.gen_range(170..250), budget);
            let speed = rng.gen_range(300.0..400.0);
            for _ in 0..n {
                let life = rng.gen_range(1.3..1.8);
                spawn_spark(
                    budget,
                    commands,
                    scene,
                    tex,
                    pos,
                    Spark {
                        vel: shell_dir(rng) * speed * rng.gen_range(0.93..1.07),
                        life,
                        max_life: life,
                        color: pal.0,
                        drag: 1.9,
                        size: rng.gen_range(2.4..3.4),
                        seed: rng.gen_range(0.0..1.0),
                        ..default()
                    },
                );
            }
            // Colored pistil (inner core).
            let n_core = scale_burst_count(n / 3, budget);
            for _ in 0..n_core {
                let life = rng.gen_range(1.0..1.4);
                spawn_spark(
                    budget,
                    commands,
                    scene,
                    tex,
                    pos,
                    Spark {
                        vel: shell_dir(rng) * speed * 0.42 * rng.gen_range(0.85..1.15),
                        life,
                        max_life: life,
                        color: pal.1,
                        drag: 1.9,
                        size: rng.gen_range(2.2..3.0),
                        seed: rng.gen_range(0.0..1.0),
                        ..default()
                    },
                );
            }
        }
        BurstKind::Chrysanthemum => {
            let n = scale_burst_count(rng.gen_range(140..200), budget);
            let speed = rng.gen_range(290.0..380.0);
            for _ in 0..n {
                let life = rng.gen_range(1.5..2.0);
                spawn_spark(
                    budget,
                    commands,
                    scene,
                    tex,
                    pos,
                    Spark {
                        vel: shell_dir(rng) * speed * rng.gen_range(0.93..1.07),
                        life,
                        max_life: life,
                        color: pal.0,
                        drag: 1.8,
                        size: rng.gen_range(2.4..3.2),
                        trail_interval: 0.032,
                        trail_life: 0.42,
                        seed: rng.gen_range(0.0..1.0),
                        ..default()
                    },
                );
            }
        }
        BurstKind::Willow => {
            let gold = Vec3::new(1.0, 0.55, 0.14);
            let n = scale_burst_count(rng.gen_range(70..110), budget);
            let speed = rng.gen_range(128.0..173.0);
            for _ in 0..n {
                let life = rng.gen_range(2.3..3.2);
                spawn_spark(
                    budget,
                    commands,
                    scene,
                    tex,
                    pos,
                    Spark {
                        vel: shell_dir(rng) * speed * rng.gen_range(0.9..1.1),
                        life,
                        max_life: life,
                        color: gold,
                        drag: 0.82,
                        gravity_mul: 0.92,
                        size: rng.gen_range(2.2..3.0),
                        trail_interval: 0.042,
                        trail_life: 0.63,
                        seed: rng.gen_range(0.0..1.0),
                        ..default()
                    },
                );
            }
        }
        BurstKind::Palm => {
            let gold = Vec3::new(1.0, 0.5, 0.1);
            // A handful of thick rising "fronds" with heavy trails.
            let n = scale_burst_count(rng.gen_range(9..14), budget);
            for _ in 0..n {
                let mut dir = shell_dir(rng);
                dir.y += 0.35; // palms bias upward
                let life = rng.gen_range(1.4..1.9);
                spawn_spark(
                    budget,
                    commands,
                    scene,
                    tex,
                    pos,
                    Spark {
                        vel: dir.normalize_or_zero() * rng.gen_range(170.0..240.0),
                        life,
                        max_life: life,
                        color: gold,
                        drag: 1.3,
                        gravity_mul: 0.6,
                        size: rng.gen_range(5.0..6.5),
                        trail_interval: 0.018,
                        trail_life: 0.6,
                        seed: rng.gen_range(0.0..1.0),
                        ..default()
                    },
                );
            }
            // A small silver crackle crown at the center.
            let crown = scale_burst_count(40, budget);
            for _ in 0..crown {
                let life = rng.gen_range(0.4..0.9);
                spawn_spark(
                    budget,
                    commands,
                    scene,
                    tex,
                    pos,
                    Spark {
                        vel: shell_dir(rng) * rng.gen_range(40.0..130.0),
                        life,
                        max_life: life,
                        color: Vec3::new(0.95, 0.9, 0.8),
                        drag: 2.4,
                        size: rng.gen_range(1.6..2.4),
                        seed: rng.gen_range(0.0..1.0),
                        ..default()
                    },
                );
            }
        }
        BurstKind::Ring => {
            let n = scale_burst_count(rng.gen_range(70..110), budget);
            let speed = rng.gen_range(300.0..360.0);
            let squash = rng.gen_range(0.35..1.0);
            let tilt = rng.gen_range(0.0..TAU);
            let rot = Vec2::from_angle(tilt);
            for i in 0..n {
                let a = i as f32 / n as f32 * TAU + rng.gen_range(-0.02..0.02);
                let dir = Vec2::new(a.cos(), a.sin() * squash);
                let life = rng.gen_range(1.2..1.5);
                spawn_spark(
                    budget,
                    commands,
                    scene,
                    tex,
                    pos,
                    Spark {
                        vel: rot.rotate(dir) * speed * rng.gen_range(0.97..1.03),
                        life,
                        max_life: life,
                        color: pal.0,
                        drag: 2.0,
                        size: rng.gen_range(2.6..3.4),
                        seed: rng.gen_range(0.0..1.0),
                        ..default()
                    },
                );
            }
        }
        BurstKind::Crossette => {
            let n = scale_burst_count(rng.gen_range(18..30), budget);
            let speed = rng.gen_range(220.0..300.0);
            for _ in 0..n {
                let life = rng.gen_range(1.6..2.1);
                spawn_spark(
                    budget,
                    commands,
                    scene,
                    tex,
                    pos,
                    Spark {
                        vel: shell_dir(rng) * speed * rng.gen_range(0.9..1.1),
                        life,
                        max_life: life,
                        color: pal.0,
                        drag: 1.5,
                        size: rng.gen_range(4.0..5.0),
                        trail_interval: 0.04,
                        trail_life: 0.3,
                        split_at: rng.gen_range(0.4..0.52),
                        seed: rng.gen_range(0.0..1.0),
                        ..default()
                    },
                );
            }
        }
        BurstKind::Strobe => {
            let n = scale_burst_count(rng.gen_range(90..130), budget);
            let speed = rng.gen_range(260.0..340.0);
            // Strobes are usually silver-white, occasionally tinted.
            let color = if rng.gen_bool(0.5) {
                Vec3::new(0.95, 0.95, 1.0)
            } else {
                pal.0 * 0.5 + Vec3::splat(0.5)
            };
            for _ in 0..n {
                let life = rng.gen_range(2.2..3.1);
                spawn_spark(
                    budget,
                    commands,
                    scene,
                    tex,
                    pos,
                    Spark {
                        vel: shell_dir(rng) * speed * rng.gen_range(0.88..1.12),
                        life,
                        max_life: life,
                        color,
                        drag: 2.2,
                        gravity_mul: 0.35,
                        size: rng.gen_range(2.4..3.2),
                        strobe_hz: rng.gen_range(8.0..13.0),
                        strobe_phase: rng.gen_range(0.0..1.0),
                        seed: rng.gen_range(0.0..1.0),
                        ..default()
                    },
                );
            }
        }
        BurstKind::Mine | BurstKind::Comet | BurstKind::Spinner => {}
        BurstKind::FlyingFish => {
            // Quiet break of self-propelled fuse pieces that dart and zigzag
            // like a school of fish dispersing.
            let n = scale_burst_count(rng.gen_range(22..38), budget);
            let gold = Vec3::new(1.0, 0.72, 0.18);
            let silver = Vec3::new(0.92, 0.94, 1.0);
            let mixed = rng.gen_bool(0.55);
            for _ in 0..n {
                let dir = shell_dir(rng);
                let heading = dir.to_angle() + rng.gen_range(-0.245..0.245);
                let life = rng.gen_range(1.7..2.5);
                let color = if !mixed {
                    if rng.gen_bool(0.65) { gold } else { silver }
                } else {
                    match rng.gen_range(0..3) {
                        0 => gold,
                        1 => silver,
                        _ => pal.0,
                    }
                };
                spawn_spark(
                    budget,
                    commands,
                    scene,
                    tex,
                    pos,
                    Spark {
                        vel: dir * rng.gen_range(35.0..91.0),
                        life,
                        max_life: life,
                        color,
                        drag: rng.gen_range(1.55..2.05),
                        gravity_mul: 0.28,
                        size: rng.gen_range(2.8..4.0),
                        trail_interval: 0.018,
                        trail_life: 0.48,
                        seed: rng.gen_range(0.0..1.0),
                        brightness: rng.gen_range(1.25..1.7),
                        thrust: rng.gen_range(266.0..434.0),
                        heading,
                        wiggle_hz: rng.gen_range(4.0..8.0),
                        wiggle_amp: rng.gen_range(0.49..1.085),
                        turn: rng.gen_range(-0.98..0.98),
                        ..default()
                    },
                );
            }
        }
        BurstKind::Bees => {
            // Dense gold swarm that mills in place and crackles, like a
            // hive spilling into the sky — not a startled school of fish.
            let n = scale_burst_count(rng.gen_range(52..78), budget);
            let honey = Vec3::new(1.0, 0.78, 0.12);
            let amber = Vec3::new(1.0, 0.52, 0.08);
            let charcoal = Vec3::new(0.95, 0.62, 0.16);
            for _ in 0..n {
                let dir = shell_dir(rng);
                let heading = rng.gen_range(0.0..TAU);
                let life = rng.gen_range(1.5..2.2);
                let color = match rng.gen_range(0..10) {
                    0..=4 => honey,
                    5..=7 => amber,
                    8 => charcoal,
                    _ => pal.0 * 0.55 + honey * 0.45,
                };
                spawn_spark(
                    budget,
                    commands,
                    scene,
                    tex,
                    pos,
                    Spark {
                        vel: dir * rng.gen_range(28.0..72.0),
                        life,
                        max_life: life,
                        color,
                        drag: rng.gen_range(1.85..2.45),
                        gravity_mul: 0.24,
                        size: rng.gen_range(2.0..3.1),
                        trail_interval: 0.014,
                        trail_life: 0.28,
                        split_at: if rng.gen_bool(0.42) {
                            rng.gen_range(0.32..0.78)
                        } else {
                            0.0
                        },
                        seed: rng.gen_range(0.0..1.0),
                        brightness: rng.gen_range(1.15..1.65),
                        thrust: rng.gen_range(175.0..290.0),
                        heading,
                        wiggle_hz: rng.gen_range(10.0..18.0),
                        wiggle_amp: rng.gen_range(0.85..1.65),
                        turn: rng.gen_range(-2.8..2.8),
                        ..default()
                    },
                );
            }
        }
    }
}

/// A comet is a large star fired from the ground that leaves a thick
/// charcoal or glitter streamer and burns out at the top — no spherical
/// break. A few launches are a tight volley; some fork like a crossette.
fn spawn_comet(
    budget: &mut ParticleBudget,
    commands: &mut Commands,
    scene: Option<&SceneRoot>,
    tex: &Handle<Image>,
    rng: &mut impl Rng,
    origin: Vec2,
    apex_y: f32,
    pal: (Vec3, Vec3),
) {
    let n = match rng.gen_range(0..100) {
        0..=71 => 1,
        72..=92 => 2,
        _ => 3,
    };
    let gravity_mul = 0.74;
    let spread = rng.gen_range(0.055..0.12);
    let crossette = rng.gen_bool(0.18);
    let glitter = Vec3::new(1.0, 0.78, 0.22);
    let silver = Vec3::new(0.92, 0.94, 1.0);
    // Fade/trail envelopes start around age 0.62–0.80, so life must run
    // well past the climb or the head dies on the way up.
    const APEX_AGE: f32 = 0.66;

    if origin.y <= GROUND_Y + 40.0 {
        commands.spawn(SoundCue::Launch { x: origin.x });
        spawn_flash(
            budget,
            commands,
            scene,
            tex,
            origin + Vec2::new(0.0, 8.0),
            rng.gen_range(70.0..110.0),
            0.10,
            COMET_GOLD,
        );
    }

    let light_life = rng.gen_range(3.2..4.6);
    spawn_in_scene(
        commands,
        scene,
        (
        Transform::from_xyz(origin.x, origin.y.max(GROUND_Y + 20.0), 0.0),
        BurstLight {
            life: light_life,
            max_life: light_life,
            color: COMET_GOLD * 0.7 + Vec3::splat(0.2),
            sustain: false,
        },
        ),
    );
    commands.spawn(SoundCue::Climb {
        duration: light_life,
    });

    for _ in 0..n {
        let color = match rng.gen_range(0..10) {
            0..=4 => COMET_GOLD,
            5..=6 => glitter,
            7 => silver,
            _ => pal.0,
        };
        let dir = mine_dir(rng, spread);
        let drag = rng.gen_range(0.45..0.70);
        let (vy, t_apex) = speed_for_apex(origin.y, apex_y, drag, gravity_mul);
        let vy = vy * rng.gen_range(0.98..1.04);
        // Keep the cone tilt but use the solved vertical speed so drag
        // does not steal the last of the climb.
        let vel = Vec2::new(dir.x / dir.y.max(0.35) * vy, vy);
        let life = (t_apex / APEX_AGE * rng.gen_range(0.97..1.06)).clamp(1.2, 8.0);
        let size = rng.gen_range(6.5..8.8);
        spawn_spark(
            budget,
            commands,
            scene,
            tex,
            origin,
            Spark {
                vel,
                life,
                max_life: life,
                color,
                drag,
                gravity_mul,
                size,
                trail_interval: rng.gen_range(0.010..0.016),
                trail_life: rng.gen_range(0.62..0.92),
                split_at: if crossette {
                    rng.gen_range(0.70..0.80)
                } else {
                    0.0
                },
                seed: rng.gen_range(0.0..1.0),
                brightness: rng.gen_range(1.55..2.25),
                ..default()
            },
        );

        // Seed a streamer behind a mid-air comet so stills and the first
        // frames already show the trail, not just the head.
        if origin.y > GROUND_Y + 60.0 {
            let back = -vel.normalize_or_zero() * 16.0;
            for i in 1..=10 {
                let t = i as f32;
                spawn_trail_bit(
                    budget,
                    commands,
                    scene,
                    tex,
                    origin + back * t
                        + Vec2::new(rng.gen_range(-2.0..2.0), rng.gen_range(-2.0..2.0)),
                    vel * 0.05,
                    color,
                    rng.gen_range(0.35..0.7),
                    size * rng.gen_range(0.45..0.75),
                );
            }
        }
    }
}

/// A spinner (tourbillion) corkscrews up from the ground in a spiral of
/// sparks. Most finish with a spray at the top, like the powder wall
/// between the spin holes breaking through.
fn spawn_spinner(
    budget: &mut ParticleBudget,
    commands: &mut Commands,
    scene: Option<&SceneRoot>,
    tex: &Handle<Image>,
    rng: &mut impl Rng,
    origin: Vec2,
    apex_y: f32,
    pal: (Vec3, Vec3),
) {
    let n = if rng.gen_bool(0.28) { 2 } else { 1 };
    let gravity_mul = 0.62;
    let silver = Vec3::new(0.92, 0.94, 1.0);
    let glitter = Vec3::new(1.0, 0.78, 0.22);
    const APEX_AGE: f32 = 0.66;

    if origin.y <= GROUND_Y + 40.0 {
        commands.spawn(SoundCue::Launch { x: origin.x });
        spawn_flash(
            budget,
            commands,
            scene,
            tex,
            origin + Vec2::new(0.0, 8.0),
            rng.gen_range(55.0..90.0),
            0.09,
            COMET_GOLD,
        );
    }

    let light_life = rng.gen_range(2.8..4.2);
    spawn_in_scene(
        commands,
        scene,
        (
        Transform::from_xyz(origin.x, origin.y.max(GROUND_Y + 20.0), 0.0),
        BurstLight {
            life: light_life,
            max_life: light_life,
            color: COMET_GOLD * 0.65 + Vec3::splat(0.2),
            sustain: false,
        },
        ),
    );
    commands.spawn(SoundCue::Climb {
        duration: light_life,
    });

    for i in 0..n {
        let color = match rng.gen_range(0..10) {
            0..=4 => COMET_GOLD,
            5..=6 => glitter,
            7..=8 => silver,
            _ => pal.0,
        };
        let drag = rng.gen_range(0.50..0.75);
        let (vy, t_apex) = speed_for_apex(origin.y, apex_y, drag, gravity_mul);
        let vy = vy * rng.gen_range(0.90..1.05);
        let x_off = if n == 1 {
            rng.gen_range(-8.0..8.0)
        } else {
            (if i == 0 { -22.0 } else { 22.0 }) + rng.gen_range(-6.0..6.0)
        };
        let start = origin + Vec2::new(x_off, 0.0);
        let life = (t_apex / APEX_AGE * rng.gen_range(0.95..1.08)).clamp(1.4, 7.5);
        let size = rng.gen_range(6.2..8.2);
        let spin_sign = if rng.gen_bool(0.5) { 1.0 } else { -1.0 };
        spawn_spark(
            budget,
            commands,
            scene,
            tex,
            start,
            Spark {
                vel: Vec2::new(rng.gen_range(-28.0..28.0), vy),
                life,
                max_life: life,
                color,
                drag,
                gravity_mul,
                size,
                trail_interval: rng.gen_range(0.006..0.010),
                trail_life: rng.gen_range(0.70..1.05),
                split_at: if rng.gen_bool(0.82) {
                    rng.gen_range(0.68..0.78)
                } else {
                    0.0
                },
                seed: rng.gen_range(0.0..1.0),
                brightness: rng.gen_range(1.65..2.35),
                thrust: rng.gen_range(160.0..250.0),
                heading: std::f32::consts::FRAC_PI_2 + rng.gen_range(-0.08..0.08),
                wiggle_hz: spin_sign * rng.gen_range(5.0..8.2),
                wiggle_amp: rng.gen_range(0.42..0.62),
                turn: spin_sign * rng.gen_range(0.06..0.16),
                ..default()
            },
        );

        if origin.y > GROUND_Y + 60.0 {
            for k in 1..=12 {
                let t = k as f32;
                let a = t * 0.55;
                spawn_trail_bit(
                    budget,
                    commands,
                    scene,
                    tex,
                    start + Vec2::new(a.sin() * 10.0, -t * 14.0)
                        + Vec2::new(rng.gen_range(-1.5..1.5), rng.gen_range(-1.5..1.5)),
                    Vec2::new(a.cos() * 20.0, vy * 0.04),
                    color,
                    rng.gen_range(0.3..0.6),
                    size * rng.gen_range(0.4..0.7),
                );
            }
        }
    }
}

fn spawn_mine_spray(
    commands: &mut Commands,
    scene: Option<&SceneRoot>,
    tex: &Handle<Image>,
    rng: &mut impl Rng,
    pos: Vec2,
) {
    commands.spawn(SoundCue::Mine);
    let glow = pos + Vec2::new(0.0, 10.0);
    spawn_in_scene(
        commands,
        scene,
        (
        Sprite {
            image: tex.clone(),
            color: Color::linear_rgba(24.0, 22.0, 2.4, 1.0),
            custom_size: Some(Vec2::splat(72.0)),
            ..default()
        },
        Transform::from_xyz(glow.x, glow.y, 6.0),
        MineSpray {
            life: MINE_DURATION,
            max_life: MINE_DURATION,
            spread: rng.gen_range(0.30..0.42),
        },
        ),
    );
    spawn_in_scene(
        commands,
        scene,
        (
        Transform::from_xyz(pos.x, pos.y, 0.0),
        BurstLight {
            life: MINE_DURATION + 0.35,
            max_life: MINE_DURATION + 0.35,
            color: MINE_YELLOW * 0.85 + Vec3::splat(0.15),
            sustain: true,
        },
        ),
    );
}

fn update_mine_sprays(
    mut commands: Commands,
    time: Res<Time>,
    tex: Res<ParticleTexture>,
    scene: Option<Res<SceneRoot>>,
    mut budget: ResMut<ParticleBudget>,
    mut mines: Query<(Entity, &mut MineSpray, &mut Transform, &mut Sprite)>,
) {
    let dt = time.delta_secs();
    let now = time.elapsed_secs();
    let mut rng = thread_rng();

    for (entity, mut mine, mut tf, mut sprite) in &mut mines {
        mine.life -= dt;
        if mine.life <= 0.0 {
            commands.entity(entity).despawn();
            continue;
        }

        let age = (1.0 - mine.life / mine.max_life).clamp(0.0, 1.0);
        let gate = smoothstep(0.0, 0.12, age) * (1.0 - smoothstep(0.88, 1.0, age));
        let pulse = 0.88 + 0.12 * (now * 28.0).sin().abs();
        let glow = 24.0 * gate * pulse;
        sprite.color = Color::linear_rgba(glow, glow * 0.92, glow * 0.10, gate.max(0.08));
        tf.scale = Vec3::splat(0.75 + 0.35 * gate * pulse);

        // A little soot hangs over the mortar while the mine is running.
        if rng.gen_bool(((dt * 7.0 * gate).clamp(0.0, 0.45)) as f64) {
            spawn_smoke_puff(
                &mut budget,
                &mut commands,
                scene.as_deref(),
                &tex.0,
                tf.translation.truncate() + Vec2::new(rng.gen_range(-10.0..10.0), 8.0),
                Vec2::new(rng.gen_range(-8.0..8.0), rng.gen_range(18.0..36.0)),
                rng.gen_range(28.0..46.0),
                rng.gen_range(1.6..2.6),
                Vec3::new(0.18, 0.16, 0.12),
            );
        }

        let raw = (dt * 340.0 * gate).round() as u32;
        if raw == 0 {
            continue;
        }
        let n = scale_burst_count(raw, &budget);
        let pos = tf.translation.truncate() + Vec2::new(0.0, -6.0);
        for _ in 0..n {
            if !budget.can_spawn_spark() {
                break;
            }
            let hot = rng.gen_bool(0.22);
            let color = if hot {
                Vec3::new(1.0, 0.98, 0.42)
            } else {
                MINE_YELLOW
            };
            let trailed = rng.gen_bool(0.22);
            let life = if trailed {
                rng.gen_range(0.72..1.10)
            } else {
                rng.gen_range(0.52..0.88)
            };
            spawn_spark(
                &mut budget,
                &mut commands,
                scene.as_deref(),
                &tex.0,
                pos + Vec2::new(rng.gen_range(-3.0..3.0), rng.gen_range(0.0..8.0)),
                Spark {
                    vel: mine_dir(&mut rng, mine.spread) * rng.gen_range(420.0..640.0),
                    life,
                    max_life: life,
                    color,
                    drag: rng.gen_range(1.25..1.75),
                    gravity_mul: 0.46,
                    size: if trailed {
                        rng.gen_range(3.2..4.6)
                    } else {
                        rng.gen_range(2.0..3.2)
                    },
                    trail_interval: if trailed { 0.022 } else { 0.0 },
                    trail_life: 0.28,
                    seed: rng.gen_range(0.0..1.0),
                    brightness: rng.gen_range(2.2..3.1),
                    ..default()
                },
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Sparks
// ---------------------------------------------------------------------------

fn update_sparks(
    mut commands: Commands,
    time: Res<Time>,
    wind: Res<Wind>,
    tex: Res<ParticleTexture>,
    scene: Option<Res<SceneRoot>>,
    mut budget: ResMut<ParticleBudget>,
    mut sparks: Query<(Entity, &mut Spark, &mut Transform, &mut Sprite)>,
) {
    let dt = time.delta_secs();
    let now = time.elapsed_secs();
    let mut rng = thread_rng();

    for (entity, mut spark, mut tf, mut sprite) in &mut sparks {
        spark.life -= dt;
        if spark.life <= 0.0 || tf.translation.y < GROUND_Y {
            let climb_star = spark.size >= 6.2 && spark.trail_interval > 0.0 && spark.trail_interval <= 0.016;
            if spark.life <= 0.0 && climb_star && tf.translation.y > GROUND_Y + 40.0 {
                spawn_smoke_cloud(
                    &mut budget,
                    &mut commands,
                    scene.as_deref(),
                    &tex.0,
                    &mut rng,
                    tf.translation.truncate(),
                    spark.color,
                    5,
                    0.7,
                );
                commands.spawn(SoundCue::Break {
                    pos: tf.translation.truncate(),
                    kind: BreakSound::Quiet,
                });
            }
            budget.sparks = budget.sparks.saturating_sub(1);
            commands.entity(entity).despawn();
            continue;
        }

        // Physics — exponential drag keeps motion consistent across frame times.
        let drag = spark.drag;
        spark.vel *= (-drag * dt).exp();
        let g = GRAVITY * spark.gravity_mul * dt;
        spark.vel.y += g;
        spark.vel.x += wind.current * dt;
        if spark.thrust > 0.0 {
            spark.heading += spark.turn * dt;
            let wiggle = (now * spark.wiggle_hz * TAU + spark.seed * TAU).sin()
                * spark.wiggle_amp
                + 0.32
                    * (now * spark.wiggle_hz * 2.35 + spark.seed * 4.1).sin()
                    * spark.wiggle_amp;
            let dir = Vec2::from_angle(spark.heading + wiggle);
            let thrust = spark.thrust;
            spark.vel += dir * thrust * dt;
        }
        tf.translation.x += spark.vel.x * dt;
        tf.translation.y += spark.vel.y * dt;

        let age = 1.0 - spark.life / spark.max_life;
        let speed = spark.vel.length();

        // Crossette break, bee crackle, or a spinner's burnout spray.
        if spark.split_at > 0.0 && age >= spark.split_at {
            let pos = tf.translation.truncate();
            if spark.thrust > 0.0 && spark.size >= 5.0 {
                spawn_flash(
                    &mut budget,
                    &mut commands,
                    scene.as_deref(),
                    &tex.0,
                    pos,
                    rng.gen_range(90.0..140.0),
                    0.12,
                    spark.color,
                );
                let bits = rng.gen_range(14..22);
                for _ in 0..bits {
                    let life = rng.gen_range(0.45..0.85);
                    spawn_spark(
                        &mut budget,
                        &mut commands,
                        scene.as_deref(),
                        &tex.0,
                        pos,
                        Spark {
                            vel: spark.vel * 0.25
                                + Vec2::from_angle(rng.gen_range(0.0..TAU))
                                    * rng.gen_range(70.0..170.0),
                            life,
                            max_life: life,
                            color: spark.color,
                            drag: rng.gen_range(1.5..2.1),
                            gravity_mul: 0.55,
                            size: rng.gen_range(2.2..3.4),
                            trail_interval: 0.028,
                            trail_life: 0.32,
                            seed: rng.gen_range(0.0..1.0),
                            brightness: rng.gen_range(1.2..1.7),
                            ..default()
                        },
                    );
                }
            } else if spark.thrust > 0.0 {
                let crackle = Vec3::new(0.95, 0.92, 0.78);
                spawn_flash(
                    &mut budget,
                    &mut commands,
                    scene.as_deref(),
                    &tex.0,
                    pos,
                    rng.gen_range(22.0..38.0),
                    0.06,
                    crackle,
                );
                let bits = rng.gen_range(5..9);
                for _ in 0..bits {
                    let life = rng.gen_range(0.14..0.32);
                    spawn_spark(
                        &mut budget,
                        &mut commands,
                        scene.as_deref(),
                        &tex.0,
                        pos,
                        Spark {
                            vel: spark.vel * 0.2
                                + Vec2::from_angle(rng.gen_range(0.0..TAU))
                                    * rng.gen_range(35.0..95.0),
                            life,
                            max_life: life,
                            color: if rng.gen_bool(0.35) {
                                spark.color
                            } else {
                                crackle
                            },
                            drag: 2.6,
                            gravity_mul: 0.4,
                            size: rng.gen_range(1.2..2.0),
                            seed: rng.gen_range(0.0..1.0),
                            brightness: rng.gen_range(1.4..2.1),
                            ..default()
                        },
                    );
                }
            } else {
                spawn_flash(
                    &mut budget,
                    &mut commands,
                    scene.as_deref(),
                    &tex.0,
                    pos,
                    60.0,
                    0.1,
                    spark.color,
                );
                let base_angle = rng.gen_range(0.0..TAU);
                for i in 0..4 {
                    let a = base_angle + i as f32 * TAU / 4.0;
                    let life = rng.gen_range(0.5..0.8);
                    spawn_spark(
                        &mut budget,
                        &mut commands,
                        scene.as_deref(),
                        &tex.0,
                        pos,
                        Spark {
                            vel: spark.vel * 0.3 + Vec2::from_angle(a) * rng.gen_range(110.0..150.0),
                            life,
                            max_life: life,
                            color: spark.color,
                            drag: 1.8,
                            size: if spark.trail_interval > 0.0 { 3.6 } else { 2.6 },
                            trail_interval: if spark.trail_interval > 0.0 {
                                0.024
                            } else {
                                0.0
                            },
                            trail_life: 0.38,
                            seed: rng.gen_range(0.0..1.0),
                            brightness: spark.brightness.max(1.0),
                            ..default()
                        },
                    );
                }
            }
            budget.sparks = budget.sparks.saturating_sub(1);
            commands.entity(entity).despawn();
            continue;
        }

        // Trails — stop once the star dims; cap to one spawn per frame so hitches
        // don't clump trail bits at a single point. Flying fish keep a tail
        // almost until they burn out — the trail is the swimming body.
        let trail_until = if spark.thrust > 0.0 && spark.size >= 5.5 {
            0.90
        } else if spark.thrust > 0.0 {
            0.82
        } else if spark.size >= 6.0 && spark.trail_interval > 0.0 {
            // Comet heads keep the streamer through apogee.
            0.88
        } else if spark.gravity_mul > 0.7 {
            0.8
        } else {
            0.58
        };
        if spark.trail_interval > 0.0 && age < trail_until {
            spark.trail_timer -= dt;
            if spark.trail_timer <= 0.0 {
                spark.trail_timer += spark.trail_interval;
                let pos = tf.translation.truncate();
                let is_spinner = spark.thrust > 0.0
                    && spark.size >= 5.5
                    && spark.wiggle_amp >= 0.35;
                if is_spinner {
                    let phase = now * spark.wiggle_hz * TAU + spark.seed * TAU;
                    let along = spark.vel.normalize_or_zero();
                    let perp = Vec2::new(-along.y, along.x);
                    let radius = spark.size * 2.4;
                    let helix = perp * phase.sin() * radius;
                    // Both spin nozzles, plus loose sparks flung off the rim.
                    for &offset in &[helix, -helix] {
                        spawn_trail_bit(
                            &mut budget,
                            &mut commands,
                            scene.as_deref(),
                            &tex.0,
                            pos + offset
                                + Vec2::new(
                                    rng.gen_range(-2.2..2.2),
                                    rng.gen_range(-2.2..2.2),
                                ),
                            spark.vel * 0.08 + perp * phase.cos() * rng.gen_range(18.0..42.0),
                            spark.color,
                            spark.trail_life * rng.gen_range(0.85..1.35),
                            spark.size * rng.gen_range(0.55..0.85),
                        );
                    }
                    spawn_trail_bit(
                        &mut budget,
                        &mut commands,
                        scene.as_deref(),
                        &tex.0,
                        pos + Vec2::new(
                            rng.gen_range(-6.0..6.0),
                            rng.gen_range(-8.0..2.0),
                        ),
                        spark.vel * 0.04
                            + Vec2::new(
                                rng.gen_range(-40.0..40.0),
                                rng.gen_range(-50.0..10.0),
                            ),
                        spark.color,
                        spark.trail_life * rng.gen_range(0.9..1.45),
                        spark.size * rng.gen_range(0.35..0.6),
                    );
                    if rng.gen_bool(0.55) && budget.can_spawn_spark() {
                        let fling = perp * phase.cos() * rng.gen_range(70.0..140.0)
                            + along * rng.gen_range(-20.0..30.0);
                        let life = rng.gen_range(0.28..0.55);
                        spawn_spark(
                            &mut budget,
                            &mut commands,
                            scene.as_deref(),
                            &tex.0,
                            pos + helix * 0.6,
                            Spark {
                                vel: spark.vel * 0.15 + fling,
                                life,
                                max_life: life,
                                color: spark.color,
                                drag: rng.gen_range(1.6..2.3),
                                gravity_mul: 0.7,
                                size: rng.gen_range(1.6..2.6),
                                seed: rng.gen_range(0.0..1.0),
                                brightness: rng.gen_range(1.1..1.7),
                                ..default()
                            },
                        );
                    }
                } else if budget.can_spawn_trail() {
                    let jitter = Vec2::new(rng.gen_range(-1.5..1.5), rng.gen_range(-1.5..1.5));
                    spawn_trail_bit(
                        &mut budget,
                        &mut commands,
                        scene.as_deref(),
                        &tex.0,
                        pos + jitter,
                        spark.vel * 0.06,
                        spark.color,
                        spark.trail_life * rng.gen_range(0.7..1.3),
                        spark.size * 0.7,
                    );
                }
            }
        }

        // Appearance.
        let (rgb, alpha) = spark_color(&spark, age, speed, now);
        sprite.color = Color::linear_rgba(rgb.x, rgb.y, rgb.z, alpha);
        // Hold size steady during the fade-out so sub-pixel shrink doesn't shimmer.
        let scale = if age < 0.7 {
            0.55 + 0.45 * (1.0 - age)
        } else {
            0.685
        };
        tf.scale = Vec3::splat(scale);
    }
}

/// Color evolution of a burning star: white-hot flash at ignition, steady
/// colored burn, then a dimming orange ember before extinction.
fn spark_color(spark: &Spark, age: f32, speed: f32, now: f32) -> (Vec3, f32) {
    let smoke = spark.brightness < 0.35;
    let hot = if smoke {
        0.0
    } else {
        (1.0 - age / 0.10).clamp(0.0, 1.0)
    };
    let mut c = spark.color.lerp(Vec3::ONE, hot * 0.85);

    let ember_f = if smoke {
        0.0
    } else {
        ((age - 0.72) / 0.28).clamp(0.0, 1.0)
    };
    c = c.lerp(Vec3::new(1.0, 0.22, 0.04), ember_f * 0.65);

    // HDR intensity: ignition flash, then a steady decay.
    let mut i = 9.0 * (1.0 - age).powf(1.6) + 0.35;
    i *= 1.0 + hot * 5.0;
    i *= spark.brightness;

    // Burn flicker while the star is still bright; fade it out before the
    // ember phase so low-intensity stars don't pop frame-to-frame.
    let flicker = (now * 37.0 + spark.seed * 100.0).sin()
        * (now * 23.0 + spark.seed * 57.0).sin();
    let flicker_mix = (1.0 - age / 0.55).clamp(0.0, 1.0);
    i *= 1.0 + flicker_mix * 0.18 * flicker.abs();

    if spark.strobe_hz > 0.0 {
        let phase = (now * spark.strobe_hz + spark.strobe_phase).fract();
        let strobe_on = if phase < 0.42 { 1.8 } else { 0.02 };
        // Ease strobes into a steady ember so late-life flashes don't read as stutter.
        let strobe_mix = (1.0 - smoothstep(0.35, 0.75, age)).clamp(0.0, 1.0);
        i *= 1.0 + strobe_mix * (strobe_on - 1.0);
    }

    // One envelope drives both alpha and HDR so bloom fades smoothly instead of
    // dropping off a threshold while the sprite still moves sub-pixel distances.
    let mut fade = 1.0 - smoothstep(0.62, 0.98, age);
    // Nearly stopped embers crawl at sub-pixel speeds; fade them out faster.
    let crawl = (1.0 - (speed / 18.0).clamp(0.0, 1.0)) * smoothstep(0.48, 0.78, age);
    fade *= 1.0 - crawl * 0.55;

    (c * i * fade, fade)
}

// ---------------------------------------------------------------------------
// Trails & flashes
// ---------------------------------------------------------------------------

fn spawn_trail_bit(
    budget: &mut ParticleBudget,
    commands: &mut Commands,
    scene: Option<&SceneRoot>,
    tex: &Handle<Image>,
    pos: Vec2,
    vel: Vec2,
    color: Vec3,
    life: f32,
    size: f32,
) -> bool {
    if !budget.can_spawn_trail() {
        return false;
    }
    budget.trails += 1;
    spawn_in_scene(
        commands,
        scene,
        (
        Sprite {
            image: tex.clone(),
            color: Color::linear_rgba(color.x * 3.0, color.y * 3.0, color.z * 3.0, 1.0),
            custom_size: Some(Vec2::splat(size * 4.0)),
            ..default()
        },
        Transform::from_xyz(pos.x, pos.y, 3.0),
        TrailBit {
            vel,
            life,
            max_life: life,
            color,
        },
        ),
    );
    true
}

fn update_trails(
    mut commands: Commands,
    time: Res<Time>,
    mut budget: ResMut<ParticleBudget>,
    mut trails: Query<(Entity, &mut TrailBit, &mut Transform, &mut Sprite)>,
) {
    let dt = time.delta_secs();
    for (entity, mut bit, mut tf, mut sprite) in &mut trails {
        bit.life -= dt;
        if bit.life <= 0.0 || tf.translation.y < GROUND_Y {
            budget.trails = budget.trails.saturating_sub(1);
            commands.entity(entity).despawn();
            continue;
        }
        bit.vel *= (-1.5 * dt).exp();
        bit.vel.y += GRAVITY * 0.18 * dt;
        tf.translation.x += bit.vel.x * dt;
        tf.translation.y += bit.vel.y * dt;

        let frac = bit.life / bit.max_life; // 1 -> 0
        let ember = bit.color.lerp(Vec3::new(1.0, 0.3, 0.05), 1.0 - frac);
        // Couple intensity and alpha so trail embers don't pop in/out of bloom.
        let fade = frac * smoothstep(0.0, 0.25, frac);
        let i = 2.6 * fade;
        sprite.color = Color::linear_rgba(ember.x * i, ember.y * i, ember.z * i, fade);
        // Hold size during the fade-out — shrinking trail sprites shimmer when slow.
        let scale = if frac > 0.35 { 0.4 + 0.6 * frac } else { 0.61 };
        tf.scale = Vec3::splat(scale);
    }
}

fn spawn_smoke_cloud(
    budget: &mut ParticleBudget,
    commands: &mut Commands,
    scene: Option<&SceneRoot>,
    tex: &Handle<Image>,
    rng: &mut impl Rng,
    pos: Vec2,
    tint: Vec3,
    count: u32,
    life_mul: f32,
) {
    for _ in 0..count {
        let offset = Vec2::new(rng.gen_range(-18.0..18.0), rng.gen_range(-12.0..16.0));
        spawn_smoke_puff(
            budget,
            commands,
            scene,
            tex,
            pos + offset,
            Vec2::new(rng.gen_range(-16.0..16.0), rng.gen_range(8.0..28.0)),
            rng.gen_range(46.0..86.0),
            rng.gen_range(3.4..5.8) * life_mul,
            Vec3::new(0.10, 0.10, 0.11).lerp(tint, 0.08),
        );
    }
}

fn spawn_smoke_puff(
    budget: &mut ParticleBudget,
    commands: &mut Commands,
    scene: Option<&SceneRoot>,
    tex: &Handle<Image>,
    pos: Vec2,
    vel: Vec2,
    size: f32,
    life: f32,
    tint: Vec3,
) -> bool {
    if !budget.can_spawn_smoke() {
        return false;
    }
    budget.smoke += 1;
    spawn_in_scene(
        commands,
        scene,
        (
            Sprite {
                image: tex.clone(),
                color: Color::linear_rgba(tint.x, tint.y, tint.z, 0.0),
                custom_size: Some(Vec2::splat(size)),
                ..default()
            },
            Transform::from_xyz(pos.x, pos.y, 3.5),
            Smoke {
                vel,
                life,
                max_life: life,
                tint,
            },
        ),
    );
    true
}

fn update_smoke(
    mut commands: Commands,
    time: Res<Time>,
    wind: Res<Wind>,
    mut budget: ResMut<ParticleBudget>,
    mut smoke: Query<(Entity, &mut Smoke, &mut Transform, &mut Sprite)>,
) {
    let dt = time.delta_secs();
    for (entity, mut puff, mut tf, mut sprite) in &mut smoke {
        puff.life -= dt;
        if puff.life <= 0.0 {
            budget.smoke = budget.smoke.saturating_sub(1);
            commands.entity(entity).despawn();
            continue;
        }
        puff.vel *= (-0.35 * dt).exp();
        puff.vel.x += wind.current * 0.55 * dt;
        puff.vel.y += 6.0 * dt;
        tf.translation.x += puff.vel.x * dt;
        tf.translation.y += puff.vel.y * dt;

        let age = 1.0 - puff.life / puff.max_life;
        let fade_in = smoothstep(0.0, 0.12, age);
        let fade_out = 1.0 - smoothstep(0.45, 1.0, age);
        let alpha = 0.34 * fade_in * fade_out;
        sprite.color = Color::linear_rgba(puff.tint.x, puff.tint.y, puff.tint.z, alpha);
        let grow = 1.0 + age * 0.85;
        tf.scale = Vec3::splat(grow);
    }
}

fn light_smoke(
    lights: Query<(&BurstLight, &Transform)>,
    mut smoke: Query<(&Smoke, &Transform, &mut Sprite)>,
) {
    let sources: Vec<(Vec2, Vec3, f32)> = lights
        .iter()
        .map(|(light, tf)| {
            let t = 1.0 - light.life / light.max_life.max(0.001);
            let env = if light.sustain {
                1.0
            } else if t < 0.08 {
                (t / 0.08) * 1.4
            } else {
                1.4 * (1.0 - (t - 0.08) / 0.92).powi(2)
            };
            (tf.translation.truncate(), light.color * env, env)
        })
        .collect();
    if sources.is_empty() {
        return;
    }

    const R2: f32 = 380.0 * 380.0;
    for (puff, tf, mut sprite) in &mut smoke {
        let mut lit = Vec3::ZERO;
        let pos = tf.translation.truncate();
        for (light_pos, color, _) in &sources {
            let d2 = pos.distance_squared(*light_pos);
            lit += *color * (R2 / (d2 + R2));
        }
        let age = 1.0 - puff.life / puff.max_life;
        let fade_in = smoothstep(0.0, 0.12, age);
        let fade_out = 1.0 - smoothstep(0.45, 1.0, age);
        let alpha = 0.34 * fade_in * fade_out;
        let rgb = puff.tint + lit * 0.22;
        sprite.color = Color::linear_rgba(rgb.x, rgb.y, rgb.z, alpha);
    }
}

fn update_flashes(
    mut commands: Commands,
    time: Res<Time>,
    mut budget: ResMut<ParticleBudget>,
    mut flashes: Query<(Entity, &mut Flash, &mut Transform, &mut Sprite)>,
) {
    let dt = time.delta_secs();
    for (entity, mut flash, mut tf, mut sprite) in &mut flashes {
        flash.life -= dt;
        if flash.life <= 0.0 {
            budget.flashes = budget.flashes.saturating_sub(1);
            commands.entity(entity).despawn();
            continue;
        }
        let frac = flash.life / flash.max_life; // 1 -> 0
        let i = 10.0 * frac * frac;
        let c = flash.color;
        sprite.color = Color::linear_rgba(c.x * i, c.y * i, c.z * i, frac);
        tf.scale = Vec3::splat(1.0 + 0.8 * (1.0 - frac));
    }
}

/// Tints the foreground hills with the light of active bursts: each burst
/// leaves a `BurstLight` whose color is splatted onto the ridge-top vertex
/// colors with distance falloff, brightest at the ridgeline and fading
/// partway down the face.
fn light_foreground_hills(
    mut commands: Commands,
    time: Res<Time>,
    cfg: Res<FgHillsLighting>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut lights: Query<(Entity, &mut BurstLight, &Transform)>,
    mut was_lit: Local<bool>,
    mut frame: Local<u32>,
) {
    let dt = time.delta_secs();
    *frame = frame.wrapping_add(1);

    let mut active: Vec<(Vec2, Vec3)> = Vec::new();
    for (entity, mut light, tf) in &mut lights {
        light.life -= dt;
        if light.life <= 0.0 {
            commands.entity(entity).despawn();
            continue;
        }
        let t = 1.0 - light.life / light.max_life;
        let env = if light.sustain {
            let rise = smoothstep(0.0, 0.16, t);
            let fade = smoothstep(0.88, 1.0, t);
            1.0 * rise * (1.0 - fade)
        } else if t < 0.08 {
            (t / 0.08) * 1.6
        } else {
            1.6 * (1.0 - (t - 0.08) / 0.92).powi(2)
        };
        active.push((tf.translation.truncate(), light.color * env));
    }

    if active.is_empty() && !*was_lit {
        return;
    }
    *was_lit = !active.is_empty();

    // Under heavy load, update hill lighting every other frame and keep only
    // the brightest sources.
    if active.len() > 6 && *frame % 2 == 1 {
        return;
    }
    if active.len() > 12 {
        active.select_nth_unstable_by(12, |a, b| {
            let la = a.1.x + a.1.y + a.1.z;
            let lb = b.1.x + b.1.y + b.1.z;
            lb.partial_cmp(&la).unwrap_or(std::cmp::Ordering::Equal)
        });
        active.truncate(12);
    }

    let Some(mut mesh) = meshes.get_mut(&cfg.mesh) else {
        return;
    };
    let mut colors = cfg.base_colors.clone();

    const R2: f32 = 520.0 * 520.0;
    for (i, top) in cfg.columns.iter().enumerate() {
        let mut lum = Vec3::ZERO;
        for (pos, color) in &active {
            let d2 = top.distance_squared(*pos);
            lum += *color * (R2 / (d2 + R2));
        }
        lum *= 0.045 * cfg.albedo[i];
        let base = i * 3;
        // Ridge top gets full light, the mid row a fraction, bottom stays dark.
        for (row, k) in [(0usize, 1.0f32), (1, 0.30)] {
            let c = &mut colors[base + row];
            c[0] += lum.x * k;
            c[1] += lum.y * k;
            c[2] += lum.z * k;
        }
    }

    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
}

fn spawn_sky_star(
    commands: &mut Commands,
    scene: Option<&SceneRoot>,
    tex: &Handle<Image>,
    rng: &mut impl Rng,
    y_min: f32,
    y_max: f32,
) {
    let x = rng.gen_range(-1600.0..1600.0);
    let y = rng.gen_range(y_min..y_max);
    let size = rng.gen_range(0.8..2.4);
    let base = rng.gen_range(0.15..0.8);
    spawn_in_scene(
        commands,
        scene,
        (
            Sprite {
                image: tex.clone(),
                color: Color::linear_rgba(base, base, base * 1.1, 1.0),
                custom_size: Some(Vec2::splat(size * 3.0)),
                ..default()
            },
            Transform::from_xyz(x, y, 0.0),
            Star {
                phase: rng.gen_range(0.0..TAU),
                speed: rng.gen_range(0.5..2.5),
                base,
            },
        ),
    );
}

fn spawn_satellite(
    commands: &mut Commands,
    scene: Option<&SceneRoot>,
    tex: &Handle<Image>,
    rng: &mut impl Rng,
    x: f32,
    y: f32,
    from_left: bool,
) {
    // Sized so a pass crosses the ~1280-unit view in roughly 30 seconds.
    let speed = rng.gen_range(38.0..50.0);
    let vx = if from_left { speed } else { -speed };
    let vy = rng.gen_range(-5.0..5.0);
    let base = rng.gen_range(0.06..0.20);
    spawn_in_scene(
        commands,
        scene,
        (
            Sprite {
                image: tex.clone(),
                color: Color::linear_rgba(base, base, base * 1.05, 1.0),
                custom_size: Some(Vec2::splat(4.5)),
                ..default()
            },
            Transform::from_xyz(x, y, 0.5),
            Satellite {
                vel: Vec2::new(vx, vy),
                base,
                phase: rng.gen_range(0.0..TAU),
            },
        ),
    );
}

fn spawn_satellites(
    mut commands: Commands,
    time: Res<Time>,
    mut spawner: ResMut<SatelliteSpawner>,
    tex: Res<ParticleTexture>,
    scene: Option<Res<SceneRoot>>,
    existing: Query<&Satellite>,
) {
    spawner.timer.tick(time.delta());
    if !spawner.timer.is_finished() {
        return;
    }
    let mut rng = thread_rng();
    spawner
        .timer
        .set_duration(Duration::from_secs_f32(rng.gen_range(10.0..28.0)));
    spawner.timer.reset();

    if existing.iter().count() >= MAX_SATELLITES {
        return;
    }

    // Just outside the widest plausible view (ultrawide fullscreen ~ ±930),
    // so they enter the frame within a few seconds of spawning.
    let from_left = rng.gen_bool(0.5);
    let x = if from_left { -980.0 } else { 980.0 };
    let y = rng.gen_range(120.0..STAR_MAX_Y - 150.0);
    spawn_satellite(
        &mut commands,
        scene.as_deref(),
        &tex.0,
        &mut rng,
        x,
        y,
        from_left,
    );
}

fn update_satellites(
    mut commands: Commands,
    time: Res<Time>,
    mut sats: Query<(Entity, &Satellite, &mut Transform, &mut Sprite)>,
) {
    let dt = time.delta_secs();
    let t = time.elapsed_secs();
    for (entity, sat, mut tf, mut sprite) in &mut sats {
        tf.translation.x += sat.vel.x * dt;
        tf.translation.y += sat.vel.y * dt;
        if tf.translation.x.abs() > 1030.0 {
            commands.entity(entity).despawn();
            continue;
        }
        // Slow shimmer, like a tumbling body catching sunlight.
        let b = sat.base * (0.75 + 0.25 * (t * 0.9 + sat.phase).sin());
        sprite.color = Color::linear_rgba(b, b, b * 1.05, 1.0);
    }
}

fn twinkle_stars(time: Res<Time>, mut stars: Query<(&Star, &mut Sprite)>) {
    let t = time.elapsed_secs();
    for (star, mut sprite) in &mut stars {
        let b = star.base * (0.75 + 0.25 * (t * star.speed + star.phase).sin());
        sprite.color = Color::linear_rgba(b, b, b * 1.1, 1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apex_solver_climbs_higher_when_asked() {
        let (low_v, low_t) = speed_for_apex(GROUND_Y, 80.0, SHELL_DRAG, 1.0);
        let (high_v, high_t) = speed_for_apex(GROUND_Y, 360.0, SHELL_DRAG, 1.0);
        assert!(high_v > low_v);
        assert!(high_t > low_t);
        assert!(low_t > 0.0);
    }

    #[test]
    fn ridge_height_interpolates_between_columns() {
        let columns = [Vec2::new(0.0, 10.0), Vec2::new(10.0, 30.0)];
        assert!((ridge_y_at(&columns, 0.0) - 10.0).abs() < 0.001);
        assert!((ridge_y_at(&columns, 5.0) - 20.0).abs() < 0.001);
        assert!((ridge_y_at(&columns, 10.0) - 30.0).abs() < 0.001);
        assert!((ridge_y_at(&[], 0.0) - (GROUND_Y + 16.0)).abs() < 0.001);
    }
}
