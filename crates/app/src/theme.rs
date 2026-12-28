//! Colours, type and icons, as in `design/`.

use eframe::egui::{
    self, Color32, ColorImage, Context, FontData, FontDefinitions, FontFamily, FontId, IconData,
    Painter, Pos2, Rect, Stroke, TextureHandle, TextureOptions, Theme, Vec2, pos2,
};
use resvg::{tiny_skia, usvg};
use std::collections::HashMap;
use std::sync::Arc;

pub const ACCENT: Color32 = Color32::from_rgb(0xff, 0x4a, 0x1c);

#[derive(Clone, Copy)]
pub struct Palette {
    pub back: Color32,
    /// Text, icons, and the filled buttons.
    pub ink: Color32,
    /// Chips, hover and the drop area.
    pub soft: Color32,
    pub line: Color32,
    pub dim: Color32,
}

pub const LIGHT: Palette = Palette {
    back: Color32::WHITE,
    ink: Color32::from_rgb(0x16, 0x16, 0x18),
    soft: Color32::from_rgb(0xf1, 0xf1, 0xf0),
    line: Color32::from_rgb(0xcf, 0xcf, 0xd2),
    dim: Color32::from_rgb(0x66, 0x66, 0x6b),
};

pub const DARK: Palette = Palette {
    back: Color32::from_rgb(0x11, 0x11, 0x12),
    ink: Color32::from_rgb(0xf5, 0xf5, 0xf4),
    soft: Color32::from_rgb(0x26, 0x26, 0x28),
    line: Color32::from_rgb(0x48, 0x48, 0x4b),
    dim: Color32::from_rgb(0xa3, 0xa3, 0xa8),
};

pub fn palette(context: &Context) -> Palette {
    match context.theme() {
        Theme::Light => LIGHT,
        Theme::Dark => DARK,
    }
}

#[derive(Clone, Copy)]
pub enum Weight {
    Regular,
    Medium,
    SemiBold,
}

impl Weight {
    const ALL: [(Self, &'static [u8]); 3] = [
        (Self::Regular, include_bytes!("../fonts/Inter-Regular.ttf")),
        (Self::Medium, include_bytes!("../fonts/Inter-Medium.ttf")),
        (
            Self::SemiBold,
            include_bytes!("../fonts/Inter-SemiBold.ttf"),
        ),
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Regular => "regular",
            Self::Medium => "medium",
            Self::SemiBold => "semibold",
        }
    }

    fn family(self) -> FontFamily {
        match self {
            Self::Regular => FontFamily::Proportional,
            _ => FontFamily::Name(self.name().into()),
        }
    }

    pub fn size(self, size: f32) -> FontId {
        FontId::new(size, self.family())
    }
}

/// Inter in three weights, each followed by whatever system fonts were needed so far.
pub fn fonts(system: &[(String, Arc<FontData>)]) -> FontDefinitions {
    let mut fonts = FontDefinitions::empty();
    for (name, data) in system {
        fonts.font_data.insert(name.clone(), data.clone());
    }
    for (weight, bytes) in Weight::ALL {
        let data = Arc::new(FontData::from_static(bytes));
        fonts.font_data.insert(weight.name().into(), data);
        let chain = std::iter::once(weight.name().to_string())
            .chain(system.iter().map(|(name, _)| name.clone()));
        fonts.families.insert(weight.family(), chain.collect());
    }
    let regular = vec![Weight::Regular.name().to_string()];
    fonts.families.insert(FontFamily::Monospace, regular);
    fonts
}

pub fn set_up(context: &Context) {
    context.set_fonts(fonts(&[]));
    for (theme, palette) in [(Theme::Light, LIGHT), (Theme::Dark, DARK)] {
        context.style_mut_of(theme, |style| {
            style.visuals.panel_fill = palette.back;
            style.visuals.window_fill = palette.back;
            style.visuals.text_cursor.stroke = Stroke::new(2.0, ACCENT);
            style.visuals.selection.bg_fill = palette.line;
            style.visuals.selection.stroke = Stroke::new(1.0, palette.ink);
            style.visuals.weak_text_color = Some(palette.dim);
        });
    }
    // For screenshots and tests. Otherwise the system decides.
    match std::env::var("SAYCUT_THEME").as_deref() {
        Ok("light") => context.set_theme(Theme::Light),
        Ok("dark") => context.set_theme(Theme::Dark),
        _ => context.set_theme(egui::ThemePreference::System),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Icon {
    MarkLight,
    MarkDark,
    Undo,
    Swap,
    Remove,
    Send,
    Play,
    Pause,
    Minimise,
    Maximise,
    Restore,
    Close,
}

/// White lines on a square of this many units. The tint gives them their colour.
macro_rules! lines {
    ($size:literal, $width:literal, $path:literal) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 "#, $size, " ", $size,
            r##""><path fill="none" stroke="#fff" stroke-linecap="round" stroke-linejoin="round" stroke-width=""##,
            $width, r#"" d=""#, $path, r#""/></svg>"#
        )
    };
}

impl Icon {
    fn svg(self) -> &'static str {
        match self {
            Self::MarkLight => include_str!("../../../assets/saycut-mark-light.svg"),
            Self::MarkDark => include_str!("../../../assets/saycut-mark-dark.svg"),
            Self::Undo => lines!(24, 2, "M9 14 4 9l5-5M4 9h10.5a5.5 5.5 0 0 1 0 11H11"),
            Self::Swap => lines!(18, 1.7, "M3.4 6.2h11.2l-3.2-2.8M14.6 11.8H3.4l3.2 2.8"),
            Self::Remove => lines!(16, 1.6, "M4 4l8 8M12 4l-8 8"),
            Self::Send => lines!(24, 2.2, "M12 18V6.6M6.8 11.6 12 6.4l5.2 5.2"),
            Self::Play => {
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#fff" d="M7 5.2 17.2 12 7 18.8z"/></svg>"##
            }
            Self::Pause => {
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#fff" d="M7 5.5h3.4v13H7zM13.6 5.5H17v13h-3.4z"/></svg>"##
            }
            Self::Minimise => lines!(16, 1.3, "M3.4 8h9.2"),
            Self::Maximise => lines!(
                16,
                1.3,
                "M5 3.4h6A1.6 1.6 0 0 1 12.6 5v6A1.6 1.6 0 0 1 11 12.6H5A1.6 1.6 0 0 1 3.4 11V5A1.6 1.6 0 0 1 5 3.4z"
            ),
            Self::Restore => lines!(
                16,
                1.3,
                "M4.6 5.4h4.8a1.3 1.3 0 0 1 1.3 1.3v4.7a1.3 1.3 0 0 1-1.3 1.3H4.6a1.3 1.3 0 0 1-1.3-1.3V6.7a1.3 1.3 0 0 1 1.3-1.3zM6 3.3h5.2a1.6 1.6 0 0 1 1.6 1.6V10"
            ),
            Self::Close => lines!(16, 1.3, "M3.4 3.4l9.2 9.2M12.6 3.4l-9.2 9.2"),
        }
    }
}

/// Icons drawn once for each size they are needed in, so they are sharp on every screen.
#[derive(Default)]
pub struct Icons(HashMap<(Icon, u32), TextureHandle>);

impl Icons {
    pub fn paint(&mut self, painter: &Painter, icon: Icon, centre: Pos2, size: f32, tint: Color32) {
        let scale = painter.pixels_per_point();
        let pixels = (size * scale).round().max(1.0) as u32;
        let texture = self.0.entry((icon, pixels)).or_insert_with(|| {
            let image = draw(icon.svg(), pixels);
            painter
                .ctx()
                .load_texture("icon", image, TextureOptions::LINEAR)
        });
        let corner = (centre - Vec2::splat(size / 2.0)).to_vec2() * scale;
        let corner = pos2(corner.x.round(), corner.y.round()) / scale;
        let rect = Rect::from_min_size(corner, Vec2::splat(pixels as f32 / scale));
        let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        painter.image(texture.id(), rect, whole, tint);
    }
}

fn pixels(svg: &str, size: u32) -> Option<tiny_skia::Pixmap> {
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default(), &usvg::Resolvers::default());
    let tree = tree.ok()?;
    let mut picture = tiny_skia::Pixmap::new(size, size)?;
    let scale = size as f32 / tree.size().width();
    let transform = tiny_skia::Transform::from_scale(scale, scale);
    resvg::render(&tree, transform, &mut picture.as_mut());
    Some(picture)
}

/// The icons are built in, and a test draws all of them, so nothing is ever missing.
fn draw(svg: &str, size: u32) -> ColorImage {
    let side = size as usize;
    match pixels(svg, size) {
        Some(picture) => ColorImage::from_rgba_premultiplied([side, side], picture.data()),
        None => ColorImage::filled([side, side], Color32::TRANSPARENT),
    }
}

pub fn window_icon() -> IconData {
    const SIZE: u32 = 64;
    let icon = include_str!("../../../assets/saycut-icon.svg");
    let rgba = pixels(icon, SIZE).map(|picture| {
        let colours = picture.pixels().iter().map(|p| p.demultiply());
        colours
            .flat_map(|c| [c.red(), c.green(), c.blue(), c.alpha()])
            .collect()
    });
    rgba.map_or_else(IconData::default, |rgba| IconData {
        rgba,
        width: SIZE,
        height: SIZE,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_draws() {
        for icon in [
            Icon::MarkLight,
            Icon::MarkDark,
            Icon::Undo,
            Icon::Swap,
            Icon::Remove,
            Icon::Send,
            Icon::Play,
            Icon::Pause,
            Icon::Minimise,
            Icon::Maximise,
            Icon::Restore,
            Icon::Close,
        ] {
            let image = draw(icon.svg(), 40);
            assert!(image.pixels().iter().any(|p| p.a() > 200));
        }
        assert!(!window_icon().rgba.is_empty());
    }
}
