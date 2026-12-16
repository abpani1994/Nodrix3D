//! The Nodrix look: soft light and dark palettes, rounded cards on a quiet
//! background, the system UI font (loaded from the OS at runtime, nothing is
//! bundled), and the small controls egui does not have: grouped cards,
//! segmented controls, toggle switches, pill buttons, list rows and line icons.

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, CornerRadius, FontFamily, FontId, Frame, Layout, Margin, Rect, Response,
    RichText, Sense, Shadow, Stroke, TextStyle, Theme, Ui, WidgetInfo, Role,
};
use std::sync::Arc;

/// Light or dark appearance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Appearance {
    Light,
    Dark,
}

impl Appearance {
    pub fn theme(self) -> Theme {
        match self {
            Appearance::Light => Theme::Light,
            Appearance::Dark => Theme::Dark,
        }
    }
}

/// Colours for one appearance.
#[derive(Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    /// Nodrix blue: actions, selection, switches.
    pub accent: Color32,
    /// Window background behind the cards.
    pub bg: Color32,
    /// Cards.
    pub card: Color32,
    /// Control tracks, text fields, row hover.
    pub fill: Color32,
    pub fill_strong: Color32,
    /// Top bar.
    pub bar: Color32,
    pub label: Color32,
    pub secondary: Color32,
    pub tertiary: Color32,
    pub separator: Color32,
    pub red: Color32,
    pub orange: Color32,
    /// Selected segment of a segmented control.
    pub thumb: Color32,
    /// 3D viewport background (display RGB, 0..1).
    pub viewport: [f64; 3],
}

pub const LIGHT: Palette = Palette {
    dark: false,
    accent: Color32::from_rgb(52, 104, 240),
    bg: Color32::from_rgb(241, 242, 246),
    card: Color32::from_rgb(255, 255, 255),
    fill: Color32::from_rgb(236, 237, 241),
    fill_strong: Color32::from_rgb(225, 227, 233),
    bar: Color32::from_rgb(250, 250, 252),
    label: Color32::from_rgb(22, 24, 29),
    secondary: Color32::from_rgb(120, 124, 135),
    tertiary: Color32::from_rgb(172, 176, 186),
    separator: Color32::from_rgb(222, 224, 230),
    red: Color32::from_rgb(232, 72, 72),
    orange: Color32::from_rgb(240, 146, 40),
    thumb: Color32::from_rgb(255, 255, 255),
    viewport: [0.875, 0.882, 0.905],
};

pub const DARK: Palette = Palette {
    dark: true,
    accent: Color32::from_rgb(92, 142, 255),
    bg: Color32::from_rgb(14, 15, 18),
    card: Color32::from_rgb(30, 31, 36),
    fill: Color32::from_rgb(44, 46, 52),
    fill_strong: Color32::from_rgb(58, 60, 68),
    bar: Color32::from_rgb(22, 23, 27),
    label: Color32::from_rgb(240, 241, 245),
    secondary: Color32::from_rgb(150, 154, 165),
    tertiary: Color32::from_rgb(98, 102, 112),
    separator: Color32::from_rgb(52, 54, 61),
    red: Color32::from_rgb(255, 95, 90),
    orange: Color32::from_rgb(255, 165, 60),
    thumb: Color32::from_rgb(78, 81, 90),
    viewport: [0.105, 0.110, 0.125],
};

pub fn palette(ui: &Ui) -> Palette {
    if ui.visuals().dark_mode {
        DARK
    } else {
        LIGHT
    }
}

pub fn palette_of(ctx: &egui::Context) -> Palette {
    if ctx.theme() == Theme::Dark {
        DARK
    } else {
        LIGHT
    }
}

const SEMIBOLD: &str = "semibold";

/// Semibold UI font, for titles and selected segments.
pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

// ---- setup ------------------------------------------------------------------------

/// Install fonts and both light and dark styles, and select `appearance`.
pub fn install(ctx: &egui::Context, appearance: Appearance) {
    install_fonts(ctx);
    ctx.style_mut_of(Theme::Light, |s| style(s, &LIGHT));
    ctx.style_mut_of(Theme::Dark, |s| style(s, &DARK));
    set_appearance(ctx, appearance);
}

/// Switch between light and dark.
pub fn set_appearance(ctx: &egui::Context, appearance: Appearance) {
    ctx.set_theme(appearance.theme());
}

/// Make the window's title bar light or dark to match the app, and repaint it.
///
/// eframe switches the window's theme when the app's appearance changes, but
/// Windows only repaints the title bar fully if the window is focused at
/// that moment. At start-up it usually is not, so the bar kept its dark
/// paint while the title text turned black for the light theme: unreadable.
/// This sets the theme again and makes Windows repaint the bar by sending
/// the window an inactive / active notification, as egui does itself.
/// Does nothing on other systems.
pub fn sync_title_bar(window: &impl raw_window_handle::HasWindowHandle, dark: bool) {
    #[cfg(windows)]
    {
        use raw_window_handle::RawWindowHandle;
        #[link(name = "dwmapi")]
        extern "system" {
            fn DwmSetWindowAttribute(hwnd: isize, attribute: u32, value: *const core::ffi::c_void, size: u32) -> i32;
        }
        #[link(name = "user32")]
        extern "system" {
            fn GetForegroundWindow() -> isize;
            fn SendMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
        }
        const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
        const WM_NCACTIVATE: u32 = 0x0086;
        if let Ok(h) = window.window_handle() {
            if let RawWindowHandle::Win32(w) = h.as_raw() {
                let hwnd = w.hwnd.get();
                let value: i32 = dark as i32;
                // SAFETY: a valid window handle from eframe; `value` is a live
                // i32 of the size passed. WM_NCACTIVATE only repaints the frame
                // and does not move focus.
                unsafe {
                    DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, (&value as *const i32).cast(), 4);
                    let active = GetForegroundWindow() == hwnd;
                    SendMessageW(hwnd, WM_NCACTIVATE, (!active) as usize, 0);
                    SendMessageW(hwnd, WM_NCACTIVATE, active as usize, 0);
                }
            }
        }
    }
    #[cfg(not(windows))]
    let _ = (window, dark);
}

/// The operating system's UI font files, if present: (name, path).
fn system_font_files() -> Vec<(&'static str, std::path::PathBuf)> {
    let mut v = Vec::new();
    if cfg!(windows) {
        let fonts = std::path::PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| r"C:\Windows".into())).join("Fonts");
        v.push(("ui", fonts.join("segoeui.ttf")));
        v.push(("ui-semibold", fonts.join("seguisb.ttf")));
    } else if cfg!(target_os = "macos") {
        v.push(("ui", "/System/Library/Fonts/SFNS.ttf".into()));
    }
    v
}

fn install_fonts(ctx: &egui::Context) {
    let mut defs = egui::FontDefinitions::default();
    let mut loaded = Vec::new();
    for (name, path) in system_font_files() {
        if let Ok(bytes) = std::fs::read(&path) {
            defs.font_data.insert(name.into(), Arc::new(egui::FontData::from_owned(bytes)));
            loaded.push(name);
        }
    }
    // egui's built-in fonts stay as fallbacks for symbols the system font lacks.
    let default_prop = defs.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let mut prop = Vec::new();
    if loaded.contains(&"ui") {
        prop.push("ui".to_string());
    }
    prop.extend(default_prop.iter().cloned());
    let mut semi = Vec::new();
    if loaded.contains(&"ui-semibold") {
        semi.push("ui-semibold".to_string());
    }
    semi.extend(prop.iter().cloned());
    defs.families.insert(FontFamily::Proportional, prop);
    defs.families.insert(FontFamily::Name(SEMIBOLD.into()), semi);
    ctx.set_fonts(defs);
}

fn style(s: &mut egui::Style, p: &Palette) {
    s.text_styles = [
        (TextStyle::Heading, semibold(20.0)),
        (TextStyle::Body, FontId::proportional(14.0)),
        (TextStyle::Button, FontId::proportional(14.0)),
        (TextStyle::Small, FontId::proportional(11.5)),
        (TextStyle::Monospace, FontId::monospace(12.5)),
    ]
    .into();

    // Interface text is not selectable like web-page text: clicking a menu
    // heading or a card caption must not highlight it.
    s.interaction.selectable_labels = false;

    let sp = &mut s.spacing;
    sp.item_spacing = vec2(8.0, 6.0);
    sp.button_padding = vec2(12.0, 5.0);
    sp.interact_size = vec2(40.0, 28.0);
    sp.menu_margin = Margin::same(6);
    sp.window_margin = Margin::same(16);
    sp.slider_width = 130.0;
    sp.slider_rail_height = 4.0;
    sp.combo_width = 130.0;
    sp.icon_width = 18.0;
    sp.icon_width_inner = 10.0;
    sp.icon_spacing = 6.0;
    sp.indent = 14.0;

    let v = &mut s.visuals;
    *v = if p.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    v.panel_fill = p.bg;
    v.window_fill = p.card;
    v.extreme_bg_color = p.fill;
    v.text_edit_bg_color = Some(p.fill);
    v.faint_bg_color = p.fill;
    v.hyperlink_color = p.accent;
    v.weak_text_color = Some(p.secondary);
    v.window_corner_radius = CornerRadius::same(14);
    v.menu_corner_radius = CornerRadius::same(12);
    let shadow = Color32::from_black_alpha(if p.dark { 140 } else { 38 });
    v.window_shadow = Shadow { offset: [0, 10], blur: 30, spread: 0, color: shadow };
    v.popup_shadow = Shadow { offset: [0, 6], blur: 22, spread: 0, color: shadow };
    v.window_stroke = Stroke::new(if p.dark { 1.0 } else { 0.5 }, p.separator);
    v.selection.bg_fill = p.accent.gamma_multiply(if p.dark { 0.45 } else { 0.22 });
    v.selection.stroke = Stroke::new(1.0, if p.dark { Color32::WHITE } else { p.accent });
    v.slider_trailing_fill = true;
    v.handle_shape = egui::style::HandleShape::Circle;
    v.collapsing_header_frame = false;
    v.indent_has_left_vline = false;
    v.warn_fg_color = p.orange;
    v.error_fg_color = p.red;

    let r = CornerRadius::same(8);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = p.card;
    w.noninteractive.weak_bg_fill = p.card;
    w.noninteractive.bg_stroke = Stroke::new(1.0, p.separator);
    w.noninteractive.fg_stroke = Stroke::new(1.0, p.label);
    w.noninteractive.corner_radius = r;
    for (wv, fill) in [(&mut w.inactive, p.fill), (&mut w.hovered, p.fill_strong), (&mut w.active, p.fill_strong), (&mut w.open, p.fill_strong)] {
        wv.bg_fill = fill;
        wv.weak_bg_fill = fill;
        wv.bg_stroke = Stroke::NONE;
        wv.fg_stroke = Stroke::new(1.0, p.label);
        wv.corner_radius = r;
        wv.expansion = 0.0;
    }
    // Checkbox ticks and slider handles.
    w.inactive.fg_stroke = Stroke::new(1.5, p.label);
    w.active.bg_fill = p.tertiary;
}

// ---- layout -------------------------------------------------------------------------

/// A grouped section: a small grey caption above a rounded card.
pub fn section<R>(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    let p = palette(ui);
    if !title.is_empty() {
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(RichText::new(title.to_uppercase()).size(11.5).color(p.secondary));
        });
        ui.add_space(-2.0);
    }
    let r = Frame::new()
        .fill(p.card)
        .corner_radius(12)
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner;
    ui.add_space(12.0);
    r
}

/// Thin separator line between rows of a card.
pub fn hairline(ui: &mut Ui) {
    let p = palette(ui);
    let r = ui.available_rect_before_wrap();
    ui.painter().hline(r.x_range(), r.top() + 2.0, Stroke::new(1.0, p.separator));
    ui.add_space(5.0);
}

/// A row with a label on the left and one control on the right.
pub fn row<R>(ui: &mut Ui, label: &str, trailing: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        ui.set_min_height(28.0);
        ui.label(label);
        ui.with_layout(Layout::right_to_left(Align::Center), trailing).inner
    })
    .inner
}

/// A row with a label and a toggle switch. Returns true when toggled.
pub fn switch_row(ui: &mut Ui, label: &str, on: &mut bool) -> bool {
    row(ui, label, |ui| switch(ui, on).changed())
}

/// A clickable list row: action name on the left, keyboard hint in grey on
/// the right, highlighted on hover.
pub fn action_row(ui: &mut Ui, text: &str, hint: &str) -> Response {
    let p = palette(ui);
    action_row_colored(ui, text, hint, p.accent)
}

/// An action row in red, for destructive actions.
pub fn destructive_row(ui: &mut Ui, text: &str, hint: &str) -> Response {
    let p = palette(ui);
    action_row_colored(ui, text, hint, p.red)
}

fn action_row_colored(ui: &mut Ui, text: &str, hint: &str, color: Color32) -> Response {
    let p = palette(ui);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
    let enabled = ui.is_enabled();
    if enabled && (resp.hovered() || resp.is_pointer_button_down_on()) {
        let c = if resp.is_pointer_button_down_on() { p.fill_strong } else { p.fill };
        ui.painter().rect_filled(rect.expand2(vec2(6.0, 0.0)), 8, c);
    }
    let col = if enabled { color } else { p.tertiary };
    ui.painter().text(rect.left_center(), Align2::LEFT_CENTER, text, FontId::proportional(14.0), col);
    if !hint.is_empty() {
        ui.painter().text(rect.right_center(), Align2::RIGHT_CENTER, hint, FontId::proportional(12.5), p.tertiary);
    }
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, text));
    resp
}

/// A row in a pick-one list: label on the left, a check mark on the right
/// when selected.
pub fn choice_row(ui: &mut Ui, text: &str, selected: bool) -> Response {
    let p = palette(ui);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
    if resp.hovered() || resp.is_pointer_button_down_on() {
        let c = if resp.is_pointer_button_down_on() { p.fill_strong } else { p.fill };
        ui.painter().rect_filled(rect.expand2(vec2(6.0, 0.0)), 8, c);
    }
    ui.painter().text(rect.left_center(), Align2::LEFT_CENTER, text, FontId::proportional(14.0), p.label);
    if selected {
        let c = rect.right_center() - vec2(8.0, 0.0);
        let s = Stroke::new(2.0, p.accent);
        ui.painter().line_segment([c + vec2(-5.0, 0.0), c + vec2(-1.5, 3.5)], s);
        ui.painter().line_segment([c + vec2(-1.5, 3.5), c + vec2(5.0, -4.0)], s);
    }
    resp.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, selected, text));
    resp
}

// ---- controls -----------------------------------------------------------------------

/// Toggle switch: a pill track with a sliding knob. Reports `changed()`.
pub fn switch(ui: &mut Ui, on: &mut bool) -> Response {
    let p = palette(ui);
    let (rect, mut resp) = ui.allocate_exact_size(vec2(40.0, 24.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool_with_time(resp.id, *on, 0.16);
    let painter = ui.painter();
    painter.rect_filled(rect, 12, p.fill_strong.lerp_to_gamma(p.accent, t));
    let x = egui::lerp((rect.left() + 12.0)..=(rect.right() - 12.0), t);
    let c = pos2(x, rect.center().y);
    painter.circle_filled(c + vec2(0.0, 1.0), 10.5, Color32::from_black_alpha(36));
    painter.circle_filled(c, 10.0, Color32::WHITE);
    let value = *on;
    resp.widget_info(|| WidgetInfo::selected(Role::Switch, true, value, ""));
    resp
}

/// Segmented control: a rounded track with a sliding raised thumb.
/// Returns true when the value changed.
pub fn segmented<T: PartialEq + Copy>(ui: &mut Ui, value: &mut T, items: &[(T, &str)], width: Option<f32>) -> bool {
    let p = palette(ui);
    let n = items.len().max(1);
    let widest = items
        .iter()
        .map(|(_, l)| ui.painter().layout_no_wrap(l.to_string(), semibold(13.0), p.label).size().x)
        .fold(0.0f32, f32::max);
    let total = width.unwrap_or((widest + 26.0) * n as f32);
    let h = 28.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(total, h), Sense::hover());
    let id = resp.id;
    let idx = items.iter().position(|(v, _)| v == value).unwrap_or(0);
    let anim = ui.ctx().animate_value_with_time(id, idx as f32, 0.18);
    let sw = rect.width() / n as f32;
    let painter = ui.painter().clone();
    painter.rect_filled(rect, 9, p.fill);
    let thumb = Rect::from_min_size(pos2(rect.left() + anim * sw + 2.0, rect.top() + 2.0), vec2(sw - 4.0, h - 4.0));
    if !p.dark {
        painter.rect_filled(thumb.translate(vec2(0.0, 1.0)), 7, Color32::from_black_alpha(22));
    }
    painter.rect_filled(thumb, 7, p.thumb);
    let mut changed = false;
    for (i, (v, label)) in items.iter().enumerate() {
        let seg = Rect::from_min_size(pos2(rect.left() + i as f32 * sw, rect.top()), vec2(sw, h));
        let r = ui.interact(seg, id.with(i), Sense::click());
        if r.clicked() && *value != *v {
            *value = *v;
            changed = true;
        }
        let selected = i == idx;
        if i > 0 && i != idx && i != idx + 1 {
            painter.vline(seg.left(), seg.y_range().shrink(7.0), Stroke::new(1.0, p.separator));
        }
        let f = if selected { semibold(13.0) } else { FontId::proportional(13.0) };
        let col = if ui.is_enabled() { p.label } else { p.tertiary };
        painter.text(seg.center(), Align2::CENTER_CENTER, *label, f, col);
        r.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, selected, *label));
    }
    changed
}

/// Filled accent pill button (primary action).
pub fn filled<'a>(ui: &Ui, text: &str) -> egui::Button<'a> {
    let p = palette(ui);
    egui::Button::new(RichText::new(text.to_string()).font(semibold(14.0)).color(Color32::WHITE))
        .fill(p.accent)
        .corner_radius(15)
        .min_size(vec2(0.0, 30.0))
}

/// Tinted pill button: pale accent background, accent text (secondary action).
pub fn tinted<'a>(ui: &Ui, text: &str) -> egui::Button<'a> {
    let p = palette(ui);
    egui::Button::new(RichText::new(text.to_string()).font(semibold(14.0)).color(p.accent))
        .fill(p.accent.gamma_multiply(if p.dark { 0.25 } else { 0.12 }))
        .corner_radius(15)
        .min_size(vec2(0.0, 30.0))
}

/// Borderless accent text button.
pub fn plain_button(ui: &mut Ui, text: &str) -> Response {
    let p = palette(ui);
    ui.add(egui::Button::new(RichText::new(text).color(p.accent)).frame(false))
}

/// Small rounded toggle chip (used for X / Y / Z axes).
pub fn chip(ui: &mut Ui, on: &mut bool, text: &str) -> Response {
    let p = palette(ui);
    let (fill, col) = if *on { (p.accent, Color32::WHITE) } else { (p.fill, p.label) };
    let mut r = ui.add(
        egui::Button::new(RichText::new(text).font(semibold(13.0)).color(col)).fill(fill).corner_radius(8).min_size(vec2(30.0, 26.0)),
    );
    if r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    r
}

// ---- icons ----------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Undo,
    Redo,
    Eye,
    EyeOff,
    Help,
}

/// A round icon button with an accent line icon.
pub fn icon_button(ui: &mut Ui, icon: Icon, tooltip: &str) -> Response {
    let p = palette(ui);
    let (rect, resp) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::click());
    let enabled = ui.is_enabled();
    if enabled && (resp.hovered() || resp.is_pointer_button_down_on()) {
        let c = if resp.is_pointer_button_down_on() { p.fill_strong } else { p.fill };
        ui.painter().circle_filled(rect.center(), 16.0, c);
    }
    let col = if enabled { p.accent } else { p.tertiary };
    paint_icon(ui.painter(), rect.center(), icon, col);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, tooltip));
    resp.on_hover_text(tooltip)
}

/// Draw `icon` centred on `c`, about 16 points across.
pub fn paint_icon(painter: &egui::Painter, c: egui::Pos2, icon: Icon, col: Color32) {
    use std::f32::consts::PI;
    let s = Stroke::new(1.8, col);
    match icon {
        Icon::Undo | Icon::Redo => {
            let m = if icon == Icon::Undo { 1.0 } else { -1.0 };
            // A hook over the top with the arrow head on the left (undo) or right (redo).
            let pts: Vec<_> = (0..=20)
                .map(|i| {
                    let a = egui::lerp(PI..=(2.0 * PI + 0.9), i as f32 / 20.0);
                    pos2(c.x + m * (6.0 * a.cos() + 0.5), c.y + 1.0 + 6.0 * a.sin())
                })
                .collect();
            let tip = pts[0];
            painter.add(egui::Shape::line(pts, s));
            painter.line_segment([tip, tip + vec2(-3.5 * m, -3.5)], s);
            painter.line_segment([tip, tip + vec2(3.5 * m, -3.5)], s);
        }
        Icon::Eye | Icon::EyeOff => {
            let s = Stroke::new(1.5, col);
            let lens = |sign: f32| -> Vec<egui::Pos2> {
                (0..=16)
                    .map(|i| {
                        let t = i as f32 / 16.0;
                        pos2(c.x - 8.0 + 16.0 * t, c.y + sign * 5.5 * (PI * t).sin())
                    })
                    .collect()
            };
            painter.add(egui::Shape::line(lens(-1.0), s));
            painter.add(egui::Shape::line(lens(1.0), s));
            painter.circle_filled(c, 2.6, col);
            if icon == Icon::EyeOff {
                painter.line_segment([c + vec2(-7.0, 7.0), c + vec2(7.0, -7.0)], s);
            }
        }
        Icon::Help => {
            painter.circle_stroke(c, 8.0, Stroke::new(1.5, col));
            painter.text(c + vec2(0.0, 0.5), Align2::CENTER_CENTER, "?", semibold(12.0), col);
        }
    }
}

/// A translucent rounded label floating over the 3D view.
pub fn hud_pill(painter: &egui::Painter, anchor: egui::Pos2, align: Align2, text: &str, p: &Palette, strong: bool) -> Rect {
    let font = if strong { semibold(13.0) } else { FontId::proportional(12.5) };
    let galley = painter.layout_no_wrap(text.to_string(), font, p.label);
    let size = galley.size() + vec2(24.0, 12.0);
    let rect = align.anchor_size(anchor, size);
    let bg = if p.dark { Color32::from_rgba_unmultiplied(40, 42, 48, 215) } else { Color32::from_rgba_unmultiplied(255, 255, 255, 215) };
    painter.rect_filled(rect.translate(vec2(0.0, 2.0)), 14, Color32::from_black_alpha(if p.dark { 60 } else { 18 }));
    painter.rect_filled(rect, 14, bg);
    painter.galley(rect.center() - galley.size() * 0.5, galley, p.label);
    rect
}
