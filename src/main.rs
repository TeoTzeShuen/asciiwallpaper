//! asciiwallpaper: an ASCII digital clock rendered with Direct3D 11 behind the desktop icons.
//!
//! Run `asciiwallpaper --quit` (or Ctrl+C with `--console`) to stop it.

// Release builds have no console window; debug builds keep one for logging.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod render;

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR, MapWindowPoints};
use windows::Win32::System::Console::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::{GetLocalTime, GetTickCount64};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

const FONT_PX: i32 = 24; // glyph height at 96 DPI, scaled by the system DPI
const FG: [f32; 3] = [0.25, 0.85, 0.35];
const BG: [f32; 3] = [0.0, 0.0, 0.0]; // default; override with --bg RRGGBB
const PAUSE_POLL_MS: u64 = 2000;
const QUIT_EVENT: PCWSTR = w!("Local\\AsciiWallpaperQuit");
const CLASS: PCWSTR = w!("AsciiWallpaper");

#[macro_export]
macro_rules! log {
    ($($t:tt)*) => { eprintln!($($t)*) };
}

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

static QUIT: AtomicIsize = AtomicIsize::new(0);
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

/// `--bg RRGGBB` (a leading `#` is allowed) as 0..1 floats; default `BG`.
fn parse_bg(args: &[String]) -> std::result::Result<[f32; 3], String> {
    let Some(i) = args.iter().position(|a| a == "--bg") else { return Ok(BG) };
    let hex = args.get(i + 1).map(|s| s.trim_start_matches('#')).unwrap_or("");
    match u32::from_str_radix(hex, 16) {
        Ok(v) if hex.len() == 6 => Ok([(v >> 16) as u8, (v >> 8) as u8, v as u8].map(|c| c as f32 / 255.0)),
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
        if args.iter().any(|a| a == "--console") {
            let _ = AllocConsole();
        }
        let (layout, bg) = match (parse_layout(&args), parse_bg(&args)) {
            (Ok(l), Ok(bg)) => (l, bg),
            (Err(e), _) | (_, Err(e)) => {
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

        if let Err(e) = run(quit, layout, bg) {
            log!("error: {e}");
        }
        restore_wallpaper();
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
    cells: Vec<u8>,
}

unsafe fn run(quit: HANDLE, layout: Layout, bg: [f32; 3]) -> Result<()> {
    unsafe {
        let (parent, insert_after) = find_desktop_parent()?;
        let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinst, lpszClassName: CLASS, ..Default::default() });

        let dpi = GetDpiForSystem() as i32;
        let gpu = render::Gpu::new(FONT_PX * dpi / 96, FG, bg)?;
        let mut rects = Vec::new();
        let mut screens = Vec::new();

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
                }
            }

            let t = GetLocalTime();
            if !paused && t.wSecond != last_sec {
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
                for s in &mut screens {
                    draw_clock(&mut s.cells, s.view.cols as i32, s.view.rows as i32, t.wHour, t.wMinute, t.wSecond);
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
            }

            // Sleep until the next second boundary (or the next pause poll), waking for messages.
            let timeout = if paused { PAUSE_POLL_MS as u32 } else { 1001 - GetLocalTime().wMilliseconds as u32 };
            if MsgWaitForMultipleObjects(Some(&[quit]), false, timeout, QS_ALLINPUT) == WAIT_OBJECT_0 {
                break Ok(());
            }
        };
        destroy_screens(&mut screens);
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
        let hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE, CLASS, w!("asciiwallpaper"), WS_CHILD | WS_VISIBLE,
            rc.left, rc.top, w, h, Some(parent), None, Some(hinst), None,
        )?;
        if let Some(after) = insert_after {
            // 24H2+ layout: sit inside Progman directly below the icon view.
            SetWindowPos(hwnd, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE)?;
        }
        let view = render::View::new(gpu, hwnd, w as u32, h as u32)?;
        let cells = vec![0u8; (view.cols * view.rows) as usize];
        Ok(Screen { hwnd, view, cells })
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

/// Clear the grid and draw the clock centred in it.
fn draw_clock(cells: &mut [u8], cols: i32, rows: i32, h: u16, m: u16, s: u16) {
    cells.fill(0);
    let (x0, y0) = (((cols - CLOCK_COLS) / 2).max(0), ((rows - CLOCK_ROWS) / 2).max(0));
    let glyphs = [h / 10, h % 10, 10, m / 10, m % 10, 10, s / 10, s % 10];
    let mut x = x0;
    for g in glyphs {
        let pattern = &DIGITS[g as usize];
        for (dy, row) in pattern.iter().enumerate() {
            for (dx, ch) in row.bytes().enumerate() {
                let (cx, cy) = (x + dx as i32, y0 + dy as i32);
                if let Some(cell) = cells.get_mut((cy * cols + cx) as usize)
                    && cx < cols
                {
                    *cell = ch;
                }
            }
        }
        x += pattern[0].len() as i32 + 1;
    }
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
