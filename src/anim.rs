//! Frame-file animations: plain text frames, optionally coloured with ANSI escape codes.
//!
//! Source is either a folder of `.txt` files (one frame each, played in file-name order) or
//! one text file with frames separated by lines reading exactly `---frame---`.

use crate::render::{Cells, Rgb, rgba};
use std::path::Path;

/// Separator line between frames in a single-file animation.
pub const SEPARATOR: &str = "---frame---";

/// One cell of a frame. `None` colours fall back to the defaults at draw time.
#[derive(Clone, Copy)]
struct Cell {
    ch: u8,
    fg: Option<Rgb>,
    bg: Option<Rgb>,
}

const BLANK: Cell = Cell { ch: b' ', fg: None, bg: None };

struct Frame {
    width: usize,
    lines: Vec<Vec<Cell>>,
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
        let texts: Vec<String> = if path.is_dir() {
            let mut files: Vec<_> = std::fs::read_dir(path)
                .map_err(err)?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("txt")))
                .collect();
            files.sort();
            files.iter().map(|f| std::fs::read(f).map(|b| String::from_utf8_lossy(&b).into_owned())).collect::<Result<_, _>>().map_err(err)?
        } else {
            let text = String::from_utf8_lossy(&std::fs::read(path).map_err(err)?).into_owned();
            let mut frames = vec![String::new()];
            for line in text.lines() {
                if line.trim() == SEPARATOR {
                    frames.push(String::new());
                } else {
                    let f = frames.last_mut().unwrap();
                    f.push_str(line);
                    f.push('\n');
                }
            }
            frames
        };
        let frames: Vec<Frame> = texts.iter().map(|t| parse_frame(t)).collect();
        if frames.is_empty() {
            return Err(format!("{}: no .txt frames found", path.display()));
        }
        let width = frames.iter().map(|f| f.width).max().unwrap_or(0);
        let height = frames.iter().map(|f| f.lines.len()).max().unwrap_or(0);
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
        for (dy, line) in frame.lines.iter().enumerate() {
            for (dx, cell) in line.iter().enumerate() {
                let (x, y) = (x0 + dx as i32, y0 + dy as i32);
                if x < 0 || y < 0 || x >= c.cols as i32 || y >= c.rows as i32 {
                    continue;
                }
                let i = (y as u32 * c.cols + x as u32) as usize;
                c.ch[i] = cell.ch;
                c.fg[i] = rgba(cell.fg.unwrap_or(fg));
                if let Some(b) = cell.bg {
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

/// Parse one frame: printable ASCII is drawn as is, tabs expand to 8 columns, other
/// characters show as `?`. ANSI SGR codes (`ESC[...m`) set colours; other escape
/// sequences (cursor moves, clear screen) are skipped.
fn parse_frame(text: &str) -> Frame {
    let mut lines = vec![Vec::new()];
    let (mut fg, mut bg) = (None, None);
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        let line = lines.last_mut().unwrap();
        match ch {
            '\n' => lines.push(Vec::new()),
            '\r' => {}
            '\t' => line.resize((line.len() / 8 + 1) * 8, BLANK),
            '\x1b' => {
                if chars.peek() != Some(&'[') {
                    chars.next(); // two-character escape like ESC c
                    continue;
                }
                chars.next();
                let mut params = String::new();
                let mut end = '\0';
                for c in chars.by_ref() {
                    if ('\x40'..='\x7e').contains(&c) {
                        end = c;
                        break;
                    }
                    params.push(c);
                }
                if end == 'm' {
                    sgr(&params, &mut fg, &mut bg);
                }
            }
            ' '..='~' => line.push(Cell { ch: ch as u8, fg, bg }),
            _ => line.push(Cell { ch: b'?', fg, bg }),
        }
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    let width = lines.iter().map(Vec::len).max().unwrap_or(0);
    Frame { width, lines }
}

/// Apply one SGR parameter list (the part between `ESC[` and `m`).
fn sgr(params: &str, fg: &mut Option<Rgb>, bg: &mut Option<Rgb>) {
    let p: Vec<u32> = params.split(';').map(|s| s.parse().unwrap_or(0)).collect();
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
