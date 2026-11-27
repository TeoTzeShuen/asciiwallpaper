//! Photo scenes: a photo, turned into coloured ASCII every frame and gently swayed.
//!
//! Photos are read from a folder when the scene loads (on startup and on Apply), so new ones
//! show up without rebuilding. They are decoded with WIC, so any format Windows can open works.

use crate::config::PhotoLook;
use crate::render::{Cells, Rgb, rgba};
use crate::scene::noise;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;

/// File extensions offered as photos (formats WIC decodes out of the box).
const EXTS: [&str; 9] = ["bmp", "gif", "jpeg", "jpg", "png", "tif", "tiff", "webp", "jxr"];

/// Auto-crop: a row or column belongs to the subject when at least this fraction of its pixels
/// are subject (not foliage); the crop is the box around those, plus MARGIN on each side.
const CROP_MIN: f32 = 0.02;
const MARGIN: f32 = 0.03;
/// Pixels just above the darkness threshold fade in over this much brightness (smooth edges).
const DARK_FADE: f32 = 0.05;
/// Background suppression: pixels with red below KEY_LO are foliage (kept at FOLIAGE
/// brightness), above KEY_HI they are the subject: petals, buds, stamens (kept in full).
const KEY_LO: f32 = 0.40;
const KEY_HI: f32 = 0.65;
const FOLIAGE: f32 = 0.4;
/// Cells darker than this stay blank; WHITE and brighter get the densest character.
const BLACK: f32 = 0.05;
const WHITE: f32 = 0.75;
/// Motion at sway and wind 1, in fractions of the picture height: how far the tops of the
/// stems sway, and how far the slow wind ripple pushes the petals.
const SWAY: f32 = 0.012;
const RIPPLE: f32 = 0.008;
/// Characters from dark to bright.
const RAMP: &[u8] = b".:-=+*#%@";

/// The cropped photo resampled to one texel per cell, with the foliage already dimmed.
struct Fitted {
    w: u32,
    h: u32,
    px: Vec<[f32; 3]>,
}

pub struct Photo {
    w: u32,
    h: u32,
    rgb: Vec<u8>,
    look: PhotoLook,
    /// One fitted copy per grid size in use (one per monitor size at most).
    fitted: RefCell<Vec<Fitted>>,
}

impl Photo {
    /// Load photo `name` from `dir` (the first one there if `name` is empty) and crop it to
    /// its subject. `look` sets placement, darkness threshold and motion.
    pub fn load(dir: &Path, name: &str, look: PhotoLook) -> Result<Photo, String> {
        let name = match name {
            "" => list(dir).into_iter().next().ok_or(format!("no photos in {}", dir.display()))?,
            n => n.to_string(),
        };
        let path = dir.join(&name);
        let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let (w, h, rgb) = unsafe { decode(&bytes) }.map_err(|e| format!("{}: {e}", path.display()))?;
        let (x0, y0, x1, y1) = crop(w, h, &rgb);
        let mut out = Vec::with_capacity(((x1 - x0) * (y1 - y0) * 3) as usize);
        for y in y0..y1 {
            let row = (y * w * 3) as usize;
            out.extend_from_slice(&rgb[row + (x0 * 3) as usize..row + (x1 * 3) as usize]);
        }
        Ok(Photo { w: x1 - x0, h: y1 - y0, rgb: out, look, fitted: RefCell::new(Vec::new()) })
    }

    /// Draw centred where `look` says. `cell` is the cell size in pixels, `t` seconds,
    /// `bottom` the lowest pixel row not covered by the taskbar.
    pub fn draw(&self, c: &mut Cells, cell: (u32, u32), t: f32, bg: Rgb, bottom: f32) {
        let tag = 2 << 32 | u64::from(bg[0]) << 16 | u64::from(bg[1]) << 8 | u64::from(bg[2]);
        if c.bg_tag != tag {
            c.bg.fill(rgba(bg));
            c.bg_tag = tag;
            c.bg_dirty = true;
        }
        c.ch.fill(b' ');

        let (cw, ch) = (cell.0 as f32, cell.1 as f32);
        let view_h = c.rows as f32 * ch;
        let look = self.look;
        let pic_h = look.size / 100.0 * view_h;
        let pic_w = pic_h * self.w as f32 / self.h as f32;
        let (bw, bh) = ((pic_w / cw).round().max(1.0) as u32, (pic_h / ch).round().max(1.0) as u32);
        let centre = (look.x / 100.0 * c.cols as f32 * cw, look.y / 100.0 * bottom);
        let bx = ((centre.0 - pic_w / 2.0) / cw).round() as i32;
        let by = ((centre.1 - pic_h / 2.0) / ch).round() as i32;

        let mut cache = self.fitted.borrow_mut();
        let f = match cache.iter().position(|f| (f.w, f.h) == (bw, bh)) {
            Some(i) => &cache[i],
            None => {
                if cache.len() >= 4 {
                    cache.remove(0);
                }
                cache.push(self.fit(bw, bh));
                cache.last().unwrap()
            }
        };

        // Displacements in cells.
        let (sway_x, ripple_x, ripple_y) = (look.sway * SWAY * pic_h / cw, look.wind * RIPPLE * pic_h / cw, look.wind * RIPPLE * pic_h / ch);
        let sway = (t * 0.5).sin() + 0.4 * (t * 0.83 + 1.3).sin();
        for y in by.max(0)..(by + bh as i32).min(c.rows as i32) {
            let v = (y - by) as f32 / bh as f32;
            // Stems are rooted at the bottom: the higher up, the further it sways.
            let lever = (1.0 - v).powf(1.5);
            for x in bx.max(0)..(bx + bw as i32).min(c.cols as i32) {
                let u = (x - bx) as f32 / bw as f32;
                let dx = sway_x * lever * sway + ripple_x * (noise([u * 3.0, v * 3.0, t * 0.25]) - 0.5) * 2.0;
                let dy = ripple_y * (noise([u * 3.0 + 17.0, v * 3.0, t * 0.25]) - 0.5) * 2.0;
                let [r, g, b] = f.sample((x - bx) as f32 - dx, (y - by) as f32 - dy);
                let lum = 0.3 * r + 0.59 * g + 0.11 * b;
                if lum < BLACK {
                    continue;
                }
                let k = ((lum - BLACK) / (WHITE - BLACK)).clamp(0.0, 1.0).powf(0.7);
                let i = (y as u32 * c.cols + x as u32) as usize;
                c.ch[i] = RAMP[((k * (RAMP.len() - 1) as f32).round() as usize).min(RAMP.len() - 1)];
                // Small glyphs show little ink, so colours are pushed towards full brightness
                // (keeping the hue) and the character density carries the shading.
                let gain = (0.45 + 0.55 * k) / r.max(g).max(b).max(0.2);
                c.fg[i] = rgba([r, g, b].map(|v| (v * gain * 255.0).min(255.0) as u8));
            }
        }
    }

    /// Box-filter the photo down (or up) to `w` x `h` texels, blacking out pixels under the
    /// darkness threshold and dimming the foliage.
    fn fit(&self, w: u32, h: u32) -> Fitted {
        let dark = self.look.dark / 100.0;
        let mut px = Vec::with_capacity((w * h) as usize);
        for ty in 0..h {
            let (sy0, sy1) = (ty * self.h / h, ((ty + 1) * self.h / h).max(ty * self.h / h + 1).min(self.h));
            for tx in 0..w {
                let (sx0, sx1) = (tx * self.w / w, ((tx + 1) * self.w / w).max(tx * self.w / w + 1).min(self.w));
                let mut sum = [0.0f32; 3];
                for sy in sy0..sy1 {
                    for sx in sx0..sx1 {
                        let p = ((sy * self.w + sx) * 3) as usize;
                        let rgb = [self.rgb[p], self.rgb[p + 1], self.rgb[p + 2]].map(|v| v as f32 / 255.0);
                        let lum = 0.3 * rgb[0] + 0.59 * rgb[1] + 0.11 * rgb[2];
                        let lit = if dark > 0.0 { ((lum - dark) / DARK_FADE).clamp(0.0, 1.0) } else { 1.0 };
                        let keep = lit * (FOLIAGE + (1.0 - FOLIAGE) * subject(rgb[0]));
                        for j in 0..3 {
                            sum[j] += rgb[j] * keep;
                        }
                    }
                }
                let n = ((sy1 - sy0) * (sx1 - sx0)) as f32;
                px.push(sum.map(|v| v / n));
            }
        }
        Fitted { w, h, px }
    }
}

impl Fitted {
    /// Bilinear sample at texel coordinates (texel centres at +0.5); black outside.
    fn sample(&self, x: f32, y: f32) -> [f32; 3] {
        let (x, y) = (x - 0.5, y - 0.5);
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let at = |xi: i32, yi: i32| {
            if xi < 0 || yi < 0 || xi >= self.w as i32 || yi >= self.h as i32 { [0.0; 3] } else { self.px[(yi as u32 * self.w + xi as u32) as usize] }
        };
        let (x0, y0) = (x0 as i32, y0 as i32);
        let (a, b, c, d) = (at(x0, y0), at(x0 + 1, y0), at(x0, y0 + 1), at(x0 + 1, y0 + 1));
        std::array::from_fn(|j| (a[j] * (1.0 - fx) + b[j] * fx) * (1.0 - fy) + (c[j] * (1.0 - fx) + d[j] * fx) * fy)
    }
}

/// The photo folder: `dir` if set, otherwise the nearest `refimage` folder in or above the
/// program's own folder (the project's, when running from `target\release`).
pub fn folder(dir: &str) -> PathBuf {
    if !dir.is_empty() {
        return PathBuf::from(dir);
    }
    let exe = std::env::current_exe().unwrap_or_default();
    let mut up = exe.ancestors().skip(1).map(|d| d.join("refimage"));
    let first = up.next().unwrap_or_else(|| PathBuf::from("refimage"));
    std::iter::once(first.clone()).chain(up).find(|d| d.is_dir()).unwrap_or(first)
}

/// Image file names in `dir`, sorted; empty if it can't be read.
pub fn list(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|d| d.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    names.retain(|n| Path::new(n).extension().and_then(|x| x.to_str()).is_some_and(|x| EXTS.contains(&x.to_ascii_lowercase().as_str())));
    names.sort_by_key(|n| n.to_lowercase());
    names
}

/// How much a pixel with this red value (0..1) belongs to the subject, 0..1.
fn subject(red: f32) -> f32 {
    let m = ((red - KEY_LO) / (KEY_HI - KEY_LO)).clamp(0.0, 1.0);
    m * m * (3.0 - 2.0 * m)
}

/// Box around the subject (x0, y0, x1, y1), or the whole image if none is found.
fn crop(w: u32, h: u32, rgb: &[u8]) -> (u32, u32, u32, u32) {
    let (mut cols, mut rows) = (vec![0u32; w as usize], vec![0u32; h as usize]);
    for y in 0..h as usize {
        for x in 0..w as usize {
            if subject(rgb[(y * w as usize + x) * 3] as f32 / 255.0) > 0.5 {
                cols[x] += 1;
                rows[y] += 1;
            }
        }
    }
    let span = |counts: &[u32], other: u32| {
        let min = (CROP_MIN * other as f32).max(1.0) as u32;
        let first = counts.iter().position(|&n| n >= min)?;
        let last = counts.iter().rposition(|&n| n >= min)?;
        let pad = (MARGIN * counts.len() as f32) as usize;
        Some((first.saturating_sub(pad) as u32, (last + 1 + pad).min(counts.len()) as u32))
    };
    match (span(&cols, h), span(&rows, w)) {
        (Some((x0, x1)), Some((y0, y1))) => (x0, y0, x1, y1),
        _ => (0, 0, w, h),
    }
}

/// Decode an image to 8-bit RGB with WIC. Transparent parts (cut-out photos) come out black.
unsafe fn decode(bytes: &[u8]) -> windows::core::Result<(u32, u32, Vec<u8>)> {
    unsafe {
        // Harmless if COM is already initialised on this thread.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = factory.CreateStream()?;
        stream.InitializeFromMemory(bytes)?;
        let decoder = factory.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?;
        let frame = decoder.GetFrame(0)?;
        let conv = factory.CreateFormatConverter()?;
        conv.Initialize(&frame, &GUID_WICPixelFormat32bppPRGBA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
        let (mut w, mut h) = (0, 0);
        conv.GetSize(&mut w, &mut h)?;
        // Premultiplied alpha: colour already scaled by opacity, so dropping alpha leaves black.
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        conv.CopyPixels(std::ptr::null(), w * 4, &mut rgba)?;
        Ok((w, h, rgba.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect()))
    }
}
