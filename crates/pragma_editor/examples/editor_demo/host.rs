//! A software implementation of the viewport contract: what pragma.engine does with the renderer
//! (a view into a texture, a pick pass, debug lines), done on the CPU for headless screenshots.
//!
//! Boxes are rasterized with a depth buffer and an entity-id buffer at 2× supersampling; the
//! selection outline is found on the id buffer; overlay lines are drawn over the scene; picks
//! read the id buffer of the last rendered frame and answer one poll later, like a GPU read-back.

use std::collections::VecDeque;

use pragma_editor::core::SceneId;
use pragma_editor::core::pragma_ecs::{Query, World};
use pragma_editor::core::pragma_runtime::prelude::GlobalTransform;
use pragma_editor::prelude::*;
use pragma_math::{Mat4, Vec3, Vec4};

use crate::scene::Shape;

const SS: u32 = 2;

struct Item {
    entity: SceneId,
    world: Mat4,
    half: Vec3,
    color: Vec3,
}

/// The software viewport.
pub struct SoftViewport {
    items: Vec<Item>,
    size: ViewportSize,
    color: Vec<[f32; 3]>,
    depth: Vec<f32>,
    ids: Vec<u32>,
    /// The last frame, RGBA8, at the viewport's size.
    pub image: Vec<u8>,
    frame: u64,
    next_ticket: u64,
    picks: VecDeque<(PickTicket, u32, u32, u8)>,
    answered: Vec<(PickTicket, Option<SceneId>)>,
    /// Picks answered so far.
    pub picks_answered: u32,
}

impl SoftViewport {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            size: ViewportSize::default(),
            color: Vec::new(),
            depth: Vec::new(),
            ids: Vec::new(),
            image: Vec::new(),
            frame: 0,
            next_ticket: 0,
            picks: VecDeque::new(),
            answered: Vec::new(),
            picks_answered: 0,
        }
    }

    /// Extracts the boxes to draw (what the engine's extraction does for the renderer).
    pub fn sync(&mut self, world: &World) {
        self.items.clear();
        if let Ok(mut q) = Query::<(&SceneId, &GlobalTransform, &Shape)>::new()
            && let Ok(it) = q.iter(world)
        {
            for (&entity, g, s) in it {
                if s.visible {
                    self.items.push(Item {
                        entity,
                        world: g.to_mat4(),
                        half: s.half_extents,
                        color: s.color,
                    });
                }
            }
        }
        self.items.sort_by_key(|i| i.entity);
    }

    fn w(&self) -> u32 {
        self.size.width * SS
    }

    fn h(&self) -> u32 {
        self.size.height * SS
    }

    fn put(&mut self, x: i64, y: i64, c: [f32; 3], a: f32) {
        if x < 0 || y < 0 || x >= i64::from(self.w()) || y >= i64::from(self.h()) {
            return;
        }
        let i = (y as u32 * self.w() + x as u32) as usize;
        let d = &mut self.color[i];
        for k in 0..3 {
            d[k] = d[k] * (1.0 - a) + c[k] * a;
        }
    }

    fn background(&mut self) {
        let (w, h) = (self.w(), self.h());
        for y in 0..h {
            let t = y as f32 / h as f32;
            let top = [0.13, 0.15, 0.19];
            let bottom = [0.07, 0.075, 0.09];
            let c = [0, 1, 2].map(|k| top[k] * (1.0 - t) + bottom[k] * t);
            for x in 0..w {
                self.color[(y * w + x) as usize] = c;
            }
        }
    }

    /// Clip space to supersampled pixels.
    fn to_screen(&self, c: Vec4) -> (f32, f32, f32) {
        let (w, h) = (self.w() as f32, self.h() as f32);
        let x = (c.x / c.w + 1.0) * 0.5 * w;
        let y = (1.0 - c.y / c.w) * 0.5 * h;
        (x, y, c.z / c.w)
    }

    fn triangle(&mut self, v: [Vec4; 3], color: [f32; 3], id: u32) {
        if v.iter().any(|c| c.w < 0.05) {
            return;
        }
        let p = v.map(|c| self.to_screen(c));
        let edge = |a: (f32, f32, f32), b: (f32, f32, f32), x: f32, y: f32| {
            (b.0 - a.0) * (y - a.1) - (b.1 - a.1) * (x - a.0)
        };
        let area = edge(p[0], p[1], p[2].0, p[2].1);
        if area.abs() < 1e-6 {
            return;
        }
        let (w, h) = (self.w() as f32, self.h() as f32);
        let x0 = p
            .iter()
            .map(|q| q.0)
            .fold(f32::MAX, f32::min)
            .floor()
            .max(0.0) as u32;
        let x1 = p.iter().map(|q| q.0).fold(f32::MIN, f32::max).ceil().min(w) as u32;
        let y0 = p
            .iter()
            .map(|q| q.1)
            .fold(f32::MAX, f32::min)
            .floor()
            .max(0.0) as u32;
        let y1 = p.iter().map(|q| q.1).fold(f32::MIN, f32::max).ceil().min(h) as u32;
        for y in y0..y1 {
            for x in x0..x1 {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let w0 = edge(p[1], p[2], px, py) / area;
                let w1 = edge(p[2], p[0], px, py) / area;
                let w2 = edge(p[0], p[1], px, py) / area;
                if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                    continue;
                }
                let z = w0 * p[0].2 + w1 * p[1].2 + w2 * p[2].2;
                let i = (y * self.w() + x) as usize;
                if z < self.depth[i] {
                    self.depth[i] = z;
                    self.ids[i] = id;
                    self.color[i] = color;
                }
            }
        }
    }

    fn draw_box(&mut self, vp: Mat4, item_index: usize) {
        let it = &self.items[item_index];
        let (m, h, base, id) = (it.world, it.half, it.color, item_index as u32 + 1);
        let corner = |sx: f32, sy: f32, sz: f32| {
            let p = m * Vec4::new(sx * h.x, sy * h.y, sz * h.z, 1.0);
            Vec3::new(p.x, p.y, p.z)
        };
        // Faces as (normal sign axis, four corners).
        let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
            (
                [1.0, 0.0, 0.0],
                [[1., -1., -1.], [1., 1., -1.], [1., 1., 1.], [1., -1., 1.]],
            ),
            (
                [-1.0, 0.0, 0.0],
                [
                    [-1., -1., 1.],
                    [-1., 1., 1.],
                    [-1., 1., -1.],
                    [-1., -1., -1.],
                ],
            ),
            (
                [0.0, 1.0, 0.0],
                [[-1., 1., -1.], [-1., 1., 1.], [1., 1., 1.], [1., 1., -1.]],
            ),
            (
                [0.0, -1.0, 0.0],
                [
                    [-1., -1., 1.],
                    [-1., -1., -1.],
                    [1., -1., -1.],
                    [1., -1., 1.],
                ],
            ),
            (
                [0.0, 0.0, 1.0],
                [[-1., -1., 1.], [1., -1., 1.], [1., 1., 1.], [-1., 1., 1.]],
            ),
            (
                [0.0, 0.0, -1.0],
                [
                    [1., -1., -1.],
                    [-1., -1., -1.],
                    [-1., 1., -1.],
                    [1., 1., -1.],
                ],
            ),
        ];
        let light = Vec3::new(0.45, 0.85, 0.35).normalize_or(Vec3::Y);
        for (n, q) in faces {
            let nw = m * Vec4::new(n[0], n[1], n[2], 0.0);
            let nw = Vec3::new(nw.x, nw.y, nw.z).normalize_or(Vec3::Y);
            let lit = 0.35 + 0.65 * nw.dot(light).max(0.0);
            let c = [base.x, base.y, base.z].map(|v| (v * lit).clamp(0.0, 1.0));
            let pts = q.map(|c| corner(c[0], c[1], c[2]));
            let clip = pts.map(|p| vp * Vec4::new(p.x, p.y, p.z, 1.0));
            self.triangle([clip[0], clip[1], clip[2]], c, id);
            self.triangle([clip[0], clip[2], clip[3]], c, id);
        }
    }

    /// A line in clip space, clipped against the near plane, `width` supersampled pixels wide.
    fn line(
        &mut self,
        a: Vec4,
        b: Vec4,
        color: [f32; 3],
        alpha: f32,
        width: f32,
        depth_test: bool,
    ) {
        let near = 0.05;
        let (mut a, mut b) = (a, b);
        if a.w < near && b.w < near {
            return;
        }
        if a.w < near {
            let t = (near - a.w) / (b.w - a.w);
            a = a + (b - a) * t;
        } else if b.w < near {
            let t = (near - b.w) / (a.w - b.w);
            b = b + (a - b) * t;
        }
        let (pa, pb) = (self.to_screen(a), self.to_screen(b));
        let len = ((pb.0 - pa.0).powi(2) + (pb.1 - pa.1).powi(2)).sqrt();
        let steps = (len.ceil() as usize).clamp(1, 20_000);
        let r = width * 0.5;
        for s in 0..=steps {
            let t = s as f32 / steps as f32;
            let x = pa.0 + (pb.0 - pa.0) * t;
            let y = pa.1 + (pb.1 - pa.1) * t;
            let z = pa.2 + (pb.2 - pa.2) * t;
            let (cx, cy) = (x.round() as i64, y.round() as i64);
            let ri = r.ceil() as i64;
            for dy in -ri..=ri {
                for dx in -ri..=ri {
                    let d = ((dx as f32).powi(2) + (dy as f32).powi(2)).sqrt();
                    if d > r + 0.5 {
                        continue;
                    }
                    let (px, py) = (cx + dx, cy + dy);
                    if depth_test
                        && px >= 0
                        && py >= 0
                        && px < i64::from(self.w())
                        && py < i64::from(self.h())
                        && self.depth[(py as u32 * self.w() + px as u32) as usize] < z
                    {
                        continue;
                    }
                    let cover = (r + 0.5 - d).clamp(0.0, 1.0);
                    self.put(px, py, color, alpha * cover);
                }
            }
        }
    }

    fn outline(&mut self, selected: &[SceneId]) {
        let ids: Vec<u32> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, it)| selected.contains(&it.entity))
            .map(|(i, _)| i as u32 + 1)
            .collect();
        let primary = selected
            .last()
            .and_then(|e| self.items.iter().position(|it| it.entity == *e))
            .map(|i| i as u32 + 1);
        if ids.is_empty() {
            return;
        }
        let (w, h) = (self.w() as i64, self.h() as i64);
        let r = 2 * SS as i64;
        // Only around the selected pixels.
        let (mut x0, mut y0, mut x1, mut y1) = (w, h, -1, -1);
        for y in 0..h {
            for x in 0..w {
                if ids.contains(&self.ids[(y * w + x) as usize]) {
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x);
                    y1 = y1.max(y);
                }
            }
        }
        let mut marks = Vec::new();
        for y in (y0 - r).max(0)..(y1 + r + 1).min(h) {
            for x in (x0 - r).max(0)..(x1 + r + 1).min(w) {
                let here = self.ids[(y * w + x) as usize];
                if ids.contains(&here) {
                    continue;
                }
                // Outside a selected box, within r of one: the outline.
                let mut near = None;
                'scan: for dy in -r..=r {
                    for dx in -r..=r {
                        let (nx, ny) = (x + dx, y + dy);
                        if nx < 0 || ny < 0 || nx >= w || ny >= h || dx * dx + dy * dy > r * r {
                            continue;
                        }
                        let id = self.ids[(ny * w + nx) as usize];
                        if ids.contains(&id) {
                            near = Some(id);
                            break 'scan;
                        }
                    }
                }
                if let Some(id) = near {
                    marks.push((x, y, Some(id) == primary));
                }
            }
        }
        for (x, y, is_primary) in marks {
            let c = if is_primary {
                [1.0, 0.6, 0.18]
            } else {
                [0.95, 0.85, 0.55]
            };
            self.put(x, y, c, 1.0);
        }
    }

    fn resolve(&mut self) {
        let (w, h) = (self.size.width, self.size.height);
        self.image.clear();
        self.image.reserve((w * h * 4) as usize);
        let enc = |v: f32| -> u8 {
            // Linear-ish shading values to sRGB-ish bytes.
            (v.clamp(0.0, 1.0).powf(1.0 / 1.1) * 255.0 + 0.5) as u8
        };
        for y in 0..h {
            for x in 0..w {
                let mut acc = [0.0f32; 3];
                for sy in 0..SS {
                    for sx in 0..SS {
                        let c = self.color[((y * SS + sy) * self.w() + x * SS + sx) as usize];
                        for k in 0..3 {
                            acc[k] += c[k];
                        }
                    }
                }
                let n = (SS * SS) as f32;
                self.image.extend_from_slice(&[
                    enc(acc[0] / n),
                    enc(acc[1] / n),
                    enc(acc[2] / n),
                    255,
                ]);
            }
        }
    }
}

fn rgb(c: OverlayColor) -> ([f32; 3], f32) {
    let [r, g, b, a] = c.0;
    (
        [r, g, b].map(|v| f32::from(v) / 255.0),
        f32::from(a) / 255.0,
    )
}

impl ViewportHost for SoftViewport {
    fn render(
        &mut self,
        _viewport: ViewportId,
        size: ViewportSize,
        camera: &CameraView,
        overlay: &Overlay,
    ) -> Result<ViewportTexture, ViewportError> {
        if size.is_empty() {
            return Err(ViewportError::ZeroSize);
        }
        if size != self.size {
            // A resize loses the pending picks (as a real read-back would).
            self.size = size;
            self.picks.clear();
        }
        let n = (self.w() * self.h()) as usize;
        self.color.resize(n, [0.0; 3]);
        self.depth.clear();
        self.depth.resize(n, f32::INFINITY);
        self.ids.clear();
        self.ids.resize(n, 0);
        self.background();
        let vp = camera.view_projection(ViewportSize::new(self.w(), self.h()));
        let clip = |p: Vec3| vp * Vec4::new(p.x, p.y, p.z, 1.0);
        // Depth-tested overlay first (the grid lies on the ground).
        for l in overlay.lines.iter().filter(|l| !l.on_top) {
            let (c, a) = rgb(l.color);
            let main = l.a.x.abs() < 1e-4 || l.a.z.abs() < 1e-4 && l.b.z.abs() < 1e-4;
            self.line(
                clip(l.a),
                clip(l.b),
                c,
                a * if main { 1.6 } else { 0.8 },
                SS as f32,
                false,
            );
        }
        for i in 0..self.items.len() {
            self.draw_box(vp, i);
        }
        self.outline(&overlay.selected);
        for l in overlay.lines.iter().filter(|l| l.on_top) {
            let (c, a) = rgb(l.color);
            self.line(clip(l.a), clip(l.b), c, a, 2.5 * SS as f32, false);
        }
        self.resolve();
        // Picks requested before this frame are now readable.
        for p in &mut self.picks {
            p.3 = p.3.saturating_add(1);
        }
        self.frame += 1;
        Ok(ViewportTexture(self.frame))
    }

    fn request_pick(
        &mut self,
        _viewport: ViewportId,
        x: u32,
        y: u32,
    ) -> Result<PickTicket, ViewportError> {
        if self.size.is_empty() {
            return Err(ViewportError::UnknownViewport(ViewportId::MAIN));
        }
        if x >= self.size.width || y >= self.size.height {
            return Err(ViewportError::OutOfBounds { x, y });
        }
        self.next_ticket += 1;
        let t = PickTicket(self.next_ticket);
        self.picks.push_back((t, x, y, 0));
        Ok(t)
    }

    fn poll_pick(&mut self, ticket: PickTicket) -> PickPoll {
        if let Some(i) = self.answered.iter().position(|(t, _)| *t == ticket) {
            let (_, e) = self.answered.swap_remove(i);
            return PickPoll::Ready(e);
        }
        let Some(i) = self.picks.iter().position(|p| p.0 == ticket) else {
            return PickPoll::Lost;
        };
        let (t, x, y, age) = self.picks[i];
        if age == 0 {
            return PickPoll::Pending;
        }
        self.picks.remove(i);
        let (sx, sy) = (x * SS + SS / 2, y * SS + SS / 2);
        let id = self
            .ids
            .get((sy * self.w() + sx) as usize)
            .copied()
            .unwrap_or(0);
        let e = id
            .checked_sub(1)
            .and_then(|i| self.items.get(i as usize))
            .map(|it| it.entity);
        self.picks_answered += 1;
        let _ = t;
        PickPoll::Ready(e)
    }
}
