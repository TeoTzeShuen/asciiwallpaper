//! asciiwallpaper: ASCII scenes rendered with Direct3D 11 behind the desktop icons.
//!
//! Run `asciiwallpaper --quit` (or Ctrl+C with `--console`) to stop it.

// Release builds have no console window; debug builds keep one for logging.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod anim;
mod data;
mod render;
mod scene;

use render::Rgb;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Console::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::{GetLocalTime, GetTickCount64};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const FONT_PX: i32 = 24; // glyph height at 96 DPI, scaled by the system DPI
const FG: Rgb = [64, 217, 89]; // clock text
const ANIM_FG: Rgb = [200, 200, 200]; // animation text without its own colour
const BG: Rgb = [0, 0, 0]; // default; override with --bg RRGGBB
/// Frame rate of animated scenes; override with --fps N (1..=MAX_FPS).
const ANIM_FPS: u32 = 15;
const MAX_FPS: u32 = 30;
const PAUSE_POLL_MS: u64 = 2000;
/// How often `--data` is fetched.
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

/// Which part of the desktop to draw on.
#[derive(Clone, Copy)]
enum Layout {
    /// One canvas across all monitors (e.g. 32:9 over two 16:9 screens).
    Span,
    /// One monitor only (1 = leftmost); the others keep the normal wallpaper.
    Monitor(usize),
    /// The same picture on every monitor.
    Mirror,
}

/// What to draw.
#[derive(Clone, Copy, PartialEq)]
enum Scene {
    /// Big-digit clock; redraws once a second.
    Clock,
    /// Spinning shaded sphere; redraws at the animation frame rate.
    Sphere,
    /// Frame-file animation from `--anim`.
    Anim,
}

/// Everything set from the command line.
struct Opts {
    layout: Layout,
    scene: Scene,
    bg: Rgb,
    fps: u32,
    /// `--data URL`: JSON endpoint for the usage overlay.
    data: Option<String>,
    /// `--anim PATH`: frames loaded at startup.
    anim: Option<anim::Anim>,
}

fn parse_opts(args: &[String]) -> std::result::Result<Opts, String> {
    let anim = parse_anim(args)?;
    let scene = if anim.is_some() { Scene::Anim } else { parse_scene(args)? };
    Ok(Opts { layout: parse_layout(args)?, scene, bg: parse_bg(args)?, fps: parse_fps(args)?, data: parse_data(args)?, anim })
}

fn parse_anim(args: &[String]) -> std::result::Result<Option<anim::Anim>, String> {
    let Some(i) = args.iter().position(|a| a == "--anim") else { return Ok(None) };
    if args.iter().any(|a| a == "--scene") {
        return Err("use either --scene or --anim, not both".into());
    }
    let path = args.get(i + 1).ok_or("--anim needs a folder of .txt frames or a text file")?;
    let a = anim::Anim::load(std::path::Path::new(path))?;
    log!("anim: {} frame(s) from {path}", a.len());
    Ok(Some(a))
}

fn parse_data(args: &[String]) -> std::result::Result<Option<String>, String> {
    let Some(i) = args.iter().position(|a| a == "--data") else { return Ok(None) };
    match args.get(i + 1) {
        Some(u) if u.starts_with("http://") || u.starts_with("https://") => Ok(Some(u.clone())),
        _ => Err("--data needs an http:// or https:// URL".into()),
    }
}

fn parse_scene(args: &[String]) -> std::result::Result<Scene, String> {
    let Some(i) = args.iter().position(|a| a == "--scene") else { return Ok(Scene::Clock) };
    match args.get(i + 1).map(String::as_str) {
        Some("clock") => Ok(Scene::Clock),
        Some("sphere") => Ok(Scene::Sphere),
        _ => Err("--scene needs one of: clock, sphere".into()),
    }
}

fn parse_fps(args: &[String]) -> std::result::Result<u32, String> {
    let Some(i) = args.iter().position(|a| a == "--fps") else { return Ok(ANIM_FPS) };
    match args.get(i + 1).and_then(|n| n.parse().ok()) {
        Some(n) if (1..=MAX_FPS).contains(&n) => Ok(n),
        _ => Err(format!("--fps needs a number from 1 to {MAX_FPS}")),
    }
}

fn parse_layout(args: &[String]) -> std::result::Result<Layout, String> {
    if let Some(i) = args.iter().position(|a| a == "--monitor") {
        return match args.get(i + 1).and_then(|n| n.parse().ok()) {
            Some(n) if n >= 1 => Ok(Layout::Monitor(n)),
            _ => Err("--monitor needs a number: 1 = leftmost monitor".into()),
        };
    }
    if args.iter().any(|a| a == "--mirror") {
        return Ok(Layout::Mirror);
    }
    Ok(Layout::Span)
}

/// `--bg RRGGBB` (a leading `#` is allowed); default `BG`.
fn parse_bg(args: &[String]) -> std::result::Result<Rgb, String> {
    let Some(i) = args.iter().position(|a| a == "--bg") else { return Ok(BG) };
    let hex = args.get(i + 1).map(|s| s.trim_start_matches('#')).unwrap_or("");
    match u32::from_str_radix(hex, 16) {
        Ok(v) if hex.len() == 6 => Ok([(v >> 16) as u8, (v >> 8) as u8, v as u8]),
        _ => Err("--bg needs a hex colour like 102030".into()),
    }
}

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
        let opts = match parse_opts(&args) {
            Ok(o) => o,
            Err(e) => {
                log!("{e}");
                return;
            }
        };

        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let quit = CreateEventW(None, true, false, QUIT_EVENT).expect("CreateEvent");
        if GetLastError() == ERROR_ALREADY_EXISTS {
            log!("already running");
            return;
        }
        QUIT.store(quit.0 as isize, Ordering::Relaxed);
        let _ = SetConsoleCtrlHandler(Some(ctrl_handler), true);

        if let Err(e) = run(quit, opts) {
            log!("error: {e}");
        }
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
    /// Rows above the taskbar (or the window bottom): the overlay sits above this.
    usable_rows: i32,
}

unsafe fn run(quit: HANDLE, opts: Opts) -> Result<()> {
    let Opts { layout, scene, bg, fps, data, anim } = opts;
    // Animated scenes redraw at `fps`; the rest once a second (for the clock and the overlay).
    let animated = match scene {
        Scene::Clock => false,
        Scene::Sphere => true,
        Scene::Anim => anim.as_ref().is_some_and(|a| a.len() > 1),
    };
    unsafe {
        // In preview, positions are plain screen coordinates (the desktop window's client area).
        let (parent, insert_after) =
            if PREVIEW.load(Ordering::Relaxed) { (GetDesktopWindow(), None) } else { find_desktop_parent()? };
        let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinst, lpszClassName: CLASS, ..Default::default() });

        let dpi = GetDpiForSystem() as i32;
        let gpu = render::Gpu::new(FONT_PX * dpi / 96)?;
        let mut rects = Vec::new();
        let mut screens = Vec::new();
        let feed = data.map(|url| data::spawn(url, DATA_INTERVAL));

        // Plain wait timeouts are rounded to the ~15.6 ms system tick; a high-resolution
        // waitable timer keeps animation frames evenly spaced (Windows 10 1803+).
        let timer = CreateWaitableTimerExW(None, PCWSTR::null(), CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0)
            .or_else(|_| CreateWaitableTimerExW(None, PCWSTR::null(), 0, TIMER_ALL_ACCESS.0))?;
        let frame = Duration::from_secs(1) / fps;
        let start = Instant::now();
        let mut next_frame = start;

        let mut first_frame = true;
        let mut last_sec = u16::MAX;
        let mut paused = false;
        let mut next_poll = 0;
        let result = 'main: loop {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    break 'main Ok(());
                }
                DispatchMessageW(&msg);
            }

            let tick = GetTickCount64();
            if tick >= next_poll {
                next_poll = tick + PAUSE_POLL_MS;
                let p = should_pause();
                if p != paused {
                    log!("{}", if p { "paused" } else { "resumed" });
                    paused = p;
                    last_sec = u16::MAX; // redraw immediately on resume
                    next_frame = Instant::now();
                }
            }

            let t = GetLocalTime();
            let now = Instant::now();
            let due = if animated { now >= next_frame } else { t.wSecond != last_sec };
            if !paused && due {
                // Rebuild the windows whenever the monitor layout changes (and on the first tick).
                let new_rects = match target_rects(parent, layout) {
                    Ok(r) => r,
                    Err(e) => break Err(e),
                };
                if new_rects != rects {
                    destroy_screens(&mut screens);
                    rects = new_rects;
                    log!("layout: {:?}", rects.iter().map(|r| (r.left, r.top, r.right - r.left, r.bottom - r.top)).collect::<Vec<_>>());
                    for rc in &rects {
                        match create_screen(&gpu, parent, insert_after, hinst, rc) {
                            Ok(s) => screens.push(s),
                            Err(e) => break 'main Err(e),
                        }
                    }
                }
                let secs = (now - start).as_secs_f32();
                for s in &mut screens {
                    match scene {
                        Scene::Clock => scene::clock(&mut s.cells, (t.wHour, t.wMinute, t.wSecond), FG, bg),
                        Scene::Sphere => scene::sphere(&mut s.cells, gpu.cell, secs, bg),
                        Scene::Anim => {
                            if let Some(a) = &anim {
                                a.draw(&mut s.cells, secs, fps, ANIM_FG, bg);
                            }
                        }
                    }
                    if let Some(feed) = &feed {
                        scene::usage(&mut s.cells, &feed.lock().unwrap(), PAD_COLS, s.usable_rows - PAD_ROWS);
                    }
                    if let Err(e) = s.view.draw(&gpu, &s.cells) {
                        break 'main Err(e);
                    }
                }
                if first_frame {
                    // Startup (driver init, shader compile) touched far more pages than the
                    // steady state needs; hand them back. Only the few hot pages fault back in.
                    first_frame = false;
                    let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
                }
                last_sec = t.wSecond;
                // Keep a steady cadence; if we fell behind (e.g. after a stall), don't try to catch up.
                next_frame = (next_frame + frame).max(now);
            }

            // Sleep until the next frame (or the next pause poll), waking for messages.
            let wait = if paused {
                Duration::from_millis(PAUSE_POLL_MS)
            } else {
                if animated {
                    next_frame.saturating_duration_since(Instant::now())
                } else {
                    Duration::from_millis(1001 - GetLocalTime().wMilliseconds as u64)
                }
            };
            let due_time = -((wait.as_nanos() / 100) as i64); // negative = relative, in 100 ns units
            if let Err(e) = SetWaitableTimer(timer, &due_time, 0, None, None, false) {
                break Err(e);
            }
            if MsgWaitForMultipleObjects(Some(&[quit, timer]), false, INFINITE, QS_ALLINPUT) == WAIT_OBJECT_0 {
                break Ok(());
            }
        };
        destroy_screens(&mut screens);
        let _ = CloseHandle(timer);
        result
    }
}

/// Where to draw, in the parent's client coordinates: one rect per window.
fn target_rects(parent: HWND, layout: Layout) -> Result<Vec<RECT>> {
    if let Layout::Span = layout {
        let (w, h) = client_size(parent);
        return Ok(vec![RECT { left: 0, top: 0, right: w, bottom: h }]);
    }
    let mut monitors = monitor_rects();
    for rc in &mut monitors {
        // Screen -> parent client coordinates (a RECT is two POINTs).
        let mut pts = [POINT { x: rc.left, y: rc.top }, POINT { x: rc.right, y: rc.bottom }];
        unsafe { MapWindowPoints(None, Some(parent), &mut pts) };
        *rc = RECT { left: pts[0].x, top: pts[0].y, right: pts[1].x, bottom: pts[1].y };
    }
    match layout {
        Layout::Monitor(n) => match monitors.get(n - 1) {
            Some(rc) => Ok(vec![*rc]),
            None => Err(Error::new(E_INVALIDARG, format!("monitor {n} not found ({} connected)", monitors.len()))),
        },
        _ => Ok(monitors),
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
        let usable_rows = (h - taskbar_overlap(parent, rc)) / gpu.cell.1 as i32;
        Ok(Screen { hwnd, view, cells, usable_rows })
    }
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
