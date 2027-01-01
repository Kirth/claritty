//! egui look and feel derived from the terminal configuration.

use std::sync::Arc;

use egui::{Color32, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle};
use log::info;
use serde::Serialize;
use skrifa::MetadataProvider;

use alacritty_config_derive::ConfigDeserialize;

use crate::config::UiConfig;
use crate::config::font::{Font, FontDescription};
use crate::display::color::{CellRgb, Rgb};

/// Name under which the terminal's font is registered with egui.
const TERMINAL_FONT: &str = "claritty-terminal";

/// The same for its bold variant, and the family this is in.
const BOLD_FONT: &str = "claritty-terminal-bold";

/// Largest font file to load, it is read in one go when the overlay first opens.
#[cfg(not(any(target_os = "macos", windows)))]
const MAX_FONT_SIZE: u64 = 64 * 1024 * 1024;

/// Lowest contrast ratio of text to the background, what WCAG asks for.
const MIN_CONTRAST: f32 = 4.5;

/// How much of [`Theme::quiet_good`] is not background, and its lowest contrast ratio to it. More is used
/// where that is not reached.
const QUIET_STRENGTH: f32 = 0.4;
const MIN_QUIET_CONTRAST: f32 = 2.;

/// `[overlay]` config section.
#[derive(ConfigDeserialize, Serialize, Copy, Clone, Default, Debug, PartialEq, Eq)]
pub struct OverlayConfig {
    /// Color of what is selected or active, and of what is running.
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
    /// Color of what is selected or active: the green of the terminal, unless configured.
    pub accent: Color32,
    /// Color of icons, directories and borders: the magenta of the terminal.
    pub secondary: Color32,
    /// Color of the first word of a command, between the red and the yellow of the terminal.
    pub command: Color32,
    /// Color of what went wrong: the red of the terminal.
    pub failure: Color32,
    /// Color of what is running. Not the accent if that is the one of success too.
    pub running: Color32,
    /// Color of the cursor of the terminal, and the one in text fields.
    pub cursor: Color32,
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
        let foreground = color(colors.primary.foreground);
        let accent = config.overlay.accent.map(color);
        let readable = |color| readable(color, foreground, background);
        let secondary = readable(ansi[5]);

        Self {
            foreground,
            background,
            ansi,
            accent: accent.unwrap_or_else(|| readable(ansi[2])),
            secondary,
            command: readable(mix(ansi[1], ansi[3], 0.5)),
            failure: readable(ansi[1]),
            running: accent.unwrap_or(secondary),
            cursor: match colors.cursor.background {
                CellRgb::Rgb(rgb) => color(rgb),
                CellRgb::CellForeground | CellRgb::CellBackground => foreground,
            },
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

    /// For what is running, held back.
    pub fn quiet_running(&self) -> Color32 {
        mix(self.background, self.running, 0.55)
    }

    /// Muted text color, for secondary information.
    pub fn dim(&self) -> Color32 {
        mix(self.shade(0.72), self.secondary, 0.35)
    }

    /// Background of what is drawn over the terminal, with a bit of the secondary color in it:
    /// `0.` is the one of the terminal.
    pub fn surface(&self, amount: f32) -> Color32 {
        mix(self.background, self.secondary, amount)
    }

    /// Color of borders and of lines between parts.
    pub fn border(&self) -> Color32 {
        self.surface(0.48)
    }

    /// Background of the selected one of several rows.
    pub fn selection(&self) -> Color32 {
        self.accent.gamma_multiply(0.18)
    }

    /// The bold font of the terminal, or the regular one where `ctx` does not have that.
    pub fn bold(&self, ctx: &egui::Context) -> FontId {
        let family = FontFamily::Name(BOLD_FONT.into());
        let is_loaded = ctx.fonts(|fonts| fonts.definitions().families.contains_key(&family));
        let family = if is_loaded { family } else { self.monospace.family.clone() };
        FontId::new(self.monospace.size, family)
    }

    /// Mix of background and foreground: `0.` is the background, `1.` the foreground.
    pub fn shade(&self, amount: f32) -> Color32 {
        mix(self.background, self.foreground, amount)
    }

    /// A color made more like the foreground until text in it is readable on the background.
    pub fn readable(&self, color: Color32) -> Color32 {
        readable(color, self.foreground, self.background)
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
        visuals.window_fill = self.surface(0.05);
        visuals.panel_fill = self.surface(0.05);
        visuals.window_stroke = Stroke::new(1., self.border());
        visuals.extreme_bg_color = self.background;
        visuals.text_edit_bg_color = Some(self.background);
        visuals.faint_bg_color = self.surface(0.1);
        visuals.code_bg_color = self.surface(0.1);
        visuals.warn_fg_color = self.yellow();
        visuals.error_fg_color = self.failure;
        visuals.selection.bg_fill = accent.gamma_multiply(0.45);
        visuals.selection.stroke = Stroke::new(1., fg);
        visuals.text_cursor.stroke = Stroke::new(2., self.cursor);
        visuals.text_cursor.blink = self.cursor_blinks;

        let widgets = &mut visuals.widgets;
        for (state, amount) in [
            (&mut widgets.noninteractive, 0.06),
            (&mut widgets.inactive, 0.14),
            (&mut widgets.hovered, 0.22),
            (&mut widgets.active, 0.3),
            (&mut widgets.open, 0.22),
        ] {
            state.bg_fill = self.surface(amount);
            state.weak_bg_fill = self.surface(amount);
            state.fg_stroke.color = fg;
        }
        widgets.noninteractive.bg_stroke = Stroke::new(1., self.border());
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

    let has_regular = match load_terminal_font(font.normal(), false) {
        Some(data) => {
            definitions.font_data.insert(TERMINAL_FONT.into(), Arc::new(data));
            definitions
                .families
                .entry(FontFamily::Monospace)
                .or_default()
                .insert(0, TERMINAL_FONT.into());
            true
        },
        None => {
            info!("Overlay uses egui's bundled monospace font");
            false
        },
    };
    // Next to another font it would not fit.
    if let Some(data) = has_regular.then(|| load_terminal_font(&font.bold(), true)).flatten() {
        let mut bold =
            definitions.families.get(&FontFamily::Monospace).cloned().unwrap_or_default();
        bold.insert(0, BOLD_FONT.into());
        definitions.font_data.insert(BOLD_FONT.into(), Arc::new(data));
        definitions.families.insert(FontFamily::Name(BOLD_FONT.into()), bold);
    }

    definitions
}

/// Find the file of a configured font through fontconfig and read it.
#[cfg(not(any(target_os = "macos", windows)))]
fn load_terminal_font(description: &FontDescription, is_bold: bool) -> Option<FontData> {
    use crossfont::ft::fc;

    let config = fc::Config::get_current();
    let mut pattern = fc::Pattern::new();
    pattern.add_family(&description.family);
    match &description.style {
        Some(style) => {
            pattern.add_style(style);
        },
        None => {
            pattern.set_weight(if is_bold { fc::Weight::Bold } else { fc::Weight::Regular });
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
fn load_terminal_font(_description: &FontDescription, _is_bold: bool) -> Option<FontData> {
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

/// A color made more like the foreground until it is readable on the background.
fn readable(color: Color32, foreground: Color32, background: Color32) -> Color32 {
    (0..=10)
        .map(|step| mix(color, foreground, step as f32 / 10.))
        .find(|color| contrast(*color, background) >= MIN_CONTRAST)
        .unwrap_or(foreground)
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
    fn default_colors_are_readable() {
        assert!((contrast(Color32::BLACK, Color32::WHITE) - 21.).abs() < 0.01);

        // All but black are for text.
        let theme = Theme::default();
        for (index, color) in theme.ansi.iter().enumerate().skip(1) {
            let ratio = contrast(*color, theme.background);
            assert!(ratio >= MIN_CONTRAST, "{index}: {ratio}");
        }
        for (index, color) in theme.ansi.iter().enumerate() {
            assert!(!theme.ansi[index + 1..].contains(color) && *color != theme.background);
        }
        assert!(contrast(theme.dim(), theme.surface(0.1)) >= MIN_CONTRAST);
    }

    #[test]
    fn colors_of_the_design() {
        let theme = Theme::default();
        assert_eq!(theme.accent, Color32::from_rgb(0x75, 0xf8, 0xc6));
        assert_eq!(theme.secondary, Color32::from_rgb(0xb3, 0x8d, 0xef));
        assert_eq!(theme.command, Color32::from_rgb(0xfa, 0xaa, 0x89));
        assert_eq!(theme.failure, Color32::from_rgb(0xfb, 0x6c, 0x7e));
        assert_eq!(theme.cursor, Color32::from_rgb(0xfd, 0x9c, 0x82));
        assert_eq!(theme.running, theme.secondary);
    }

    #[test]
    fn roles_follow_the_palette() {
        let config = "[colors.normal]\ngreen = '#00ff00'\nmagenta = '#ff88ff'\nred = '#ff8080'\n\
                      yellow = '#ffff00'\n[colors.cursor]\ncursor = '#123456'\ntext = '#000000'";
        let theme = Theme::from_config(&toml::from_str(config).unwrap());
        assert_eq!(theme.accent, Color32::from_rgb(0, 0xff, 0));
        assert_eq!(theme.secondary, Color32::from_rgb(0xff, 0x88, 0xff));
        assert_eq!(theme.command, Color32::from_rgb(0xff, 0xc0, 0x40));
        assert_eq!(theme.failure, Color32::from_rgb(0xff, 0x80, 0x80));
        assert_eq!(theme.cursor, Color32::from_rgb(0x12, 0x34, 0x56));

        // These palettes are made for dark backgrounds.
        for primary in [
            "background = '#ffffff'\nforeground = '#000000'",
            "background = '#fdf6e3'\nforeground = '#30404a'",
            "background = '#75f8c6'\nforeground = '#000000'",
        ] {
            let config = format!("[colors.primary]\n{primary}");
            let theme = Theme::from_config(&toml::from_str(&config).unwrap());
            for color in [theme.accent, theme.secondary, theme.command, theme.failure] {
                assert!(contrast(color, theme.background) >= MIN_CONTRAST, "{primary}: {color:?}");
            }
        }
    }

    #[test]
    fn bold_only_where_it_was_loaded() {
        let theme = Theme::default();
        let ctx = egui::Context::default();
        let mut output = ctx.run_pass(egui::RawInput::default(), |ctx| {
            assert_eq!(theme.bold(ctx), theme.monospace);
        });
        output.textures_delta.clear();
    }

    #[test]
    fn configured_accent_is_kept() {
        let config: UiConfig = toml::from_str("overlay.accent = '#fefefe'").unwrap();
        let theme = Theme::from_config(&config);
        assert_eq!(theme.accent, Color32::from_rgb(0xfe, 0xfe, 0xfe));
        assert_eq!(theme.running, theme.accent);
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
