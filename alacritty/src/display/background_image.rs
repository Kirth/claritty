//! Loading of the image behind the text.
//!
//! Files are read and decoded on a thread of their own, as both can take a while. It sends the
//! result to the event loop, and the next frame uploads it. Until then the window shows what it did
//! before.

use std::fmt::{self, Display, Formatter};
use std::fs::File;
use std::io::{self, Read};
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::SystemTime;

use jpeg_decoder::PixelFormat;
use log::{debug, warn};
use png::ColorType;

use crate::config::UiConfig;
use crate::config::window::ImageFit;
use crate::event::{EventProxy, EventType};
use crate::logging::LOG_TARGET_CONFIG;
use crate::renderer::image::Image;

/// Largest file that is read.
const MAX_FILE_SIZE: u64 = 64 * 1024 * 1024;

/// Most pixels that are decoded, as a small file can have a huge image in it.
const MAX_PIXELS: u64 = 100_000_000;

/// Longest side of the texture, unless the GPU has a lower limit. Larger images are scaled down.
const MAX_TEXTURE_SIZE: u32 = 8192;

/// Shortest side of the texture for tiles, smaller images are repeated in it. Otherwise a window
/// could take millions of them.
const MIN_TILE_SIZE: u32 = 256;

/// Gets the image of the configuration, without waiting for it.
#[derive(Default)]
pub struct BackgroundImageLoader {
    /// Where to send images, and the longest side they can have.
    target: Option<(EventProxy, u32)>,

    /// What is shown or being loaded.
    source: Option<Source>,

    /// Version of the file that is shown.
    version: Option<Version>,

    /// Number of the last request. Results of all others are outdated.
    request: Arc<AtomicU64>,

    /// Image to show from the next frame on.
    changed: Option<Option<Arc<Image>>>,
}

impl BackgroundImageLoader {
    /// Set where to send images, and the longest side of a texture.
    pub fn attach(&mut self, event_proxy: EventProxy, max_texture_size: u32) {
        self.target = Some((event_proxy, max_texture_size.clamp(1, MAX_TEXTURE_SIZE)));
    }

    /// Load the image if the configuration has another one, or if the file changed.
    pub fn update_config(&mut self, config: &UiConfig) {
        let is_tile = config.window.background_image.fit == ImageFit::Tile;
        let source = config.background_image_path().map(|path| Source { path, is_tile });

        if source != self.source {
            self.version = None;
            if source.is_none() {
                self.request.fetch_add(1, Ordering::Relaxed);
                self.changed = Some(None);
            }
            self.source = source;
        }

        self.load();
    }

    /// Load the image again, after the renderer lost it.
    pub fn reload(&mut self) {
        self.version = None;
        self.load();
    }

    fn load(&mut self) {
        let (Some(source), Some((event_proxy, max_size))) = (&self.source, &self.target) else {
            return;
        };

        let (source, event_proxy, max_size) = (source.clone(), event_proxy.clone(), *max_size);
        let shown = self.version;
        let request = self.request.fetch_add(1, Ordering::Relaxed) + 1;
        let last_request = self.request.clone();

        let load = move || {
            let is_outdated = || last_request.load(Ordering::Relaxed) != request;

            // Decoders should not panic for broken files, but nobody would hear about it here.
            let load = || load(&source, max_size, shown, is_outdated);
            let result = panic::catch_unwind(AssertUnwindSafe(load))
                .unwrap_or_else(|_| Err(Error::Invalid("the decoder failed".into())));

            let image = match result {
                _ if is_outdated() => return,
                Ok(None) => return,
                Ok(Some((image, version))) => {
                    debug!("Loaded background image {:?}: {image:?}", source.path);
                    Some((Arc::new(image), version))
                },
                Err(err) => {
                    let path = &source.path;
                    warn!(target: LOG_TARGET_CONFIG, "Unable to load background image {path:?}: {err}");
                    None
                },
            };
            event_proxy.send_event(EventType::BackgroundImage(Loaded { request, image }));
        };

        if let Err(err) = thread::Builder::new().name("background image".into()).spawn(load) {
            warn!(target: LOG_TARGET_CONFIG, "Unable to load background image: {err}");
        }
    }

    /// Take the result of a request, `false` if nothing changed.
    pub fn finish(&mut self, loaded: Loaded) -> bool {
        if loaded.request != self.request.load(Ordering::Relaxed) {
            return false;
        }

        let (image, version) = loaded.image.unzip();
        self.version = version;
        self.changed = Some(image);
        true
    }

    /// Image to show from now on, if it is not the same as before.
    pub fn take_changed(&mut self) -> Option<Option<Arc<Image>>> {
        self.changed.take()
    }
}

/// Result of a request.
#[derive(Debug, Clone)]
pub struct Loaded {
    request: u64,

    /// `None` if there was an error.
    image: Option<(Arc<Image>, Version)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Source {
    path: PathBuf,

    /// Whether the image is going to be repeated.
    is_tile: bool,
}

/// Tells versions of a file apart.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
struct Version {
    modified: Option<SystemTime>,
    len: u64,
}

#[derive(Debug)]
enum Error {
    Io(io::Error),
    NotAFile,
    FileTooLarge,
    TooManyPixels(u32, u32),
    UnknownFormat,
    Invalid(String),
}

impl Display for Error {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "{err}"),
            Self::NotAFile => write!(f, "Not a regular file"),
            Self::FileTooLarge => {
                write!(f, "File is larger than {} MiB", MAX_FILE_SIZE / 1024 / 1024)
            },
            Self::TooManyPixels(width, height) => {
                let max = MAX_PIXELS / 1_000_000;
                write!(f, "{width}x{height} is more than {max} million pixels")
            },
            Self::UnknownFormat => write!(f, "Neither a PNG nor a JPEG file"),
            Self::Invalid(err) => write!(f, "{err}"),
        }
    }
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<png::DecodingError> for Error {
    fn from(err: png::DecodingError) -> Self {
        Self::Invalid(err.to_string())
    }
}

impl From<jpeg_decoder::Error> for Error {
    fn from(err: jpeg_decoder::Error) -> Self {
        Self::Invalid(err.to_string())
    }
}

/// Read and decode an image, `None` if it is the one that is shown, or if nobody needs it anymore.
fn load(
    source: &Source,
    max_size: u32,
    shown: Option<Version>,
    is_outdated: impl Fn() -> bool,
) -> Result<Option<(Image, Version)>, Error> {
    let Some((data, version)) = read(&source.path, shown)? else { return Ok(None) };
    if is_outdated() {
        return Ok(None);
    }

    let image = decode(&data)?;
    drop(data);

    let image = image.into_image(max_size);
    Ok(Some((if source.is_tile { repeat(image) } else { image }, version)))
}

/// Read a file, `None` if it is the version that is shown.
fn read(path: &Path, shown: Option<Version>) -> Result<Option<(Vec<u8>, Version)>, Error> {
    // Opening a pipe would wait for somebody to write to it.
    if !path.metadata()?.is_file() {
        return Err(Error::NotAFile);
    }

    let file = File::open(path)?;
    let metadata = file.metadata()?;
    let version = Version { modified: metadata.modified().ok(), len: metadata.len() };
    if shown == Some(version) {
        return Ok(None);
    }

    let mut data = Vec::new();
    if version.len <= MAX_FILE_SIZE {
        file.take(MAX_FILE_SIZE + 1).read_to_end(&mut data)?;
    }
    if version.len > MAX_FILE_SIZE || data.len() as u64 > MAX_FILE_SIZE {
        return Err(Error::FileTooLarge);
    }

    Ok(Some((data, version)))
}

/// Pixels as they come out of a decoder.
struct Decoded {
    data: Vec<u8>,
    width: u32,
    height: u32,
    format: Format,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum Format {
    Gray,
    Gray16,
    GrayAlpha,
    Rgb,
    Rgba,
    Cmyk,
}

impl Format {
    fn bytes(self) -> usize {
        match self {
            Self::Gray => 1,
            Self::Gray16 | Self::GrayAlpha => 2,
            Self::Rgb => 3,
            Self::Rgba | Self::Cmyk => 4,
        }
    }

    /// RGBA with the colors premultiplied by alpha.
    fn premultiplied(self, pixel: &[u8]) -> [u8; 4] {
        match self {
            Self::Gray => [pixel[0], pixel[0], pixel[0], u8::MAX],
            Self::Gray16 => {
                let gray = (u16::from_ne_bytes([pixel[0], pixel[1]]) >> 8) as u8;
                [gray, gray, gray, u8::MAX]
            },
            Self::GrayAlpha => {
                let gray = multiply(pixel[0], pixel[1]);
                [gray, gray, gray, pixel[1]]
            },
            Self::Rgb => [pixel[0], pixel[1], pixel[2], u8::MAX],
            Self::Rgba => {
                let color = |channel: usize| multiply(pixel[channel], pixel[3]);
                [color(0), color(1), color(2), pixel[3]]
            },
            // Without color management, like most programs do it.
            Self::Cmyk => {
                let color = |channel: usize| multiply(u8::MAX - pixel[channel], u8::MAX - pixel[3]);
                [color(0), color(1), color(2), u8::MAX]
            },
        }
    }
}

/// Product of two values for which 255 is 1.
fn multiply(a: u8, b: u8) -> u8 {
    ((u32::from(a) * u32::from(b) + 127) / 255) as u8
}

/// Decode a file. Colors are taken as sRGB, and the orientation in Exif data is ignored.
fn decode(data: &[u8]) -> Result<Decoded, Error> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        decode_png(data)
    } else if data.starts_with(b"\xff\xd8\xff") {
        decode_jpeg(data)
    } else {
        Err(Error::UnknownFormat)
    }
}

fn check_size(width: u32, height: u32) -> Result<(), Error> {
    match u64::from(width) * u64::from(height) {
        0 => Err(Error::Invalid("The image is empty".into())),
        pixels if pixels > MAX_PIXELS => Err(Error::TooManyPixels(width, height)),
        _ => Ok(()),
    }
}

fn decode_png(data: &[u8]) -> Result<Decoded, Error> {
    let mut decoder = png::Decoder::new(data);

    // No palettes, and 8 bits for each channel.
    decoder.set_transformations(png::Transformations::normalize_to_color8());

    let mut reader = decoder.read_info()?;
    let (width, height) = reader.info().size();
    check_size(width, height)?;

    let mut data = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut data)?;
    data.truncate(info.buffer_size());

    let format = match info.color_type {
        ColorType::Grayscale => Format::Gray,
        ColorType::GrayscaleAlpha => Format::GrayAlpha,
        ColorType::Rgb => Format::Rgb,
        ColorType::Rgba => Format::Rgba,
        ColorType::Indexed => return Err(Error::Invalid("Palette was not expanded".into())),
    };

    // The first frame of an animation can be smaller than the image.
    Decoded::new(data, info.width, info.height, format)
}

fn decode_jpeg(data: &[u8]) -> Result<Decoded, Error> {
    let mut decoder = jpeg_decoder::Decoder::new(data);

    decoder.read_info()?;
    let info = decoder.info().ok_or_else(|| Error::Invalid("No image in the file".into()))?;
    let (width, height) = (info.width.into(), info.height.into());
    check_size(width, height)?;

    let data = decoder.decode()?;
    let format = match info.pixel_format {
        PixelFormat::L8 => Format::Gray,
        PixelFormat::L16 => Format::Gray16,
        PixelFormat::RGB24 => Format::Rgb,
        PixelFormat::CMYK32 => Format::Cmyk,
    };
    Decoded::new(data, width, height, format)
}

impl Decoded {
    fn new(data: Vec<u8>, width: u32, height: u32, format: Format) -> Result<Self, Error> {
        check_size(width, height)?;
        if data.len() != width as usize * height as usize * format.bytes() {
            return Err(Error::Invalid("The image is incomplete".into()));
        }
        Ok(Self { data, width, height, format })
    }

    /// Convert to what the renderer needs, scaling the image down if a side is too long.
    fn into_image(self, max_size: u32) -> Image {
        let Self { data, width, height, format } = self;
        let natural_size = (width as f32, height as f32);

        let longest = width.max(height);
        if longest <= max_size {
            let pixels = data.chunks_exact(format.bytes());
            let pixels = pixels.flat_map(|pixel| format.premultiplied(pixel)).collect();
            return Image { pixels, width, height, natural_size };
        }

        let scaled = |side: u32| {
            let scaled = u64::from(side) * u64::from(max_size) / u64::from(longest);
            (scaled as u32).max(1)
        };
        let (new_width, new_height) = (scaled(width), scaled(height));

        // Each new pixel is the average of those in its place.
        let range = |position: u32, old: u32, new: u32| {
            let edge =
                |position: u32| (u64::from(position) * u64::from(old) / u64::from(new)) as usize;
            edge(position)..edge(position + 1)
        };
        let row_len = width as usize * format.bytes();
        let mut pixels = Vec::with_capacity(new_width as usize * new_height as usize * 4);
        for y in 0..new_height {
            let rows = range(y, height, new_height);
            for x in 0..new_width {
                let columns = range(x, width, new_width);
                let count = (rows.len() * columns.len()) as u64;
                let mut sums = [0; 4];
                for row in rows.clone() {
                    let row = &data[row * row_len..][..row_len];
                    let row = &row[columns.start * format.bytes()..columns.end * format.bytes()];
                    for pixel in row.chunks_exact(format.bytes()) {
                        for (sum, channel) in sums.iter_mut().zip(format.premultiplied(pixel)) {
                            *sum += u64::from(channel);
                        }
                    }
                }
                pixels.extend(sums.map(|sum| ((sum + count / 2) / count) as u8));
            }
        }

        Image { pixels, width: new_width, height: new_height, natural_size }
    }
}

/// Repeat small images, so that it takes less of them to fill a window.
fn repeat(image: Image) -> Image {
    let columns = MIN_TILE_SIZE.div_ceil(image.width);
    let rows = MIN_TILE_SIZE.div_ceil(image.height);
    if columns == 1 && rows == 1 {
        return image;
    }

    let row_len = image.width as usize * 4;
    let mut pixels = Vec::with_capacity(image.pixels.len() * columns as usize);
    for row in image.pixels.chunks_exact(row_len) {
        for _ in 0..columns {
            pixels.extend_from_slice(row);
        }
    }

    Image {
        pixels: pixels.repeat(rows as usize),
        width: image.width * columns,
        height: image.height * rows,
        natural_size: (image.natural_size.0 * columns as f32, image.natural_size.1 * rows as f32),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::fs;

    use png::BitDepth;

    fn png(width: u32, height: u32, color: ColorType, depth: BitDepth, data: &[u8]) -> Vec<u8> {
        let mut file = Vec::new();
        let mut encoder = png::Encoder::new(&mut file, width, height);
        encoder.set_color(color);
        encoder.set_depth(depth);
        if color == ColorType::Indexed {
            encoder.set_palette(vec![1, 2, 3, 40, 50, 60]);
        }
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(data).unwrap();
        writer.finish().unwrap();
        file
    }

    fn pixels(color: ColorType, depth: BitDepth, data: &[u8]) -> Vec<u8> {
        decode(&png(2, 1, color, depth, data)).unwrap().into_image(8192).pixels
    }

    #[test]
    fn png_formats() {
        let eight = BitDepth::Eight;
        assert_eq!(
            pixels(ColorType::Grayscale, eight, &[0, 200]),
            [0, 0, 0, 255, 200, 200, 200, 255]
        );
        assert_eq!(
            pixels(ColorType::GrayscaleAlpha, eight, &[200, 255, 200, 51]),
            [200, 200, 200, 255, 40, 40, 40, 51]
        );
        assert_eq!(
            pixels(ColorType::Rgb, eight, &[1, 2, 3, 4, 5, 6]),
            [1, 2, 3, 255, 4, 5, 6, 255]
        );
        assert_eq!(
            pixels(ColorType::Rgba, eight, &[255, 100, 0, 51, 9, 9, 9, 0]),
            [51, 20, 0, 51, 0, 0, 0, 0]
        );
        assert_eq!(pixels(ColorType::Indexed, eight, &[1, 0]), [40, 50, 60, 255, 1, 2, 3, 255]);
        assert_eq!(
            pixels(ColorType::Grayscale, BitDepth::One, &[0b0100_0000]),
            [0, 0, 0, 255, 255, 255, 255, 255]
        );
        let sixteen = [1, 99, 2, 99, 3, 99, 4, 99, 5, 99, 6, 99];
        assert_eq!(
            pixels(ColorType::Rgb, BitDepth::Sixteen, &sixteen),
            [1, 2, 3, 255, 4, 5, 6, 255]
        );
    }

    #[test]
    fn broken_files() {
        let file = png(2, 2, ColorType::Rgb, BitDepth::Eight, &[7; 12]);
        assert!(decode(&file).is_ok());
        for len in 0..file.len() - 12 {
            // Only the chunk for the end is not needed.
            assert!(decode(&file[..len]).is_err(), "{len} bytes");
        }

        assert!(matches!(decode(b""), Err(Error::UnknownFormat)));
        assert!(matches!(decode(b"GIF89a"), Err(Error::UnknownFormat)));
        assert!(matches!(decode(b"\xff\xd8\xff"), Err(Error::Invalid(_))));
        assert!(matches!(decode(b"\xff\xd8\xff\xe0\x00\x10JFIF"), Err(Error::Invalid(_))));
    }

    #[test]
    fn too_many_pixels() {
        assert!(check_size(10_000, 10_000).is_ok());
        assert!(matches!(check_size(10_001, 10_000), Err(Error::TooManyPixels(10_001, 10_000))));
        assert!(matches!(check_size(u32::MAX, u32::MAX), Err(Error::TooManyPixels(..))));
        assert!(check_size(0, 5).is_err());
    }

    #[test]
    fn large_images_are_scaled_down() {
        let data = vec![0, 100, 10, 30, 50, 50, 0, 0, 10, 30, 50, 50];
        let image = Decoded::new(data, 6, 2, Format::Gray).unwrap().into_image(3);
        assert_eq!((image.width, image.height, image.natural_size), (3, 1, (6., 2.)));
        assert_eq!(image.pixels, [25, 25, 25, 255, 20, 20, 20, 255, 50, 50, 50, 255]);

        // At least a pixel is left of the short side.
        let image = Decoded::new(vec![8; 1000], 1000, 1, Format::Gray).unwrap().into_image(300);
        assert_eq!((image.width, image.height), (300, 1));
        assert!(image.pixels.chunks(4).all(|pixel| pixel == [8, 8, 8, 255]));
    }

    #[test]
    fn small_tiles_are_repeated() {
        let image = Decoded::new(vec![1, 2, 3, 4], 2, 2, Format::Gray).unwrap().into_image(8192);
        let image = repeat(image);
        assert_eq!((image.width, image.height, image.natural_size), (256, 256, (256., 256.)));
        let gray = |x: usize, y: usize| image.pixels[(y * 256 + x) * 4];
        assert_eq!([gray(0, 0), gray(1, 0), gray(0, 1), gray(1, 1)], [1, 2, 3, 4]);
        assert_eq!([gray(254, 254), gray(255, 254), gray(254, 255), gray(255, 255)], [1, 2, 3, 4]);

        let image = Decoded::new(vec![1; 300 * 100], 300, 100, Format::Gray).unwrap();
        let image = repeat(image.into_image(8192));
        assert_eq!((image.width, image.height, image.natural_size), (300, 300, (300., 300.)));
    }

    #[test]
    fn files_are_only_read_when_they_changed() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("image.png");
        assert!(matches!(read(&path, None), Err(Error::Io(_))));
        assert!(matches!(read(directory.path(), None), Err(Error::NotAFile)));

        fs::write(&path, "one").unwrap();
        let (data, version) = read(&path, None).unwrap().unwrap();
        assert_eq!(data, b"one");
        assert!(read(&path, Some(version)).unwrap().is_none());

        fs::write(&path, "three").unwrap();
        let (data, _) = read(&path, Some(version)).unwrap().unwrap();
        assert_eq!(data, b"three");

        File::create(&path).unwrap().set_len(MAX_FILE_SIZE + 1).unwrap();
        assert!(matches!(read(&path, Some(version)), Err(Error::FileTooLarge)));
    }
}
