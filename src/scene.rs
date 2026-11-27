//! What gets drawn into a view's character grid each frame.

use crate::render::{Cells, Rgb, rgba};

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

/// A lit, textured sphere spinning on a tilted axis, with a soft glow behind it.
/// `cell` is the cell size in pixels (to keep the sphere round), `t` is seconds.
pub fn sphere(c: &mut Cells, cell: (u32, u32), t: f32, bg: Rgb) {
    let (cw, ch) = (cell.0 as f32, cell.1 as f32);
    let (cx, cy) = (c.cols as f32 * cw / 2.0, c.rows as f32 * ch / 2.0);
    let r = RADIUS * c.rows as f32 * ch;
    let light = normalize(LIGHT);
    let (sa, ca) = (t * SPIN).sin_cos();
    let (st, ct) = TILT.sin_cos();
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
        c.bg_tag = tag;
        c.bg_dirty = true;
    }

    // Only the cells around the sphere can hold anything; the rest are blank.
    c.ch.fill(b' ');
    let x0 = ((cx - r) / cw).floor().max(0.0) as u32;
    let x1 = (((cx + r) / cw).ceil() as u32).min(c.cols);
    let y0 = ((cy - r) / ch).floor().max(0.0) as u32;
    let y1 = (((cy + r) / ch).ceil() as u32).min(c.rows);
    for y in y0..y1 {
        for x in x0..x1 {
            let i = (y * c.cols + x) as usize;
            let (px, py) = centre(x, y);

            // Surface normal in view space (x right, y up, z towards the viewer).
            let (nx, ny) = (px / r, -py / r);
            let rr = nx * nx + ny * ny;
            if rr > 1.0 {
                continue;
            }
            let nz = (1.0 - rr).sqrt();
            let lit = (nx * light[0] + ny * light[1] + nz * light[2]).max(0.0);

            // Into the sphere's own frame: undo the axis tilt, then the spin.
            let (bx, by) = (nx * ct - ny * st, nx * st + ny * ct);
            let (bx, bz) = (bx * ca - nz * sa, bx * sa + nz * ca);
            let surface = ((fbm([bx * 2.2, by * 2.2, bz * 2.2]) - 0.5) * 2.4 + 0.5).clamp(0.0, 1.0);

            let b = lit * (0.45 + 0.55 * surface);
            let k = ((b * (RAMP.len() - 1) as f32).round() as usize).min(RAMP.len() - 1);
            c.ch[i] = RAMP[k];
            let grey = (80.0 + 150.0 * b) as u8;
            c.fg[i] = rgba([grey; 3]);
        }
    }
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
