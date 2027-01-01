//! The image behind the terminal.

use std::{fmt, mem, ptr};

use crate::config::window::{BackgroundImage, ImageAnchor, ImageFit};
use crate::display::SizeInfo;
use crate::gl;
use crate::gl::types::*;
use crate::renderer::Error;
use crate::renderer::shader::{ShaderProgram, ShaderVersion};

/// Shader sources for the image rendering program.
const IMAGE_SHADER_F: &str = include_str!("../../res/image.f.glsl");
const IMAGE_SHADER_V: &str = include_str!("../../res/image.v.glsl");

/// Decoded image.
pub struct Image {
    /// RGBA, with the colors premultiplied by alpha, top row first.
    pub pixels: Vec<u8>,

    /// Size of `pixels`.
    pub width: u32,
    pub height: u32,

    /// Size at which the image is shown if it is not scaled to fit, in physical pixels.
    ///
    /// This is different from the size of `pixels` for images that are too large for a texture.
    pub natural_size: (f32, f32),
}

impl fmt::Debug for Image {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Image")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("natural_size", &self.natural_size)
            .finish_non_exhaustive()
    }
}

/// Where a copy of the image is in the window, in pixels from the top left corner. Parts can be
/// outside of the window.
#[derive(Debug, Copy, Clone, PartialEq)]
struct ImageRect {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

/// Where to draw an image in a window.
fn image_rects(
    image: (f32, f32),
    window: (f32, f32),
    fit: ImageFit,
    anchor: ImageAnchor,
) -> Vec<ImageRect> {
    // Compare the aspect ratios without dividing. The side that limits the scale gets exactly the
    // size of the window, so there is never a gap due to rounding.
    let is_wider = image.0 * window.1 > image.1 * window.0;
    let full_width = || (window.0, (image.1 * window.0 / image.0).round().max(1.));
    let full_height = || ((image.0 * window.1 / image.1).round().max(1.), window.1);

    let (width, height) = match fit {
        ImageFit::Cover if is_wider => {
            let (width, height) = full_height();
            (width.max(window.0), height)
        },
        ImageFit::Cover => {
            let (width, height) = full_width();
            (width, height.max(window.1))
        },
        ImageFit::Contain if is_wider => full_width(),
        ImageFit::Contain => full_height(),
        ImageFit::Stretch => window,
        ImageFit::Center => image,
        ImageFit::Tile => {
            let (columns, rows) = (window.0 / image.0, window.1 / image.1);
            let (columns, rows) = (columns.ceil() as usize, rows.ceil() as usize);
            return (0..rows)
                .flat_map(|row| (0..columns).map(move |column| (column as f32, row as f32)))
                .map(|(column, row)| ImageRect {
                    x: column * image.0,
                    y: row * image.1,
                    width: image.0,
                    height: image.1,
                })
                .collect();
        },
    };

    // On whole pixels, so an image that is not scaled stays sharp.
    let (anchor_x, anchor_y) = anchor.fractions();
    let x = ((window.0 - width) * anchor_x).floor();
    let y = ((window.1 - height) * anchor_y).floor();
    vec![ImageRect { x, y, width, height }]
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct Vertex {
    // Normalized screen coordinates.
    x: f32,
    y: f32,

    // Texture coordinates.
    u: f32,
    v: f32,
}

/// What the position of the image depends on.
type Layout = ((f32, f32), ImageFit, ImageAnchor);

#[derive(Debug)]
pub struct ImageRenderer {
    vao: GLuint,
    vbo: GLuint,
    texture: GLuint,

    program: ShaderProgram,
    u_opacity: GLint,
    u_window_opacity: GLint,

    natural_size: (f32, f32),

    /// Layout of the vertices in the buffer.
    layout: Option<Layout>,
    vertex_count: GLsizei,
}

impl ImageRenderer {
    /// Upload an image. `mipmaps` has to be off if the context only has them for some sizes.
    pub fn new(shader_version: ShaderVersion, image: &Image, mipmaps: bool) -> Result<Self, Error> {
        let program = ShaderProgram::new(shader_version, None, IMAGE_SHADER_V, IMAGE_SHADER_F)?;
        let mut renderer = Self {
            u_opacity: program.get_uniform_location(c"opacity")?,
            u_window_opacity: program.get_uniform_location(c"windowOpacity")?,
            program,
            vao: 0,
            vbo: 0,
            texture: 0,
            natural_size: image.natural_size,
            layout: None,
            vertex_count: 0,
        };

        unsafe {
            gl::GenVertexArrays(1, &mut renderer.vao);
            gl::GenBuffers(1, &mut renderer.vbo);
            gl::BindVertexArray(renderer.vao);
            gl::BindBuffer(gl::ARRAY_BUFFER, renderer.vbo);

            // GLES2 shaders have no fixed locations.
            let attributes = [(c"aPos", 0), (c"aTexCoords", 2 * mem::size_of::<f32>())];
            for (name, offset) in attributes {
                let index = gl::GetAttribLocation(renderer.program.id(), name.as_ptr()) as GLuint;
                let stride = mem::size_of::<Vertex>() as GLsizei;
                gl::VertexAttribPointer(index, 2, gl::FLOAT, gl::FALSE, stride, offset as *const _);
                gl::EnableVertexAttribArray(index);
            }

            gl::BindVertexArray(0);
            gl::BindBuffer(gl::ARRAY_BUFFER, 0);
        }

        renderer.upload(image, mipmaps)?;
        Ok(renderer)
    }

    fn upload(&mut self, image: &Image, mipmaps: bool) -> Result<(), Error> {
        let min_filter = if mipmaps { gl::LINEAR_MIPMAP_LINEAR } else { gl::LINEAR };

        unsafe {
            // Errors of others are not about the image. There can be endless ones without a context.
            for _ in 0..16 {
                if gl::GetError() == gl::NO_ERROR {
                    break;
                }
            }

            let bound_texture = bound_texture();
            gl::GenTextures(1, &mut self.texture);
            gl::BindTexture(gl::TEXTURE_2D, self.texture);
            for (parameter, value) in [
                (gl::TEXTURE_WRAP_S, gl::CLAMP_TO_EDGE),
                (gl::TEXTURE_WRAP_T, gl::CLAMP_TO_EDGE),
                (gl::TEXTURE_MIN_FILTER, min_filter),
                (gl::TEXTURE_MAG_FILTER, gl::LINEAR),
            ] {
                gl::TexParameteri(gl::TEXTURE_2D, parameter, value as GLint);
            }
            gl::TexImage2D(
                gl::TEXTURE_2D,
                0,
                gl::RGBA as GLint,
                image.width as GLsizei,
                image.height as GLsizei,
                0,
                gl::RGBA,
                gl::UNSIGNED_BYTE,
                image.pixels.as_ptr().cast(),
            );
            if mipmaps {
                gl::GenerateMipmap(gl::TEXTURE_2D);
            }
            gl::BindTexture(gl::TEXTURE_2D, bound_texture);

            match gl::GetError() {
                gl::NO_ERROR => Ok(()),
                error => Err(format!("OpenGL error {error:#x} uploading the image").into()),
            }
        }
    }

    /// Draw the image over the cleared window.
    ///
    /// The viewport has to cover the window. This leaves its own blending function behind.
    pub fn draw(&mut self, size_info: &SizeInfo, config: &BackgroundImage, window_opacity: f32) {
        unsafe {
            gl::BindVertexArray(self.vao);

            let window = (size_info.width(), size_info.height());
            let layout = (window, config.fit, config.anchor);
            if self.layout != Some(layout) {
                self.layout = Some(layout);
                self.update_vertices(window, config);
            }

            gl::UseProgram(self.program.id());
            gl::Uniform1f(self.u_opacity, config.opacity.as_f32());
            gl::Uniform1f(self.u_window_opacity, window_opacity);

            let bound_texture = bound_texture();
            gl::BindTexture(gl::TEXTURE_2D, self.texture);

            // Alpha of the window stays what it was cleared to.
            gl::BlendFuncSeparate(gl::ONE, gl::ONE_MINUS_SRC_ALPHA, gl::ZERO, gl::ONE);
            gl::DrawArrays(gl::TRIANGLES, 0, self.vertex_count);

            gl::BindTexture(gl::TEXTURE_2D, bound_texture);
            gl::UseProgram(0);
            gl::BindVertexArray(0);
        }
    }

    fn update_vertices(&mut self, window: (f32, f32), config: &BackgroundImage) {
        let mut vertices = Vec::new();
        for rect in image_rects(self.natural_size, window, config.fit, config.anchor) {
            // NDC range from -1 to +1, with Y pointing up.
            let vertex = |u: f32, v: f32| Vertex {
                x: (rect.x + u * rect.width) / window.0 * 2. - 1.,
                y: 1. - (rect.y + v * rect.height) / window.1 * 2.,
                u,
                v,
            };
            let (top_left, bottom_right) = (vertex(0., 0.), vertex(1., 1.));
            let (top_right, bottom_left) = (vertex(1., 0.), vertex(0., 1.));
            vertices.extend([top_left, bottom_left, top_right]);
            vertices.extend([top_right, bottom_left, bottom_right]);
        }
        self.vertex_count = vertices.len() as GLsizei;

        unsafe {
            gl::BindBuffer(gl::ARRAY_BUFFER, self.vbo);
            gl::BufferData(
                gl::ARRAY_BUFFER,
                mem::size_of_val(vertices.as_slice()) as GLsizeiptr,
                if vertices.is_empty() { ptr::null() } else { vertices.as_ptr().cast() },
                gl::STATIC_DRAW,
            );
            gl::BindBuffer(gl::ARRAY_BUFFER, 0);
        }
    }
}

impl Drop for ImageRenderer {
    fn drop(&mut self) {
        unsafe {
            gl::DeleteTextures(1, &self.texture);
            gl::DeleteBuffers(1, &self.vbo);
            gl::DeleteVertexArrays(1, &self.vao);
        }
    }
}

/// Texture of the first unit, which this makes the active one. It is the one samplers use by default.
///
/// The text renderers remember which texture they bound last, so it has to be bound again.
fn bound_texture() -> GLuint {
    let mut texture = 0;
    unsafe {
        gl::ActiveTexture(gl::TEXTURE0);
        gl::GetIntegerv(gl::TEXTURE_BINDING_2D, &mut texture);
    }
    texture as GLuint
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDE: (f32, f32) = (1000., 500.);
    const TALL: (f32, f32) = (500., 1000.);

    fn rect(
        image: (f32, f32),
        window: (f32, f32),
        fit: ImageFit,
        anchor: ImageAnchor,
    ) -> (f32, f32, f32, f32) {
        let rects = image_rects(image, window, fit, anchor);
        assert_eq!(rects.len(), 1);
        (rects[0].x, rects[0].y, rects[0].width, rects[0].height)
    }

    #[test]
    fn cover_fills_the_window() {
        let cover = |image, window, anchor| rect(image, window, ImageFit::Cover, anchor);

        // Too high for the window.
        assert_eq!(cover((100., 100.), WIDE, ImageAnchor::Center), (0., -250., 1000., 1000.));
        assert_eq!(cover((100., 100.), WIDE, ImageAnchor::Top), (0., 0., 1000., 1000.));
        assert_eq!(cover((100., 100.), WIDE, ImageAnchor::BottomLeft), (0., -500., 1000., 1000.));

        // Too wide for the window.
        assert_eq!(cover((100., 100.), TALL, ImageAnchor::Center), (-250., 0., 1000., 1000.));
        assert_eq!(cover((100., 100.), TALL, ImageAnchor::Left), (0., 0., 1000., 1000.));
        assert_eq!(cover((100., 100.), TALL, ImageAnchor::TopRight), (-500., 0., 1000., 1000.));

        // Same shape as the window.
        assert_eq!(cover((2000., 1000.), WIDE, ImageAnchor::Center), (0., 0., 1000., 500.));
    }

    #[test]
    fn contain_shows_the_whole_image() {
        let contain = |image, window, anchor| rect(image, window, ImageFit::Contain, anchor);

        assert_eq!(contain((100., 100.), WIDE, ImageAnchor::Center), (250., 0., 500., 500.));
        assert_eq!(contain((100., 100.), WIDE, ImageAnchor::BottomRight), (500., 0., 500., 500.));
        assert_eq!(contain((2000., 2000.), TALL, ImageAnchor::Center), (0., 250., 500., 500.));
        assert_eq!(contain((2000., 2000.), TALL, ImageAnchor::Top), (0., 0., 500., 500.));
        assert_eq!(contain((2000., 2000.), TALL, ImageAnchor::Bottom), (0., 500., 500., 500.));

        // It does not vanish.
        assert_eq!(contain((8000., 1.), TALL, ImageAnchor::Top), (0., 0., 500., 1.));
    }

    #[test]
    fn stretch_ignores_shape_and_anchor() {
        let stretched = rect((30., 70.), WIDE, ImageFit::Stretch, ImageAnchor::BottomRight);
        assert_eq!(stretched, (0., 0., 1000., 500.));
    }

    #[test]
    fn center_does_not_scale() {
        let center = |image, anchor| rect(image, WIDE, ImageFit::Center, anchor);

        assert_eq!(center((101., 51.), ImageAnchor::Center), (449., 224., 101., 51.));
        assert_eq!(center((101., 51.), ImageAnchor::TopLeft), (0., 0., 101., 51.));
        assert_eq!(center((101., 51.), ImageAnchor::Right), (899., 224., 101., 51.));

        // Larger than the window.
        assert_eq!(center((2000., 700.), ImageAnchor::Center), (-500., -100., 2000., 700.));
        assert_eq!(center((2000., 700.), ImageAnchor::Bottom), (-500., -200., 2000., 700.));
    }

    #[test]
    fn tiles_cover_the_window() {
        let rects = image_rects((300., 250.), WIDE, ImageFit::Tile, ImageAnchor::Center);
        assert_eq!(rects.len(), 4 * 2);
        assert_eq!(rects[0], ImageRect { x: 0., y: 0., width: 300., height: 250. });
        assert_eq!(rects[7], ImageRect { x: 900., y: 250., width: 300., height: 250. });
    }

    #[test]
    fn no_gaps_from_rounding() {
        for width in 1..400 {
            for image in [(1920., 1080.), (1080., 1920.), (333., 334.), (7., 3.)] {
                let window = (width as f32 * 7., 777.);
                for anchor in [ImageAnchor::TopLeft, ImageAnchor::Center, ImageAnchor::BottomRight]
                {
                    let (x, y, width, height) = rect(image, window, ImageFit::Cover, anchor);
                    assert!(x <= 0. && y <= 0.);
                    assert!(x + width >= window.0 && y + height >= window.1);

                    let (x, y, width, height) = rect(image, window, ImageFit::Contain, anchor);
                    assert!(width <= window.0 && height <= window.1);
                    assert!(x >= 0. && y >= 0.);
                }
            }
        }
    }
}
