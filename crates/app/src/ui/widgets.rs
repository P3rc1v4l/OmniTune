//! Small hand painted controls shared by all pages.
use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Rect, Response, RichText, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use omni_core::Severity;

use super::theme::{Palette, semi};

pub fn card(p: &Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(egui::Margin::same(14))
}

pub fn title(ui: &mut Ui, p: &Palette, text: &str, size: f32) {
    ui.label(RichText::new(text).font(semi(size)).color(p.ink));
}

pub fn quiet(ui: &mut Ui, p: &Palette, text: impl Into<String>) {
    ui.add(egui::Label::new(RichText::new(text).color(p.quiet)).wrap());
}

pub fn primary(ui: &mut Ui, p: &Palette, text: &str, enabled: bool) -> Response {
    let (fill, fg) = if enabled { (p.signal, p.on_signal) } else { (p.surface2, p.quiet) };
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(text).font(semi(13.5)).color(fg))
            .fill(fill)
            .stroke(Stroke::NONE),
    )
}

pub fn button(ui: &mut Ui, text: &str, enabled: bool) -> Response {
    ui.add_enabled(enabled, egui::Button::new(text))
}

pub fn pill(ui: &mut Ui, p: &Palette, severity: Severity, text: &str) {
    let (fg, bg) = p.severity(severity);
    let galley = ui.painter().layout_no_wrap(text.to_string(), FontId::proportional(11.5), fg);
    // Painted by hand so it keeps its height inside tall rows.
    let (rect, response) = ui.allocate_exact_size(galley.size() + vec2(14.0, 6.0), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
    let rect = Rect::from_center_size(rect.center(), galley.size() + vec2(14.0, 4.0));
    ui.painter().rect_filled(rect, CornerRadius::same(8), bg);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, fg);
}

/// On/off switch; returns a response that reports clicks.
pub fn switch(ui: &mut Ui, p: &Palette, on: bool, enabled: bool, label: &str) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(36.0, 20.0), sense);
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, enabled, on, label));
    let track = if on { p.signal } else { p.line_strong };
    let track = if enabled { track } else { track.gamma_multiply(0.45) };
    ui.painter().rect_filled(rect, CornerRadius::same(10), track);
    let x = if on { rect.right() - 10.0 } else { rect.left() + 10.0 };
    let knob = if on { p.on_signal } else { p.surface };
    ui.painter().circle_filled(pos2(x, rect.center().y), 7.0, knob);
    if response.has_focus() {
        ui.painter().rect_stroke(rect.expand(2.0), CornerRadius::same(12), Stroke::new(2.0, p.signal), StrokeKind::Outside);
    }
    response
}

/// Sidebar entry with icon, label and an optional count or activity dot.
pub fn nav(ui: &mut Ui, p: &Palette, icon: &str, label: &str, selected: bool, badge: Option<String>, busy: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, label));
    let fill = if selected {
        p.signal_soft
    } else if response.hovered() || response.has_focus() {
        p.surface2
    } else {
        Color32::TRANSPARENT
    };
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(8), fill);
    let fg = if selected { p.signal } else { p.ink2 };
    painter.text(rect.left_center() + vec2(12.0, 0.0), Align2::LEFT_CENTER, icon, FontId::proportional(18.0), fg);
    let font = if selected { semi(13.5) } else { FontId::proportional(13.5) };
    painter.text(rect.left_center() + vec2(40.0, 0.0), Align2::LEFT_CENTER, label, font, if selected { p.signal } else { p.ink });
    if busy {
        painter.circle_filled(rect.right_center() - vec2(14.0, 0.0), 4.0, p.signal);
    } else if let Some(b) = badge {
        painter.text(rect.right_center() - vec2(10.0, 0.0), Align2::RIGHT_CENTER, b, FontId::proportional(11.5), p.quiet);
    }
    response
}

/// Line chart of the last samples, scaled to `max`.
pub fn sparkline(ui: &mut Ui, p: &Palette, values: &[f32], max: f32, height: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    ui.painter().hline(rect.x_range(), rect.bottom(), Stroke::new(1.0, p.line));
    if values.len() < 2 || max <= 0.0 {
        return;
    }
    let step = rect.width() / 59.0;
    let start = rect.right() - step * (values.len() - 1) as f32;
    let points: Vec<_> = values
        .iter()
        .enumerate()
        .map(|(i, v)| pos2(start + step * i as f32, rect.bottom() - (v / max).clamp(0.0, 1.0) * (height - 2.0)))
        .collect();
    ui.painter().add(egui::Shape::line(points, Stroke::new(1.5, p.signal)));
}

pub fn meter(ui: &mut Ui, p: &Palette, fraction: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(3), p.surface2);
    let w = rect.width() * fraction.clamp(0.0, 1.0);
    ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(w, rect.height())), CornerRadius::same(3), color);
}
