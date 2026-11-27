//! Settings: defaults, the JSON config file, command-line overrides and the autostart entry.

use crate::render::Rgb;
use serde_json::{Value, json};
use std::path::PathBuf;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::*;
use windows::core::*;

pub const MAX_FPS: u32 = 30;
/// Glyph size range; 1 = the default font size.
pub const MIN_SCALE: f32 = 0.01;
pub const MAX_SCALE: f32 = 1.0;

/// Which part of the desktop to draw on.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Layout {
    /// One canvas across all monitors (e.g. 32:9 over two 16:9 screens).
    Span,
    /// One monitor only (1 = leftmost); the others keep the normal wallpaper.
    Monitor(usize),
    /// The same picture on every monitor.
    Mirror,
}

/// What to draw.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Scene {
    /// Big-digit clock; redraws once a second.
    Clock,
    /// Spinning shaded sphere; redraws at `fps`.
    Sphere,
    /// A photo from the photo folder, swaying; redraws at `fps`.
    Photo,
    /// Frame-file animation from `anim`.
    Anim,
}

/// How the photo scene is placed and moves. Percentages are of the screen (`y` of the height
/// above the taskbar); sway and wind are multiples of the default motion.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct PhotoLook {
    /// Picture height, % of the screen height.
    pub size: f32,
    /// Picture centre, % across and % down.
    pub x: f32,
    pub y: f32,
    /// Photo pixels darker than this (% brightness) become black, so they stay blank.
    pub dark: f32,
    pub sway: f32,
    pub wind: f32,
}

impl Default for PhotoLook {
    fn default() -> Self {
        PhotoLook { size: 56.0, x: 82.0, y: 70.0, dark: 0.0, sway: 1.0, wind: 1.0 }
    }
}

/// Per `PhotoLook` field, in `fields()` order: config key, flag, settings label, min, max.
pub const LOOK_META: [(&str, &str, &str, f32, f32); 6] = [
    ("photo_size", "--photo-size", "size", 5.0, 100.0),
    ("photo_x", "--photo-x", "x", 0.0, 100.0),
    ("photo_y", "--photo-y", "y", 0.0, 100.0),
    ("photo_dark", "--photo-dark", "dark", 0.0, 100.0),
    ("photo_sway", "--photo-sway", "sway", 0.0, 10.0),
    ("photo_wind", "--photo-wind", "wind", 0.0, 10.0),
];

impl PhotoLook {
    pub fn fields(&mut self) -> [&mut f32; 6] {
        [&mut self.size, &mut self.x, &mut self.y, &mut self.dark, &mut self.sway, &mut self.wind]
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Config {
    pub scene: Scene,
    /// Folder of `.txt` frames or a single text file, for `Scene::Anim`.
    pub anim: String,
    /// Folder of photos for `Scene::Photo`; empty = the nearest `refimage` folder above the exe.
    pub photo_dir: String,
    /// File name of the photo in `photo_dir`; empty = the first one.
    pub photo: String,
    pub look: PhotoLook,
    /// Frame rate of animated scenes, 1..=MAX_FPS.
    pub fps: u32,
    pub layout: Layout,
    pub bg: Rgb,
    /// JSON endpoint for the usage overlay; empty = no overlay.
    pub data_url: String,
    /// Glyph size relative to the default, MIN_SCALE..=MAX_SCALE. Smaller glyphs fit more
    /// character cells on screen.
    pub glyph_scale: f32,
    /// Size of the text layer (the usage overlay), same range, independent of `glyph_scale`.
    pub text_scale: f32,
}

impl Default for Config {
    fn default() -> Self {
        Config { scene: Scene::Clock, anim: String::new(), photo_dir: String::new(), photo: String::new(), look: PhotoLook::default(), fps: 15, layout: Layout::Span, bg: [0, 0, 0], data_url: String::new(), glyph_scale: 1.0, text_scale: 1.0 }
    }
}

/// `%APPDATA%\asciiwallpaper\config.json`
pub fn path() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("asciiwallpaper").join("config.json"))
}

impl Config {
    /// The saved config, or defaults if there is none. Unknown or invalid fields are ignored.
    pub fn load() -> Config {
        let mut c = Config::default();
        let Some(p) = path() else { return c };
        let Ok(text) = std::fs::read_to_string(&p) else { return c };
        match serde_json::from_str::<Value>(&text) {
            Ok(v) => {
                if let Some(s) = v["scene"].as_str().and_then(parse_scene) {
                    c.scene = s;
                }
                if let Some(s) = v["anim"].as_str() {
                    c.anim = s.into();
                }
                if let Some(s) = v["photo_dir"].as_str() {
                    c.photo_dir = s.into();
                }
                if let Some(s) = v["photo"].as_str() {
                    c.photo = s.into();
                }
                for (f, (key, _, _, min, max)) in c.look.fields().into_iter().zip(LOOK_META) {
                    if let Some(x) = v[key].as_f64().map(|x| x as f32).filter(|x| (min..=max).contains(x)) {
                        *f = x;
                    }
                }
                if let Some(n) = v["fps"].as_u64().filter(|n| (1..=MAX_FPS as u64).contains(n)) {
                    c.fps = n as u32;
                }
                if let Some(l) = v["layout"].as_str().and_then(parse_layout) {
                    c.layout = l;
                }
                if let Some(bg) = v["bg"].as_str().and_then(parse_hex) {
                    c.bg = bg;
                }
                if let Some(s) = v["data_url"].as_str() {
                    c.data_url = s.into();
                }
                if let Some(x) = v["glyph_scale"].as_f64().map(|x| x as f32).filter(|&x| valid_scale(x)) {
                    c.glyph_scale = x;
                }
                if let Some(x) = v["text_scale"].as_f64().map(|x| x as f32).filter(|&x| valid_scale(x)) {
                    c.text_scale = x;
                }
            }
            Err(e) => crate::log!("{}: {e}", p.display()),
        }
        c
    }

    pub fn save(&self) -> std::result::Result<(), String> {
        let p = path().ok_or("APPDATA is not set")?;
        let err = |e: std::io::Error| format!("{}: {e}", p.display());
        std::fs::create_dir_all(p.parent().unwrap()).map_err(err)?;
        let mut v = json!({
            "scene": scene_name(self.scene),
            "anim": self.anim,
            "photo_dir": self.photo_dir,
            "photo": self.photo,
            "fps": self.fps,
            "layout": layout_name(self.layout),
            "bg": hex(self.bg),
            "data_url": self.data_url,
            // Rounded so the file says 0.1, not 0.100000001490116 (f32 -> f64).
            "glyph_scale": (self.glyph_scale as f64 * 1000.0).round() / 1000.0,
            "text_scale": (self.text_scale as f64 * 1000.0).round() / 1000.0,
        });
        let mut look = self.look;
        for (f, (key, ..)) in look.fields().into_iter().zip(LOOK_META) {
            v[key] = json!((*f as f64 * 1000.0).round() / 1000.0);
        }
        std::fs::write(&p, serde_json::to_string_pretty(&v).unwrap()).map_err(err)
    }

    /// Command-line flags override the config for this run (they are not saved).
    pub fn apply_args(&mut self, args: &[String]) -> std::result::Result<(), String> {
        // Some(value-or-None) when the flag is present.
        let flag = |name: &str| args.iter().position(|a| a == name).map(|i| args.get(i + 1).map(String::as_str));
        if let Some(v) = flag("--scene") {
            self.scene = v.and_then(parse_scene).ok_or("--scene needs one of: clock, sphere, photo, anim")?;
        }
        if let Some(v) = flag("--anim") {
            if self.scene != Scene::Anim && flag("--scene").is_some() {
                return Err("--anim plays an animation; leave out --scene or use --scene anim".into());
            }
            self.anim = v.ok_or("--anim needs a folder of .txt frames or a text file")?.into();
            self.scene = Scene::Anim;
        }
        if let Some(v) = flag("--photo") {
            if self.scene != Scene::Photo && flag("--scene").is_some() {
                return Err("--photo shows a photo; leave out --scene or use --scene photo".into());
            }
            let v = v.ok_or("--photo needs a photo file, or the name of one in the photo folder")?;
            // A path to an image picks its folder too; a bare name is looked up in the photo folder.
            let p = std::path::Path::new(v);
            match (p.parent().filter(|d| !d.as_os_str().is_empty()), p.file_name()) {
                (Some(dir), Some(name)) => {
                    self.photo_dir = dir.to_string_lossy().into();
                    self.photo = name.to_string_lossy().into();
                }
                _ => self.photo = v.into(),
            }
            self.scene = Scene::Photo;
        }
        for (f, (_, name, _, min, max)) in self.look.fields().into_iter().zip(LOOK_META) {
            if let Some(v) = flag(name) {
                *f = v.and_then(|x| x.parse().ok()).filter(|x| (min..=max).contains(x)).ok_or(format!("{name} needs a number from {min} to {max}"))?;
            }
        }
        if let Some(v) = flag("--fps") {
            self.fps = v.and_then(|n| n.parse().ok()).filter(|n| (1..=MAX_FPS).contains(n)).ok_or(format!("--fps needs a number from 1 to {MAX_FPS}"))?;
        }
        if flag("--span").is_some() {
            self.layout = Layout::Span;
        }
        if flag("--mirror").is_some() {
            self.layout = Layout::Mirror;
        }
        if let Some(v) = flag("--monitor") {
            let n = v.and_then(|n| n.parse().ok()).filter(|&n| n >= 1).ok_or("--monitor needs a number: 1 = leftmost monitor")?;
            self.layout = Layout::Monitor(n);
        }
        if let Some(v) = flag("--bg") {
            self.bg = v.and_then(parse_hex).ok_or("--bg needs a hex colour like 102030")?;
        }
        if let Some(v) = flag("--scale") {
            self.glyph_scale = v.and_then(|x| x.parse().ok()).filter(|&x| valid_scale(x)).ok_or(format!("--scale needs a number from {MIN_SCALE} to {MAX_SCALE}"))?;
        }
        if let Some(v) = flag("--text-scale") {
            self.text_scale = v.and_then(|x| x.parse().ok()).filter(|&x| valid_scale(x)).ok_or(format!("--text-scale needs a number from {MIN_SCALE} to {MAX_SCALE}"))?;
        }
        if let Some(v) = flag("--data") {
            self.data_url = v.filter(|u| valid_url(u)).ok_or("--data needs an http:// or https:// URL")?.into();
        }
        Ok(())
    }
}

pub fn valid_scale(x: f32) -> bool {
    (MIN_SCALE..=MAX_SCALE).contains(&x)
}

pub fn valid_url(u: &str) -> bool {
    u.starts_with("http://") || u.starts_with("https://")
}

fn parse_scene(s: &str) -> Option<Scene> {
    match s {
        "clock" => Some(Scene::Clock),
        "sphere" => Some(Scene::Sphere),
        "photo" => Some(Scene::Photo),
        "anim" => Some(Scene::Anim),
        _ => None,
    }
}

fn scene_name(s: Scene) -> &'static str {
    match s {
        Scene::Clock => "clock",
        Scene::Sphere => "sphere",
        Scene::Photo => "photo",
        Scene::Anim => "anim",
    }
}

/// `span`, `mirror` or `monitor:N`.
fn parse_layout(s: &str) -> Option<Layout> {
    match s {
        "span" => Some(Layout::Span),
        "mirror" => Some(Layout::Mirror),
        _ => s.strip_prefix("monitor:")?.parse().ok().filter(|&n| n >= 1).map(Layout::Monitor),
    }
}

fn layout_name(l: Layout) -> String {
    match l {
        Layout::Span => "span".into(),
        Layout::Mirror => "mirror".into(),
        Layout::Monitor(n) => format!("monitor:{n}"),
    }
}

/// `RRGGBB`, with or without a leading `#`.
pub fn parse_hex(s: &str) -> Option<Rgb> {
    let hex = s.trim().trim_start_matches('#');
    let v = u32::from_str_radix(hex, 16).ok().filter(|_| hex.len() == 6)?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

pub fn hex([r, g, b]: Rgb) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE: PCWSTR = w!("asciiwallpaper");

/// Whether the per-user Run entry exists.
pub fn autostart() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE, RRF_RT_REG_SZ, None, None, None) == ERROR_SUCCESS }
}

/// Add or remove the per-user Run entry pointing at this executable (started without flags,
/// so it uses the saved config).
pub fn set_autostart(on: bool) -> std::result::Result<(), String> {
    unsafe {
        let r = if on {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let cmd: Vec<u16> = format!("\"{}\"", exe.display()).encode_utf16().chain([0]).collect();
            RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE, REG_SZ.0, Some(cmd.as_ptr() as _), (cmd.len() * 2) as u32)
        } else {
            match RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE) {
                ERROR_FILE_NOT_FOUND => ERROR_SUCCESS,
                r => r,
            }
        };
        if r == ERROR_SUCCESS { Ok(()) } else { Err(format!("Start with Windows: {}", Error::from(r.to_hresult()).message())) }
    }
}
