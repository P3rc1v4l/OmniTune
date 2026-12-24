//! Colour tokens: flat neutral greys, one signal colour, colour only for state. The only place with colour values.
use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle, Theme};
use omni_core::Severity;
use omni_core::settings::{Accent, Density, ThemeChoice, UserSettings};

#[derive(Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    pub ground: Color32,
    pub surface: Color32,
    pub surface2: Color32,
    pub line: Color32,
    pub line_strong: Color32,
    pub ink: Color32,
    pub ink2: Color32,
    pub quiet: Color32,
    pub signal: Color32,
    pub signal_soft: Color32,
    pub on_signal: Color32,
    pub good: Color32,
    pub good_soft: Color32,
    pub warn: Color32,
    pub warn_soft: Color32,
    pub crit: Color32,
    pub crit_soft: Color32,
    pub veil: Color32,
}

const fn c(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

pub fn accent_colors(accent: Accent, dark: bool) -> (Color32, Color32, Color32) {
    // (signal, soft background, text on signal)
    match (accent, dark) {
        (Accent::Jade, false) => (c(0x0B6853), c(0xD7ECE5), c(0xFFFFFF)),
        (Accent::Jade, true) => (c(0x3FD1A8), c(0x12352C), c(0x06221B)),
        (Accent::Blue, false) => (c(0x1C57A8), c(0xDCE7F6), c(0xFFFFFF)),
        (Accent::Blue, true) => (c(0x7DB0FF), c(0x172A47), c(0x06162E)),
        (Accent::Violet, false) => (c(0x5B3FA8), c(0xE8E1F6), c(0xFFFFFF)),
        (Accent::Violet, true) => (c(0xB7A0FF), c(0x2A2047), c(0x17092E)),
        (Accent::Amber, false) => (c(0x8A5200), c(0xF5E6CC), c(0xFFFFFF)),
        (Accent::Amber, true) => (c(0xF0B455), c(0x3A2A10), c(0x261700)),
        (Accent::Rose, false) => (c(0xA8325A), c(0xF7DFE7), c(0xFFFFFF)),
        (Accent::Rose, true) => (c(0xF58AAE), c(0x40182A), c(0x2E0614)),
    }
}

pub fn palette(dark: bool, accent: Accent) -> Palette {
    let (signal, signal_soft, on_signal) = accent_colors(accent, dark);
    // Flat neutral greys: the content is one plain surface, the frame around it a shade off.
    if dark {
        Palette {
            dark,
            ground: c(0x1C1C1C),
            surface: c(0x242424),
            surface2: c(0x2E2E2E),
            line: c(0x333333),
            line_strong: c(0x4A4A4A),
            ink: c(0xF2F2F2),
            ink2: c(0xCCCCCC),
            quiet: c(0x9C9C9C),
            signal,
            signal_soft,
            on_signal,
            good: c(0x6CCB8E),
            good_soft: c(0x1F3527),
            warn: c(0xE5B04F),
            warn_soft: c(0x3A2F1A),
            crit: c(0xF4877D),
            crit_soft: c(0x40221F),
            veil: Color32::from_black_alpha(150),
        }
    } else {
        Palette {
            dark,
            ground: c(0xFFFFFF),
            surface: c(0xF5F5F5),
            surface2: c(0xEBEBEB),
            line: c(0xE4E4E4),
            line_strong: c(0xC6C6C6),
            ink: c(0x1A1A1A),
            ink2: c(0x404040),
            quiet: c(0x5C5C5C),
            signal,
            signal_soft,
            on_signal,
            good: c(0x276A3E),
            good_soft: c(0xE0F0E5),
            warn: c(0x85520A),
            warn_soft: c(0xF7ECD8),
            crit: c(0xB4322C),
            crit_soft: c(0xF8E4E2),
            veil: Color32::from_black_alpha(110),
        }
    }
}

impl Palette {
    /// (text colour, pill background) for a state.
    pub fn severity(&self, s: Severity) -> (Color32, Color32) {
        match s {
            Severity::Neutral => (self.quiet, self.surface2),
            Severity::Good => (self.good, self.good_soft),
            Severity::Warn => (self.warn, self.warn_soft),
            Severity::Critical => (self.crit, self.crit_soft),
        }
    }
}

pub const SEMI: &str = "semi";

pub fn semi(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMI.into()))
}

pub fn fonts(ctx: &egui::Context) {
    let mut f = FontDefinitions::default();
    let dir = omni_sys::paths::windows_dir().join("Fonts");
    let mut load = |file: &str, name: &str| {
        std::fs::read(dir.join(file)).ok().map(|bytes| {
            f.font_data.insert(name.into(), FontData::from_owned(bytes).into());
            name.to_string()
        })
    };
    let regular = load("segoeui.ttf", "segoe");
    let semibold = load("seguisb.ttf", "segoe-semi");
    if let Some(r) = regular {
        f.families.entry(FontFamily::Proportional).or_default().insert(0, r);
    }
    egui_phosphor::add_to_fonts(&mut f, egui_phosphor::Variant::Regular);
    let mut semi_family = f.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    if let Some(s) = semibold {
        semi_family.insert(0, s);
    }
    f.families.insert(FontFamily::Name(SEMI.into()), semi_family);
    ctx.set_fonts(f);
}

pub fn apply(ctx: &egui::Context, user: &UserSettings) {
    let (accent, compact) = (user.accent, user.density == Density::Compact);
    let choice = user.theme;
    for theme in [Theme::Light, Theme::Dark] {
        let p = palette(theme == Theme::Dark, accent);
        let mut v = if p.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
        v.override_text_color = None;
        v.panel_fill = p.ground;
        v.window_fill = p.surface;
        v.window_stroke = Stroke::new(1.0, p.line_strong);
        v.window_corner_radius = CornerRadius::same(8);
        v.menu_corner_radius = CornerRadius::same(6);
        v.extreme_bg_color = p.surface;
        v.faint_bg_color = p.surface2;
        v.hyperlink_color = p.signal;
        v.warn_fg_color = p.warn;
        v.error_fg_color = p.crit;
        v.selection.bg_fill = p.signal_soft;
        v.selection.stroke = Stroke::new(1.0, p.signal);
        let r = CornerRadius::same(5);
        let w = &mut v.widgets;
        w.noninteractive.fg_stroke = Stroke::new(1.0, p.ink2);
        w.noninteractive.bg_stroke = Stroke::new(1.0, p.line);
        w.noninteractive.bg_fill = p.surface;
        w.noninteractive.corner_radius = r;
        for (state, fill, stroke) in [
            (&mut w.inactive, p.surface2, p.line),
            (&mut w.hovered, p.surface2, p.line_strong),
            (&mut w.active, p.signal_soft, p.signal),
            (&mut w.open, p.surface2, p.line_strong),
        ] {
            state.bg_fill = fill;
            state.weak_bg_fill = fill;
            state.bg_stroke = Stroke::new(1.0, stroke);
            state.fg_stroke = Stroke::new(1.0, p.ink);
            state.corner_radius = r;
            state.expansion = 0.0;
        }
        // Buttons at rest are outlines only, as in a tool bar; checkboxes and fields keep a fill.
        w.inactive.weak_bg_fill = Color32::TRANSPARENT;
        w.inactive.bg_stroke = Stroke::new(1.0, p.line_strong);
        ctx.set_visuals_of(theme, v);
        ctx.style_mut_of(theme, |s| {
            s.text_styles.insert(TextStyle::Body, FontId::proportional(13.5));
            s.text_styles.insert(TextStyle::Button, FontId::proportional(13.5));
            s.text_styles.insert(TextStyle::Small, FontId::proportional(11.5));
            s.text_styles.insert(TextStyle::Heading, semi(20.0));
            s.spacing.button_padding = if compact { egui::vec2(10.0, 3.0) } else { egui::vec2(12.0, 4.0) };
            s.spacing.item_spacing = if compact { egui::vec2(6.0, 4.0) } else { egui::vec2(8.0, 6.0) };
            s.spacing.interact_size.y = if compact { 24.0 } else { 28.0 };
            s.animation_time = if user.animations { 0.12 } else { 0.0 };
        });
    }
    ctx.set_theme(match choice {
        ThemeChoice::System => egui::ThemePreference::System,
        ThemeChoice::Light => egui::ThemePreference::Light,
        ThemeChoice::Dark => egui::ThemePreference::Dark,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(c: Color32) -> f64 {
        let f = |v: u8| {
            let v = f64::from(v) / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
    }
    fn contrast(a: Color32, b: Color32) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn text_contrast_is_at_least_4_5() {
        for dark in [false, true] {
            for accent in [Accent::Jade, Accent::Blue, Accent::Violet, Accent::Amber, Accent::Rose] {
                let p = palette(dark, accent);
                let pairs = [
                    (p.ink, p.ground), (p.ink2, p.surface), (p.quiet, p.ground), (p.quiet, p.surface2),
                    (p.on_signal, p.signal), (p.signal, p.signal_soft), (p.signal, p.surface),
                    (p.good, p.good_soft), (p.warn, p.warn_soft), (p.crit, p.crit_soft),
                ];
                for (i, (fg, bg)) in pairs.into_iter().enumerate() {
                    let ratio = contrast(fg, bg);
                    assert!(ratio >= 4.5, "pair {i} dark={dark} {accent:?}: {ratio:.2}");
                }
            }
        }
    }
}
