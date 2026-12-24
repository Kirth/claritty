//! egui look and feel derived from the terminal configuration.

use std::sync::Arc;

use egui::{Color32, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle};
use log::info;
use serde::Serialize;
use skrifa::MetadataProvider;

use alacritty_config_derive::ConfigDeserialize;

use crate::config::UiConfig;
use crate::config::font::Font;
use crate::display::color::Rgb;

/// Name under which the terminal's font is registered with egui.
const TERMINAL_FONT: &str = "claritty-terminal";

/// Largest font file to load, it is read in one go when the overlay first opens.
#[cfg(not(any(target_os = "macos", windows)))]
const MAX_FONT_SIZE: u64 = 64 * 1024 * 1024;

/// Accent color, unless the background is too similar to it.
const DEFAULT_ACCENT: Color32 = Color32::from_rgb(0x56, 0xc7, 0xc2);

/// Lowest contrast ratio of the default accent color to the background, what WCAG asks for text.
const MIN_ACCENT_CONTRAST: f32 = 4.5;

/// How much of [`Theme::quiet_good`] is not background, and its lowest contrast ratio to it. More is used
/// where that is not reached.
const QUIET_STRENGTH: f32 = 0.4;
const MIN_QUIET_CONTRAST: f32 = 2.;

/// `[overlay]` config section.
#[derive(ConfigDeserialize, Serialize, Copy, Clone, Default, Debug, PartialEq, Eq)]
pub struct OverlayConfig {
    /// Color of what is selected, active or running.
    pub accent: Option<Rgb>,
}

/// Terminal colors and font sizes for layers to draw with.
///
/// The egui style is already set up from this (window fill, text color, widget colors, a
/// monospace text style matching the terminal font), so plain egui widgets fit in. Use these
/// fields for things egui has no notion of, like coloring an exit status chip.
#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    /// Terminal foreground color.
    pub foreground: Color32,
    /// Terminal background color.
    pub background: Color32,
    /// The 16 ANSI colors: `0..8` normal (black, red, green, yellow, blue, magenta, cyan,
    /// white), `8..16` their bright variants.
    pub ansi: [Color32; 16],
    /// Color of what is selected, active or running, and of the borders of menus.
    pub accent: Color32,
    /// Font matching the terminal font and size, in points.
    pub monospace: FontId,
    /// Whether the cursor in text fields blinks, like the one of the terminal.
    pub cursor_blinks: bool,
}

impl Default for Theme {
    fn default() -> Self {
        Self::from_config(&UiConfig::default())
    }
}

impl Theme {
    pub fn from_config(config: &UiConfig) -> Self {
        let colors = &config.colors;
        let normal = &colors.normal;
        let bright = &colors.bright;
        let ansi = [
            normal.black,
            normal.red,
            normal.green,
            normal.yellow,
            normal.blue,
            normal.magenta,
            normal.cyan,
            normal.white,
            bright.black,
            bright.red,
            bright.green,
            bright.yellow,
            bright.blue,
            bright.magenta,
            bright.cyan,
            bright.white,
        ]
        .map(color);

        // The terminal font size is in points at 96 DPI; egui points are logical pixels.
        let size = config.font.size().as_px();

        let background = color(colors.primary.background);
        let accent = config.overlay.accent.map(color);

        Self {
            foreground: color(colors.primary.foreground),
            background,
            ansi,
            accent: accent.unwrap_or_else(|| default_accent(background)),
            monospace: FontId::new(size, FontFamily::Monospace),
            cursor_blinks: config.cursor.style().blinking,
        }
    }

    pub fn red(&self) -> Color32 {
        self.ansi[1]
    }

    pub fn green(&self) -> Color32 {
        self.ansi[2]
    }

    pub fn yellow(&self) -> Color32 {
        self.ansi[3]
    }

    pub fn blue(&self) -> Color32 {
        self.ansi[4]
    }

    /// The normal or bright variant of an ANSI color, `0..8`, whichever has more contrast to the
    /// background.
    pub fn readable_ansi(&self, index: usize) -> Color32 {
        let contrast = |color: Color32| (color.intensity() - self.background.intensity()).abs();
        let (normal, bright) = (self.ansi[index], self.ansi[index + 8]);
        if contrast(bright) > contrast(normal) { bright } else { normal }
    }

    /// For what went well and needs no attention: a muted mix of blue, grey and green, close to the
    /// background.
    pub fn quiet_good(&self) -> Color32 {
        let blend = mix(self.green(), self.blue(), 0.5);
        let grey = Color32::from_gray(luminance(blend).round() as u8);
        let blend = mix(blend, grey, 0.2);

        let steps = |from: f32| (0..=10).map(move |step| from + (1. - from) * step as f32 / 10.);
        let weaker = steps(QUIET_STRENGTH).map(|amount| mix(self.background, blend, amount));
        let stronger = steps(0.).map(|amount| mix(blend, self.foreground, amount));
        weaker
            .chain(stronger)
            .find(|color| contrast(*color, self.background) >= MIN_QUIET_CONTRAST)
            .unwrap_or(self.foreground)
    }

    /// For what is running: the accent, held back.
    pub fn quiet_running(&self) -> Color32 {
        mix(self.background, self.accent, 0.55)
    }

    /// Muted text color, for secondary information.
    pub fn dim(&self) -> Color32 {
        mix(self.background, self.foreground, 0.6)
    }

    /// Mix of background and foreground: `0.` is the background, `1.` the foreground.
    pub fn shade(&self, amount: f32) -> Color32 {
        mix(self.background, self.foreground, amount)
    }

    /// A color made more like the foreground until text in it is readable on the background.
    pub fn readable(&self, color: Color32) -> Color32 {
        (0..=10)
            .map(|step| mix(color, self.foreground, step as f32 / 10.))
            .find(|color| contrast(*color, self.background) >= MIN_ACCENT_CONTRAST)
            .unwrap_or(self.foreground)
    }

    /// Whether the terminal has a dark background.
    pub fn is_dark(&self) -> bool {
        luminance(self.background) < luminance(self.foreground)
    }

    /// Apply the theme to an egui style.
    pub(super) fn apply(&self, style: &mut egui::Style) {
        let dark = self.is_dark();
        let mut visuals = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };

        let fg = self.foreground;
        let accent = self.accent;

        visuals.override_text_color = Some(fg);
        visuals.hyperlink_color = accent;
        visuals.window_fill = self.shade(0.06);
        visuals.panel_fill = self.shade(0.06);
        visuals.window_stroke = Stroke::new(1., self.shade(0.25));
        visuals.extreme_bg_color = self.background;
        visuals.text_edit_bg_color = Some(self.background);
        visuals.faint_bg_color = self.shade(0.1);
        visuals.code_bg_color = self.shade(0.1);
        visuals.warn_fg_color = self.yellow();
        visuals.error_fg_color = self.red();
        visuals.selection.bg_fill = accent.gamma_multiply(0.45);
        visuals.selection.stroke = Stroke::new(1., fg);
        visuals.text_cursor.stroke = Stroke::new(2., fg);
        visuals.text_cursor.blink = self.cursor_blinks;

        let widgets = &mut visuals.widgets;
        for (state, amount) in [
            (&mut widgets.noninteractive, 0.06),
            (&mut widgets.inactive, 0.14),
            (&mut widgets.hovered, 0.22),
            (&mut widgets.active, 0.3),
            (&mut widgets.open, 0.22),
        ] {
            state.bg_fill = self.shade(amount);
            state.weak_bg_fill = self.shade(amount);
            state.fg_stroke.color = fg;
        }
        widgets.noninteractive.bg_stroke = Stroke::new(1., self.shade(0.25));
        widgets.hovered.bg_stroke = Stroke::new(1., accent);
        widgets.active.bg_stroke = Stroke::new(1., accent);

        style.visuals = visuals;
        style.text_styles.insert(TextStyle::Monospace, self.monospace.clone());
    }
}

/// Font definitions with the terminal's font first in the monospace family.
///
/// Falls back to egui's bundled fonts when the configured font cannot be found or loaded.
pub(super) fn font_definitions(font: &Font) -> FontDefinitions {
    let mut definitions = FontDefinitions::default();

    match load_terminal_font(font) {
        Some(data) => {
            definitions.font_data.insert(TERMINAL_FONT.into(), Arc::new(data));
            definitions
                .families
                .entry(FontFamily::Monospace)
                .or_default()
                .insert(0, TERMINAL_FONT.into());
        },
        None => info!("Overlay uses egui's bundled monospace font"),
    }

    definitions
}

/// Find the configured regular font's file through fontconfig and read it.
#[cfg(not(any(target_os = "macos", windows)))]
fn load_terminal_font(font: &Font) -> Option<FontData> {
    use crossfont::ft::fc;

    let description = font.normal();
    let config = fc::Config::get_current();
    let mut pattern = fc::Pattern::new();
    pattern.add_family(&description.family);
    match &description.style {
        Some(style) => {
            pattern.add_style(style);
        },
        None => {
            pattern.set_weight(fc::Weight::Regular);
            pattern.set_slant(fc::Slant::Roman);
        },
    }
    pattern.config_substitute(config, fc::MatchKind::Pattern);
    pattern.default_substitute();

    let location = fc::font_match(config, &pattern)?.ft_face_location(0)?;
    let path = &location.path;
    match read_font(path, location.index as u32) {
        Ok(data) => {
            info!("Overlay font: {path:?} (face {})", data.index);
            Some(data)
        },
        Err(err) => {
            info!("Overlay cannot use font {path:?}: {err}");
            None
        },
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn read_font(path: &std::path::Path, index: u32) -> Result<FontData, String> {
    let size = std::fs::metadata(path).map_err(|err| err.to_string())?.len();
    if size > MAX_FONT_SIZE {
        return Err(format!("too large ({size} bytes)"));
    }
    let bytes = std::fs::read(path).map_err(|err| err.to_string())?;
    font_data(bytes, index)
}

/// Loading the configured font is only implemented through fontconfig.
#[cfg(any(target_os = "macos", windows))]
fn load_terminal_font(_font: &Font) -> Option<FontData> {
    None
}

/// Font data egui is certain to accept; it panics on fonts it cannot parse.
///
/// `index` is a face index as fontconfig and FreeType use it: the upper 16 bits select a named
/// instance of a variable font. egui wants the plain face index, and gets the default instance.
#[cfg_attr(any(target_os = "macos", windows), allow(dead_code))]
fn font_data(bytes: Vec<u8>, index: u32) -> Result<FontData, String> {
    let index = index & 0xffff;

    // The same check egui does.
    let font = skrifa::FontRef::from_index(&bytes, index).map_err(|err| err.to_string())?;

    // Bitmap-only fonts parse, but egui has nothing to draw.
    if font.outline_glyphs().format().is_none() {
        return Err("no outlines".into());
    }

    let mut data = FontData::from_owned(bytes);
    data.index = index;
    Ok(data)
}

fn color(rgb: Rgb) -> Color32 {
    let (r, g, b) = rgb.as_tuple();
    Color32::from_rgb(r, g, b)
}

/// Linear mix of two colors in gamma space; `amount` `0.` is `from`, `1.` is `to`.
pub(super) fn mix(from: Color32, to: Color32, amount: f32) -> Color32 {
    let amount = amount.clamp(0., 1.);
    let channel =
        |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * amount).round() as u8;
    Color32::from_rgb(
        channel(from.r(), to.r()),
        channel(from.g(), to.g()),
        channel(from.b(), to.b()),
    )
}

/// The default accent color, made darker or brighter until it is readable on the background.
fn default_accent(background: Color32) -> Color32 {
    let towards = [Color32::BLACK, Color32::WHITE]
        .into_iter()
        .max_by(|a, b| contrast(*a, background).total_cmp(&contrast(*b, background)))
        .unwrap_or(Color32::WHITE);
    (0..=20)
        .map(|step| mix(DEFAULT_ACCENT, towards, step as f32 / 20.))
        .find(|color| contrast(*color, background) >= MIN_ACCENT_CONTRAST)
        .unwrap_or(towards)
}

/// Contrast ratio as defined by WCAG, from 1 to 21.
fn contrast(a: Color32, b: Color32) -> f32 {
    let luminance = |color: Color32| {
        let [r, g, b, _] = egui::Rgba::from(color).to_array();
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Relative luminance approximation, good enough to tell dark from light.
fn luminance(color: Color32) -> f32 {
    0.2126 * f32::from(color.r()) + 0.7152 * f32::from(color.g()) + 0.0722 * f32::from(color.b())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mix_endpoints() {
        let a = Color32::from_rgb(0, 100, 200);
        let b = Color32::from_rgb(200, 100, 0);
        assert_eq!(mix(a, b, 0.), a);
        assert_eq!(mix(a, b, 1.), b);
        assert_eq!(mix(a, b, 0.5), Color32::from_rgb(100, 100, 100));
        assert_eq!(mix(a, b, 7.), b);
    }

    #[test]
    fn default_theme_follows_default_colors() {
        let config = UiConfig::default();
        let theme = Theme::from_config(&config);
        assert_eq!(theme.background, color(config.colors.primary.background));
        assert_eq!(theme.red(), color(config.colors.normal.red));
        assert_eq!(theme.ansi[15], color(config.colors.bright.white));
        assert!(theme.is_dark());
        assert_eq!(theme.monospace.size, config.font.size().as_px());
    }

    #[test]
    fn accent_is_readable() {
        assert_eq!(Theme::default().accent, DEFAULT_ACCENT);
        assert!((contrast(Color32::BLACK, Color32::WHITE) - 21.).abs() < 0.01);

        let backgrounds = [(255, 255, 255), (0xfd, 0xf6, 0xe3), (128, 128, 128), (86, 199, 194)];
        for (r, g, b) in backgrounds {
            let background = Color32::from_rgb(r, g, b);
            let accent = default_accent(background);
            assert!(contrast(accent, background) >= MIN_ACCENT_CONTRAST, "{accent:?}");
        }
        // Still teal.
        let accent = default_accent(Color32::WHITE);
        assert!(accent.g() > 2 * accent.r() && accent.b() > 2 * accent.r(), "{accent:?}");
    }

    #[test]
    fn configured_accent_is_kept() {
        let config: UiConfig = toml::from_str("overlay.accent = '#fefefe'").unwrap();
        let theme = Theme::from_config(&config);
        assert_eq!(theme.accent, Color32::from_rgb(0xfe, 0xfe, 0xfe));
        assert_eq!(toml::from_str::<UiConfig>("").unwrap().overlay, OverlayConfig::default());
    }

    #[test]
    fn quiet_color_stays_in_the_background() {
        let themes = [
            "",
            "background = '#000000'\nforeground = '#ffffff'",
            "background = '#181818'\nforeground = '#d8d8d8'",
            "background = '#ffffff'\nforeground = '#000000'",
            "background = '#fdf6e3'\nforeground = '#30404a'",
            "background = '#808080'\nforeground = '#ffffff'",
        ];
        let palettes = [
            "",
            "green = '#90a959'\nblue = '#6a9fb5'",
            "green = '#00cd00'\nblue = '#0000ee'",
            "green = '#859900'\nblue = '#268bd2'",
        ];
        for (primary, normal) in themes.iter().flat_map(|a| palettes.iter().map(move |b| (a, b))) {
            let config = format!("[colors.primary]\n{primary}\n[colors.normal]\n{normal}");
            let theme = Theme::from_config(&toml::from_str(&config).unwrap());
            let color = theme.quiet_good();
            let ratio = contrast(color, theme.background);
            assert!((MIN_QUIET_CONTRAST..3.).contains(&ratio), "{config}: {color:?} {ratio}");
        }

        // Red is the weakest, and it is far less colorful than the green of the theme.
        let theme = Theme::default();
        let color = theme.quiet_good();
        assert!(color.r() < color.g() && color.r() < color.b(), "{color:?}");
        let range = |color: Color32| {
            let [r, g, b, _] = color.to_array();
            r.max(g).max(b) - r.min(g).min(b)
        };
        assert!(range(color) * 2 < range(theme.green()), "{color:?}");
    }

    /// Lay out text with a font, which makes egui parse it.
    fn use_font(data: FontData) {
        let mut definitions = FontDefinitions::default();
        definitions.font_data.insert(TERMINAL_FONT.into(), Arc::new(data));
        let family = definitions.families.get_mut(&FontFamily::Monospace).unwrap();
        family.insert(0, TERMINAL_FONT.into());

        let ctx = egui::Context::default();
        ctx.set_fonts(definitions);
        let mut output = ctx.run_pass(egui::RawInput::default(), |ctx| {
            egui::Area::new(egui::Id::unique("font-test")).show(ctx, |ui| ui.monospace("text"));
        });
        output.textures_delta.clear();
    }

    fn bundled_font() -> Vec<u8> {
        let definitions = FontDefinitions::default();
        let name = &definitions.families[&FontFamily::Monospace][0];
        definitions.font_data[name].bytes().to_vec()
    }

    #[test]
    fn named_instance_is_masked() {
        // Face 0, named instance 5.
        let data = font_data(bundled_font(), 327680).unwrap();
        assert_eq!(data.index, 0);
        use_font(data);
    }

    #[test]
    fn broken_fonts_are_rejected() {
        assert!(font_data(Vec::new(), 0).is_err());
        assert!(font_data(b"STARTFONT 2.1".to_vec(), 0).is_err());
        assert!(font_data(vec![0, 1, 0, 0, 9], 0).is_err());
        assert!(font_data(b"OTTO....".to_vec(), 0).is_err());
        assert!(font_data(b"ttcf".to_vec(), 0).is_err());
        assert!(font_data(bundled_font(), 3).is_err());
    }

    #[test]
    fn truncated_fonts_do_not_panic() {
        let font = bundled_font();
        for length in [12, 100, 1000, font.len() / 4, font.len() / 2, font.len() - 1] {
            if let Ok(data) = font_data(font[..length].to_vec(), 0) {
                use_font(data);
            }
        }
    }
}
