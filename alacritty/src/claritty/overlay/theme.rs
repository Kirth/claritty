//! egui look and feel derived from the terminal configuration.

use std::sync::Arc;

use egui::{Color32, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle};
use log::info;

use crate::config::UiConfig;
use crate::config::font::Font;
use crate::display::color::Rgb;

/// Name under which the terminal's font is registered with egui.
const TERMINAL_FONT: &str = "claritty-terminal";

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
    /// Font matching the terminal font and size, in points.
    pub monospace: FontId,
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

        Self {
            foreground: color(colors.primary.foreground),
            background: color(colors.primary.background),
            ansi,
            monospace: FontId::new(size, FontFamily::Monospace),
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

    /// Muted text color, for secondary information.
    pub fn dim(&self) -> Color32 {
        mix(self.background, self.foreground, 0.6)
    }

    /// Mix of background and foreground: `0.` is the background, `1.` the foreground.
    pub fn shade(&self, amount: f32) -> Color32 {
        mix(self.background, self.foreground, amount)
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
        let accent = self.blue();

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
    let bytes = match std::fs::read(&location.path) {
        Ok(bytes) => bytes,
        Err(err) => {
            info!("Overlay could not read font {:?}: {err}", location.path);
            return None;
        },
    };

    // egui only renders OpenType/TrueType outlines; skip bitmap and other formats.
    if !is_sfnt(&bytes) {
        info!("Overlay cannot use font {:?}: not a TrueType/OpenType font", location.path);
        return None;
    }

    info!("Overlay font: {:?} (face {})", location.path, location.index);
    let mut data = FontData::from_owned(bytes);
    data.index = u32::try_from(location.index).unwrap_or(0);
    Some(data)
}

/// Loading the configured font is only implemented through fontconfig.
#[cfg(any(target_os = "macos", windows))]
fn load_terminal_font(_font: &Font) -> Option<FontData> {
    None
}

/// Whether the bytes start like a TrueType/OpenType font or collection.
fn is_sfnt(bytes: &[u8]) -> bool {
    matches!(bytes.get(..4), Some([0, 1, 0, 0] | b"OTTO" | b"true" | b"ttcf"))
}

fn color(rgb: Rgb) -> Color32 {
    let (r, g, b) = rgb.as_tuple();
    Color32::from_rgb(r, g, b)
}

/// Linear mix of two colors in gamma space; `amount` `0.` is `from`, `1.` is `to`.
fn mix(from: Color32, to: Color32, amount: f32) -> Color32 {
    let amount = amount.clamp(0., 1.);
    let channel =
        |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * amount).round() as u8;
    Color32::from_rgb(
        channel(from.r(), to.r()),
        channel(from.g(), to.g()),
        channel(from.b(), to.b()),
    )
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
    fn sfnt_magic() {
        assert!(is_sfnt(&[0, 1, 0, 0, 9]));
        assert!(is_sfnt(b"OTTO...."));
        assert!(is_sfnt(b"ttcf"));
        assert!(!is_sfnt(b"STARTFONT 2.1"));
        assert!(!is_sfnt(b"ot"));
    }
}
