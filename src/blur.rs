//! Compound Glass's `backdrop-filter: blur(20px)`: what has been painted so far, blurred, in a
//! rounded rectangle. egui has no such thing, so this is a paint callback on the GL context: the
//! framebuffer as it stands is copied to a texture, mipmapped, and drawn back from a coarse level
//! through a few taps.

use eframe::glow::{self, HasContext as _};
use std::{cell::RefCell, sync::Arc};

/// The blur's radius, in points (CSS's is a standard deviation of 20 px).
const SIGMA: f32 = 20.0;

const VERTEX: &str = r#"
void main() {
    // One triangle over the whole viewport (which is the glass's rect).
    vec2 p = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
    gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}
"#;

const FRAGMENT: &str = r#"
uniform sampler2D u_screen;
uniform vec2 u_screen_px;   // the framebuffer's size
uniform vec4 u_rect_px;     // the glass: left, bottom, width, height
uniform float u_radius_px;  // its corner radius
uniform float u_sigma_px;
out vec4 o_colour;
void main() {
    // A disc of taps (a golden-angle spiral) out to two sigma, each from the mip level whose
    // texels are about as wide as the gaps between them.
    float lod = max(log2(u_sigma_px) - 1.5, 0.0);
    vec3 sum = vec3(0.0);
    float weight = 0.0;
    for (int i = 0; i < 32; i++) {
        float r = sqrt((float(i) + 0.5) / 32.0);
        float a = float(i) * 2.39996323;
        float w = exp(-2.0 * r * r);
        vec2 at = gl_FragCoord.xy + 2.0 * u_sigma_px * r * vec2(cos(a), sin(a));
        sum += w * textureLod(u_screen, at / u_screen_px, lod).rgb;
        weight += w;
    }
    // Inside the rounded rectangle only (a pixel of feather at its edge).
    vec2 half_size = u_rect_px.zw / 2.0;
    vec2 q = abs(gl_FragCoord.xy - u_rect_px.xy - half_size) - half_size + u_radius_px;
    float d = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - u_radius_px;
    float alpha = clamp(0.5 - d, 0.0, 1.0);
    o_colour = vec4(sum / weight * alpha, alpha);
}
"#;

struct Gl {
    program: glow::Program,
    vao: glow::VertexArray,
    texture: glow::Texture,
}

thread_local! {
    /// The program and texture, once made (None inside: this GL cannot do it, so there is no blur).
    static GL: RefCell<Option<Option<Gl>>> = const { RefCell::new(None) };
}

unsafe fn init(gl: &glow::Context) -> Option<Gl> {
    unsafe {
        let version = eframe::egui_glow::ShaderVersion::get(gl);
        if !version.is_new_shader_interface() {
            return None;
        }
        let program = gl.create_program().ok()?;
        for (kind, source) in [
            (glow::VERTEX_SHADER, VERTEX),
            (glow::FRAGMENT_SHADER, FRAGMENT),
        ] {
            let shader = gl.create_shader(kind).ok()?;
            let precision = if version.is_embedded() {
                "precision highp float;\n"
            } else {
                ""
            };
            gl.shader_source(
                shader,
                &format!("{}\n{precision}{source}", version.version_declaration()),
            );
            gl.compile_shader(shader);
            if !gl.get_shader_compile_status(shader) {
                eprintln!("blur: {}", gl.get_shader_info_log(shader));
                return None;
            }
            gl.attach_shader(program, shader);
            gl.delete_shader(shader);
        }
        gl.link_program(program);
        if !gl.get_program_link_status(program) {
            eprintln!("blur: {}", gl.get_program_info_log(program));
            return None;
        }
        Some(Gl {
            program,
            vao: gl.create_vertex_array().ok()?,
            texture: gl.create_texture().ok()?,
        })
    }
}

/// What is behind `rect` (as painted before this shape), blurred, with corners of `radius`.
pub(crate) fn backdrop(rect: egui::Rect, radius: f32) -> egui::Shape {
    let paint = move |info: egui::PaintCallbackInfo, painter: &eframe::egui_glow::Painter| {
        let gl = painter.gl();
        GL.with_borrow_mut(|state| {
            let Some(s) = state.get_or_insert_with(|| unsafe { init(gl) }) else {
                return;
            };
            let [w, h] = info.screen_size_px;
            let v = info.viewport_in_pixels();
            let scale = info.pixels_per_point;
            unsafe {
                gl.active_texture(glow::TEXTURE0);
                gl.bind_texture(glow::TEXTURE_2D, Some(s.texture));
                gl.copy_tex_image_2d(glow::TEXTURE_2D, 0, glow::RGB8, 0, 0, w as i32, h as i32, 0);
                gl.generate_mipmap(glow::TEXTURE_2D);
                for (name, value) in [
                    (glow::TEXTURE_MIN_FILTER, glow::LINEAR_MIPMAP_LINEAR),
                    (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                    (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                    (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
                ] {
                    gl.tex_parameter_i32(glow::TEXTURE_2D, name, value as i32);
                }
                gl.use_program(Some(s.program));
                let at = |name| gl.get_uniform_location(s.program, name);
                gl.uniform_1_i32(at("u_screen").as_ref(), 0);
                gl.uniform_2_f32(at("u_screen_px").as_ref(), w as f32, h as f32);
                gl.uniform_4_f32(
                    at("u_rect_px").as_ref(),
                    v.left_px as f32,
                    v.from_bottom_px as f32,
                    v.width_px as f32,
                    v.height_px as f32,
                );
                gl.uniform_1_f32(at("u_radius_px").as_ref(), radius * scale);
                gl.uniform_1_f32(at("u_sigma_px").as_ref(), SIGMA * scale);
                gl.bind_vertex_array(Some(s.vao));
                gl.draw_arrays(glow::TRIANGLES, 0, 3);
            }
        });
    };
    egui::Shape::Callback(egui::PaintCallback {
        rect,
        callback: Arc::new(eframe::egui_glow::CallbackFn::new(paint)),
    })
}
