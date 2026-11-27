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

/// The cropped photo resampled to one texel per cell, with the foliage already dimmed,
/// plus per-column and per-row noise/sway weights cached for this grid size.
struct Fitted {
    w: u32,
    h: u32,
    px: Vec<[f32; 3]>,
    /// Per column `0..w`: lattice cell index `ix` (0..=2) and smoothstep weights for `u*3` and `u*3+17`.
    col_x: Vec<(u8, f32, f32)>,
    /// Per row `0..h`: stem sway lever, lattice cell index `iy` (0..=2), and smoothstep weight for `v*3`.
    row_y: Vec<(f32, u8, f32)>,
}

pub struct Photo {
    path: PathBuf,
    /// Cropped subject dimensions.
    w: u32,
    h: u32,
    /// Subject crop box `(x0, y0, x1, y1)` inside the decoded image of width `src_w`.
    crop_rect: (u32, u32, u32, u32),
    src_w: u32,
    /// Full-resolution decoded RGBA pixels, kept only until the first `fit`, then freed.
    /// Re-decoded from `path` in the rare case a new grid size later needs a fit.
    rgba: RefCell<Option<Vec<u8>>>,
    look: PhotoLook,
    /// One fitted copy per grid size in use (one per monitor size at most).
    fitted: RefCell<Vec<Fitted>>,
}

impl Photo {
    /// Load photo `name` from `dir` (the first one there if `name` is empty) and find its
    /// subject crop box. `look` sets placement, darkness threshold and motion.
    pub fn load(dir: &Path, name: &str, look: PhotoLook) -> Result<Photo, String> {
        let name = match name {
            "" => list(dir).into_iter().next().ok_or(format!("no photos in {}", dir.display()))?,
            n => n.to_string(),
        };
        let path = dir.join(&name);
        let (src_w, src_h, rgba) = decode_path(&path)?;
        let crop_rect @ (x0, y0, x1, y1) = crop(src_w, src_h, &rgba);
        Ok(Photo {
            path,
            w: x1 - x0,
            h: y1 - y0,
            crop_rect,
            src_w,
            rgba: RefCell::new(Some(rgba)),
            look,
            fitted: RefCell::new(Vec::new()),
        })
    }

    /// Draw centred where `look` says. `cell` is the cell size in pixels, `t` seconds,
    /// `bottom` the lowest pixel row not covered by the taskbar.
    pub fn draw(&self, c: &mut Cells, cell: (u32, u32), t: f32, bg: Rgb, bottom: f32) {
        let tag = 2 << 32 | u64::from(bg[0]) << 16 | u64::from(bg[1]) << 8 | u64::from(bg[2]);
        if c.bg_tag != tag {
            c.bg.fill(rgba(bg));
            c.clear_fg();
            c.bg_tag = tag;
            c.bg_dirty = true;
        }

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
        let x0 = bx.max(0);
        let x1 = (bx + bw as i32).min(c.cols as i32);
        let y0 = by.max(0);
        let y1 = (by + bh as i32).min(c.rows as i32);

        let write_cell = |c: &mut Cells, i: usize, [r, g, b]: [f32; 3]| {
            let lum = 0.3 * r + 0.59 * g + 0.11 * b;
            if lum < BLACK {
                c.fg[i] = [0, 0, 0, b' '];
                return;
            }
            let k = ((lum - BLACK) / (WHITE - BLACK)).clamp(0.0, 1.0).powf(0.7);
            let ch = RAMP[((k * (RAMP.len() - 1) as f32).round() as usize).min(RAMP.len() - 1)];
            // Small glyphs show little ink, so colours are pushed towards full brightness
            // (keeping the hue) and the character density carries the shading.
            let gain = (0.45 + 0.55 * k) / r.max(g).max(b).max(0.2);
            let [cr, cg, cb] = [r, g, b].map(|v| (v * gain * 255.0).min(255.0) as u8);
            c.fg[i] = [cr, cg, cb, ch];
        };

        if look.wind == 0.0 {
            for y in y0..y1 {
                let py = (y - by) as usize;
                let base_dx = sway_x * f.row_y[py].0 * sway;
                let row = (y as u32 * c.cols) as usize;
                for x in x0..x1 {
                    let rgb = f.sample((x - bx) as f32 - base_dx, py as f32);
                    write_cell(c, row + x as usize, rgb);
                }
            }
        } else {
            // u*3 and v*3 stay inside [0, 3), so each noise field spans a 4x4 lattice at constant
            // z = t*0.25. Precompute z once per frame and y once per row (no hashing or floor per cell).
            let z = t * 0.25;
            let lattice = |ox: i32| -> [[f32; 4]; 4] {
                std::array::from_fn(|iy| std::array::from_fn(|ix| noise([(ox + ix as i32) as f32, iy as f32, z])))
            };
            let (lx, ly) = (lattice(0), lattice(17));
            for y in y0..y1 {
                let py = (y - by) as usize;
                let (lever, iy, uy) = f.row_y[py];
                let iy = iy as usize;
                let base_dx = sway_x * lever * sway;
                let rx: [f32; 4] = std::array::from_fn(|ix| lx[iy][ix] + (lx[iy + 1][ix] - lx[iy][ix]) * uy);
                let ry: [f32; 4] = std::array::from_fn(|ix| ly[iy][ix] + (ly[iy + 1][ix] - ly[iy][ix]) * uy);
                let row = (y as u32 * c.cols) as usize;
                for x in x0..x1 {
                    let px = (x - bx) as usize;
                    let (ix, ux, uxy) = f.col_x[px];
                    let ix = ix as usize;
                    let nx = rx[ix] + (rx[ix + 1] - rx[ix]) * ux;
                    let ny = ry[ix] + (ry[ix + 1] - ry[ix]) * uxy;
                    let dx = base_dx + ripple_x * (nx - 0.5) * 2.0;
                    let dy = ripple_y * (ny - 0.5) * 2.0;
                    let rgb = f.sample(px as f32 - dx, py as f32 - dy);
                    write_cell(c, row + x as usize, rgb);
                }
            }
        }
    }

    /// Box-filter the photo down (or up) to `w` x `h` texels, blacking out pixels under the
    /// darkness threshold and dimming the foliage. Frees the full-resolution pixels afterwards.
    fn fit(&self, w: u32, h: u32) -> Fitted {
        let rgba = match self.rgba.borrow_mut().take() {
            Some(buf) => Some((self.src_w, self.crop_rect, buf)),
            None => match decode_path(&self.path) {
                Ok((sw, sh, buf)) => Some((sw, crop(sw, sh, &buf), buf)),
                Err(e) => {
                    crate::log!("photo: {e}");
                    None
                }
            },
        };
        let dark = self.look.dark / 100.0;
        let mut px = Vec::with_capacity((w * h) as usize);
        if let Some((src_w, (x0, y0, x1, y1), rgba)) = rgba {
            let (cw, ch) = (x1 - x0, y1 - y0);
            for ty in 0..h {
                let (sy0, sy1) = (ty * ch / h, ((ty + 1) * ch / h).max(ty * ch / h + 1).min(ch));
                for tx in 0..w {
                    let (sx0, sx1) = (tx * cw / w, ((tx + 1) * cw / w).max(tx * cw / w + 1).min(cw));
                    let mut sum = [0.0f32; 3];
                    for sy in sy0..sy1 {
                        let row = ((y0 + sy) * src_w) as usize;
                        for sx in sx0..sx1 {
                            let p = (row + (x0 + sx) as usize) * 4;
                            let rgb = [rgba[p], rgba[p + 1], rgba[p + 2]].map(|v| v as f32 / 255.0);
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
        } else {
            px.resize((w * h) as usize, [0.0; 3]);
        }
        let smooth = |t: f32| t * t * (3.0 - 2.0 * t);
        let col_x = (0..w)
            .map(|x| {
                let fx = x as f32 / w as f32 * 3.0;
                let ix = (fx as u8).min(2);
                (ix, smooth(fx - ix as f32), smooth((fx + 17.0) - (ix + 17) as f32))
            })
            .collect();
        let row_y = (0..h)
            .map(|y| {
                let v = y as f32 / h as f32;
                let fy = v * 3.0;
                let iy = (fy as u8).min(2);
                // Stems are rooted at the bottom: the higher up, the further it sways.
                ((1.0 - v).powf(1.5), iy, smooth(fy - iy as f32))
            })
            .collect();
        Fitted { w, h, px, col_x, row_y }
    }
}

impl Fitted {
    /// Bilinear sample at texel coordinates (texel centres at +0.5); black outside.
    fn sample(&self, x: f32, y: f32) -> [f32; 3] {
        let (x, y) = (x - 0.5, y - 0.5);
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let (x0, y0) = (x0 as i32, y0 as i32);
        let (a, b, c, d) = if x0 >= 0 && y0 >= 0 && x0 + 1 < self.w as i32 && y0 + 1 < self.h as i32 {
            let w = self.w as usize;
            let i = y0 as usize * w + x0 as usize;
            (self.px[i], self.px[i + 1], self.px[i + w], self.px[i + w + 1])
        } else {
            let at = |xi: i32, yi: i32| {
                if xi < 0 || yi < 0 || xi >= self.w as i32 || yi >= self.h as i32 { [0.0; 3] } else { self.px[(yi as u32 * self.w + xi as u32) as usize] }
            };
            (at(x0, y0), at(x0 + 1, y0), at(x0, y0 + 1), at(x0 + 1, y0 + 1))
        };
        let (mx, my) = (1.0 - fx, 1.0 - fy);
        std::array::from_fn(|j| (a[j] * mx + b[j] * fx) * my + (c[j] * mx + d[j] * fx) * fy)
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

/// Box around the subject (x0, y0, x1, y1) in an 8-bit RGBA buffer, or the whole image if none is found.
fn crop(w: u32, h: u32, rgba: &[u8]) -> (u32, u32, u32, u32) {
    let (mut cols, mut rows) = (vec![0u32; w as usize], vec![0u32; h as usize]);
    for y in 0..h as usize {
        for x in 0..w as usize {
            if subject(rgba[(y * w as usize + x) * 4] as f32 / 255.0) > 0.5 {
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

fn decode_path(path: &Path) -> Result<(u32, u32, Vec<u8>), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    unsafe { decode(&bytes) }.map_err(|e| format!("{}: {e}", path.display()))
}

/// Decode an image to premultiplied 8-bit RGBA with WIC (one exact-size allocation).
/// Transparent parts (cut-out photos) come out black.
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
        // Premultiplied alpha: colour already scaled by opacity, so ignoring alpha leaves black.
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        conv.CopyPixels(std::ptr::null(), w * 4, &mut rgba)?;
        Ok((w, h, rgba))
    }
}
