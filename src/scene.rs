//! What gets drawn into a view's character grid each frame.

use crate::render::{Cells, Rgb, rgba};
use std::cell::RefCell;
use std::f32::consts::{FRAC_PI_2, PI, TAU};
use std::sync::OnceLock;

/// 5-row "big digit" font: 0-9 are 5 columns wide, ':' is 3.
const DIGITS: [[&str; 5]; 11] = [
    [" ### ", "#   #", "#   #", "#   #", " ### "],
    ["  #  ", " ##  ", "  #  ", "  #  ", " ### "],
    [" ### ", "#   #", "  ## ", " #   ", "#####"],
    ["#### ", "    #", " ### ", "    #", "#### "],
    ["#   #", "#   #", "#####", "    #", "    #"],
    ["#####", "#    ", "#### ", "    #", "#### "],
    [" ### ", "#    ", "#### ", "#   #", " ### "],
    ["#####", "    #", "   # ", "  #  ", "  #  "],
    [" ### ", "#   #", " ### ", "#   #", " ### "],
    [" ### ", "#   #", " ####", "    #", " ### "],
    ["   ", " # ", "   ", " # ", "   "],
];
const CLOCK_COLS: i32 = 6 * 5 + 2 * 3 + 7; // glyphs plus one blank column between them
const CLOCK_ROWS: i32 = 5;

/// Big-digit HH:MM:SS centred in the grid.
pub fn clock(c: &mut Cells, (h, m, s): (u16, u16, u16), fg: Rgb, bg: Rgb) {
    c.fill(b' ', fg, bg);
    let (x0, y0) = (((c.cols as i32 - CLOCK_COLS) / 2).max(0), ((c.rows as i32 - CLOCK_ROWS) / 2).max(0));
    let mut x = x0;
    for g in [h / 10, h % 10, 10, m / 10, m % 10, 10, s / 10, s % 10] {
        let pattern = &DIGITS[g as usize];
        for (dy, row) in pattern.iter().enumerate() {
            for (dx, ch) in row.bytes().enumerate() {
                if ch != b' ' {
                    c.put(x + dx as i32, y0 + dy as i32, ch, fg);
                }
            }
        }
        x += pattern[0].len() as i32 + 1;
    }
}

/// Characters from dark to bright.
const RAMP: &[u8] = b" .:!/r(l1Z4H9W8$@";
/// Sphere radius as a fraction of the view height.
const RADIUS: f32 = 0.17;
/// Direction the light comes from (upper right, in front).
const LIGHT: [f32; 3] = [0.55, 0.45, 0.70];
/// Spin speed (radians per second) and how far the spin axis leans to the right (radians).
const SPIN: f32 = 0.35;
const TILT: f32 = 0.35;
/// Glow behind the sphere: reach in sphere radii, and peak brightness added to the background.
const GLOW_REACH: f32 = 2.2;
const GLOW_PEAK: f32 = 22.0;

/// Resolution of the precomputed (latitude x longitude) sphere surface table (129 KB, L2-resident).
const LAT_N: usize = 256;
const LON_N: usize = 512;
const LON_STRIDE: usize = LON_N + 1;

/// Precomputed `surface` in `0..=255` over `LAT_N+1` latitude samples (`-pi/2..=+pi/2`) by
/// `LON_N+1` longitude samples (`0..=2*pi`, last column repeats column 0 for branchless lerp).
/// Built once; since the tilt is fixed, spinning only shifts longitude.
fn sphere_surface() -> &'static [u8] {
    static TABLE: OnceLock<Vec<u8>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t = Vec::with_capacity((LAT_N + 1) * LON_STRIDE);
        for iy in 0..=LAT_N {
            let lat = (iy as f32 / LAT_N as f32 - 0.5) * PI;
            let (by, cos_lat) = lat.sin_cos();
            let row_start = t.len();
            for ix in 0..LON_N {
                let lon = ix as f32 / LON_N as f32 * TAU;
                let (sl, cl) = lon.sin_cos();
                let (bx, bz) = (cos_lat * sl, cos_lat * cl);
                let surface = ((fbm([bx * 2.2, by * 2.2, bz * 2.2]) - 0.5) * 2.4 + 0.5).clamp(0.0, 1.0);
                t.push((surface * 255.0).round() as u8);
            }
            let first = t[row_start];
            t.push(first);
        }
        t
    })
}

/// Cached per-cell geometry for a `(cols, rows, cell)` sphere grid (12 bytes per cell).
struct SphereCell {
    idx: u32,
    lit: f32,
    /// Latitude in fixed-point `0..(LAT_N << 8)` (top 8 bits = row, bottom 8 bits = fraction).
    lat: u16,
    /// Base longitude in fixed-point `0..65536` (top 9 bits = column, bottom 7 bits = fraction).
    lon: u16,
}

struct SphereGrid {
    key: (u32, u32, (u32, u32)),
    cells: Vec<SphereCell>,
}

thread_local! {
    static SPHERE_GRIDS: RefCell<Vec<SphereGrid>> = const { RefCell::new(Vec::new()) };
}

fn build_sphere_grid(cols: u32, rows: u32, cell: (u32, u32)) -> SphereGrid {
    let (cw, ch) = (cell.0 as f32, cell.1 as f32);
    let (cx, cy) = (cols as f32 * cw / 2.0, rows as f32 * ch / 2.0);
    let r = RADIUS * rows as f32 * ch;
    let light = normalize(LIGHT);
    let (st, ct) = TILT.sin_cos();
    let x0 = ((cx - r) / cw).floor().max(0.0) as u32;
    let x1 = (((cx + r) / cw).ceil() as u32).min(cols);
    let y0 = ((cy - r) / ch).floor().max(0.0) as u32;
    let y1 = (((cy + r) / ch).ceil() as u32).min(rows);
    let mut cells = Vec::new();
    for y in y0..y1 {
        let py = (y as f32 + 0.5) * ch - cy;
        let ny = -py / r;
        let ny2 = ny * ny;
        for x in x0..x1 {
            let px = (x as f32 + 0.5) * cw - cx;
            let nx = px / r;
            let rr = nx * nx + ny2;
            if rr > 1.0 {
                continue;
            }
            let nz = (1.0 - rr).sqrt();
            let lit = (nx * light[0] + ny * light[1] + nz * light[2]).max(0.0);
            if lit == 0.0 {
                continue; // always maps to RAMP[0] = ' ', already blank
            }
            // Undo the axis tilt into the sphere's own frame; spin only shifts longitude.
            let (bx0, by) = (nx * ct - ny * st, nx * st + ny * ct);
            let lat = ((by.clamp(-1.0, 1.0).asin() + FRAC_PI_2) / PI * ((LAT_N << 8) as f32 - 1.0)).clamp(0.0, ((LAT_N << 8) - 1) as f32) as u16;
            let lon = (bx0.atan2(nz).rem_euclid(TAU) / TAU * 65536.0).round() as u32 as u16;
            cells.push(SphereCell { idx: y * cols + x, lit, lat, lon });
        }
    }
    SphereGrid { key: (cols, rows, cell), cells }
}

/// A lit, textured sphere spinning on a tilted axis, with a soft glow behind it.
/// `cell` is the cell size in pixels (to keep the sphere round), `t` is seconds.
pub fn sphere(c: &mut Cells, cell: (u32, u32), t: f32, bg: Rgb) {
    let (cw, ch) = (cell.0 as f32, cell.1 as f32);
    let (cx, cy) = (c.cols as f32 * cw / 2.0, c.rows as f32 * ch / 2.0);
    let r = RADIUS * c.rows as f32 * ch;
    let centre = |x: u32, y: u32| ((x as f32 + 0.5) * cw - cx, (y as f32 + 0.5) * ch - cy);

    // The glow never changes, so it is only computed when the background colour (or the
    // grid) is new. exp(-(x^2 + y^2)) = exp(-x^2) * exp(-y^2): one exp per row and column.
    let tag = 1 << 32 | u64::from(bg[0]) << 16 | u64::from(bg[1]) << 8 | u64::from(bg[2]);
    if c.bg_tag != tag {
        let reach = GLOW_REACH * r;
        let gx: Vec<f32> = (0..c.cols).map(|x| (-(centre(x, 0).0 / reach).powi(2)).exp()).collect();
        let gy: Vec<f32> = (0..c.rows).map(|y| (-(centre(0, y).1 / reach).powi(2)).exp()).collect();
        for (y, row) in c.bg.chunks_mut(c.cols as usize).enumerate() {
            for (x, cell) in row.iter_mut().enumerate() {
                let glow = GLOW_PEAK * gx[x] * gy[y];
                *cell = rgba(bg.map(|v| (v as f32 + glow).min(255.0) as u8));
            }
        }
        c.ch.fill(b' ');
        c.bg_tag = tag;
        c.bg_dirty = true;
    }

    let table = sphere_surface();
    let spin_u16 = ((t * SPIN).rem_euclid(TAU) / TAU * 65536.0).round() as u32 as u16;
    let key = (c.cols, c.rows, cell);

    SPHERE_GRIDS.with(|cache| {
        let mut cache = cache.borrow_mut();
        let pos = match cache.iter().position(|g| g.key == key) {
            Some(i) => i,
            None => {
                if cache.len() >= 4 {
                    cache.remove(0);
                }
                cache.push(build_sphere_grid(c.cols, c.rows, cell));
                cache.len() - 1
            }
        };
        const SCALE: f32 = 0.55 / 255.0;
        const RAMP_MAX: f32 = (RAMP.len() - 1) as f32;
        for sc in &cache[pos].cells {
            let iy = (sc.lat >> 8) as usize;
            let fy = (sc.lat & 255) as f32 * (1.0 / 256.0);
            let a = sc.lon.wrapping_sub(spin_u16);
            let ix = (a >> 7) as usize;
            let fx = (a & 127) as f32 * (1.0 / 128.0);
            let p0 = iy * LON_STRIDE + ix;
            let p1 = p0 + LON_STRIDE;
            let r0 = table[p0] as f32 + (table[p0 + 1] as f32 - table[p0] as f32) * fx;
            let r1 = table[p1] as f32 + (table[p1 + 1] as f32 - table[p1] as f32) * fx;
            let s = r0 + (r1 - r0) * fy;
            let b = sc.lit * (0.45 + SCALE * s);
            let k = ((b * RAMP_MAX).round() as usize).min(RAMP.len() - 1);
            let i = sc.idx as usize;
            c.ch[i] = RAMP[k];
            let grey = (80.0 + 150.0 * b) as u8;
            c.fg[i] = rgba([grey; 3]);
        }
    });
}

fn normalize([x, y, z]: [f32; 3]) -> [f32; 3] {
    let l = (x * x + y * y + z * z).sqrt();
    [x / l, y / l, z / l]
}

/// Hash of an integer lattice point to 0..1.
fn hash(x: i32, y: i32, z: i32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x8da6_b343) ^ (y as u32).wrapping_mul(0xd816_3841) ^ (z as u32).wrapping_mul(0xcb1a_b31f);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2c1b_3c6d);
    h ^= h >> 12;
    h as f32 / u32::MAX as f32
}

/// Smooth 3D value noise, 0..1.
pub fn noise(p: [f32; 3]) -> f32 {
    let f = p.map(f32::floor);
    let [ix, iy, iz] = f.map(|v| v as i32);
    let [ux, uy, uz] = [0, 1, 2].map(|k| {
        let t = p[k] - f[k];
        t * t * (3.0 - 2.0 * t)
    });
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let h = |dx, dy, dz| hash(ix + dx, iy + dy, iz + dz);
    lerp(
        lerp(lerp(h(0, 0, 0), h(1, 0, 0), ux), lerp(h(0, 1, 0), h(1, 1, 0), ux), uy),
        lerp(lerp(h(0, 0, 1), h(1, 0, 1), ux), lerp(h(0, 1, 1), h(1, 1, 1), ux), uy),
        uz,
    )
}

/// Three octaves of noise, 0..1.
fn fbm(p: [f32; 3]) -> f32 {
    (4.0 * noise(p) + 2.0 * noise(p.map(|v| v * 2.0)) + noise(p.map(|v| v * 4.0))) / 7.0
}

/// Width of the weekly-usage bar in characters.
const BAR: usize = 20;
const DIM: Rgb = [110, 110, 110];
const TEXT: Rgb = [190, 190, 190];
const UNDER_PACE: Rgb = [90, 200, 120];
const OVER_PACE: Rgb = [230, 160, 60];
const ERROR: Rgb = [210, 90, 90];

/// Usage overlay in the bottom-left corner: one line per account, last line on row
/// `bottom - 1`, starting at column `left`.
///
/// `name  [########|-----------]  42%  pace  45%  5h   3%  reset 2d 4h`
/// `#` is used, `|` marks the pace; the bar is green while at or under pace, amber over it.
pub fn usage(c: &mut Cells, feed: &crate::data::Feed, left: i32, bottom: i32) {
    let mut lines: Vec<Vec<(String, Rgb)>> = Vec::new();
    if let Some(e) = &feed.error {
        let note = if feed.usage.is_empty() { format!("usage: {e}") } else { format!("usage (stale): {e}") };
        lines.push(vec![(note, ERROR)]);
    }
    let name_w = feed.usage.iter().map(|u| u.name.len()).max().unwrap_or(0);
    for u in &feed.usage {
        let used = ((u.weekly / 100.0 * BAR as f64).round() as usize).min(BAR);
        let pace = ((u.pace / 100.0 * BAR as f64).round() as usize).min(BAR - 1);
        let bar_colour = if u.weekly > u.pace { OVER_PACE } else { UNDER_PACE };
        let mut line = vec![(format!("{:<name_w$}  [", u.name), DIM)];
        for i in 0..BAR {
            let (ch, col) = match i {
                _ if i == pace => ("|", TEXT),
                _ if i < used => ("#", bar_colour),
                _ => ("-", DIM),
            };
            line.push((ch.into(), col));
        }
        line.push(("]".into(), DIM));
        line.push((format!(" {:>3.0}%", u.weekly), TEXT));
        line.push(("  pace".into(), DIM));
        line.push((format!(" {:>3.0}%", u.pace), TEXT));
        line.push(("  5h".into(), DIM));
        line.push((format!(" {:>3.0}%", u.five_hour), TEXT));
        line.push(("  reset ".into(), DIM));
        line.push((hours(u.reset_h), TEXT));
        lines.push(line);
    }

    let top = bottom - lines.len() as i32;
    for (row, line) in lines.iter().enumerate() {
        let mut x = left;
        for (text, col) in line {
            for b in text.bytes() {
                c.put(x, top + row as i32, b, *col);
                x += 1;
            }
        }
    }
}

/// `2.2` -> `2.2h`, `158.3` -> `6d 14h`.
fn hours(h: f64) -> String {
    if h < 24.0 { format!("{h:.1}h") } else { format!("{}d {}h", (h / 24.0) as u32, (h % 24.0) as u32) }
}
