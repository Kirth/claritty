//! Save and restore the OpenGL state egui touches.
//!
//! Alacritty's renderers set some state once (at creation or on resize) and assume it stays
//! that way between frames: the blend function and `GL_BLEND`, the viewport with padding,
//! `GL_UNPACK_ALIGNMENT` for glyph uploads, no scissor test. `egui_glow` changes all of those and
//! more while painting (see `egui_glow::Painter::paint_primitives` and `set_texture`).
//!
//! Rather than re-establishing what we believe the renderers need, which silently breaks the
//! moment a renderer starts relying on one more piece of state, everything `egui_glow` writes is
//! read back with `glGet*` before egui paints and written back afterwards. The queries only run on
//! frames where an overlay layer is visible.

use crate::gl;
use crate::gl::types::{GLboolean, GLenum, GLint};

/// OpenGL state as it was before egui painted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SavedGlState {
    program: GLint,
    vertex_array: GLint,
    element_array_buffer: GLint,
    array_buffer: GLint,
    active_texture: GLint,
    /// `GL_TEXTURE_BINDING_2D` of the active texture unit.
    texture_active_unit: GLint,
    /// `GL_TEXTURE_BINDING_2D` of unit 0, when it is not the active one (egui paints with it).
    texture_unit0: Option<GLint>,
    blend: bool,
    blend_src_rgb: GLint,
    blend_dst_rgb: GLint,
    blend_src_alpha: GLint,
    blend_dst_alpha: GLint,
    blend_equation_rgb: GLint,
    blend_equation_alpha: GLint,
    scissor_test: bool,
    scissor_box: [GLint; 4],
    viewport: [GLint; 4],
    color_mask: [GLboolean; 4],
    cull_face: bool,
    depth_test: bool,
    unpack_alignment: GLint,
    /// Only queried when the context supports sRGB framebuffers, like egui does.
    framebuffer_srgb: Option<bool>,
}

impl SavedGlState {
    /// Read the current state.
    ///
    /// # Safety
    ///
    /// The window's OpenGL context must be current and the `gl` functions loaded.
    pub(super) unsafe fn save(srgb_framebuffer: bool) -> Self {
        unsafe {
            let active_texture = integer(gl::ACTIVE_TEXTURE);
            let texture_active_unit = integer(gl::TEXTURE_BINDING_2D);
            let texture_unit0 = (active_texture != gl::TEXTURE0 as GLint).then(|| {
                gl::ActiveTexture(gl::TEXTURE0);
                let binding = integer(gl::TEXTURE_BINDING_2D);
                gl::ActiveTexture(active_texture as GLenum);
                binding
            });

            let mut scissor_box = [0; 4];
            gl::GetIntegerv(gl::SCISSOR_BOX, scissor_box.as_mut_ptr());
            let mut viewport = [0; 4];
            gl::GetIntegerv(gl::VIEWPORT, viewport.as_mut_ptr());
            let mut color_mask = [0; 4];
            gl::GetBooleanv(gl::COLOR_WRITEMASK, color_mask.as_mut_ptr());

            Self {
                program: integer(gl::CURRENT_PROGRAM),
                vertex_array: integer(gl::VERTEX_ARRAY_BINDING),
                element_array_buffer: integer(gl::ELEMENT_ARRAY_BUFFER_BINDING),
                array_buffer: integer(gl::ARRAY_BUFFER_BINDING),
                active_texture,
                texture_active_unit,
                texture_unit0,
                blend: gl::IsEnabled(gl::BLEND) == gl::TRUE,
                blend_src_rgb: integer(gl::BLEND_SRC_RGB),
                blend_dst_rgb: integer(gl::BLEND_DST_RGB),
                blend_src_alpha: integer(gl::BLEND_SRC_ALPHA),
                blend_dst_alpha: integer(gl::BLEND_DST_ALPHA),
                blend_equation_rgb: integer(gl::BLEND_EQUATION_RGB),
                blend_equation_alpha: integer(gl::BLEND_EQUATION_ALPHA),
                scissor_test: gl::IsEnabled(gl::SCISSOR_TEST) == gl::TRUE,
                scissor_box,
                viewport,
                color_mask,
                cull_face: gl::IsEnabled(gl::CULL_FACE) == gl::TRUE,
                depth_test: gl::IsEnabled(gl::DEPTH_TEST) == gl::TRUE,
                unpack_alignment: integer(gl::UNPACK_ALIGNMENT),
                framebuffer_srgb: srgb_framebuffer
                    .then(|| gl::IsEnabled(gl::FRAMEBUFFER_SRGB) == gl::TRUE),
            }
        }
    }

    /// Write the saved state back.
    ///
    /// # Safety
    ///
    /// The same context as in [`Self::save`] must be current.
    pub(super) unsafe fn restore(&self) {
        unsafe {
            gl::UseProgram(self.program as u32);

            gl::BindVertexArray(self.vertex_array as u32);
            // The element array binding is part of the vertex array object; without one bound
            // there is nothing to restore it into.
            if self.vertex_array != 0 {
                gl::BindBuffer(gl::ELEMENT_ARRAY_BUFFER, self.element_array_buffer as u32);
            }
            gl::BindBuffer(gl::ARRAY_BUFFER, self.array_buffer as u32);

            if let Some(binding) = self.texture_unit0 {
                gl::ActiveTexture(gl::TEXTURE0);
                gl::BindTexture(gl::TEXTURE_2D, binding as u32);
            }
            gl::ActiveTexture(self.active_texture as GLenum);
            gl::BindTexture(gl::TEXTURE_2D, self.texture_active_unit as u32);

            set_enabled(gl::BLEND, self.blend);
            gl::BlendEquationSeparate(
                self.blend_equation_rgb as GLenum,
                self.blend_equation_alpha as GLenum,
            );
            gl::BlendFuncSeparate(
                self.blend_src_rgb as GLenum,
                self.blend_dst_rgb as GLenum,
                self.blend_src_alpha as GLenum,
                self.blend_dst_alpha as GLenum,
            );

            set_enabled(gl::SCISSOR_TEST, self.scissor_test);
            let [x, y, width, height] = self.scissor_box;
            gl::Scissor(x, y, width, height);
            let [x, y, width, height] = self.viewport;
            gl::Viewport(x, y, width, height);
            let [r, g, b, a] = self.color_mask;
            gl::ColorMask(r, g, b, a);

            set_enabled(gl::CULL_FACE, self.cull_face);
            set_enabled(gl::DEPTH_TEST, self.depth_test);
            gl::PixelStorei(gl::UNPACK_ALIGNMENT, self.unpack_alignment);

            if let Some(enabled) = self.framebuffer_srgb {
                set_enabled(gl::FRAMEBUFFER_SRGB, enabled);
            }
        }
    }
}

unsafe fn integer(name: GLenum) -> GLint {
    let mut value = 0;
    unsafe { gl::GetIntegerv(name, &mut value) };
    value
}

unsafe fn set_enabled(capability: GLenum, enabled: bool) {
    unsafe {
        if enabled {
            gl::Enable(capability);
        } else {
            gl::Disable(capability);
        }
    }
}
