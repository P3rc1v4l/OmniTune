//! Small hand painted controls shared by all pages.
use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Rect, Response, RichText, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use omni_core::Severity;

use super::theme::{Palette, semi};

pub fn card(p: &Palette) -> egui::Frame {
    egui::Frame::new().fill(p.surface).corner_radius(CornerRadius::same(6)).inner_margin(egui::Margin::same(12))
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

/// Sidebar entry with icon, label and an optional count or activity dot. Collapsed, only the
/// icon stays and the label becomes its tooltip.
#[allow(clippy::too_many_arguments)]
pub fn nav(ui: &mut Ui, p: &Palette, icon: &str, label: &str, selected: bool, badge: Option<String>, busy: bool, collapsed: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, label));
    let fill = if selected || response.hovered() || response.has_focus() {
        p.surface2
    } else {
        Color32::TRANSPARENT
    };
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(5), fill);
    if selected {
        let mark = Rect::from_center_size(rect.left_center() + vec2(1.5, 0.0), vec2(3.0, 16.0));
        painter.rect_filled(mark, CornerRadius::same(2), p.signal);
    }
    let fg = if selected { p.signal } else { p.ink2 };
    if collapsed {
        painter.text(rect.center(), Align2::CENTER_CENTER, icon, FontId::proportional(19.0), fg);
        if busy || badge.is_some() {
            painter.circle_filled(rect.center() + vec2(12.0, -9.0), 3.5, p.signal);
        }
        return response.on_hover_text(label);
    }
    painter.text(rect.left_center() + vec2(12.0, 0.0), Align2::LEFT_CENTER, icon, FontId::proportional(18.0), fg);
    let font = if selected { semi(13.5) } else { FontId::proportional(13.5) };
    painter.text(rect.left_center() + vec2(40.0, 0.0), Align2::LEFT_CENTER, label, font, p.ink);
    if busy {
        painter.circle_filled(rect.right_center() - vec2(14.0, 0.0), 4.0, p.signal);
    } else if let Some(b) = badge {
        let galley = painter.layout_no_wrap(b, semi(11.0), p.signal);
        let pill = Rect::from_center_size(rect.right_center() - vec2(14.0 + galley.size().x / 2.0, 0.0), galley.size() + vec2(12.0, 4.0));
        let back = p.signal_soft;
        painter.rect_filled(pill, CornerRadius::same(9), back);
        painter.galley(pill.center() - galley.size() / 2.0, galley, p.signal);
    }
    response
}

/// Minimise, maximise and close of the own title bar.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WindowButton {
    Minimise,
    Maximise,
    Restore,
    Close,
}

pub fn window_button(ui: &mut Ui, p: &Palette, kind: WindowButton, label: &str, height: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(46.0, height), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let hot = response.hovered() || response.has_focus();
    if hot {
        let fill = if kind == WindowButton::Close { Color32::from_rgb(0xC4, 0x2B, 0x1C) } else { p.surface2 };
        ui.painter().rect_filled(rect, CornerRadius::ZERO, fill);
    }
    let color = if hot && kind == WindowButton::Close { Color32::WHITE } else { p.ink2 };
    let stroke = Stroke::new(1.0, color);
    let c = rect.center();
    let painter = ui.painter();
    match kind {
        WindowButton::Minimise => {
            painter.hline(c.x - 5.0..=c.x + 5.0, c.y, stroke);
        }
        WindowButton::Maximise => {
            painter.rect_stroke(Rect::from_center_size(c, vec2(10.0, 10.0)), CornerRadius::same(1), stroke, StrokeKind::Middle);
        }
        WindowButton::Restore => {
            painter.rect_stroke(Rect::from_center_size(c + vec2(-1.0, 1.0), vec2(8.0, 8.0)), CornerRadius::same(1), stroke, StrokeKind::Middle);
            painter.line_segment([c + vec2(-2.0, -5.0), c + vec2(5.0, -5.0)], stroke);
            painter.line_segment([c + vec2(5.0, -5.0), c + vec2(5.0, 2.0)], stroke);
        }
        WindowButton::Close => {
            painter.line_segment([c + vec2(-5.0, -5.0), c + vec2(5.0, 5.0)], stroke);
            painter.line_segment([c + vec2(-5.0, 5.0), c + vec2(5.0, -5.0)], stroke);
        }
    }
    response
}

/// Ring that fills with `fraction`, with a short text in the middle.
pub fn ring(ui: &mut Ui, p: &Palette, fraction: f32, color: Color32, text: &str, size: f32) {
    let (rect, response) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
    let (c, r, width) = (rect.center(), size / 2.0 - 7.0, 9.0);
    ui.painter().circle_stroke(c, r, Stroke::new(width, p.surface2));
    let fraction = fraction.clamp(0.0, 1.0);
    if fraction > 0.0 {
        let steps = (fraction * 96.0).ceil().max(2.0) as usize;
        let points: Vec<_> = (0..=steps)
            .map(|i| {
                let a = -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * fraction * i as f32 / steps as f32;
                c + vec2(a.cos(), a.sin()) * r
            })
            .collect();
        ui.painter().add(egui::Shape::line(points, Stroke::new(width, color)));
    }
    ui.painter().text(c, Align2::CENTER_CENTER, text, semi(size / 5.0), p.ink);
}

/// A selectable card with a title and a sentence: goals and other choices in plain words.
pub fn choice(ui: &mut Ui, p: &Palette, icon: &str, title: &str, note: &str, selected: bool, width: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(width, 76.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, selected, title));
    let stroke = if selected || response.has_focus() {
        Stroke::new(2.0, p.signal)
    } else if response.hovered() {
        Stroke::new(1.0, p.line_strong)
    } else {
        Stroke::new(1.0, p.line)
    };
    let fill = if selected { p.signal_soft } else { p.surface };
    ui.painter().rect(rect, CornerRadius::same(12), fill, stroke, StrokeKind::Inside);
    ui.painter().text(rect.left_center() + vec2(26.0, 0.0), Align2::CENTER_CENTER, icon, FontId::proportional(24.0), p.signal);
    let text_width = width - 60.0;
    let head = ui.painter().layout_no_wrap(title.to_string(), semi(14.0), p.ink);
    let body = ui.painter().layout(note.to_string(), FontId::proportional(12.0), p.quiet, text_width);
    let top = rect.center().y - (head.size().y + body.size().y + 3.0) / 2.0;
    let x = rect.left() + 50.0;
    ui.painter().galley(pos2(x, top), head.clone(), p.ink);
    ui.painter().galley(pos2(x, top + head.size().y + 3.0), body, p.quiet);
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
