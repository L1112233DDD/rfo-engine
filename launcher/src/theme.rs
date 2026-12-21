use eframe::egui::{self, Color32, Rounding, Stroke};

pub const ACCENT: Color32 = Color32::from_rgb(245, 120, 55);

pub fn apply(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();
    let mut v = egui::Visuals::dark();
    v.panel_fill = Color32::from_rgb(18, 19, 24);
    v.window_fill = Color32::from_rgb(24, 25, 31);
    v.extreme_bg_color = Color32::from_rgb(11, 12, 16);
    v.selection.bg_fill = Color32::from_rgb(120, 62, 34);
    v.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    v.hyperlink_color = ACCENT;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(46, 48, 58));
    v.widgets.inactive.weak_bg_fill = Color32::from_rgb(36, 38, 48);
    v.widgets.inactive.bg_fill = Color32::from_rgb(36, 38, 48);
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(52, 50, 58);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    v.widgets.active.weak_bg_fill = Color32::from_rgb(92, 56, 40);
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.rounding = Rounding::same(7.0);
    }
    style.visuals = v;
    style.spacing.item_spacing = egui::vec2(8.0, 7.0);
    style.spacing.button_padding = egui::vec2(10.0, 5.0);
    ctx.set_style(style);
}
