//! The arithmetic behind the shader's numbers: where each pixel comes from and what its colour means.

use saycut_core::{Frame, Orientation};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// 8-bit, Cb and Cr together. What graphics cards decode to.
    Nv12,
    /// 10-bit in the top bits of 16, Cb and Cr together.
    P010,
    /// 8-bit, three planes. What software decoders give.
    I420,
    /// 10-bit in the low bits of 16, three planes.
    I420P10,
}

impl Layout {
    pub(crate) fn separate_chroma(self) -> bool {
        matches!(self, Self::I420 | Self::I420P10)
    }

    pub(crate) fn formats(self) -> &'static [wgpu::TextureFormat] {
        use wgpu::TextureFormat::{R8Unorm, R16Unorm, Rg8Unorm, Rg16Unorm};
        match self {
            Self::Nv12 => &[R8Unorm, Rg8Unorm],
            Self::P010 => &[R16Unorm, Rg16Unorm],
            Self::I420 => &[R8Unorm, R8Unorm, R8Unorm],
            Self::I420P10 => &[R16Unorm, R16Unorm, R16Unorm],
        }
    }

    /// What to multiply a texture sample by to get the coded value.
    fn code(self) -> f64 {
        match self {
            Self::Nv12 | Self::I420 => 255.0,
            Self::P010 => 65535.0 / 64.0,
            Self::I420P10 => 65535.0,
        }
    }

    fn ten_bit(self) -> bool {
        matches!(self, Self::P010 | Self::I420P10)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Matrix {
    Bt601,
    Bt709,
    Bt2020,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Light {
    Sdr,
    Pq,
    Hlg,
}

/// How to read the numbers in the planes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Colour {
    pub matrix: Matrix,
    pub full_range: bool,
    pub light: Light,
    /// BT.2020 primaries, wider than the BT.709 that exports use.
    pub wide: bool,
    /// Chroma sits between two luma columns, as in JPEG, and not on the left one.
    pub chroma_centred: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Plane<'a> {
    pub data: &'a [u8],
    pub stride: u32,
}

/// One decoded frame, still in the decoder's memory.
#[derive(Debug, Clone)]
pub struct Planes<'a> {
    pub width: u32,
    pub height: u32,
    pub layout: Layout,
    pub colour: Colour,
    /// The turn stored in the file, which the decoder leaves to us.
    pub stored: Orientation,
    pub planes: [Option<Plane<'a>>; 3],
}

/// Everything about the picture that an edit can change.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    pub frame: Frame,
    pub black_and_white: bool,
    /// 1 is untouched, 0 is black. Fades move it.
    pub brightness: f64,
}

const MOST_TAPS: f64 = 8.0;

pub(crate) struct Source {
    pub width: u32,
    pub height: u32,
    pub layout: Layout,
    pub colour: Colour,
    pub stored: Orientation,
}

/// The shader's `Look`, in the same order.
pub(crate) fn uniforms(source: &Source, look: &Look) -> [f32; 36] {
    let (w, h) = (f64::from(source.width), f64::from(source.height));
    let frame = &look.frame;
    let (picture_w, picture_h) = (f64::from(frame.picture.0), f64::from(frame.picture.1));
    let left = f64::from((frame.canvas.0 - frame.picture.0) / 2);
    let top = f64::from((frame.canvas.1 - frame.picture.1) / 2);
    let place = |x: f64, y: f64| {
        let crop = frame.crop;
        let at = (
            crop.x + (x - left) / picture_w * crop.width,
            crop.y + (y - top) / picture_h * crop.height,
        );
        undo(source.stored, undo(frame.orientation, at))
    };
    let (origin, right, down) = (place(0.0, 0.0), place(1.0, 0.0), place(0.0, 1.0));
    let (ax, ay) = (
        (right.0 - origin.0, right.1 - origin.1),
        (down.0 - origin.0, down.1 - origin.1),
    );
    // Source pixels per canvas pixel, along whichever way shrinks more.
    let shrink = ((ax.0.abs() + ay.0.abs()) * w).max((ax.1.abs() + ay.1.abs()) * h);
    let taps = (shrink - 0.01).ceil().clamp(1.0, MOST_TAPS);
    let [red, green, blue] = to_rgb(source.layout, source.colour);
    let (half_w, half_h) = (
        f64::from(source.width.div_ceil(2)),
        f64::from(source.height.div_ceil(2)),
    );
    let shift = if source.colour.chroma_centred {
        0.0
    } else {
        0.25 / half_w
    };
    let flag = |on: bool| f64::from(u8::from(on));
    let light = match source.colour.light {
        Light::Sdr => 0.0,
        Light::Pq => 1.0,
        Light::Hlg => 2.0,
    };
    let rows: [[f64; 4]; 9] = [
        [ax.0, ax.1, ay.0, ay.1],
        [origin.0, origin.1, 0.0, 0.0],
        [left, top, left + picture_w, top + picture_h],
        red,
        green,
        blue,
        [w / 2.0 / half_w, h / 2.0 / half_h, shift, 0.0],
        [
            look.brightness,
            flag(look.black_and_white),
            taps,
            flag(source.layout.separate_chroma()),
        ],
        [light, flag(source.colour.wide), 0.0, 0.0],
    ];
    let mut out = [0.0; 36];
    for (to, from) in out.iter_mut().zip(rows.iter().flatten()) {
        *to = *from as f32;
    }
    out
}

/// Where a point of the turned picture was before the turn. Both are fractions of the picture.
fn undo(turned: Orientation, (x, y): (f64, f64)) -> (f64, f64) {
    let x = if turned.mirrored { 1.0 - x } else { x };
    match turned.quarter_turns % 4 {
        1 => (y, 1.0 - x),
        2 => (1.0 - x, 1.0 - y),
        3 => (1.0 - y, x),
        _ => (x, y),
    }
}

fn to_rgb(layout: Layout, colour: Colour) -> [[f64; 4]; 3] {
    let (kr, kb) = match colour.matrix {
        Matrix::Bt601 => (0.299, 0.114),
        Matrix::Bt709 => (0.2126, 0.0722),
        Matrix::Bt2020 => (0.2627, 0.0593),
    };
    let kg = 1.0 - kr - kb;
    let (depth, top) = if layout.ten_bit() {
        (4.0, 1023.0)
    } else {
        (1.0, 255.0)
    };
    let (black, luma, chroma) = if colour.full_range {
        (0.0, top, top)
    } else {
        (16.0 * depth, 219.0 * depth, 224.0 * depth)
    };
    let (y, c) = (layout.code() / luma, layout.code() / chroma);
    let (y0, c0) = (-black / luma, -128.0 * depth / chroma);
    let row = |cb: f64, cr: f64| [y, cb * c, cr * c, y0 + (cb + cr) * c0];
    let (to_b, to_r) = (2.0 * (1.0 - kb), 2.0 * (1.0 - kr));
    [
        row(0.0, to_r),
        row(-to_b * kb / kg, -to_r * kr / kg),
        row(to_b, 0.0),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(rows: [[f64; 4]; 3], code: [f64; 3], layout: Layout) -> [f64; 3] {
        let v = code.map(|c| c / layout.code());
        rows.map(|r| r[0] * v[0] + r[1] * v[1] + r[2] * v[2] + r[3])
    }

    #[test]
    fn white_and_black_are_exact_in_every_range() {
        let colour = |full_range| Colour {
            matrix: Matrix::Bt709,
            full_range,
            light: Light::Sdr,
            wide: false,
            chroma_centred: false,
        };
        for (layout, full, black, white, grey) in [
            (Layout::Nv12, false, 16.0, 235.0, 128.0),
            (Layout::I420, true, 0.0, 255.0, 128.0),
            (Layout::P010, false, 64.0, 940.0, 512.0),
            (Layout::I420P10, false, 64.0, 940.0, 512.0),
        ] {
            let rows = to_rgb(layout, colour(full));
            for (y, want) in [(black, 0.0), (white, 1.0)] {
                for channel in apply(rows, [y, grey, grey], layout) {
                    assert!((channel - want).abs() < 1e-9, "{layout:?} {y}: {channel}");
                }
            }
        }
    }

    #[test]
    fn a_clockwise_turn_brings_the_top_right_from_the_top_left() {
        let turned = Orientation {
            quarter_turns: 1,
            mirrored: false,
        };
        assert_eq!(undo(turned, (1.0, 0.0)), (0.0, 0.0));
        assert_eq!(
            undo(
                Orientation {
                    mirrored: true,
                    ..turned
                },
                (0.0, 0.0)
            ),
            (0.0, 0.0)
        );
    }
}
