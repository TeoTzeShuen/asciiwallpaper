//! asciiwallpaper: ASCII scenes rendered with Direct3D 11 behind the desktop icons.
//!
//! Settings come from `%APPDATA%\asciiwallpaper\config.json` (edited through the tray icon's
//! settings window), with command-line flags overriding them for one run.
//! Run `asciiwallpaper --quit` (or use Quit in the settings window) to stop it.

// Release builds have no console window; debug builds keep one for logging.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod anim;
mod config;
mod data;
mod photo;
mod render;
mod scene;
mod ui;

use config::{Config, Layout, Scene};
use render::Rgb;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Console::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const FONT_PX: i32 = 24; // glyph height at 96 DPI and glyph scale 1, scaled by the system DPI
const FG: Rgb = [64, 217, 89]; // clock text
const ANIM_FG: Rgb = [200, 200, 200]; // animation text without its own colour
const PAUSE_POLL_MS: u64 = 2000;
/// How often the usage URL is fetched.
const DATA_INTERVAL: Duration = Duration::from_secs(60);
/// Overlay padding from the bottom-left corner of the usable area, in cells.
const PAD_COLS: i32 = 2;
const PAD_ROWS: i32 = 1;
const QUIT_EVENT: PCWSTR = w!("Local\\AsciiWallpaperQuit");
const CLASS: PCWSTR = w!("AsciiWallpaper");

#[macro_export]
macro_rules! log {
    ($($t:tt)*) => { eprintln!($($t)*) };
}

static QUIT: AtomicIsize = AtomicIsize::new(0);
/// `--preview`: draw in a topmost window instead of behind the desktop icons.
static PREVIEW: AtomicBool = AtomicBool::new(false);
/// Set while we destroy our own windows, so WM_DESTROY doesn't end the program.
static OWN_DESTROY: AtomicBool = AtomicBool::new(false);

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    unsafe {
        if args.iter().any(|a| a == "--quit") {
            match OpenEventW(EVENT_MODIFY_STATE, false, QUIT_EVENT) {
                Ok(e) => {
                    let _ = SetEvent(e);
                }
                Err(_) => log!("not running"),
            }
            return;
        }
        PREVIEW.store(args.iter().any(|a| a == "--preview"), Ordering::Relaxed);
        if args.iter().any(|a| a == "--console") {
            let _ = AllocConsole();
        }
        let mut cfg = Config::load();
        if let Err(e) = cfg.apply_args(&args) {
            log!("{e}");
            return;
        }

        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let quit = CreateEventW(None, true, false, QUIT_EVENT).expect("CreateEvent");
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // Launching it again opens the running instance's settings.
            match FindWindowW(ui::TRAY_CLASS, None) {
                Ok(tray) => {
                    // Let the running instance bring its window to the front.
                    let _ = AllowSetForegroundWindow(ASFW_ANY);
                    let _ = PostMessageW(Some(tray), ui::WM_OPEN_SETTINGS, WPARAM(0), LPARAM(0));
                    log!("already running; opened its settings");
                }
                Err(_) => log!("already running"),
            }
            return;
        }
        QUIT.store(quit.0 as isize, Ordering::Relaxed);
        let _ = SetConsoleCtrlHandler(Some(ctrl_handler), true);

        if let Err(e) = run(quit, cfg) {
            log!("error: {e}");
        }
        ui::shutdown();
        if !PREVIEW.load(Ordering::Relaxed) {
            restore_wallpaper();
        }
    }
}

unsafe extern "system" fn ctrl_handler(kind: u32) -> BOOL {
    unsafe {
        let _ = SetEvent(HANDLE(QUIT.load(Ordering::Relaxed) as _));
        if kind == CTRL_CLOSE_EVENT {
            // Returning lets Windows kill us; block so main can clean up and exit first.
            Sleep(5000);
        }
    }
    TRUE
}

/// One embedded child window with its own swapchain and character grid.
struct Screen {
    hwnd: HWND,
    view: render::View,
    cells: render::Cells,
    /// Text layer (the usage overlay), in its own cell size.
    text: render::Cells,
    /// Last `Feed::generation` drawn into `text` (`None` = needs rebuild when a feed is active).
    text_gen: Option<u64>,
    /// Whether `text` must be uploaded on the next draw (true initially to clear the GPU texture).
    text_dirty: bool,
    /// Text-layer rows above the taskbar (or the window bottom): the overlay sits above this.
    usable_rows: i32,
}

#[derive(Clone, Copy, PartialEq)]
enum Cadence {
    /// Redraw at `fps` (sphere, swaying photo, multi-frame animation).
    Animated,
    /// Redraw once a second (clock).
    Second,
    /// Draw once and only redraw when something changes (still photo, single-frame animation).
    Still,
}

#[derive(Clone, Copy, PartialEq)]
enum TimerTarget {
    None,
    Hi(Instant),
    /// Normal waitable timer for the 2 s pause poll.
    Poll(Instant),
    /// Normal waitable timer for the clock's next wall-clock second after `last_sec`.
    Second(u16),
}

/// The running config plus what it needs loaded: animation frames and the usage feed.
struct Live {
    cfg: Config,
    anim: Option<anim::Anim>,
    photo: Option<photo::Photo>,
    feed: Option<Arc<Mutex<data::Feed>>>,
}

impl Live {
    /// Load what `cfg` needs. The usage feed is reused when the URL is unchanged.
    fn new(cfg: Config, prev: Option<&Live>, pause: &Arc<data::Pause>) -> std::result::Result<Live, String> {
        let anim = match cfg.scene {
            Scene::Anim => {
                let a = anim::Anim::load(std::path::Path::new(&cfg.anim))?;
                log!("anim: {} frame(s) from {}", a.len(), cfg.anim);
                Some(a)
            }
            _ => None,
        };
        let photo = match cfg.scene {
            Scene::Photo => Some(photo::Photo::load(&photo::folder(&cfg.photo_dir), &cfg.photo, cfg.look)?),
            _ => None,
        };
        let feed = match prev {
            _ if cfg.data_url.is_empty() => None,
            Some(p) if p.cfg.data_url == cfg.data_url => p.feed.clone(),
            _ => Some(data::spawn(cfg.data_url.clone(), DATA_INTERVAL, pause.clone())),
        };
        Ok(Live { cfg, anim, photo, feed })
    }

    fn cadence(&self) -> Cadence {
        match self.cfg.scene {
            Scene::Clock => Cadence::Second,
            Scene::Sphere => Cadence::Animated,
            Scene::Photo => {
                if self.cfg.look.sway == 0.0 && self.cfg.look.wind == 0.0 { Cadence::Still } else { Cadence::Animated }
            }
            Scene::Anim => {
                if self.anim.as_ref().is_some_and(|a| a.len() > 1) { Cadence::Animated } else { Cadence::Still }
            }
        }
    }
}

unsafe fn run(quit: HANDLE, cfg: Config) -> Result<()> {
    unsafe {
        // In preview, positions are plain screen coordinates (the desktop window's client area).
        let (parent, insert_after) =
            if PREVIEW.load(Ordering::Relaxed) { (GetDesktopWindow(), None) } else { find_desktop_parent()? };
        let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinst, lpszClassName: CLASS, ..Default::default() });

        // A config that can't load (say, an animation that was moved) falls back to the clock,
        // and the settings window opens to say why.
        let feed_pause = data::Pause::new();
        let (mut live, startup_error) = match Live::new(cfg.clone(), None, &feed_pause) {
            Ok(l) => (l, None),
            Err(e) => {
                log!("{e}");
                (Live::new(Config { scene: Scene::Clock, ..cfg }, None, &feed_pause).unwrap(), Some(e))
            }
        };
        ui::init(hinst, live.cfg.clone())?;
        if let Some(e) = startup_error {
            ui::open_settings();
            ui::set_status(&format!("Could not start: {e}"));
        }

        let mut gpu = render::Gpu::new(font_px(), live.cfg.glyph_scale, live.cfg.text_scale)?;
        log!("glyph scale {}: cell {:?}; text scale {}: cell {:?}", live.cfg.glyph_scale, gpu.cell, live.cfg.text_scale, gpu.text_cell);
        let mut rects = Vec::new();
        let mut screens = Vec::new();

        // High-resolution timer for animated frame pacing; normal waitable timer (with tolerable
        // delay for timer coalescing) for the 2 s pause poll and once-a-second clock.
        let hi_timer = CreateWaitableTimerExW(None, PCWSTR::null(), CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0)
            .or_else(|_| CreateWaitableTimerExW(None, PCWSTR::null(), 0, TIMER_ALL_ACCESS.0))?;
        let coarse_timer = CreateWaitableTimerExW(None, PCWSTR::null(), 0, TIMER_ALL_ACCESS.0)?;
        let start = Instant::now();
        let mut next_frame = start;

        let mut trim_ws = true;
        let mut last_sec = u16::MAX;
        let mut paused = false;
        let mut dormant = ui::dormant();
        feed_pause.set(dormant);
        let mut next_poll = start;
        let mut check_layout = true;
        let mut dirty = true;
        let mut drawn_feed_gen = None;
        let mut armed = TimerTarget::None;
        let result = 'main: loop {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    break 'main Ok(());
                }
                if !ui::dialog_message(&msg) {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }

            for req in ui::take_requests() {
                match req {
                    ui::Request::Quit => break 'main Ok(()),
                    ui::Request::Apply(cfg, autostart) => {
                        let before = live.cfg.clone();
                        ui::set_status(&apply(&mut live, cfg, autostart, &feed_pause));
                        if live.cfg != before {
                            ui::set_current(live.cfg.clone());
                            if (live.cfg.glyph_scale, live.cfg.text_scale) != (before.glyph_scale, before.text_scale) {
                                // New sizes: rebuild GPU state with the updated cell-size constant buffer.
                                destroy_screens(&mut screens);
                                match render::Gpu::new(font_px(), live.cfg.glyph_scale, live.cfg.text_scale) {
                                    Ok(g) => gpu = g,
                                    Err(e) => break 'main Err(e),
                                }
                                log!("glyph scale {}: cell {:?}; text scale {}: cell {:?}", live.cfg.glyph_scale, gpu.cell, live.cfg.text_scale, gpu.text_cell);
                            }
                            // Rebuild the windows (the layout may have changed) and redraw now.
                            destroy_screens(&mut screens);
                            rects.clear();
                            check_layout = true;
                            dirty = true;
                            trim_ws = true;
                            last_sec = u16::MAX;
                            next_frame = Instant::now();
                        }
                    }
                }
            }
            if ui::take_settings_closed() {
                let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
            }
            if ui::take_display_changed() {
                check_layout = true;
            }

            let now = Instant::now();
            let now_dormant = ui::dormant();
            if now_dormant != dormant {
                log!("{}", if now_dormant { "dormant (display off or locked)" } else { "active" });
                dormant = now_dormant;
                if !dormant {
                    check_layout = true;
                    paused = should_pause();
                    next_poll = now + Duration::from_millis(PAUSE_POLL_MS);
                    if !paused {
                        dirty = true;
                        last_sec = u16::MAX;
                        next_frame = now;
                    }
                }
                feed_pause.set(dormant || paused);
            }

            if !dormant && now >= next_poll {
                next_poll = now + Duration::from_millis(PAUSE_POLL_MS);
                check_layout = true; // fallback in case a display or work-area change was missed
                let p = should_pause();
                if p != paused {
                    log!("{}", if p { "paused" } else { "resumed" });
                    paused = p;
                    feed_pause.set(paused);
                    if !paused {
                        dirty = true; // redraw immediately on resume
                        last_sec = u16::MAX;
                        next_frame = now;
                    }
                }
            }

            let inactive = dormant || paused;
            if !inactive && check_layout {
                check_layout = false;
                match sync_layout(&gpu, parent, insert_after, hinst, live.cfg.layout, &mut rects, &mut screens) {
                    Ok(true) => {
                        dirty = true;
                        next_frame = now;
                    }
                    Ok(false) => {}
                    Err(e) => break 'main Err(e),
                }
            }

            let feed_gen = live.feed.as_ref().map(|f| f.lock().unwrap().generation);
            if feed_gen != drawn_feed_gen {
                dirty = true;
            }

            let t = GetLocalTime();
            let cadence = live.cadence();
            let due = match cadence {
                Cadence::Animated => now >= next_frame,
                Cadence::Second => t.wSecond != last_sec || dirty,
                Cadence::Still => dirty,
            };
            if !inactive && due {
                let secs = (now - start).as_secs_f32();
                let mirror = live.cfg.layout == Layout::Mirror;
                for i in 0..screens.len() {
                    // In mirror layout, screens matching an earlier screen's size and usable rows
                    // copy its back buffer instead of re-running the scene and pixel shader.
                    let copy_of = mirror.then(|| {
                        let (sz, rows) = (screens[i].view.size(), screens[i].usable_rows);
                        screens[..i].iter().position(|p| p.view.size() == sz && p.usable_rows == rows)
                    }).flatten();
                    if let Some(src) = copy_of {
                        screens[i].view.copy_from(&gpu, &screens[src].view);
                    } else {
                        let s = &mut screens[i];
                        draw_scene(&live, s, &gpu, t, secs);
                        if let Some(feed) = &live.feed
                            && s.text_gen != feed_gen
                        {
                            let f = feed.lock().unwrap();
                            s.text.clear_fg();
                            scene::usage(&mut s.text, &f, PAD_COLS, s.usable_rows - PAD_ROWS);
                            s.text_gen = Some(f.generation);
                            s.text_dirty = true;
                        }
                        s.view.render(&gpu, &mut s.cells, &s.text, s.text_dirty);
                        s.text_dirty = false;
                    }
                }
                for s in &screens {
                    if let Err(e) = s.view.present() {
                        break 'main Err(e);
                    }
                }
                if trim_ws {
                    // Startup (driver init, shader compile) and Apply touch far more pages than the
                    // steady state needs; hand them back. Only the few hot pages fault back in.
                    trim_ws = false;
                    let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
                }
                dirty = false;
                drawn_feed_gen = feed_gen;
                last_sec = t.wSecond;
                if cadence == Cadence::Animated {
                    // Keep a steady cadence; if we fell behind (e.g. after a stall), don't try to catch up.
                    next_frame = (next_frame + Duration::from_secs(1) / live.cfg.fps).max(now);
                }
            }

            // Sleep until the next frame or pause poll (or with no timer while display off / locked).
            // Only re-arm when the deadline changes, not on every window message.
            let target = if dormant {
                TimerTarget::None
            } else if paused || cadence == Cadence::Still {
                TimerTarget::Poll(next_poll)
            } else if cadence == Cadence::Animated {
                TimerTarget::Hi(next_frame)
            } else {
                TimerTarget::Second(last_sec)
            };

            if target != armed {
                if matches!(armed, TimerTarget::Hi(_)) && !matches!(target, TimerTarget::Hi(_)) {
                    let _ = CancelWaitableTimer(hi_timer);
                } else if matches!(armed, TimerTarget::Poll(_) | TimerTarget::Second(_))
                    && !matches!(target, TimerTarget::Poll(_) | TimerTarget::Second(_))
                {
                    let _ = CancelWaitableTimer(coarse_timer);
                }
                match target {
                    TimerTarget::None => {}
                    TimerTarget::Hi(deadline) => {
                        let wait = deadline.saturating_duration_since(Instant::now());
                        let due_time = -(wait.as_nanos().div_ceil(100) as i64);
                        if let Err(e) = SetWaitableTimer(hi_timer, &due_time, 0, None, None, false) {
                            break Err(e);
                        }
                    }
                    TimerTarget::Poll(deadline) => {
                        let wait = deadline.saturating_duration_since(Instant::now());
                        let due_time = -(wait.as_nanos().div_ceil(100) as i64);
                        let delay = if wait.is_zero() { 0 } else { 500 };
                        if let Err(e) = SetWaitableTimerEx(coarse_timer, &due_time, 0, None, None, None, delay) {
                            break Err(e);
                        }
                    }
                    TimerTarget::Second(_) => {
                        let wait = Duration::from_millis(1001 - GetLocalTime().wMilliseconds as u64);
                        let due_time = -(wait.as_nanos().div_ceil(100) as i64);
                        if let Err(e) = SetWaitableTimerEx(coarse_timer, &due_time, 0, None, None, None, 50) {
                            break Err(e);
                        }
                    }
                }
                armed = target;
            }

            let wait_res = match target {
                TimerTarget::None => MsgWaitForMultipleObjects(Some(&[quit]), false, INFINITE, QS_ALLINPUT),
                TimerTarget::Hi(_) => MsgWaitForMultipleObjects(Some(&[quit, hi_timer]), false, INFINITE, QS_ALLINPUT),
                TimerTarget::Poll(_) | TimerTarget::Second(_) => {
                    MsgWaitForMultipleObjects(Some(&[quit, coarse_timer]), false, INFINITE, QS_ALLINPUT)
                }
            };
            if wait_res == WAIT_OBJECT_0 {
                break Ok(());
            }
            if target != TimerTarget::None && wait_res == WAIT_EVENT(WAIT_OBJECT_0.0 + 1) {
                armed = TimerTarget::None;
            }
        };
        destroy_screens(&mut screens);
        let _ = CloseHandle(hi_timer);
        let _ = CloseHandle(coarse_timer);
        result
    }
}

/// Full-size font height in pixels, including the system DPI scaling.
fn font_px() -> i32 {
    FONT_PX * unsafe { GetDpiForSystem() } as i32 / 96
}

/// Apply a config from the settings window: load it, save it, set autostart.
/// Returns the message for the window's status line. On failure the old config keeps running.
fn apply(live: &mut Live, cfg: Config, autostart: bool, feed_pause: &Arc<data::Pause>) -> String {
    if let Layout::Monitor(n) = cfg.layout {
        let count = monitor_rects().len();
        if n > count {
            return format!("Monitor {n} is not connected ({count} found).");
        }
    }
    let url_changed = live.cfg.data_url != cfg.data_url;
    match Live::new(cfg, Some(live), feed_pause) {
        Ok(l) => {
            *live = l;
            if url_changed {
                feed_pause.wake();
            }
        }
        Err(e) => return format!("Not applied: {e}"),
    }
    if let Err(e) = live.cfg.save() {
        return format!("Applied, but not saved: {e}");
    }
    if let Err(e) = config::set_autostart(autostart) {
        return format!("Applied and saved, but {e}");
    }
    "Applied and saved.".into()
}

/// Where to draw, in the parent's client coordinates: one rect per window.
/// A monitor that isn't connected gives no rects (nothing is drawn until it comes back).
fn target_rects(parent: HWND, layout: Layout) -> Vec<RECT> {
    if let Layout::Span = layout {
        let (w, h) = client_size(parent);
        return vec![RECT { left: 0, top: 0, right: w, bottom: h }];
    }
    let mut monitors = monitor_rects();
    for rc in &mut monitors {
        // Screen -> parent client coordinates (a RECT is two POINTs).
        let mut pts = [POINT { x: rc.left, y: rc.top }, POINT { x: rc.right, y: rc.bottom }];
        unsafe { MapWindowPoints(None, Some(parent), &mut pts) };
        *rc = RECT { left: pts[0].x, top: pts[0].y, right: pts[1].x, bottom: pts[1].y };
    }
    match layout {
        Layout::Monitor(n) => monitors.get(n - 1).map(|rc| vec![*rc]).unwrap_or_default(),
        _ => monitors,
    }
}

/// All monitors in screen coordinates, sorted left to right.
fn monitor_rects() -> Vec<RECT> {
    unsafe extern "system" fn push(_: HMONITOR, _: HDC, rc: *mut RECT, out: LPARAM) -> BOOL {
        unsafe { (*(out.0 as *mut Vec<RECT>)).push(*rc) };
        TRUE
    }
    let mut v: Vec<RECT> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(push), LPARAM(&mut v as *mut _ as isize));
    }
    v.sort_by_key(|r| (r.left, r.top));
    v
}

/// Render the active scene into `s.cells`. Kept out of `run()` so cold event-loop code does not
/// perturb the inner loops' register allocation under LTO.
#[inline(never)]
fn draw_scene(live: &Live, s: &mut Screen, gpu: &render::Gpu, t: SYSTEMTIME, secs: f32) {
    let (bg, fps) = (live.cfg.bg, live.cfg.fps);
    match live.cfg.scene {
        Scene::Clock => scene::clock(&mut s.cells, (t.wHour, t.wMinute, t.wSecond), FG, bg),
        Scene::Sphere => scene::sphere(&mut s.cells, gpu.cell, secs, bg),
        Scene::Photo => {
            if let Some(p) = &live.photo {
                p.draw(&mut s.cells, gpu.cell, secs, bg, (s.usable_rows * gpu.text_cell.1 as i32) as f32);
            }
        }
        Scene::Anim => {
            if let Some(a) = &live.anim {
                a.draw(&mut s.cells, secs, fps, ANIM_FG, bg);
            }
        }
    }
}

/// Re-check monitor rects and taskbar overlap; rebuild screens if rects changed.
/// Returns true if anything changed and a redraw is needed.
unsafe fn sync_layout(
    gpu: &render::Gpu,
    parent: HWND,
    insert_after: Option<HWND>,
    hinst: HINSTANCE,
    layout: Layout,
    rects: &mut Vec<RECT>,
    screens: &mut Vec<Screen>,
) -> Result<bool> {
    let new_rects = target_rects(parent, layout);
    if new_rects != *rects {
        destroy_screens(screens);
        *rects = new_rects;
        log!("layout: {:?}", rects.iter().map(|r| (r.left, r.top, r.right - r.left, r.bottom - r.top)).collect::<Vec<_>>());
        for rc in rects.iter() {
            screens.push(unsafe { create_screen(gpu, parent, insert_after, hinst, rc)? });
        }
        return Ok(true);
    }
    let mut changed = false;
    for (s, rc) in screens.iter_mut().zip(rects.iter()) {
        let rows = usable_rows(parent, rc, gpu.text_cell.1);
        if rows != s.usable_rows {
            s.usable_rows = rows;
            s.text_gen = None;
            s.cells.bg_tag = 0; // force photo to re-clear fg outside its shifted bounds
            changed = true;
        }
    }
    Ok(changed)
}

unsafe fn create_screen(gpu: &render::Gpu, parent: HWND, insert_after: Option<HWND>, hinst: HINSTANCE, rc: &RECT) -> Result<Screen> {
    unsafe {
        let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
        let (ex, style, parent) = if PREVIEW.load(Ordering::Relaxed) {
            (WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW, WS_POPUP | WS_VISIBLE, None)
        } else {
            (WS_EX_NOACTIVATE, WS_CHILD | WS_VISIBLE, Some(parent))
        };
        let hwnd = CreateWindowExW(ex, CLASS, w!("asciiwallpaper"), style, rc.left, rc.top, w, h, parent, None, Some(hinst), None)?;
        if let Some(after) = insert_after {
            // 24H2+ layout: sit inside Progman directly below the icon view.
            SetWindowPos(hwnd, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE)?;
        }
        let view = render::View::new(gpu, hwnd, w as u32, h as u32)?;
        let cells = render::Cells::new(view.cols, view.rows);
        let text = render::Cells::new_text(view.text_cols, view.text_rows);
        let usable_rows = (h - taskbar_overlap(parent, rc)) / gpu.text_cell.1 as i32;
        Ok(Screen { hwnd, view, cells, text, text_gen: None, text_dirty: true, usable_rows })
    }
}

fn usable_rows(parent: HWND, rc: &RECT, text_cell_h: u32) -> i32 {
    let parent = (!PREVIEW.load(Ordering::Relaxed)).then_some(parent);
    (rc.bottom - rc.top - taskbar_overlap(parent, rc)) / text_cell_h as i32
}

/// Pixels at the bottom of `rc` (parent client coordinates; screen if no parent) covered by the taskbar or other
/// docked bars, measured on the monitor holding its bottom-left corner.
fn taskbar_overlap(parent: Option<HWND>, rc: &RECT) -> i32 {
    unsafe {
        let mut pt = [POINT { x: rc.left, y: rc.bottom - 1 }];
        MapWindowPoints(parent, None, &mut pt);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(MonitorFromPoint(pt[0], MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
            return 0;
        }
        (pt[0].y + 1 - mi.rcWork.bottom).max(0)
    }
}

fn destroy_screens(screens: &mut Vec<Screen>) {
    OWN_DESTROY.store(true, Ordering::Relaxed);
    for s in screens.drain(..) {
        drop(s.view); // release the swapchain before its window goes
        unsafe {
            let _ = DestroyWindow(s.hwnd);
        }
    }
    OWN_DESTROY.store(false, Ordering::Relaxed);
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_ERASEBKGND => LRESULT(1),
            // Also fires if Explorer restarts and takes our parent down with it.
            WM_DESTROY => {
                if !OWN_DESTROY.load(Ordering::Relaxed) {
                    PostQuitMessage(0);
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// Find the window to parent into, plus a sibling to sit directly below (new layout only).
///
/// Old layout (pre-24H2): after 0x052C, the icons (SHELLDLL_DefView) live in a top-level
/// WorkerW and a second, empty top-level WorkerW behind it draws the wallpaper: parent there.
/// New layout (24H2+): DefView and the wallpaper WorkerW are both children of Progman:
/// parent into Progman, z-ordered between DefView (above us) and WorkerW (below us).
unsafe fn find_desktop_parent() -> Result<(HWND, Option<HWND>)> {
    unsafe {
        let progman = FindWindowW(w!("Progman"), None)?;
        // Ask Explorer to create the wallpaper WorkerW (undocumented; both variants seen in the wild).
        SendMessageTimeoutW(progman, 0x052C, WPARAM(0xD), LPARAM(1), SMTO_NORMAL, 1000, None);
        SendMessageTimeoutW(progman, 0x052C, WPARAM(0), LPARAM(0), SMTO_NORMAL, 1000, None);

        if let Ok(defview) = FindWindowExW(Some(progman), None, w!("SHELLDLL_DefView"), None) {
            log!("new layout: Progman {progman:?}, DefView {defview:?}");
            return Ok((progman, Some(defview)));
        }

        let mut workerw = HWND::default();
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut workerw as *mut HWND as isize));
        if workerw.is_invalid() {
            return Err(Error::new(E_FAIL, "wallpaper WorkerW not found"));
        }
        log!("old layout: WorkerW {workerw:?}");
        Ok((workerw, None))
    }
}

unsafe extern "system" fn enum_proc(hwnd: HWND, out: LPARAM) -> BOOL {
    unsafe {
        if FindWindowExW(Some(hwnd), None, w!("SHELLDLL_DefView"), None).is_ok() {
            // The wallpaper WorkerW is the next top-level WorkerW after the one holding the icons.
            if let Ok(w) = FindWindowExW(None, Some(hwnd), w!("WorkerW"), None) {
                *(out.0 as *mut HWND) = w;
                return FALSE;
            }
        }
        TRUE
    }
}

fn client_size(hwnd: HWND) -> (i32, i32) {
    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut rc);
    }
    (rc.right - rc.left, rc.bottom - rc.top)
}

/// True when a fullscreen app/game, presentation mode, lock screen or screensaver is up.
fn should_pause() -> bool {
    match unsafe { SHQueryUserNotificationState() } {
        Ok(s) => s != QUNS_ACCEPTS_NOTIFICATIONS && s != QUNS_QUIET_TIME,
        Err(_) => false,
    }
}

/// Re-apply the current wallpaper so Explorer repaints over our last frame.
unsafe fn restore_wallpaper() {
    let mut path = [0u16; 260];
    unsafe {
        let p = Some(path.as_mut_ptr() as *mut _);
        let none = SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0);
        if SystemParametersInfoW(SPI_GETDESKWALLPAPER, path.len() as u32, p, none).is_ok() {
            let _ = SystemParametersInfoW(SPI_SETDESKWALLPAPER, 0, p, none);
        }
    }
}
