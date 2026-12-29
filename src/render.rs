//! Draws the terminal with Direct2D and DirectWrite on a surface that can be transparent.
//! Lines, blocks and similar shapes are drawn here, so they always join between cells.
#![allow(unsafe_op_in_unsafe_fn)]
use crate::{
    bidi,
    terminal::{self, Size},
};
use anyhow::{Context, Result};
use std::{collections::HashMap, mem::ManuallyDrop};
use windows::{
    Win32::{
        Foundation::{HMODULE, HWND},
        Globalization::GetUserDefaultLocaleName,
        Graphics::{
            Direct2D::{Common::*, *},
            Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP},
            Direct3D11::*,
            DirectComposition::*,
            DirectWrite::*,
            Dxgi::{Common::*, *},
            Gdi::{DEFAULT_CHARSET, LOGFONTW},
        },
    },
    core::{BOOL, HSTRING, Interface},
};
use windows_numerics::{Matrix3x2, Vector2};

pub const BOLD: u8 = 1;
pub const ITALIC: u8 = 2;
pub const STRIKE: u8 = 4;
pub const OVERLINE: u8 = 8;

/// Position of the emoji font after the four styles of the configured one.
const EMOJI: usize = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Mark {
    #[default]
    None,
    /// Outline of the cursor while another window has the focus.
    Outline,
    Under(bool),
    Bar(bool, bool),
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Underline {
    #[default]
    None,
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
}
/// One column, ready to be drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct Glyph {
    pub c: char,
    #[allow(clippy::box_collection)]
    pub marks: Option<Box<String>>,
    pub fg: [u8; 3],
    /// `None` leaves the background of the window.
    pub bg: Option<[u8; 3]>,
    pub style: u8,
    pub under: Underline,
    pub line: [u8; 3],
    pub mark: Mark,
}
pub type Row = (Size, Vec<Glyph>);
/// What decides how text looks.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub font: String,
    /// Height of the font in pixels.
    pub size: f32,
    pub bold: bool,
    /// Smooth, with hard edges, ClearType or the usual one.
    pub quality: u8,
    pub ligatures: bool,
    pub own_shapes: bool,
    /// Letters of Arabic and similar scripts, which arrive in visual order, are joined.
    pub join: bool,
    /// Size asked for one column, or zero to take it from the font.
    pub cell: (i32, i32),
}
#[derive(Clone, Copy, Debug)]
pub struct Bar {
    /// Part of the height where the visible text starts and how much of it can be seen.
    pub top: f32,
    pub part: f32,
    pub hot: bool,
    pub width: i32,
}
impl Bar {
    /// Top and height of the part that moves, in a window of this height.
    pub fn thumb(&self, h: f32) -> (f32, f32) {
        let length = (self.part * h).max(self.width as f32 * 2.0).min(h);
        let top = self.top / (1.0 - self.part).max(0.0001) * (h - length);
        (top, length)
    }
}
/// Everything about one picture except the text.
#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub size: (i32, i32),
    pub offset: (i32, i32),
    pub grid: (i32, i32),
    pub back: [u8; 3],
    pub fore: [u8; 3],
    pub cursor: [u8; 3],
    pub opacity: f32,
    pub bar: Option<Bar>,
    pub sunken: bool,
    /// Pixels of a thin line.
    pub thin: i32,
}
struct Face {
    face: IDWriteFontFace,
    /// Width of one unit of the design.
    unit: f32,
    glyphs: HashMap<char, Option<(u16, f32)>>,
}
/// Text that needs the full power of DirectWrite, already measured.
#[derive(Clone)]
struct Shaped {
    layout: IDWriteTextLayout,
    width: f32,
    baseline: f32,
    top: f32,
    bottom: f32,
}
struct Device {
    context: ID2D1DeviceContext,
    brush: ID2D1SolidColorBrush,
    swap: IDXGISwapChain1,
    window: Option<ID2D1Bitmap1>,
    size: (i32, i32),
    /// The text, which is only drawn again where it changes.
    picture: Option<(ID2D1Bitmap1, (i32, i32), bool)>,
    _composition: (
        IDCompositionDevice,
        IDCompositionTarget,
        IDCompositionVisual,
    ),
}
pub struct Canvas {
    d2d: ID2D1Factory1,
    write: IDWriteFactory,
    look: Option<Look>,
    faces: Vec<Face>,
    formats: Vec<IDWriteTextFormat>,
    plain: Option<IDWriteTypography>,
    shaped: HashMap<(String, u8), Shaped>,
    device: Option<Device>,
    /// Size of one column in pixels.
    pub w: i32,
    pub h: i32,
    pub picked: (i32, i32),
    baseline: f32,
    /// Position and thickness of the underline, and position of the line through the text.
    rule: (i32, i32, i32),
    stroke: i32,
    pub rows: Vec<Option<Row>>,
}

fn paint([r, g, b]: [u8; 3], a: f32) -> D2D1_COLOR_F {
    let part = |n: u8| f32::from(n) / 255.0;
    D2D1_COLOR_F {
        r: part(r),
        g: part(g),
        b: part(b),
        a,
    }
}
fn rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}
/// Weight of the lines that go up, right, down and left in each character from U+2500:
/// two bits for each one, where 3 is a double line.
const BOX: [u8; 128] = [
    68, 136, 17, 34, 0, 0, 0, 0, 0, 0, 0, 0, 20, 24, 36, 40, 80, 144, 96, 160, 5, 9, 6, 10, 65,
    129, 66, 130, 21, 25, 22, 37, 38, 26, 41, 42, 81, 145, 82, 97, 98, 146, 161, 162, 84, 148, 88,
    152, 100, 164, 104, 168, 69, 133, 73, 137, 70, 134, 74, 138, 85, 149, 89, 153, 86, 101, 102,
    150, 90, 165, 105, 154, 169, 166, 106, 170, 0, 0, 0, 0, 204, 51, 28, 52, 60, 208, 112, 240, 13,
    7, 15, 193, 67, 195, 29, 55, 63, 209, 115, 243, 220, 116, 252, 205, 71, 207, 221, 119, 255, 0,
    0, 0, 0, 0, 0, 0, 64, 1, 4, 16, 128, 2, 8, 32, 72, 33, 132, 18,
];
/// Scripts whose letters hang from a common line or change with their neighbours.
fn connected(c: char) -> bool {
    matches!(c as u32, 0x900..=0xdff | 0xf00..=0x109f | 0x1780..=0x17ff | 0xa8e0..=0xa8ff)
}
/// Letters that are written from right to left and joined.
fn cursive(c: char) -> bool {
    matches!(c as u32, 0x620..=0x65f | 0x66e..=0x6d3 | 0x6d5 | 0x6ee..=0x6ef | 0x6fa..=0x74f
        | 0x750..=0x77f | 0x7ca..=0x7ea | 0x840..=0x8ff)
}
fn has_shape(c: char) -> bool {
    matches!(c as u32, 0x2500..=0x259f | 0x23ba..=0x23bd | 0x2800..=0x28ff
        | 0xe0b0..=0xe0bf | 0x1fb00..=0x1fb3b)
}

impl Canvas {
    pub fn new() -> Result<Self> {
        // SAFETY: plain creation of COM objects that this structure owns.
        unsafe {
            Ok(Self {
                d2d: D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                    .context("Direct2D is not available")?,
                write: DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                    .context("DirectWrite is not available")?,
                look: None,
                faces: vec![],
                formats: vec![],
                plain: None,
                shaped: HashMap::new(),
                device: None,
                w: 8,
                h: 16,
                picked: (0, 0),
                baseline: 12.0,
                rule: (14, 1, 8),
                stroke: 1,
                rows: vec![],
            })
        }
    }
    /// Finds a font by the name that Windows shows for it.
    unsafe fn find(&self, name: &str) -> Option<(IDWriteFontFamily, DWRITE_FONT_WEIGHT)> {
        let mut fonts = None;
        self.write.GetSystemFontCollection(&mut fonts, false).ok()?;
        let fonts = fonts?;
        let (mut index, mut exists) = (0, BOOL(0));
        let wide = HSTRING::from(name);
        fonts.FindFamilyName(&wide, &mut index, &mut exists).ok()?;
        if exists.as_bool() {
            return Some((fonts.GetFontFamily(index).ok()?, DWRITE_FONT_WEIGHT_NORMAL));
        }
        // Names such as "Cascadia Mono SemiBold" include the weight
        let mut font = LOGFONTW {
            lfCharSet: DEFAULT_CHARSET,
            ..Default::default()
        };
        for (to, unit) in font.lfFaceName[..31].iter_mut().zip(name.encode_utf16()) {
            *to = unit;
        }
        let found = self
            .write
            .GetGdiInterop()
            .ok()?
            .CreateFontFromLOGFONT(&font)
            .ok()?;
        Some((found.GetFontFamily().ok()?, found.GetWeight()))
    }
    pub fn load(&mut self, look: Look) -> Result<()> {
        // SAFETY: every pointer refers to a local variable that lives during the call.
        unsafe {
            let (family, weight) = [
                look.font.as_str(),
                "Cascadia Mono",
                "Consolas",
                "Courier New",
            ]
            .iter()
            .find_map(|name| self.find(name))
            .context("No usable font was found")?;
            let names = family.GetFamilyNames()?;
            let mut name = vec![0u16; names.GetStringLength(0)? as usize + 1];
            names.GetString(0, &mut name)?;
            name.pop();
            let name = HSTRING::from_wide(&name);
            let mut locale = [0u16; 85];
            let n = GetUserDefaultLocaleName(&mut locale).max(1) as usize - 1;
            let locale = HSTRING::from_wide(&locale[..n]);

            let weight = if look.bold {
                DWRITE_FONT_WEIGHT_BOLD
            } else {
                weight
            };
            let heavy = DWRITE_FONT_WEIGHT(weight.0.max(DWRITE_FONT_WEIGHT_BOLD.0));
            let font = |n: usize| {
                family.GetFirstMatchingFont(
                    if n & 1 != 0 { heavy } else { weight },
                    DWRITE_FONT_STRETCH_NORMAL,
                    if n & 2 != 0 {
                        DWRITE_FONT_STYLE_ITALIC
                    } else {
                        DWRITE_FONT_STYLE_NORMAL
                    },
                )
            };
            let mut m = DWRITE_FONT_METRICS::default();
            let base = font(0)?.CreateFontFace()?;
            base.GetMetrics(&mut m);
            let em = f32::from(m.designUnitsPerEm);
            let mut index = 0;
            base.GetGlyphIndices(&u32::from(b'0'), 1, &mut index)?;
            let mut zero = DWRITE_GLYPH_METRICS::default();
            base.GetDesignGlyphMetrics(&index, 1, &mut zero, false)?;
            let height = (f32::from(m.ascent) + f32::from(m.descent) + f32::from(m.lineGap)) / em;
            let width = zero.advanceWidth as f32 / em;
            let mut size = look.size;
            if look.cell.0 > 0 {
                size = (look.cell.0 as f32 / width).min(look.cell.1 as f32 / height);
                (self.w, self.h) = look.cell;
            } else {
                self.w = ((width * size).round() as i32).max(1);
                self.h = ((height * size).round() as i32).max(1);
            }
            let scale = size / em;
            let gap = self.h as f32 - (f32::from(m.ascent) + f32::from(m.descent)) * scale;
            self.baseline = (gap / 2.0 + f32::from(m.ascent) * scale).round();
            let thick = (f32::from(m.underlineThickness) * scale).round().max(1.0) as i32;
            let below = self.baseline - f32::from(m.underlinePosition) * scale;
            let through = self.baseline - f32::from(m.strikethroughPosition) * scale;
            self.rule = (
                (below.round() as i32).min(self.h - thick),
                thick,
                through.round() as i32,
            );
            self.stroke = ((self.h as f32 / 16.0).round() as i32).max(1);
            self.faces.clear();
            self.formats.clear();
            for n in 0..4 {
                self.faces.push(Face {
                    face: font(n)?.CreateFontFace()?,
                    unit: scale,
                    glyphs: HashMap::new(),
                });
                let format = self.write.CreateTextFormat(
                    &name,
                    None,
                    if n & 1 != 0 { heavy } else { weight },
                    if n & 2 != 0 {
                        DWRITE_FONT_STYLE_ITALIC
                    } else {
                        DWRITE_FONT_STYLE_NORMAL
                    },
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    &locale,
                )?;
                format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                self.formats.push(format);
            }
            // Pictures that have a letter, digit or old symbol as their base
            let format = self.write.CreateTextFormat(
                &HSTRING::from("Segoe UI Emoji"),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                &locale,
            )?;
            format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            self.formats.push(format);
            self.plain = None;
            if !look.ligatures {
                let features = self.write.CreateTypography()?;
                for tag in [
                    DWRITE_FONT_FEATURE_TAG_STANDARD_LIGATURES,
                    DWRITE_FONT_FEATURE_TAG_CONTEXTUAL_LIGATURES,
                    DWRITE_FONT_FEATURE_TAG_CONTEXTUAL_ALTERNATES,
                ] {
                    features.AddFontFeature(DWRITE_FONT_FEATURE {
                        nameTag: tag,
                        parameter: 0,
                    })?;
                }
                self.plain = Some(features);
            }
            self.picked = look.cell;
            self.shaped.clear();
            self.rows.clear();
            self.look = Some(look);
        }
        Ok(())
    }
    unsafe fn connect(&self, h: HWND, size: (i32, i32)) -> Result<Device> {
        let mut found = None;
        // Virtual machines and remote desktops may only have the software driver
        for kind in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
            let made = D3D11CreateDevice(
                None,
                kind,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut found),
                None,
                None,
            );
            if made.is_ok() && found.is_some() {
                break;
            }
        }
        let dxgi: IDXGIDevice = found.context("Direct3D is not available")?.cast()?;
        let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: size.0 as u32,
            Height: size.1 as u32,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            ..Default::default()
        };
        let swap = factory.CreateSwapChainForComposition(&dxgi, &desc, None)?;
        let context = self
            .d2d
            .CreateDevice(&dxgi)?
            .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
        let brush = context.CreateSolidColorBrush(&paint([0; 3], 1.0), None)?;
        let composition: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
        let target = composition.CreateTargetForHwnd(h, true)?;
        let visual = composition.CreateVisual()?;
        visual.SetContent(&swap)?;
        target.SetRoot(&visual)?;
        composition.Commit()?;
        Ok(Device {
            context,
            brush,
            swap,
            window: None,
            size,
            picture: None,
            _composition: (composition, target, visual),
        })
    }
    /// Shows a new picture. `row` gives the text of each line.
    pub fn show(&mut self, h: isize, f: &Frame, row: impl Fn(i32) -> Row) -> Result<()> {
        let mut last = Ok(());
        for _ in 0..2 {
            // SAFETY: the window belongs to this thread and outlives the call.
            last = unsafe { self.try_show(HWND(h as *mut _), f, &row) };
            if last.is_ok() {
                break;
            }
            // The graphics driver may have restarted
            self.device = None;
            self.rows.clear();
        }
        last
    }
    unsafe fn try_show(&mut self, h: HWND, f: &Frame, row: impl Fn(i32) -> Row) -> Result<()> {
        let size = (f.size.0.max(1), f.size.1.max(1));
        let mut d = match self.device.take() {
            Some(device) => device,
            None => self.connect(h, size)?,
        };
        let context = d.context.clone();
        let format = |alpha| D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: alpha,
        };
        if d.size != size {
            d.window = None;
            context.SetTarget(None);
            let (w, h) = (size.0 as u32, size.1 as u32);
            d.swap
                .ResizeBuffers(0, w, h, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
            d.size = size;
        }
        if d.window.is_none() {
            let surface: IDXGISurface = d.swap.GetBuffer(0)?;
            let options = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: format(D2D1_ALPHA_MODE_PREMULTIPLIED),
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            d.window = Some(context.CreateBitmapFromDxgiSurface(&surface, Some(&options))?);
        }
        let solid = f.opacity >= 1.0;
        let area = ((f.grid.0 * self.w).max(1), (f.grid.1 * self.h).max(1));
        if d.picture
            .as_ref()
            .is_none_or(|p| (p.1, p.2) != (area, solid))
        {
            let options = D2D1_BITMAP_PROPERTIES1 {
                // ClearType needs to know that nothing shows through
                pixelFormat: format(if solid {
                    D2D1_ALPHA_MODE_IGNORE
                } else {
                    D2D1_ALPHA_MODE_PREMULTIPLIED
                }),
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                ..Default::default()
            };
            let size = D2D_SIZE_U {
                width: area.0 as u32,
                height: area.1 as u32,
            };
            d.picture = Some((context.CreateBitmap(size, None, 0, &options)?, area, solid));
            self.rows.clear();
        }
        let picture = d.picture.as_ref().map(|p| p.0.clone()).unwrap();
        let quality = self.look.as_ref().map_or(3, |l| l.quality);
        context.SetTextAntialiasMode(match quality {
            1 => D2D1_TEXT_ANTIALIAS_MODE_ALIASED,
            2 if solid => D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE,
            _ => D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
        });
        self.rows.resize(f.grid.1 as usize, None);
        context.SetTarget(&picture);
        context.BeginDraw();
        for y in 0..f.grid.1 {
            let new = row(y);
            if self.rows[y as usize].as_ref() != Some(&new) {
                self.row(&d, f, y, &new)?;
                self.rows[y as usize] = Some(new);
            }
        }
        context.SetTransform(&Matrix3x2::identity());
        context.EndDraw(None, None)?;

        context.SetTarget(d.window.as_ref().unwrap());
        context.BeginDraw();
        context.Clear(Some(&paint(f.back, f.opacity)));
        context.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_COPY);
        let (x, y) = (f.offset.0 as f32, f.offset.1 as f32);
        let to = rect(x, y, area.0 as f32, area.1 as f32);
        let near = D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR;
        context.DrawBitmap(&picture, Some(&to), 1.0, near, None, None);
        context.SetPrimitiveBlend(D2D1_PRIMITIVE_BLEND_SOURCE_OVER);
        let (w, h) = (size.0 as f32, size.1 as f32);
        if let Some(bar) = f.bar {
            let whole = bar.width as f32;
            let thick = if bar.hot { whole * 0.6 } else { whole * 0.25 }
                .round()
                .max(2.0);
            let (top, length) = bar.thumb(h);
            if bar.hot {
                d.brush.SetColor(&paint(f.fore, 0.08));
                context.FillRectangle(&rect(w - whole, 0.0, whole, h), &d.brush);
            }
            d.brush
                .SetColor(&paint(f.fore, if bar.hot { 0.6 } else { 0.45 }));
            let r = D2D1_ROUNDED_RECT {
                rect: rect(
                    w - whole / 2.0 - thick / 2.0,
                    top + 2.0,
                    thick,
                    length - 4.0,
                ),
                radiusX: thick / 2.0,
                radiusY: thick / 2.0,
            };
            context.FillRoundedRectangle(&r, &d.brush);
        }
        if f.sunken {
            let t = f.thin as f32;
            let sides = [
                (rect(0.0, 0.0, w, t), 0.25),
                (rect(0.0, 0.0, t, h), 0.25),
                (rect(0.0, h - t, w, t), 0.55),
                (rect(w - t, 0.0, t, h), 0.55),
            ];
            for (side, alpha) in sides {
                d.brush.SetColor(&paint(f.fore, alpha));
                context.FillRectangle(&side, &d.brush);
            }
        }
        context.EndDraw(None, None)?;
        d.swap.Present(0, DXGI_PRESENT(0)).ok()?;
        self.device = Some(d);
        Ok(())
    }
    /// The glyph of the configured font for a character and its width.
    unsafe fn glyph(&mut self, face: usize, c: char) -> Option<(u16, f32)> {
        let face = &mut self.faces[face];
        if let Some(found) = face.glyphs.get(&c) {
            return *found;
        }
        let mut index = 0;
        let mut m = DWRITE_GLYPH_METRICS::default();
        let ok = face
            .face
            .GetGlyphIndices(&(c as u32), 1, &mut index)
            .is_ok()
            && index != 0
            && face
                .face
                .GetDesignGlyphMetrics(&index, 1, &mut m, false)
                .is_ok();
        let found = ok.then_some((index, m.advanceWidth as f32 * face.unit));
        face.glyphs.insert(c, found);
        found
    }
    unsafe fn shaped(&mut self, text: &str, face: usize, spread: bool) -> Result<Shaped> {
        let key = (text.to_string(), face as u8 | (spread as u8) << 4);
        if let Some(found) = self.shaped.get(&key) {
            return Ok(found.clone());
        }
        let units: Vec<u16> = text.encode_utf16().collect();
        let layout = self
            .write
            .CreateTextLayout(&units, &self.formats[face], 0.0, 0.0)?;
        let range = DWRITE_TEXT_RANGE {
            startPosition: 0,
            length: units.len() as u32,
        };
        if let Some(plain) = &self.plain {
            layout.SetTypography(plain, range)?;
        }
        if spread && let Some((_, natural)) = self.glyph(face, '0') {
            // Every character takes exactly one column
            let more: IDWriteTextLayout1 = layout.cast()?;
            more.SetCharacterSpacing(0.0, self.w as f32 - natural, 0.0, range)?;
        }
        let mut m = DWRITE_TEXT_METRICS::default();
        layout.GetMetrics(&mut m)?;
        let mut line = [DWRITE_LINE_METRICS::default()];
        let mut count = 0;
        layout.GetLineMetrics(Some(&mut line), &mut count)?;
        let ink = layout.GetOverhangMetrics()?;
        let shaped = Shaped {
            layout,
            width: m.widthIncludingTrailingWhitespace,
            baseline: line[0].baseline,
            top: -ink.top,
            bottom: ink.bottom,
        };
        if self.shaped.len() > 6000 {
            self.shaped.clear();
        }
        self.shaped.insert(key, shaped.clone());
        Ok(shaped)
    }
    unsafe fn row(&mut self, d: &Device, f: &Frame, y: i32, (size, glyphs): &Row) -> Result<()> {
        let context = &d.context;
        let (w, h) = (self.w as f32, self.h as f32);
        let top = y as f32 * h;
        let base = match size {
            Size::Normal => Matrix3x2::translation(0.0, top),
            Size::Wide => scale(2.0, 1.0, 0.0, top),
            Size::Top => scale(2.0, 2.0, 0.0, top),
            Size::Bottom => scale(2.0, 2.0, 0.0, top - h),
        };
        let columns = f.grid.0 as f32 * w;
        context.SetTransform(&Matrix3x2::identity());
        context.PushAxisAlignedClip(&rect(0.0, top, columns, h), D2D1_ANTIALIAS_MODE_ALIASED);
        context.Clear(Some(&paint(f.back, f.opacity)));
        context.SetTransform(&base);
        context.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
        let mut x = 0;
        while x < glyphs.len() {
            let bg = glyphs[x].bg;
            let n = glyphs[x..].iter().take_while(|g| g.bg == bg).count();
            if let Some(bg) = bg {
                d.brush.SetColor(&paint(bg, 1.0));
                context.FillRectangle(&rect(x as f32 * w, 0.0, n as f32 * w, h), &d.brush);
            }
            x += n;
        }
        let result = self.text(d, glyphs, &base);
        context.SetTransform(&base);
        context.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
        self.rules(d, glyphs)?;
        for (x, g) in glyphs.iter().enumerate() {
            if g.mark != Mark::None {
                let second = g.c == terminal::WIDE;
                let wide = glyphs.get(x + 1).is_some_and(|n| n.c == terminal::WIDE);
                self.cursor(d, f, g.mark, x as f32 * w, second, wide);
            }
        }
        context.SetTransform(&Matrix3x2::identity());
        context.PopAxisAlignedClip();
        result
    }
    unsafe fn text(&mut self, d: &Device, glyphs: &[Glyph], base: &Matrix3x2) -> Result<()> {
        let w = self.w as f32;
        let own = self.look.as_ref().is_some_and(|l| l.own_shapes);
        let ligatures = self.look.as_ref().is_some_and(|l| l.ligatures);
        let wide_at = |x: usize| glyphs.get(x + 1).is_some_and(|g| g.c == terminal::WIDE);
        let mut x = 0;
        while x < glyphs.len() {
            let g = &glyphs[x];
            let cells = 1 + wide_at(x) as usize;
            if g.marks.is_none() && matches!(g.c, ' ' | terminal::WIDE | '\u{a0}' | '\u{3000}') {
                x += 1;
                continue;
            }
            let face = (g.style & (BOLD | ITALIC)) as usize;
            d.brush.SetColor(&paint(g.fg, 1.0));
            if own && has_shape(g.c) {
                self.shape(d, g.c, x as f32 * w, g.fg)?;
                x += cells;
                continue;
            }
            if cursive(g.c) && self.look.as_ref().is_some_and(|l| l.join) {
                let like = |n: &&Glyph| (n.fg, n.style & 3) == (g.fg, g.style & 3) && cursive(n.c);
                let n = glyphs[x..].iter().take_while(like).count();
                // A colour change inside a word must not change the letters
                let mut text = String::new();
                let after = glyphs.get(x + n).map_or(' ', |g| g.c);
                if bidi::joins(after, glyphs[x + n - 1].c) {
                    text.push('\u{200d}');
                }
                for g in glyphs[x..x + n].iter().rev() {
                    text.push(g.c);
                    text += g.marks.as_deref().map_or("", String::as_str);
                }
                let before = if x > 0 { glyphs[x - 1].c } else { ' ' };
                if bidi::joins(g.c, before) {
                    text.push('\u{200d}');
                }
                let s = self.shaped(&text, face, false)?;
                self.place(d, &s, x, n, (0.4, 1.4), base);
                x += n;
                continue;
            }
            let same = |n: &Glyph| (n.fg, n.style & 3) == (g.fg, g.style & 3) && n.marks.is_none();
            // Signs next to each other may have a special shape together
            let sign = |c: char| c.is_ascii_punctuation();
            if ligatures && same(g) && sign(g.c) {
                let n = glyphs[x..]
                    .iter()
                    .take_while(|n| same(n) && sign(n.c))
                    .count();
                if n > 1 {
                    let text: String = glyphs[x..x + n].iter().map(|g| g.c).collect();
                    let s = self.shaped(&text, face, true)?;
                    let at = Vector2 {
                        X: x as f32 * w,
                        Y: self.baseline - s.baseline,
                    };
                    let options = D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT;
                    d.context.DrawTextLayout(at, &s.layout, &d.brush, options);
                    x += n;
                    continue;
                }
            }
            // The usual text goes directly to the font
            let (mut indices, mut advances, mut offsets) = (vec![], vec![], vec![]);
            let start = x;
            while let Some(n) = glyphs.get(x)
                && same(n)
                && !(own && has_shape(n.c))
                && !(ligatures
                    && x > start
                    && sign(n.c)
                    && glyphs.get(x + 1).is_some_and(|m| sign(m.c)))
                && let Some((index, natural)) = self.glyph(face, n.c)
            {
                let cells = 1 + wide_at(x) as usize;
                let advance = cells as f32 * w;
                indices.push(index);
                advances.push(advance);
                offsets.push(DWRITE_GLYPH_OFFSET {
                    advanceOffset: (advance - natural) / 2.0,
                    ascenderOffset: 0.0,
                });
                x += cells;
            }
            if x > start {
                let mut run = DWRITE_GLYPH_RUN {
                    fontFace: ManuallyDrop::new(Some(self.faces[face].face.clone())),
                    fontEmSize: self.formats[face].GetFontSize(),
                    glyphCount: indices.len() as u32,
                    glyphIndices: indices.as_ptr(),
                    glyphAdvances: advances.as_ptr(),
                    glyphOffsets: offsets.as_ptr(),
                    isSideways: false.into(),
                    bidiLevel: 0,
                };
                let at = Vector2 {
                    X: start as f32 * w,
                    Y: self.baseline,
                };
                let mode = DWRITE_MEASURING_MODE_NATURAL;
                d.context.DrawGlyphRun(at, &run, None, &d.brush, mode);
                ManuallyDrop::drop(&mut run.fontFace);
                continue;
            }
            // Other fonts, colour pictures and symbols of several characters
            let mut text = String::from(g.c);
            text += g.marks.as_deref().map_or("", String::as_str);
            let picture = text.contains(['\u{fe0f}', '\u{20e3}']);
            let s = self.shaped(&text, if picture { EMOJI } else { face }, false)?;
            // The line over the letters of some scripts must continue in the next column
            let limits = if connected(g.c) {
                (0.4, 1.8)
            } else {
                (0.0, 0.0)
            };
            self.place(d, &s, x, cells, limits, base);
            x += cells;
        }
        Ok(())
    }
    /// Draws a shaped text in some columns, with the size that fits there. The limits say
    /// how much its width may change to fill them.
    unsafe fn place(
        &self,
        d: &Device,
        s: &Shaped,
        x: usize,
        cells: usize,
        limits: (f32, f32),
        base: &Matrix3x2,
    ) {
        let w = self.w as f32;
        let room = cells as f32 * w;
        let below = self.h as f32 - self.baseline;
        let natural = s.width.max(0.1);
        let mut size = 1.0f32;
        if limits.1 == 0.0 {
            size = size.min(room / natural);
        }
        size = size.min(self.baseline / (s.baseline - s.top).max(0.1));
        size = size.min(below / (s.bottom - s.baseline).max(0.1)).max(0.4);
        let stretch = if limits.1 == 0.0 {
            size
        } else {
            (room / natural).clamp(limits.0, limits.1)
        };
        let left = x as f32 * w + (room - natural * stretch) / 2.0;
        let place = scale(stretch, size, left, self.baseline - s.baseline * size);
        d.context.SetTransform(&(place * *base));
        let origin = Vector2 { X: 0.0, Y: 0.0 };
        let options = D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT;
        d.context
            .DrawTextLayout(origin, &s.layout, &d.brush, options);
        d.context.SetTransform(base);
    }
    /// Lines under, over and through the text.
    unsafe fn rules(&self, d: &Device, glyphs: &[Glyph]) -> Result<()> {
        let w = self.w as f32;
        let (below, thick, through) = self.rule;
        let t = thick as f32;
        let look = |g: &Glyph| (g.under, g.line, g.fg, g.style & (STRIKE | OVERLINE));
        let mut x = 0;
        while x < glyphs.len() {
            let g = &glyphs[x];
            let n = glyphs[x..]
                .iter()
                .take_while(|n| look(n) == look(g))
                .count();
            let (left, width) = (x as f32 * w, n as f32 * w);
            x += n;
            let line = |y: f32| {
                d.context.FillRectangle(&rect(left, y, width, t), &d.brush);
            };
            d.brush.SetColor(&paint(g.fg, 1.0));
            if g.style & STRIKE != 0 {
                line(through as f32);
            }
            if g.style & OVERLINE != 0 {
                line(0.0);
            }
            if g.under == Underline::None {
                continue;
            }
            d.brush.SetColor(&paint(g.line, 1.0));
            let y = below as f32;
            let steps = |on: f32, off: f32| {
                let mut at = 0.0;
                while at < width {
                    let long = on.min(width - at);
                    d.context
                        .FillRectangle(&rect(left + at, y, long, t), &d.brush);
                    at += on + off;
                }
            };
            match g.under {
                Underline::Double => {
                    let y = y.min(self.h as f32 - 3.0 * t);
                    line(y);
                    line(y + 2.0 * t);
                }
                Underline::Dotted => steps(t, t),
                Underline::Dashed => steps(w * 0.6, w * 0.4),
                Underline::Curly => {
                    let high = (w / 5.0).max(1.5);
                    let middle = (y + t / 2.0).min(self.h as f32 - high - t / 2.0);
                    let path = self.d2d.CreatePathGeometry()?;
                    let sink = path.Open()?;
                    let point = |x: f32, y: f32| Vector2 { X: x, Y: y };
                    sink.BeginFigure(point(left, middle), D2D1_FIGURE_BEGIN_HOLLOW);
                    for i in 0..n * 2 {
                        let from = left + i as f32 * w / 2.0;
                        let side = if i % 2 == 0 { -1.0 } else { 1.0 };
                        sink.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT {
                            point1: point(from + w / 4.0, middle + side * high * 1.6),
                            point2: point(from + w / 2.0, middle),
                        });
                    }
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    sink.Close()?;
                    d.context
                        .SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                    d.context.DrawGeometry(&path, &d.brush, t, None);
                    d.context.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
                }
                _ => line(y),
            }
        }
        Ok(())
    }
    unsafe fn cursor(&self, d: &Device, f: &Frame, mark: Mark, x: f32, second: bool, wide: bool) {
        d.brush.SetColor(&paint(f.cursor, 1.0));
        let (w, h, t) = (self.w as f32, self.h as f32, f.thin as f32);
        let fill = |x: f32, y: f32, w: f32, h: f32| {
            d.context.FillRectangle(&rect(x, y, w, h), &d.brush);
        };
        // Without the focus the line is dotted
        let line = |vertical: bool, at: f32, active: bool| {
            let step = if active { h.max(w) } else { t };
            let mut done = 0.0;
            while done < if vertical { h } else { w } {
                if vertical {
                    fill(at, done, t, step);
                } else {
                    fill(x + done, at, step.min(w - done), t);
                }
                done += step * 2.0;
            }
        };
        match mark {
            Mark::None => {}
            Mark::Outline => {
                fill(x, 0.0, w, t);
                fill(x, h - t, w, t);
                if !second {
                    fill(x, 0.0, t, h);
                }
                if !wide {
                    fill(x + w - t, 0.0, t, h);
                }
            }
            Mark::Under(active) => line(false, h - 2.0 * t, active),
            Mark::Bar(active, right) if !second => {
                line(true, if right { x + w - t } else { x }, active)
            }
            Mark::Bar(..) => {}
        }
    }
    /// Draws one of the characters of `has_shape`.
    unsafe fn shape(&self, d: &Device, c: char, x: f32, fg: [u8; 3]) -> Result<()> {
        let context = &d.context;
        let (w, h) = (self.w, self.h);
        let (fw, fh) = (w as f32, h as f32);
        let fill = |x0: i32, y0: i32, x1: i32, y1: i32| {
            let r = rect(x + x0 as f32, y0 as f32, (x1 - x0) as f32, (y1 - y0) as f32);
            context.FillRectangle(&r, &d.brush);
        };
        let t = self.stroke;
        let n = c as u32;
        let part = |size: i32, k: i32, of: i32| (size * k + of / 2) / of;
        let path = |points: &[(f32, f32)], solid: bool| -> Result<()> {
            let path = self.d2d.CreatePathGeometry()?;
            let sink = path.Open()?;
            let point = |p: &(f32, f32)| Vector2 { X: x + p.0, Y: p.1 };
            let (begin, end) = if solid {
                (D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED)
            } else {
                (D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_OPEN)
            };
            sink.BeginFigure(point(&points[0]), begin);
            points[1..].iter().for_each(|p| sink.AddLine(point(p)));
            sink.EndFigure(end);
            sink.Close()?;
            context.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            if solid {
                context.FillGeometry(&path, &d.brush, None);
            } else {
                context.DrawGeometry(&path, &d.brush, t as f32, None);
            }
            context.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
            Ok(())
        };
        match n {
            0x23ba..=0x23bd => {
                let y = [0, h / 4, h - h / 4 - t, h - t][n as usize - 0x23ba];
                fill(0, y, w, y + t);
            }
            0x2504..=0x250b | 0x254c..=0x254f => {
                let (count, k) = match n {
                    0x2504..=0x2507 => (3, n - 0x2504),
                    0x2508..=0x250b => (4, n - 0x2508),
                    _ => (2, n - 0x254c),
                };
                let (heavy, vertical) = (k & 1 == 1, k & 2 != 0);
                let thick = if heavy { 2 * t } else { t };
                let (length, across) = if vertical { (h, w) } else { (w, h) };
                let side = (across - thick) / 2;
                for i in 0..count {
                    let from = part(length, 4 * i + 1, 4 * count);
                    let to = part(length, 4 * i + 3, 4 * count).max(from + 1);
                    if vertical {
                        fill(side, from, side + thick, to);
                    } else {
                        fill(from, side, to, side + thick);
                    }
                }
            }
            0x256d..=0x2570 => {
                let (cx, cy) = (
                    ((w - t) / 2) as f32 + t as f32 / 2.0,
                    ((h - t) / 2) as f32 + t as f32 / 2.0,
                );
                let down = n <= 0x256e;
                let right = matches!(n, 0x256d | 0x2570);
                let r = cx.min(cy).min(fw - cx).min(fh - cy);
                let (sx, sy) = (
                    if right { 1.0 } else { -1.0 },
                    if down { 1.0 } else { -1.0 },
                );
                let curve = self.d2d.CreatePathGeometry()?;
                let sink = curve.Open()?;
                let point = |px: f32, py: f32| Vector2 { X: x + px, Y: py };
                let start = point(cx, if down { fh } else { 0.0 });
                sink.BeginFigure(start, D2D1_FIGURE_BEGIN_HOLLOW);
                sink.AddLine(point(cx, cy + sy * r));
                sink.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT {
                    point1: point(cx, cy),
                    point2: point(cx + sx * r, cy),
                });
                sink.AddLine(point(if right { fw } else { 0.0 }, cy));
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                sink.Close()?;
                context.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                context.DrawGeometry(&curve, &d.brush, t as f32, None);
                context.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
            }
            0x2571..=0x2573 => {
                if n != 0x2572 {
                    path(&[(0.0, fh), (fw, 0.0)], false)?;
                }
                if n != 0x2571 {
                    path(&[(0.0, 0.0), (fw, fh)], false)?;
                }
            }
            0x2500..=0x257f => {
                for r in lines(BOX[n as usize - 0x2500], w, h, t) {
                    fill(r[0], r[1], r[2], r[3]);
                }
            }
            0x2580 => fill(0, 0, w, part(h, 1, 2)),
            0x2581..=0x2588 => fill(0, h - part(h, n as i32 - 0x2580, 8), w, h),
            0x2589..=0x258f => fill(0, 0, part(w, 0x2590 - n as i32, 8), h),
            0x2590 => fill(part(w, 1, 2), 0, w, h),
            0x2591..=0x2593 => {
                d.brush.SetColor(&paint(fg, (n - 0x2590) as f32 / 4.0));
                fill(0, 0, w, h);
            }
            0x2594 => fill(0, 0, w, part(h, 1, 8)),
            0x2595 => fill(w - part(w, 1, 8), 0, w, h),
            0x2596..=0x259f => {
                // Upper left, upper right, lower left and lower right
                let bits = [4, 8, 1, 13, 9, 7, 11, 2, 6, 14][n as usize - 0x2596];
                let (mx, my) = (part(w, 1, 2), part(h, 1, 2));
                for (bit, [x0, y0, x1, y1]) in [
                    (1, [0, 0, mx, my]),
                    (2, [mx, 0, w, my]),
                    (4, [0, my, mx, h]),
                    (8, [mx, my, w, h]),
                ] {
                    if bits & bit != 0 {
                        fill(x0, y0, x1, y1);
                    }
                }
            }
            0x2800..=0x28ff => {
                let r = (fw / 2.0).min(fh / 4.0) * 0.32;
                context.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                for bit in 0..8 {
                    if n >> bit & 1 == 0 {
                        continue;
                    }
                    let (column, line) = match bit {
                        0..=2 => (0, bit),
                        3..=5 => (1, bit - 3),
                        _ => (bit - 6, 3),
                    };
                    let dot = D2D1_ELLIPSE {
                        point: Vector2 {
                            X: x + fw * (0.25 + 0.5 * column as f32),
                            Y: fh * (0.125 + 0.25 * line as f32),
                        },
                        radiusX: r,
                        radiusY: r,
                    };
                    context.FillEllipse(&dot, &d.brush);
                }
                context.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
            }
            0x1fb00..=0x1fb3b => {
                // The numbers leave out the empty, half and full blocks
                let mut bits = n - 0x1fb00 + 1;
                bits += (bits >= 21) as u32;
                bits += (bits >= 42) as u32;
                for i in 0..6 {
                    if bits >> i & 1 == 1 {
                        let (column, line) = (i % 2, i / 2);
                        fill(
                            part(w, column, 2),
                            part(h, line, 3),
                            part(w, column + 1, 2),
                            part(h, line + 1, 3),
                        );
                    }
                }
            }
            0xe0b4..=0xe0b7 => {
                let right = n < 0xe0b6;
                let solid = n % 2 == 0;
                let shape = D2D1_ELLIPSE {
                    point: Vector2 {
                        X: if right { x } else { x + fw },
                        Y: fh / 2.0,
                    },
                    radiusX: fw - if solid { 0.0 } else { t as f32 / 2.0 },
                    radiusY: fh / 2.0,
                };
                context.PushAxisAlignedClip(&rect(x, 0.0, fw, fh), D2D1_ANTIALIAS_MODE_ALIASED);
                context.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                if solid {
                    context.FillEllipse(&shape, &d.brush);
                } else {
                    context.DrawEllipse(&shape, &d.brush, t as f32, None);
                }
                context.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
                context.PopAxisAlignedClip();
            }
            _ => {
                let (a, b, c, e) = ((0.0, 0.0), (fw, 0.0), (0.0, fh), (fw, fh));
                match n {
                    0xe0b0 | 0xe0b1 => path(&[a, (fw, fh / 2.0), c], n == 0xe0b0)?,
                    0xe0b2 | 0xe0b3 => path(&[b, (0.0, fh / 2.0), e], n == 0xe0b2)?,
                    0xe0b8 => path(&[a, c, e], true)?,
                    0xe0ba => path(&[b, c, e], true)?,
                    0xe0bc => path(&[a, b, c], true)?,
                    0xe0be => path(&[a, b, e], true)?,
                    0xe0b9 | 0xe0bf => path(&[a, e], false)?,
                    _ => path(&[c, b], false)?,
                }
            }
        }
        Ok(())
    }
}
fn scale(x: f32, y: f32, dx: f32, dy: f32) -> Matrix3x2 {
    Matrix3x2 {
        M11: x,
        M12: 0.0,
        M21: 0.0,
        M22: y,
        M31: dx,
        M32: dy,
    }
}
/// Rectangles (left, top, right, bottom) of a character made of straight lines.
fn lines(code: u8, w: i32, h: i32, t: i32) -> Vec<[i32; 4]> {
    let arm = |i: usize| code >> (2 * (i % 4)) & 3;
    let apart = t + (t + 1) / 2;
    let mut out = vec![];
    for i in 0..4 {
        let kind = arm(i);
        if kind == 0 {
            continue;
        }
        let vertical = i % 2 == 0;
        let (across, along) = if vertical { (w, h) } else { (h, w) };
        // Neighbours on the side of the smaller and of the larger coordinate
        let sides = if vertical {
            [arm(3), arm(1)]
        } else {
            [arm(0), arm(2)]
        };
        let opposite = arm(i + 2);
        // How far the line goes past the centre, and the thickness of what it meets there
        let reach = |near: u8, far: u8, single: bool| match (near, far) {
            (3, 3) if single && opposite == 0 => (-apart, t),
            (3, 3) if single => (0, t),
            (3, _) if !single => (-apart, t),
            (3, _) | (_, 3) if opposite == 0 => (apart, t),
            (3, _) | (_, 3) => (0, t),
            (2, _) | (_, 2) => (0, 2 * t),
            _ => (0, t),
        };
        let mut stroke = |shift: i32, thick: i32, (past, meets): (i32, i32)| {
            let side = (across - thick) / 2 + shift;
            let middle = (along - meets) / 2;
            let (from, to) = if matches!(i, 0 | 3) {
                (0, middle + meets + past)
            } else {
                (middle - past, along)
            };
            out.push(if vertical {
                [side, from, side + thick, to]
            } else {
                [from, side, to, side + thick]
            });
        };
        if kind == 3 {
            stroke(-apart, t, reach(sides[0], sides[1], false));
            stroke(apart, t, reach(sides[1], sides[0], false));
        } else {
            let thick = t * i32::from(kind);
            stroke(0, thick, reach(sides[0], sides[1], true));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Draws a character with letters, to compare its shape.
    fn picture(c: char) -> String {
        let (w, h) = (9, 9);
        let mut dots = vec![vec!['.'; w]; h];
        for [x0, y0, x1, y1] in lines(BOX[c as usize - 0x2500], w as i32, h as i32, 1) {
            for line in &mut dots[y0 as usize..y1 as usize] {
                line[x0 as usize..x1 as usize].fill('#');
            }
        }
        let lines: Vec<String> = dots.iter().map(|l| l.iter().collect()).collect();
        lines.join("\n")
    }
    #[test]
    fn double_lines_join() {
        let corner = "\
.........
.........
..#######
..#......
..#......
..#......
..#...###
..#...#..
..#...#..";
        // The two lines of the corner are at two dots from the centre
        assert_eq!(
            picture('╔').matches('#').count(),
            corner.matches('#').count()
        );
        assert_eq!(picture('╔'), corner);
        let cross = picture('╬');
        assert_eq!(cross.lines().nth(4), Some("........."));
        assert_eq!(cross.lines().nth(2), Some("###...###"));
        assert_eq!(picture('╟').lines().nth(4), Some("..#...###"));
        assert_eq!(picture('╫').lines().nth(4), Some("#########"));
        assert_eq!(picture('╞').lines().nth(2), Some("....#####"));
        assert_eq!(picture('┌').lines().nth(4), Some("....#####"));
    }
}
