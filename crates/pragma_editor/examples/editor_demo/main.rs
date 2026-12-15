//! `editor_demo`: the editor shell headless — a runtime `App` with the transform hierarchy, a
//! small game and the `EditorModule`; the panels drawn by the UI's immediate facade and a
//! software rasterizer; the viewport through a software implementation of the viewport contract
//! (`host.rs`), standing in for the engine's renderer.
//!
//! A scripted session selects the crate in the hierarchy, drags it with the translate gizmo,
//! edits its position in the inspector, rotates it with the rotate gizmo, undoes all three edits
//! (the world returns to its start exactly), redoes two, picks the pillar in the viewport, focuses
//! on it, plays the simulation while dollying and orbiting the camera, pauses and steps it. It writes:
//!
//! - `01_select.png` … `09_paused_step.png`: screenshots of the steps, and `editor@2x.png`;
//! - `frames/frame_NNNN.png`: every frame, for a video (`ffmpeg`);
//! - `log.txt`: the log panel's records.
//!
//! ```text
//! cargo run --release -p pragma_editor --example editor_demo -- [output-dir]
//! ```

// An example: failures are reported by `main`; indexing is on buffers it sized itself.
#![allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::cast_possible_wrap,
    clippy::needless_range_loop,
    clippy::chunks_exact_to_as_chunks,
    clippy::too_many_lines,
    missing_docs
)]

mod host;
mod raster;
mod scene;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use pragma_editor::core::pragma_runtime::prelude::*;
use pragma_editor::core::{LogFilter, LogLevel};
use pragma_editor::prelude::*;
use pragma_editor::{Editor, EditorModule, EditorResource};
use pragma_math::{Quat, Vec3};
use pragma_ui::core::geometry::{Rect, Size, Vec2};
use pragma_ui::core::input::{
    InputEvent, Key, KeyEvent, Modifiers, PointerButton, PointerEvent, WheelDelta, WheelEvent,
};
use pragma_ui::core::texture::{TextureFormat, TexturePage};
use pragma_ui::prelude::{Ui, UiInput, UiSettings};
use tracing_subscriber::layer::SubscriberExt;

use host::SoftViewport;

const WINDOW: Size = Size {
    width: 1280.0,
    height: 800.0,
};
const FRAMES: u32 = 392;
const BACKGROUND: [u8; 4] = [0x16, 0x18, 0x1d, 255];

/// The script's targets this frame, in logical pixels.
struct Targets {
    row_crate: Option<Vec2>,
    gizmo_x: Option<Vec2>,
    ring_y: Option<Vec2>,
    field_y: Option<Vec2>,
    undo: Option<Vec2>,
    mode: Option<Vec2>,
    play: Option<Vec2>,
    step: Option<Vec2>,
    pillar: Option<Vec2>,
    viewport_center: Option<Vec2>,
}

fn center(ui: &Ui, n: Option<pragma_ui::core::id::NodeId>) -> Option<Vec2> {
    n.and_then(|n| ui.rect(n)).map(Rect::center)
}

/// A world point to logical UI coordinates through the viewport.
fn world_to_ui(ed: &Editor, _ui: &Ui, p: Vec3) -> Option<Vec2> {
    let rect = ed.nodes().viewport.as_ref()?.rect;
    let (x, y, _) = ed.camera.view().project(ed.viewport_size(), p)?;
    let s = ed.viewport_size().width as f32 / rect.width();
    Some(Vec2::new(rect.min.x + x / s, rect.min.y + y / s))
}

/// The center-left of a hierarchy row (all parents are expanded).
fn tree_row(
    ed: &Editor,
    ui: &Ui,
    world: &pragma_editor::core::pragma_ecs::World,
    e: pragma_editor::core::pragma_ecs::Entity,
) -> Option<Vec2> {
    let (list, _) = ed.nodes().tree_list?;
    let list = ui.rect(list)?;
    let i = pragma_editor::panels::hierarchy_rows(world)
        .iter()
        .position(|r| r.entity == e)?;
    let r = ed.nodes().tree_row_rect(list, i);
    Some(Vec2::new(r.min.x + 60.0, r.center().y))
}

/// A point in the value column of an inspector row, `fx` across it.
fn grid_value(ed: &Editor, ui: &Ui, path: &str, fx: f32) -> Option<Vec2> {
    let row = ed.nodes().field(path)?;
    let tree = ui.tree();
    let name = tree.first_child(row)?;
    let value = tree.next_sibling(name)?;
    let r = ui.rect(value)?;
    Some(Vec2::new(r.min.x + r.width() * fx, r.center().y))
}

fn lerp(a: Vec2, b: Vec2, k: f32) -> Vec2 {
    let k = k.clamp(0.0, 1.0);
    let k = k * k * (3.0 - 2.0 * k);
    Vec2::new(a.x + (b.x - a.x) * k, a.y + (b.y - a.y) * k)
}

struct Script {
    pointer: Vec2,
    /// Where a glide started.
    from: Vec2,
    drag_start: Option<Vec2>,
    gizmo_origin: Option<Vec3>,
    /// The gizmo's origin and world size this frame.
    gizmo: Option<(Vec3, f32)>,
}

fn mv(p: Vec2) -> InputEvent {
    PointerEvent::moved(p).into()
}
fn down(p: Vec2) -> InputEvent {
    PointerEvent::pressed(p, PointerButton::Primary).into()
}
fn up(p: Vec2) -> InputEvent {
    PointerEvent::released(p, PointerButton::Primary).into()
}
fn ctrl(c: char) -> InputEvent {
    KeyEvent::pressed(Key::Character(c))
        .with_modifiers(Modifiers::CTRL)
        .into()
}

impl Script {
    /// Glides from where the pointer was at `start` to `to` over `start..=end`.
    fn glide(
        &mut self,
        frame: u32,
        start: u32,
        end: u32,
        to: Option<Vec2>,
        ev: &mut Vec<InputEvent>,
    ) {
        if frame == start {
            self.from = self.pointer;
        }
        if let Some(to) = to {
            let k = (frame - start + 1) as f32 / (end - start + 1) as f32;
            self.pointer = lerp(self.from, to, k);
            ev.push(mv(self.pointer));
        }
    }

    fn click(&mut self, ev: &mut Vec<InputEvent>) {
        ev.push(down(self.pointer));
        ev.push(up(self.pointer));
    }

    fn events(
        &mut self,
        frame: u32,
        t: &Targets,
        ed: &Editor,
        ui: &Ui,
        scene: &scene::Scene,
    ) -> Vec<InputEvent> {
        let mut ev = Vec::new();
        match frame {
            // Select the crate in the hierarchy.
            15..=34 => self.glide(frame, 15, 34, t.row_crate, &mut ev),
            36 => self.click(&mut ev),
            // The translate gizmo: press the X handle and drag two units along it.
            42..=59 => self.glide(frame, 42, 59, t.gizmo_x, &mut ev),
            61 => {
                ev.push(down(self.pointer));
                self.drag_start = Some(self.pointer);
                self.gizmo_origin = self.gizmo.map(|g| g.0);
            }
            62..=95 => {
                if let Some(o) = self.gizmo_origin {
                    let k = (frame - 61) as f32 / 34.0;
                    let k = k * k * (3.0 - 2.0 * k);
                    let handle = self.gizmo.map_or(0.0, |g| g.1 * 0.7);
                    if let Some(p) = world_to_ui(ed, ui, o + Vec3::X * (handle + 2.0 * k)) {
                        self.pointer = p;
                        ev.push(mv(p));
                    }
                }
            }
            97 => ev.push(up(self.pointer)),
            // The inspector: drag translation.Y to the right.
            102..=121 => self.glide(frame, 102, 121, t.field_y, &mut ev),
            123 => {
                ev.push(down(self.pointer));
                self.drag_start = Some(self.pointer);
            }
            124..=146 => {
                if let Some(s) = self.drag_start {
                    self.pointer = Vec2::new(s.x + (frame - 123) as f32 * 2.0, s.y);
                    ev.push(mv(self.pointer));
                }
            }
            148 => ev.push(up(self.pointer)),
            // Rotate mode from the toolbar, then drag the Y ring by 45°.
            152..=165 => self.glide(frame, 152, 165, t.mode, &mut ev),
            167 => self.click(&mut ev),
            171..=186 => self.glide(frame, 171, 186, t.ring_y, &mut ev),
            188 => {
                ev.push(down(self.pointer));
                self.gizmo_origin = self.gizmo.map(|g| g.0);
            }
            189..=212 => {
                if let (Some(o), Some(scale)) = (self.gizmo_origin, self.gizmo.map(|g| g.1)) {
                    let k = (frame - 188) as f32 / 24.0;
                    let a = Quat::from_rotation_y((-45.0 * k).to_radians());
                    let start = Vec3::new(1.0, 0.0, 1.0).normalize_or(Vec3::X) * scale;
                    if let Some(p) = world_to_ui(ed, ui, o + a * start) {
                        self.pointer = p;
                        ev.push(mv(p));
                    }
                }
            }
            214 => ev.push(up(self.pointer)),
            // Undo the three edits with the toolbar button.
            218..=230 => self.glide(frame, 218, 230, t.undo, &mut ev),
            232 | 240 | 248 => self.click(&mut ev),
            // Redo two with Ctrl+Y.
            258 | 264 => ev.push(ctrl('y')),
            // Pick the pillar in the viewport, then focus on it (F).
            270..=285 => self.glide(frame, 270, 285, t.pillar, &mut ev),
            287 => self.click(&mut ev),
            294 => ev.push(KeyEvent::pressed(Key::Character('f')).into()),
            // Back to the translate gizmo (W), play, pause, step.
            306 => ev.push(KeyEvent::pressed(Key::Character('w')).into()),
            310..=322 => self.glide(frame, 310, 322, t.play, &mut ev),
            324 => self.click(&mut ev),
            // While it plays: dolly out with the wheel and orbit with the secondary button.
            326..=332 => self.glide(frame, 326, 332, t.viewport_center, &mut ev),
            333..=344 => {
                ev.push(
                    WheelEvent::new(self.pointer, WheelDelta::Lines(Vec2::new(0.0, -0.55))).into(),
                );
            }
            346 => ev.push(PointerEvent::pressed(self.pointer, PointerButton::Secondary).into()),
            347..=362 => {
                self.pointer = Vec2::new(self.pointer.x - 7.0, self.pointer.y + 0.6);
                ev.push(mv(self.pointer));
            }
            363 => ev.push(PointerEvent::released(self.pointer, PointerButton::Secondary).into()),
            // Pause and step.
            364..=370 => self.glide(frame, 364, 370, t.play, &mut ev),
            371 => self.click(&mut ev),
            372..=376 => self.glide(frame, 372, 376, t.step, &mut ev),
            377 => self.click(&mut ev),
            _ => {}
        }
        let _ = scene;
        ev
    }
}

struct Shot {
    frame: u32,
    name: &'static str,
}

const SHOTS: &[Shot] = &[
    Shot {
        frame: 40,
        name: "01_select",
    },
    Shot {
        frame: 85,
        name: "02_gizmo_move",
    },
    Shot {
        frame: 150,
        name: "03_inspector",
    },
    Shot {
        frame: 205,
        name: "04_gizmo_rotate",
    },
    Shot {
        frame: 252,
        name: "05_undo",
    },
    Shot {
        frame: 268,
        name: "06_redo",
    },
    Shot {
        frame: 305,
        name: "07_pick_focus",
    },
    Shot {
        frame: 362,
        name: "08_play_orbit",
    },
    Shot {
        frame: 390,
        name: "09_paused_step",
    },
];

fn transform_of(app: &App, e: pragma_editor::core::pragma_ecs::Entity) -> Option<Transform> {
    app.world().get::<Transform>(e).copied()
}

fn run(out: &Path) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    std::fs::create_dir_all(out.join("frames"))?;
    let mut editor = Editor::new();
    editor.bounds = scene::shape_bounds;
    editor.camera = EditorCamera::new(Vec3::new(0.0, 0.8, 0.0), 32.0, -24.0, 11.0);
    let log = editor.log.clone();
    let subscriber = tracing_subscriber::registry().with(log.layer());
    let _guard = tracing::subscriber::set_default(subscriber);

    let time = TimeConfig::default().with_fixed_dt(Duration::from_micros(16_667));
    let mut app = App::builder(AppConfig::default().with_workers(2).with_time(time))?
        .module(TransformModule::default())?
        .module(scene::Game)?
        .module(EditorModule::new(editor))?
        .build()?;
    let scene = scene::spawn(app.world_mut())?;
    app.start()?;
    tracing::info!(target: "demo", "editor_demo: {FRAMES} frames scripted");

    let mut ui = Ui::new(UiSettings::default())?;
    let mut host = SoftViewport::new();
    let mut script = Script {
        pointer: Vec2::new(640.0, 760.0),
        from: Vec2::new(640.0, 760.0),
        drag_start: None,
        gizmo_origin: None,
        gizmo: None,
    };
    let mut input = FrameInput::new();
    let dt = 1.0 / 30.0;
    let start_crate = transform_of(&app, scene.crate_box).ok_or("no crate")?;
    let mut checks: Vec<String> = Vec::new();
    let mut edited_crate = None;
    let mut after_two_edits = None;

    for frame in 0..FRAMES {
        let mut res = app
            .world_mut()
            .remove_resource::<EditorResource>()
            .ok_or("the editor resource is missing")?;
        let ed = &mut res.0;
        let targets = Targets {
            row_crate: tree_row(ed, &ui, app.world(), scene.crate_box),
            gizmo_x: None,
            ring_y: None,
            field_y: grid_value(ed, &ui, "pragma.Transform.translation", 0.5),
            undo: center(&ui, ed.nodes().button("undo")),
            mode: center(&ui, ed.nodes().button("mode")),
            play: center(&ui, ed.nodes().button("play")),
            step: center(&ui, ed.nodes().button("step")),
            viewport_center: ed.nodes().viewport.as_ref().map(|v| v.rect.center()),
            pillar: app
                .world()
                .get::<GlobalTransform>(scene.pillar)
                .and_then(|g| world_to_ui(ed, &ui, g.translation() + Vec3::new(0.0, -0.4, 0.0))),
        };
        let gizmo = ed.gizmo_frame(app.world());
        script.gizmo = gizmo.map(|f| (f.origin, f.scale));
        let targets = Targets {
            gizmo_x: gizmo.and_then(|f| world_to_ui(ed, &ui, f.origin + Vec3::X * f.scale * 0.7)),
            ring_y: gizmo.and_then(|f| {
                let p = Vec3::new(1.0, 0.0, 1.0).normalize_or(Vec3::X) * f.scale;
                world_to_ui(ed, &ui, f.origin + p)
            }),
            ..targets
        };
        let events = script.events(frame, &targets, ed, &ui, &scene);

        ed.handle_input(&events, &ui, app.world(), &mut host, dt);
        host.sync(app.world());
        if let Err(e) = ed.render_viewport(&mut host, app.world()) {
            tracing::warn!(target: "demo", "viewport: {e}");
        }
        let size = ed.viewport_size();
        // The engine's UI bridge would map Editor::VIEWPORT_TEXTURE to its render texture.
        let texture = TexturePage::from_pixels(
            size.width,
            size.height,
            TextureFormat::Rgba8,
            host.image.clone(),
        )?;

        let ui_input = UiInput::new(f64::from(frame) * f64::from(dt), WINDOW)
            .with_dt(dt)
            .with_events(&events);
        let world = app.world();
        let output = ui.frame_with(app.pool(), &ui_input, |im| ed.ui(im, world))?;
        let mut canvas = raster::Canvas::new(WINDOW.width as u32, WINDOW.height as u32, BACKGROUND);
        raster::draw_with_externals(
            &mut canvas,
            output.mesh,
            &output.textures,
            &[(Editor::VIEWPORT_TEXTURE, &texture)],
        );
        for w in output.report.warnings() {
            eprintln!("frame {frame}: {w}");
        }
        input.control.extend(ed.take_control_events());
        app.world_mut().insert_resource(res);

        // Screenshots (without the cursor) and the video frame (with it).
        if let Some(shot) = SHOTS.iter().find(|s| s.frame == frame) {
            raster::save_png(&canvas, &out.join(format!("{}.png", shot.name)))?;
        }
        let mut with_cursor = raster::Canvas {
            width: canvas.width,
            height: canvas.height,
            pixels: canvas.pixels.clone(),
        };
        raster::draw_cursor(&mut with_cursor, script.pointer.x, script.pointer.y, 1.0);
        raster::save_png(
            &with_cursor,
            &out.join(format!("frames/frame_{frame:04}.png")),
        )?;

        // The runtime frame: the editor's requests apply in PostUpdate.
        input.now = Duration::from_secs_f64(f64::from(frame + 1) * f64::from(dt));
        app.frame(&mut input)?;
        input.clear();

        // Checks of the session.
        match frame {
            100 => edited_crate = transform_of(&app, scene.crate_box),
            216 => {
                after_two_edits = None;
                let t = transform_of(&app, scene.crate_box).ok_or("no crate")?;
                checks.push(format!(
                    "after move, inspector and rotate: crate at {:?}",
                    t.translation
                ));
                let ed = &app
                    .world()
                    .resource::<EditorResource>()
                    .ok_or("no editor")?
                    .0;
                checks.push(format!(
                    "history: {:?}",
                    ed.history.history().collect::<Vec<_>>()
                ));
                if ed.history.undo_len() != 3 {
                    return Err(
                        format!("expected 3 undo steps, got {}", ed.history.undo_len()).into(),
                    );
                }
            }
            250 => {
                let t = transform_of(&app, scene.crate_box).ok_or("no crate")?;
                if t != start_crate {
                    return Err(format!(
                        "undo did not restore the crate: {t:?} vs {start_crate:?}"
                    )
                    .into());
                }
                checks.push("three undos restored the crate's transform exactly".into());
            }
            266 => {
                let t = transform_of(&app, scene.crate_box).ok_or("no crate")?;
                after_two_edits = Some(t);
                let moved = edited_crate.ok_or("no edited state")?;
                if (t.translation.x - moved.translation.x).abs() > 1e-5
                    || t.translation.y <= moved.translation.y
                {
                    return Err(format!("redo mismatch: {t:?}").into());
                }
                checks.push(format!("two redos: crate at {:?}", t.translation));
            }
            300 => {
                let ed = &app
                    .world()
                    .resource::<EditorResource>()
                    .ok_or("no editor")?
                    .0;
                if ed.selection.primary() != Some(scene.pillar) {
                    return Err("the viewport pick did not select the pillar".into());
                }
                checks.push(format!(
                    "viewport pick selected the pillar ({} picks answered)",
                    host.picks_answered
                ));
            }
            _ => {}
        }
    }
    let fan = transform_of(&app, scene.fan).ok_or("no fan")?;
    if fan.rotation == Quat::IDENTITY {
        return Err("the fan did not spin while playing".into());
    }
    checks.push(format!("the fan spun while playing: {:?}", fan.rotation));
    let _ = after_two_edits;

    // The hero shot at 2× and the log.
    {
        let mut res = app
            .world_mut()
            .remove_resource::<EditorResource>()
            .ok_or("no editor")?;
        let ed = &mut res.0;
        let mut ui2 = Ui::new(UiSettings::default())?;
        let size = ed.viewport_size();
        let texture = TexturePage::from_pixels(
            size.width,
            size.height,
            TextureFormat::Rgba8,
            host.image.clone(),
        )?;
        let world = app.world();
        for f in 0..3 {
            let ui_input = UiInput::new(f64::from(f) / 30.0, WINDOW).with_scale_factor(2.0);
            let output = ui2.frame_with(app.pool(), &ui_input, |im| ed.ui(im, world))?;
            if f == 2 {
                let mut canvas = raster::Canvas::new(
                    WINDOW.width as u32 * 2,
                    WINDOW.height as u32 * 2,
                    BACKGROUND,
                );
                raster::draw_with_externals(
                    &mut canvas,
                    output.mesh,
                    &output.textures,
                    &[(Editor::VIEWPORT_TEXTURE, &texture)],
                );
                raster::save_png(&canvas, &out.join("editor@2x.png"))?;
            }
        }
        let lines: Vec<String> = log
            .snapshot(&LogFilter::all())
            .iter()
            .map(|r| format!("{:>5} {} {}", r.level.name(), r.target, r.message))
            .collect();
        std::fs::write(out.join("log.txt"), lines.join("\n"))?;
        checks.push(format!(
            "log: {} records, {} warnings, {} errors; editor errors {}",
            log.len(),
            log.count(LogLevel::Warn),
            log.count(LogLevel::Error),
            ed.errors()
        ));
        app.world_mut().insert_resource(res);
    }
    app.stop()?;
    Ok(checks)
}

fn main() -> ExitCode {
    let out = PathBuf::from(
        std::env::args()
            .nth(1)
            .unwrap_or_else(|| "target/editor_demo".into()),
    );
    match run(&out) {
        Ok(checks) => {
            for c in checks {
                println!("editor_demo: {c}");
            }
            println!("editor_demo: {FRAMES} frames written to {}", out.display());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("editor_demo: {e}");
            ExitCode::FAILURE
        }
    }
}
