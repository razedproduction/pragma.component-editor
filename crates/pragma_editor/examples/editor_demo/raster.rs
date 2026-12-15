//! A software rasterizer for `UiMesh` (taken from pragma.component-ui's `ui_gallery` example):
//! what a renderer's UI path does, on the CPU, for screenshots without a GPU. Triangles with
//! per-vertex colors (premultiplied sRGB), one texture per batch (atlas, image or an external
//! texture such as the editor's viewport) and a scissor rectangle.

use pragma_ui::core::mesh::{TextureRef, UiMesh};
use pragma_ui::core::texture::{ExternalTexture, TextureFormat, TexturePage, UiTextures};

/// An RGBA8 image, premultiplied.
pub struct Canvas {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<[f32; 4]>,
}

impl Canvas {
    pub fn new(width: u32, height: u32, clear: [u8; 4]) -> Self {
        let c = clear.map(|v| f32::from(v) / 255.0);
        Self {
            width,
            height,
            pixels: vec![c; (width * height) as usize],
        }
    }

    pub fn rgba8(&self) -> Vec<u8> {
        self.pixels
            .iter()
            .flat_map(|p| {
                // Un-premultiply for PNG's straight alpha.
                let a = p[3];
                let un = |v: f32| {
                    if a > 0.0 {
                        (v / a).clamp(0.0, 1.0)
                    } else {
                        0.0
                    }
                };
                [un(p[0]), un(p[1]), un(p[2]), a].map(|v| (v * 255.0 + 0.5) as u8)
            })
            .collect()
    }
}

fn sample(page: &TexturePage, u: f32, v: f32) -> [f32; 4] {
    let x = ((u * page.width() as f32).floor() as i64).clamp(0, page.width() as i64 - 1) as u32;
    let y = ((v * page.height() as f32).floor() as i64).clamp(0, page.height() as i64 - 1) as u32;
    match (page.format(), page.pixel(x, y)) {
        (TextureFormat::R8, Some(p)) => {
            let c = f32::from(p[0]) / 255.0;
            [c; 4]
        }
        (_, Some(p)) => [p[0], p[1], p[2], p[3]].map(|v| f32::from(v) / 255.0),
        _ => [1.0; 4],
    }
}

fn edge(a: [f32; 2], b: [f32; 2], p: [f32; 2]) -> f32 {
    (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
}

/// Draws a mesh over the canvas, external textures (viewport nodes) from `externals`.
pub fn draw_with_externals(
    canvas: &mut Canvas,
    mesh: &UiMesh,
    textures: &UiTextures<'_>,
    externals: &[(ExternalTexture, &TexturePage)],
) {
    let v = mesh.vertices();
    let idx = mesh.indices();
    for batch in mesh.batches() {
        let tex: Option<&TexturePage> = match batch.texture {
            TextureRef::Atlas(i) => textures.atlas.get(i as usize),
            TextureRef::Image(id) => textures.images.iter().find(|e| e.id == id).map(|e| &e.page),
            TextureRef::External(t) => externals.iter().find(|e| e.0 == t).map(|e| e.1),
            _ => None,
        };
        let c = batch.clip;
        let (cx0, cy0) = (c.x.min(canvas.width), c.y.min(canvas.height));
        let (cx1, cy1) = (c.right().min(canvas.width), c.bottom().min(canvas.height));
        let tri = &idx[batch.indices.start as usize..batch.indices.end as usize];
        for t in tri.chunks_exact(3) {
            let [a, b, d] = [t[0], t[1], t[2]].map(|i| v[i as usize]);
            let mut area = edge(a.position, b.position, d.position);
            if area.abs() < 1e-9 {
                continue;
            }
            // Counter-clockwise for the edge functions below.
            let (a, b, d) = if area < 0.0 {
                area = -area;
                (a, d, b)
            } else {
                (a, b, d)
            };
            let xs = [a.position[0], b.position[0], d.position[0]];
            let ys = [a.position[1], b.position[1], d.position[1]];
            let x0 = (xs
                .iter()
                .cloned()
                .fold(f32::MAX, f32::min)
                .floor()
                .max(cx0 as f32)) as u32;
            let x1 = (xs
                .iter()
                .cloned()
                .fold(f32::MIN, f32::max)
                .ceil()
                .min(cx1 as f32)) as u32;
            let y0 = (ys
                .iter()
                .cloned()
                .fold(f32::MAX, f32::min)
                .floor()
                .max(cy0 as f32)) as u32;
            let y1 = (ys
                .iter()
                .cloned()
                .fold(f32::MIN, f32::max)
                .ceil()
                .min(cy1 as f32)) as u32;
            // Top-left rule: an edge owns its pixels when it is a top or a left edge.
            let owns = |p: [f32; 2], q: [f32; 2]| {
                let (dx, dy) = (q[0] - p[0], q[1] - p[1]);
                (dy == 0.0 && dx < 0.0) || dy > 0.0
            };
            let e = [
                (b.position, d.position),
                (d.position, a.position),
                (a.position, b.position),
            ];
            let own = e.map(|(p, q)| owns(p, q));
            for y in y0..y1 {
                for x in x0..x1 {
                    let p = [x as f32 + 0.5, y as f32 + 0.5];
                    let w = e.map(|(s, q)| edge(s, q, p));
                    let inside = (0..3).all(|i| w[i] > 0.0 || (w[i] == 0.0 && own[i]));
                    if !inside {
                        continue;
                    }
                    let l = w.map(|wi| wi / area);
                    let mut col = [0.0_f32; 4];
                    for k in 0..4 {
                        col[k] = (f32::from(a.color[k]) * l[0]
                            + f32::from(b.color[k]) * l[1]
                            + f32::from(d.color[k]) * l[2])
                            / 255.0;
                    }
                    if let Some(tex) = tex {
                        let u = a.uv[0] * l[0] + b.uv[0] * l[1] + d.uv[0] * l[2];
                        let vv = a.uv[1] * l[0] + b.uv[1] * l[1] + d.uv[1] * l[2];
                        let s = sample(tex, u, vv);
                        for k in 0..4 {
                            col[k] *= s[k];
                        }
                    }
                    let dst = &mut canvas.pixels[(y * canvas.width + x) as usize];
                    let ia = 1.0 - col[3];
                    for k in 0..4 {
                        dst[k] = col[k] + dst[k] * ia;
                    }
                }
            }
        }
    }
}

/// Writes the canvas as a PNG.
pub fn save_png(canvas: &Canvas, path: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut enc = png::Encoder::new(file, canvas.width, canvas.height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header()?;
    w.write_image_data(&canvas.rgba8())?;
    Ok(())
}

/// Draws an arrow cursor with its tip at `(x, y)` (for the video frames).
pub fn draw_cursor(canvas: &mut Canvas, x: f32, y: f32, scale: f32) {
    // The arrow as a polygon test, outline first, then the fill.
    let shape = [
        (0.0, 0.0),
        (0.0, 16.0),
        (4.0, 12.5),
        (7.0, 19.0),
        (9.5, 18.0),
        (6.5, 11.5),
        (11.5, 11.5),
    ];
    let inside = |px: f32, py: f32, grow: f32| {
        // Even-odd test on the shape scaled about its centroid by `grow`.
        let (cx, cy) = (4.5, 10.0);
        let pts: Vec<(f32, f32)> = shape
            .iter()
            .map(|&(a, b)| {
                (
                    x + (cx + (a - cx) * grow) * scale,
                    y + (cy + (b - cy) * grow) * scale,
                )
            })
            .collect();
        let mut c = false;
        let n = pts.len();
        for i in 0..n {
            let (xi, yi) = pts[i];
            let (xj, yj) = pts[(i + n - 1) % n];
            if (yi > py) != (yj > py) && px < (xj - xi) * (py - yi) / (yj - yi) + xi {
                c = !c;
            }
        }
        c
    };
    let x0 = (x - 4.0).max(0.0) as u32;
    let y0 = (y - 4.0).max(0.0) as u32;
    let x1 = ((x + 18.0 * scale) as u32).min(canvas.width);
    let y1 = ((y + 26.0 * scale) as u32).min(canvas.height);
    for py in y0..y1 {
        for px in x0..x1 {
            let (fx, fy) = (px as f32 + 0.5, py as f32 + 0.5);
            let col = if inside(fx, fy, 1.0) {
                Some([1.0, 1.0, 1.0, 1.0])
            } else if inside(fx, fy, 1.18) {
                Some([0.0, 0.0, 0.0, 1.0])
            } else {
                None
            };
            if let Some(c) = col {
                canvas.pixels[(py * canvas.width + px) as usize] = c;
            }
        }
    }
}
