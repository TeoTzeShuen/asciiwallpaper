//! Frame-file animations: plain text frames, optionally coloured with ANSI escape codes.
//!
//! Source is either a folder of `.txt` files (one frame each, played in file-name order) or
//! one text file with frames separated by lines reading exactly `---frame---`.

use crate::render::{Cells, Rgb, cell, rgba};
use std::path::Path;

/// Separator line between frames in a single-file animation.
pub const SEPARATOR: &str = "---frame---";

/// Flat row-major frame: glyphs always stored (`width * height`), foreground/background colour
/// arrays allocated only when the frame actually uses them.
struct Frame {
    width: usize,
    height: usize,
    ch: Vec<u8>,
    fg: Vec<Option<Rgb>>,
    bg: Vec<Option<Rgb>>,
}

pub struct Anim {
    frames: Vec<Frame>,
    /// Bounding box of all frames, so every frame is placed at the same spot.
    width: usize,
    height: usize,
}

impl Anim {
    pub fn load(path: &Path) -> Result<Anim, String> {
        let err = |e: std::io::Error| format!("{}: {e}", path.display());
        let frames: Vec<Frame> = if path.is_dir() {
            let mut files: Vec<_> = std::fs::read_dir(path)
                .map_err(err)?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("txt")))
                .collect();
            files.sort();
            files
                .iter()
                .map(|f| std::fs::read(f).map(|b| parse_frame(&String::from_utf8_lossy(&b))))
                .collect::<Result<_, _>>()
                .map_err(err)?
        } else {
            let bytes = std::fs::read(path).map_err(err)?;
            let text = String::from_utf8_lossy(&bytes);
            let mut frames = Vec::new();
            let mut buf = String::new();
            for line in text.lines() {
                if line.trim() == SEPARATOR {
                    frames.push(parse_frame(&buf));
                    buf.clear();
                } else {
                    buf.push_str(line);
                    buf.push('\n');
                }
            }
            frames.push(parse_frame(&buf));
            frames
        };
        if frames.is_empty() {
            return Err(format!("{}: no .txt frames found", path.display()));
        }
        let width = frames.iter().map(|f| f.width).max().unwrap_or(0);
        let height = frames.iter().map(|f| f.height).max().unwrap_or(0);
        Ok(Anim { frames, width, height })
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    /// Draw the frame for time `t` (seconds) at `fps`, centred in the grid.
    pub fn draw(&self, c: &mut Cells, t: f32, fps: u32, fg: Rgb, bg: Rgb) {
        c.fill(b' ', fg, bg);
        let frame = &self.frames[(t * fps as f32) as usize % self.frames.len()];
        let x0 = (c.cols as i32 - self.width as i32) / 2;
        let y0 = (c.rows as i32 - self.height as i32) / 2;
        let dy0 = (-y0).max(0) as usize;
        let dy1 = (c.rows as i32 - y0).clamp(0, frame.height as i32) as usize;
        let dx0 = (-x0).max(0) as usize;
        let dx1 = (c.cols as i32 - x0).clamp(0, frame.width as i32) as usize;
        for dy in dy0..dy1 {
            let src = dy * frame.width;
            let dst = ((y0 + dy as i32) as u32 * c.cols) as usize;
            if frame.fg.is_empty() {
                for dx in dx0..dx1 {
                    let i = dst + (x0 + dx as i32) as usize;
                    c.fg[i] = cell(fg, frame.ch[src + dx]);
                }
            } else {
                for dx in dx0..dx1 {
                    let i = dst + (x0 + dx as i32) as usize;
                    c.fg[i] = cell(frame.fg[src + dx].unwrap_or(fg), frame.ch[src + dx]);
                }
            }
            if !frame.bg.is_empty() {
                for dx in dx0..dx1 {
                    if let Some(b) = frame.bg[src + dx] {
                        let i = dst + (x0 + dx as i32) as usize;
                        let rgba_b = rgba(b);
                        if c.bg[i] != rgba_b {
                            c.bg[i] = rgba_b;
                            c.bg_tag = 0;
                            c.bg_dirty = true;
                        }
                    }
                }
            }
        }
    }
}

/// Parse one frame: printable ASCII is drawn as is, tabs expand to 8 columns, other
/// characters show as `?`. ANSI SGR codes (`ESC[...m`) set colours; other escape
/// sequences (cursor moves, clear screen) are skipped.
fn parse_frame(text: &str) -> Frame {
    let mut raw_ch: Vec<u8> = Vec::new();
    let mut raw_fg: Vec<Option<Rgb>> = Vec::new();
    let mut raw_bg: Vec<Option<Rgb>> = Vec::new();
    let mut row_starts: Vec<usize> = vec![0];
    let (mut fg, mut bg) = (None, None);
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\n' => row_starts.push(raw_ch.len()),
            '\r' => {}
            '\t' => {
                let col = raw_ch.len() - *row_starts.last().unwrap();
                let add = (col / 8 + 1) * 8 - col;
                raw_ch.resize(raw_ch.len() + add, b' ');
                if !raw_fg.is_empty() {
                    raw_fg.resize(raw_ch.len(), None);
                }
                if !raw_bg.is_empty() {
                    raw_bg.resize(raw_ch.len(), None);
                }
            }
            '\x1b' => {
                if chars.peek() != Some(&'[') {
                    chars.next(); // two-character escape like ESC c
                    continue;
                }
                chars.next();
                let mut params = [0u32; 16];
                let mut count = 0usize;
                let mut cur = 0u32;
                let mut bad = false;
                let mut end = '\0';
                for c in chars.by_ref() {
                    if ('\x40'..='\x7e').contains(&c) {
                        end = c;
                        break;
                    }
                    match c {
                        '0'..='9' => cur = cur.saturating_mul(10).saturating_add(c as u32 - '0' as u32),
                        ';' => {
                            if count < params.len() {
                                params[count] = if bad { 0 } else { cur };
                                count += 1;
                            }
                            cur = 0;
                            bad = false;
                        }
                        _ => bad = true,
                    }
                }
                if end == 'm' {
                    if count < params.len() {
                        params[count] = if bad { 0 } else { cur };
                        count += 1;
                    }
                    sgr(&params[..count], &mut fg, &mut bg);
                }
            }
            _ => {
                let b = if (' '..='~').contains(&ch) { ch as u8 } else { b'?' };
                if fg.is_some() && raw_fg.is_empty() {
                    raw_fg.resize(raw_ch.len(), None);
                }
                if bg.is_some() && raw_bg.is_empty() {
                    raw_bg.resize(raw_ch.len(), None);
                }
                raw_ch.push(b);
                if !raw_fg.is_empty() {
                    raw_fg.push(fg);
                }
                if !raw_bg.is_empty() {
                    raw_bg.push(bg);
                }
            }
        }
    }
    row_starts.push(raw_ch.len());
    let mut height = row_starts.len() - 1;
    while height > 0 && row_starts[height] == row_starts[height - 1] {
        height -= 1;
    }
    let width = (0..height).map(|r| row_starts[r + 1] - row_starts[r]).max().unwrap_or(0);
    let n = width * height;
    let mut ch = vec![b' '; n];
    let mut out_fg = if raw_fg.is_empty() { Vec::new() } else { vec![None; n] };
    let mut out_bg = if raw_bg.is_empty() { Vec::new() } else { vec![None; n] };
    for r in 0..height {
        let (s, e) = (row_starts[r], row_starts[r + 1]);
        let dst = r * width;
        ch[dst..dst + (e - s)].copy_from_slice(&raw_ch[s..e]);
        if !out_fg.is_empty() {
            out_fg[dst..dst + (e - s)].copy_from_slice(&raw_fg[s..e]);
        }
        if !out_bg.is_empty() {
            out_bg[dst..dst + (e - s)].copy_from_slice(&raw_bg[s..e]);
        }
    }
    Frame { width, height, ch, fg: out_fg, bg: out_bg }
}

/// Apply one SGR parameter list (the part between `ESC[` and `m`).
fn sgr(p: &[u32], fg: &mut Option<Rgb>, bg: &mut Option<Rgb>) {
    let mut i = 0;
    while i < p.len() {
        match p[i] {
            0 => (*fg, *bg) = (None, None),
            39 => *fg = None,
            49 => *bg = None,
            n @ (30..=37 | 90..=97) => *fg = Some(palette(n % 10 + if n >= 90 { 8 } else { 0 })),
            n @ (40..=47 | 100..=107) => *bg = Some(palette(n % 10 + if n >= 100 { 8 } else { 0 })),
            n @ (38 | 48) => {
                let colour = match p.get(i + 1) {
                    Some(2) if i + 4 < p.len() => {
                        let c = [p[i + 2], p[i + 3], p[i + 4]].map(|v| v.min(255) as u8);
                        i += 4;
                        Some(c)
                    }
                    Some(5) if i + 2 < p.len() => {
                        let c = palette(p[i + 2]);
                        i += 2;
                        Some(c)
                    }
                    _ => None,
                };
                if n == 38 { *fg = colour } else { *bg = colour }
            }
            _ => {}
        }
        i += 1;
    }
}

/// xterm 256-colour palette.
fn palette(n: u32) -> Rgb {
    const BASIC: [Rgb; 16] = [
        [0, 0, 0], [205, 0, 0], [0, 205, 0], [205, 205, 0], [0, 0, 238], [205, 0, 205], [0, 205, 205], [229, 229, 229],
        [127, 127, 127], [255, 0, 0], [0, 255, 0], [255, 255, 0], [92, 92, 255], [255, 0, 255], [0, 255, 255], [255, 255, 255],
    ];
    match n {
        0..=15 => BASIC[n as usize],
        16..=231 => {
            let n = n - 16;
            let level = |v: u32| if v == 0 { 0 } else { (55 + v * 40) as u8 };
            [level(n / 36), level(n / 6 % 6), level(n % 6)]
        }
        232..=255 => [(8 + (n - 232) * 10) as u8; 3],
        _ => [255; 3],
    }
}
