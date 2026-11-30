//! Vue 3D : rendu OpenGL (via glow) du mesh texturé, avec caméra orbitale.
//! Reprise de la vue 3D de remesh.

use eframe::egui;
use eframe::glow::{self, HasContext};
use videomesh::ply::TexturedMesh;
use std::sync::{Arc, Mutex};

/// Nombre de flottants par sommet : position (3), normale (3), UV (2), couleur (3).
const STRIDE: usize = 11;

/// Un lot de triangles dessinés avec la même texture.
#[derive(Clone, Copy)]
struct Batch {
    first: i32,
    count: i32,
    texture: Option<usize>,
}

/// Données prêtes à envoyer à la carte graphique.
struct GpuData {
    tris: Vec<f32>,
    /// Arêtes : position (3) par extrémité.
    lines: Vec<f32>,
    batches: Vec<Batch>,
    textures: Vec<Arc<Image>>,
}

/// Plus grande texture envoyée à la carte graphique (l'aperçu n'a pas besoin de plus).
const MAX_PREVIEW_TEXTURE: u32 = 4096;

/// Textures RGBA chargées pour l'aperçu.
pub type Image = image::RgbaImage;

/// Convertit un mesh texturé en données d'affichage, ramené dans une sphère de rayon 1.
/// Les arêtes ne sont calculées que pour les maillages raisonnables (fil de fer).
fn build_gpu_data(m: &TexturedMesh, textures: &[Arc<Image>]) -> GpuData {
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    for p in &m.positions {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    // Centre et rayon robustes : les reconstructions ont souvent quelques points égarés,
    // on se cale sur les percentiles 2-98 %.
    let mut center = [0f32; 3];
    let mut ext = 0f32;
    for k in 0..3 {
        let mut v: Vec<f32> = m.positions.iter().map(|p| p[k]).collect();
        if v.is_empty() {
            break;
        }
        let n = v.len();
        let a = *v.select_nth_unstable_by(n / 50, f32::total_cmp).1;
        let b = *v.select_nth_unstable_by(n - 1 - n / 50, f32::total_cmp).1;
        center[k] = (a + b) * 0.5;
        ext = ext.max(b - a);
    }
    let radius = (ext * 0.5).max(1e-12);
    let p = |i: u32| {
        let q = m.positions[i as usize];
        [(q[0] - center[0]) / radius, (q[1] - center[1]) / radius, (q[2] - center[2]) / radius]
    };
    // normales lissées par sommet
    let mut normals = vec![[0f32; 3]; m.positions.len()];
    for f in &m.faces {
        let (a, b, c) = (p(f[0]), p(f[1]), p(f[2]));
        let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
        for &i in f {
            for k in 0..3 {
                normals[i as usize][k] += n[k];
            }
        }
    }
    for n in &mut normals {
        let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-20);
        for k in n.iter_mut() {
            *k /= l;
        }
    }
    let gpu_textures: Vec<Arc<Image>> = textures
        .iter()
        .map(|t| {
            if t.width().max(t.height()) > MAX_PREVIEW_TEXTURE {
                let s = MAX_PREVIEW_TEXTURE as f32 / t.width().max(t.height()) as f32;
                let (w, h) = ((t.width() as f32 * s) as u32, (t.height() as f32 * s) as u32);
                Arc::new(image::imageops::resize(&**t, w.max(1), h.max(1), image::imageops::FilterType::Triangle))
            } else {
                t.clone()
            }
        })
        .collect();
    let has_uv = m.uvs.len() == m.faces.len() * 3 && !gpu_textures.is_empty();
    let ntex = gpu_textures.len().max(1);
    let mut per_tex: Vec<Vec<f32>> = vec![Vec::new(); ntex];
    let wire = m.faces.len() <= 400_000;
    let mut seen = std::collections::HashSet::new();
    let mut lines = Vec::new();
    for (fi, f) in m.faces.iter().enumerate() {
        let ti = (m.tex_index.get(fi).copied().unwrap_or(0) as usize).min(ntex - 1);
        let out = &mut per_tex[ti];
        for c in 0..3 {
            let q = p(f[c]);
            let n = normals[f[c] as usize];
            let uv = if has_uv { m.uvs[fi * 3 + c] } else { [0.0, 0.0] };
            out.extend_from_slice(&[q[0], q[1], q[2], n[0], n[1], n[2], uv[0], 1.0 - uv[1], 1.0, 1.0, 1.0]);
        }
        if wire {
            for e in 0..3 {
                let (a, b) = (f[e], f[(e + 1) % 3]);
                if seen.insert((a.min(b), a.max(b))) {
                    for v in [a, b] {
                        lines.extend_from_slice(&p(v));
                    }
                }
            }
        }
    }
    let mut tris = Vec::with_capacity(per_tex.iter().map(Vec::len).sum());
    let mut batches = Vec::new();
    for (ti, d) in per_tex.into_iter().enumerate() {
        if d.is_empty() {
            continue;
        }
        let first = (tris.len() / STRIDE) as i32;
        tris.extend_from_slice(&d);
        batches.push(Batch { first, count: (d.len() / STRIDE) as i32, texture: has_uv.then_some(ti) });
    }
    GpuData { tris, lines, batches, textures: if has_uv { gpu_textures } else { Vec::new() } }
}

#[derive(Clone, Copy)]
pub struct Camera {
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub target: [f32; 3],
}

impl Default for Camera {
    fn default() -> Self {
        Camera { yaw: 0.6 + std::f32::consts::PI, pitch: 0.35, distance: 3.2, target: [0.0; 3] }
    }
}

type Mat4 = [f32; 16]; // colonnes

fn mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut r = [0.0; 16];
    for c in 0..4 {
        for row in 0..4 {
            r[c * 4 + row] = (0..4).map(|k| a[k * 4 + row] * b[c * 4 + k]).sum();
        }
    }
    r
}

impl Camera {
    /// Axes de la caméra (droite, haut, arrière) dans le repère du monde.
    pub fn basis(&self) -> ([f32; 3], [f32; 3], [f32; 3]) {
        let (cy, sy, cp, sp) = (self.yaw.cos(), self.yaw.sin(), self.pitch.cos(), self.pitch.sin());
        let back = [sy * cp, sp, cy * cp];
        let right = [cy, 0.0, -sy];
        let up = [
            back[1] * right[2] - back[2] * right[1],
            back[2] * right[0] - back[0] * right[2],
            back[0] * right[1] - back[1] * right[0],
        ];
        (right, up, back)
    }

    pub fn view(&self) -> Mat4 {
        let (r, u, b) = self.basis();
        let eye = [
            self.target[0] + b[0] * self.distance,
            self.target[1] + b[1] * self.distance,
            self.target[2] + b[2] * self.distance,
        ];
        let d = |v: [f32; 3]| v[0] * eye[0] + v[1] * eye[1] + v[2] * eye[2];
        [r[0], u[0], b[0], 0.0, r[1], u[1], b[1], 0.0, r[2], u[2], b[2], 0.0, -d(r), -d(u), -d(b), 1.0]
    }

    pub fn proj(&self, aspect: f32) -> Mat4 {
        let f = 1.0 / (0.35f32).tan();
        let (near, far) = (0.01 * self.distance, 100.0 * self.distance);
        [
            f / aspect,
            0.0,
            0.0,
            0.0,
            0.0,
            f,
            0.0,
            0.0,
            0.0,
            0.0,
            (far + near) / (near - far),
            -1.0,
            0.0,
            0.0,
            2.0 * far * near / (near - far),
            0.0,
        ]
    }

    pub fn pan(&mut self, dx: f32, dy: f32) {
        let (r, u, _) = self.basis();
        let s = self.distance * 0.0015;
        for i in 0..3 {
            self.target[i] += (-r[i] * dx + u[i] * dy) * s;
        }
    }
}

struct Gl {
    program: glow::Program,
    tri_vao: glow::VertexArray,
    tri_vbo: glow::Buffer,
    line_vao: glow::VertexArray,
    line_vbo: glow::Buffer,
    tri_count: i32,
    line_count: i32,
    batches: Vec<Batch>,
    textures: Vec<glow::Texture>,
}

#[derive(Default)]
struct Shared {
    gl: Option<Gl>,
    pending: Option<GpuData>,
    failed: Option<String>,
}

/// Le visualiseur : garde les données GPU et dessine dans une zone de l'interface.
pub struct Viewer {
    shared: Arc<Mutex<Shared>>,
    pub camera: Camera,
    pub wireframe: bool,
    /// Afficher les couleurs / textures (sinon : gris uniforme).
    pub show_color: bool,
    has_mesh: bool,
    has_color: bool,
}

impl Default for Viewer {
    fn default() -> Self {
        Viewer {
            shared: Arc::default(),
            camera: Camera::default(),
            wireframe: false,
            show_color: true,
            has_mesh: false,
            has_color: false,
        }
    }
}

const VS: &str = r#"
layout(location = 0) in vec3 a_pos;
layout(location = 1) in vec3 a_nrm;
layout(location = 2) in vec2 a_uv;
layout(location = 3) in vec3 a_col;
uniform mat4 u_mvp;
uniform mat4 u_view;
out vec3 v_nrm;
out vec2 v_uv;
out vec3 v_col;
void main() {
    v_nrm = mat3(u_view) * a_nrm;
    v_uv = a_uv;
    v_col = a_col;
    gl_Position = u_mvp * vec4(a_pos, 1.0);
}
"#;

const FS: &str = r#"
precision mediump float;
in vec3 v_nrm;
in vec2 v_uv;
in vec3 v_col;
uniform vec4 u_color;
uniform int u_lit;
uniform int u_show_color;
uniform int u_use_tex;
uniform sampler2D u_tex;
out vec4 o_color;
void main() {
    if (u_lit == 0) { o_color = u_color; return; }
    vec3 base = u_color.rgb;
    if (u_show_color == 1) {
        base = v_col;
        if (u_use_tex == 1) base *= texture(u_tex, v_uv).rgb;
    }
    vec3 n = normalize(v_nrm);
    if (!gl_FrontFacing) n = -n;
    float key = max(dot(n, normalize(vec3(0.45, 0.65, 0.6))), 0.0);
    float fill = max(dot(n, normalize(vec3(-0.7, -0.1, 0.4))), 0.0) * 0.3;
    float rim = pow(1.0 - max(n.z, 0.0), 3.0) * 0.18;
    vec3 c = base * (0.10 + 0.85 * key + fill) + vec3(rim);
    if (!gl_FrontFacing) c *= vec3(0.75, 0.55, 0.55);
    o_color = vec4(c, 1.0);
}
"#;

unsafe fn create_gl(gl: &glow::Context) -> Result<Gl, String> {
    unsafe {
        let version = egui_glow_version(gl);
        let program = gl.create_program()?;
        let mut shaders = Vec::new();
        for (kind, src) in [(glow::VERTEX_SHADER, VS), (glow::FRAGMENT_SHADER, FS)] {
            let s = gl.create_shader(kind)?;
            gl.shader_source(s, &format!("{version}\n{src}"));
            gl.compile_shader(s);
            if !gl.get_shader_compile_status(s) {
                return Err(gl.get_shader_info_log(s));
            }
            gl.attach_shader(program, s);
            shaders.push(s);
        }
        gl.link_program(program);
        if !gl.get_program_link_status(program) {
            return Err(gl.get_program_info_log(program));
        }
        for s in shaders {
            gl.detach_shader(program, s);
            gl.delete_shader(s);
        }
        let tri_vao = gl.create_vertex_array()?;
        let tri_vbo = gl.create_buffer()?;
        gl.bind_vertex_array(Some(tri_vao));
        gl.bind_buffer(glow::ARRAY_BUFFER, Some(tri_vbo));
        gl.enable_vertex_attrib_array(0);
        let stride = (STRIDE * 4) as i32;
        for (loc, size, offset) in [(0, 3, 0), (1, 3, 12), (2, 2, 24), (3, 3, 32)] {
            gl.enable_vertex_attrib_array(loc);
            gl.vertex_attrib_pointer_f32(loc, size, glow::FLOAT, false, stride, offset);
        }
        let line_vao = gl.create_vertex_array()?;
        let line_vbo = gl.create_buffer()?;
        gl.bind_vertex_array(Some(line_vao));
        gl.bind_buffer(glow::ARRAY_BUFFER, Some(line_vbo));
        gl.enable_vertex_attrib_array(0);
        gl.vertex_attrib_pointer_f32(0, 3, glow::FLOAT, false, 12, 0);
        gl.bind_vertex_array(None);
        Ok(Gl {
            program,
            tri_vao,
            tri_vbo,
            line_vao,
            line_vbo,
            tri_count: 0,
            line_count: 0,
            batches: Vec::new(),
            textures: Vec::new(),
        })
    }
}

fn egui_glow_version(gl: &glow::Context) -> &'static str {
    if gl.version().is_embedded { "#version 300 es" } else { "#version 330 core" }
}

impl Viewer {
    /// Remplace le maillage affiché.
    pub fn set_mesh(&mut self, mesh: Option<(&TexturedMesh, &[Arc<Image>])>) {
        let mut s = self.shared.lock().unwrap();
        s.pending = Some(mesh.map(|(m, t)| build_gpu_data(m, t)).unwrap_or(GpuData {
            tris: Vec::new(),
            lines: Vec::new(),
            batches: Vec::new(),
            textures: Vec::new(),
        }));
        self.has_mesh = mesh.is_some();
        self.has_color = mesh.is_some_and(|(m, t)| !t.is_empty() && !m.uvs.is_empty());
    }

    pub fn reset_camera(&mut self) {
        self.camera = Camera::default();
    }

    pub fn error(&self) -> Option<String> {
        self.shared.lock().unwrap().failed.clone()
    }

    /// Dessine la vue 3D dans `rect` et gère la souris.
    pub fn ui(&mut self, ui: &mut egui::Ui, rect: egui::Rect) -> egui::Response {
        let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());

        // Fond dégradé (comme la vue 3D de Blender).
        let mut bg = egui::Mesh::default();
        let top = egui::Color32::from_rgb(0x48, 0x4b, 0x50);
        let bottom = egui::Color32::from_rgb(0x2a, 0x2b, 0x2e);
        bg.colored_vertex(rect.left_top(), top);
        bg.colored_vertex(rect.right_top(), top);
        bg.colored_vertex(rect.right_bottom(), bottom);
        bg.colored_vertex(rect.left_bottom(), bottom);
        bg.add_triangle(0, 1, 2);
        bg.add_triangle(0, 2, 3);
        ui.painter_at(rect).add(egui::Shape::mesh(bg));

        // Souris : clic gauche ou milieu = tourner, clic droit ou Maj = déplacer, molette = zoom.
        let shift = ui.input(|i| i.modifiers.shift);
        if response.dragged_by(egui::PointerButton::Secondary)
            || (shift
                && (response.dragged_by(egui::PointerButton::Primary)
                    || response.dragged_by(egui::PointerButton::Middle)))
        {
            let d = response.drag_delta();
            self.camera.pan(d.x, d.y);
        } else if response.dragged_by(egui::PointerButton::Primary) || response.dragged_by(egui::PointerButton::Middle)
        {
            let d = response.drag_delta();
            self.camera.yaw -= d.x * 0.008;
            self.camera.pitch = (self.camera.pitch + d.y * 0.008).clamp(-1.55, 1.55);
        }
        if response.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll != 0.0 {
                self.camera.distance = (self.camera.distance * (-scroll * 0.002).exp()).clamp(0.05, 50.0);
            }
        }
        if response.double_clicked() {
            self.reset_camera();
        }

        let aspect = rect.width() / rect.height().max(1.0);
        let view = self.camera.view();
        let mvp = mul(&self.camera.proj(aspect), &view);
        let wire = self.wireframe;
        let show_color = self.show_color && self.has_color;
        let shared = self.shared.clone();
        let cb = eframe::egui_glow::CallbackFn::new(move |_info, painter| {
            let gl = painter.gl();
            let mut s = shared.lock().unwrap();
            unsafe {
                if s.gl.is_none() && s.failed.is_none() {
                    match create_gl(gl) {
                        Ok(g) => s.gl = Some(g),
                        Err(e) => s.failed = Some(e),
                    }
                }
                let pending = s.pending.take();
                let Some(g) = s.gl.as_mut() else { return };
                if let Some(data) = pending {
                    gl.bind_buffer(glow::ARRAY_BUFFER, Some(g.tri_vbo));
                    gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, bytemuck::cast_slice(&data.tris), glow::STATIC_DRAW);
                    gl.bind_buffer(glow::ARRAY_BUFFER, Some(g.line_vbo));
                    gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, bytemuck::cast_slice(&data.lines), glow::STATIC_DRAW);
                    g.tri_count = (data.tris.len() / STRIDE) as i32;
                    g.line_count = (data.lines.len() / 3) as i32;
                    for t in g.textures.drain(..) {
                        gl.delete_texture(t);
                    }
                    for img in &data.textures {
                        let Ok(t) = gl.create_texture() else { continue };
                        gl.bind_texture(glow::TEXTURE_2D, Some(t));
                        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
                        gl.tex_image_2d(
                            glow::TEXTURE_2D,
                            0,
                            glow::RGBA8 as i32,
                            img.width() as i32,
                            img.height() as i32,
                            0,
                            glow::RGBA,
                            glow::UNSIGNED_BYTE,
                            glow::PixelUnpackData::Slice(Some(img.as_raw())),
                        );
                        gl.generate_mipmap(glow::TEXTURE_2D);
                        gl.tex_parameter_i32(
                            glow::TEXTURE_2D,
                            glow::TEXTURE_MIN_FILTER,
                            glow::LINEAR_MIPMAP_LINEAR as i32,
                        );
                        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
                        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::REPEAT as i32);
                        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::REPEAT as i32);
                        g.textures.push(t);
                    }
                    gl.bind_texture(glow::TEXTURE_2D, None);
                    g.batches = data.batches;
                }
                if g.tri_count == 0 {
                    return;
                }
                gl.enable(glow::DEPTH_TEST);
                gl.depth_func(glow::LEQUAL);
                gl.depth_mask(true);
                gl.clear_depth_f32(1.0);
                gl.clear(glow::DEPTH_BUFFER_BIT);
                gl.disable(glow::CULL_FACE);
                gl.use_program(Some(g.program));
                let loc = |n: &str| gl.get_uniform_location(g.program, n);
                gl.uniform_matrix_4_f32_slice(loc("u_mvp").as_ref(), false, &mvp);
                gl.uniform_matrix_4_f32_slice(loc("u_view").as_ref(), false, &view);
                // Surface.
                gl.enable(glow::POLYGON_OFFSET_FILL);
                gl.polygon_offset(1.0, 1.0);
                gl.disable(glow::BLEND);
                gl.uniform_1_i32(loc("u_lit").as_ref(), 1);
                gl.uniform_4_f32(loc("u_color").as_ref(), 0.78, 0.78, 0.80, 1.0);
                gl.uniform_1_i32(loc("u_show_color").as_ref(), show_color as i32);
                gl.uniform_1_i32(loc("u_tex").as_ref(), 0);
                gl.active_texture(glow::TEXTURE0);
                gl.bind_vertex_array(Some(g.tri_vao));
                for b in &g.batches {
                    let tex = b.texture.and_then(|i| g.textures.get(i)).copied();
                    gl.uniform_1_i32(loc("u_use_tex").as_ref(), tex.is_some() as i32);
                    gl.bind_texture(glow::TEXTURE_2D, tex);
                    gl.draw_arrays(glow::TRIANGLES, b.first, b.count);
                }
                gl.bind_texture(glow::TEXTURE_2D, None);
                gl.disable(glow::POLYGON_OFFSET_FILL);
                // Fil de fer par-dessus.
                if wire && g.line_count > 0 {
                    gl.enable(glow::BLEND);
                    gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
                    gl.depth_mask(false);
                    gl.uniform_1_i32(loc("u_lit").as_ref(), 0);
                    gl.uniform_4_f32(loc("u_color").as_ref(), 0.05, 0.05, 0.06, 0.55);
                    gl.bind_vertex_array(Some(g.line_vao));
                    gl.draw_arrays(glow::LINES, 0, g.line_count);
                    gl.depth_mask(true);
                }
                gl.bind_vertex_array(None);
                gl.use_program(None);
                gl.disable(glow::DEPTH_TEST);
            }
        });
        ui.painter_at(rect).add(egui::PaintCallback { rect, callback: Arc::new(cb) });

        self.paint_axes(ui, rect);
        response
    }

    /// Petit repère X/Y/Z en bas à gauche, couleurs de Blender.
    fn paint_axes(&self, ui: &egui::Ui, rect: egui::Rect) {
        let (r, u, b) = self.camera.basis();
        let origin = egui::pos2(rect.left() + 42.0, rect.bottom() - 42.0);
        let painter = ui.painter_at(rect);
        let mut axes = [
            ([1.0f32, 0.0, 0.0], egui::Color32::from_rgb(0xe8, 0x4a, 0x5f), "X"),
            ([0.0, 1.0, 0.0], egui::Color32::from_rgb(0x8c, 0xc1, 0x3f), "Y"),
            ([0.0, 0.0, 1.0], egui::Color32::from_rgb(0x4a, 0x8f, 0xe8), "Z"),
        ];
        let dot = |a: [f32; 3], v: [f32; 3]| a[0] * v[0] + a[1] * v[1] + a[2] * v[2];
        axes.sort_by(|x, y| dot(x.0, b).total_cmp(&dot(y.0, b)));
        for (a, col, name) in axes {
            let end = origin + egui::vec2(dot(a, r), -dot(a, u)) * 26.0;
            painter.line_segment([origin, end], egui::Stroke::new(2.0, col));
            painter.circle_filled(end, 8.0, col);
            painter.text(
                end,
                egui::Align2::CENTER_CENTER,
                name,
                egui::FontId::proportional(10.0),
                egui::Color32::BLACK,
            );
        }
    }

    pub fn has_mesh(&self) -> bool {
        self.has_mesh
    }

    /// Vrai si le maillage affiché porte des couleurs ou une texture.
    pub fn has_color(&self) -> bool {
        self.has_color
    }
}
