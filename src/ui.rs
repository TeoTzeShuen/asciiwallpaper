//! Tray icon and settings window, built from native Win32 controls.
//!
//! Clicking the tray icon (either button) opens the settings window; there is no menu. The
//! window hands changes to the main loop as `Request`s, which applies them and reports back
//! through `set_status`. Everything runs on the main thread, inside its message pump.

use crate::config::{self, Config, Layout, MAX_FPS, MAX_SCALE, MIN_SCALE, Scene};
use crate::render::Rgb;
use std::cell::RefCell;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Power::*;
use windows::Win32::System::RemoteDesktop::*;
use windows::Win32::System::SystemServices::GUID_CONSOLE_DISPLAY_STATE;
use windows::Win32::UI::Controls::BST_CHECKED;
use windows::Win32::UI::Controls::Dialogs::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::*;

pub const TRAY_CLASS: PCWSTR = w!("AsciiWallpaperTray");
const SETTINGS_CLASS: PCWSTR = w!("AsciiWallpaperSettings");
const WM_TRAY: u32 = WM_APP + 1;
/// Sent by a second launch of the program to open the running instance's settings.
pub const WM_OPEN_SETTINGS: u32 = WM_APP + 2;

/// What the settings window asks the main loop to do.
pub enum Request {
    /// Apply and save this config, and set "Start with Windows".
    Apply(Config, bool),
    Quit,
}

// Control IDs. 1 and 2 are what Enter and Escape send (IDOK / IDCANCEL).
const ID_APPLY: i32 = 1;
const ID_CLOSE: i32 = 2;
const ID_SCENE: i32 = 101;
const ID_ANIM: i32 = 102;
const ID_FILE: i32 = 103;
const ID_FOLDER: i32 = 104;
const ID_FPS: i32 = 105;
const ID_DISPLAY: i32 = 106;
const ID_SWATCH: i32 = 107;
const ID_BG: i32 = 108;
const ID_COLOUR: i32 = 109;
const ID_URL: i32 = 110;
const ID_AUTOSTART: i32 = 111;
const ID_STATUS: i32 = 112;
const ID_QUIT: i32 = 113;
const ID_SCALE: i32 = 114;
const ID_TEXT_SCALE: i32 = 115;
const ID_PHOTO: i32 = 116;
const ID_PHOTO_FOLDER: i32 = 117;
const ID_RESCAN: i32 = 118;
/// Photo look fields (`config::LOOK_META` order) are ID_LOOK + 0..6.
const ID_LOOK: i32 = 120;

#[derive(Default)]
struct Ui {
    hinst: HINSTANCE,
    icon: HICON,
    tray: HWND,
    settings: HWND,
    font: HFONT,
    /// Brush for the background colour swatch.
    swatch: HBRUSH,
    /// Background colour chosen in the window (not applied until Apply).
    bg: Rgb,
    /// Photo folder chosen in the window (empty = the default), not applied until Apply.
    photo_dir: String,
    /// Custom colours of the colour picker, kept between openings.
    custom: [COLORREF; 16],
    /// The config the window shows when it opens.
    current: Config,
    requests: Vec<Request>,
    /// Set on WM_DISPLAYCHANGE / WM_SETTINGCHANGE so the main loop re-checks monitors and work areas.
    display_changed: bool,
    /// Set when the settings window closes so the main loop can trim its working set.
    settings_closed: bool,
    power_notify: HPOWERNOTIFY,
    wts_registered: bool,
    display_off: bool,
    session_locked: bool,
}

thread_local! {
    static UI: RefCell<Ui> = RefCell::new(Ui::default());
}

/// Short access to the UI state. Never call into Win32 while inside `f`: window procedures
/// re-enter this module and would find the state borrowed.
fn ui<R>(f: impl FnOnce(&mut Ui) -> R) -> R {
    UI.with(|u| f(&mut u.borrow_mut()))
}

/// Create the tray icon (and register the settings window class).
pub fn init(hinst: HINSTANCE, current: Config) -> Result<()> {
    unsafe {
        let icon = make_icon()?;
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(tray_proc), hInstance: hinst, lpszClassName: TRAY_CLASS, ..Default::default() });
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(settings_proc),
            hInstance: hinst,
            lpszClassName: SETTINGS_CLASS,
            hIcon: icon,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hbrBackground: GetSysColorBrush(COLOR_BTNFACE),
            ..Default::default()
        });
        // A hidden top-level window receives the tray callbacks (and a second launch finds it by class).
        let tray = CreateWindowExW(WS_EX_TOOLWINDOW, TRAY_CLASS, w!("asciiwallpaper"), WS_POPUP, 0, 0, 0, 0, None, None, Some(hinst), None)?;
        let power_notify = RegisterPowerSettingNotification(HANDLE(tray.0), &GUID_CONSOLE_DISPLAY_STATE, REGISTER_NOTIFICATION_FLAGS(DEVICE_NOTIFY_WINDOW_HANDLE.0)).unwrap_or_default();
        let wts_registered = WTSRegisterSessionNotification(tray, NOTIFY_FOR_THIS_SESSION).is_ok();
        ui(|u| {
            u.hinst = hinst;
            u.icon = icon;
            u.tray = tray;
            u.current = current;
            u.power_notify = power_notify;
            u.wts_registered = wts_registered;
        });
        let mut nid = notify_data(tray);
        nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY;
        nid.hIcon = icon;
        copy_wide(&mut nid.szTip, "asciiwallpaper: click for settings");
        if !Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
            return Err(Error::new(E_FAIL, "could not add the tray icon"));
        }
        Ok(())
    }
}

/// Remove the tray icon and close the settings window.
pub fn shutdown() {
    let (tray, settings, power_notify, wts_registered) = ui(|u| (u.tray, u.settings, u.power_notify, u.wts_registered));
    unsafe {
        if !settings.is_invalid() {
            let _ = DestroyWindow(settings);
        }
        if wts_registered {
            let _ = WTSUnRegisterSessionNotification(tray);
        }
        if !power_notify.is_invalid() {
            let _ = UnregisterPowerSettingNotification(power_notify);
        }
        let _ = Shell_NotifyIconW(NIM_DELETE, &notify_data(tray));
        let _ = DestroyWindow(tray);
    }
}

/// Requests queued by the settings window since the last call.
pub fn take_requests() -> Vec<Request> {
    ui(|u| std::mem::take(&mut u.requests))
}

/// True if a display or work-area change message arrived since the last call.
pub fn take_display_changed() -> bool {
    ui(|u| std::mem::take(&mut u.display_changed))
}

/// True if the settings window was closed since the last call.
pub fn take_settings_closed() -> bool {
    ui(|u| std::mem::take(&mut u.settings_closed))
}

/// True while the display is off or the user session is locked.
pub fn dormant() -> bool {
    ui(|u| u.display_off || u.session_locked)
}

/// The config the window shows next time it opens (the one now running).
pub fn set_current(c: Config) {
    ui(|u| u.current = c);
}

/// Show a message on the settings window's status line (if it is open).
pub fn set_status(text: &str) {
    let settings = ui(|u| u.settings);
    unsafe {
        if let Ok(status) = GetDlgItem(Some(settings), ID_STATUS) {
            let _ = SetWindowTextW(status, &HSTRING::from(text));
        }
    }
}

/// Route keyboard messages (Tab, Enter, Escape) to the settings window. Returns true if handled.
pub fn dialog_message(msg: &MSG) -> bool {
    let settings = ui(|u| u.settings);
    !settings.is_invalid() && unsafe { IsDialogMessageW(settings, msg).as_bool() }
}

/// Open (or bring forward) the settings window.
pub fn open_settings() {
    let existing = ui(|u| u.settings);
    unsafe {
        if !existing.is_invalid() {
            let _ = ShowWindow(existing, SW_RESTORE);
            let _ = SetForegroundWindow(existing);
            return;
        }
        if let Err(e) = create_settings() {
            crate::log!("settings window: {e}");
        }
    }
}

fn notify_data(tray: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: tray, uID: 1, ..Default::default() }
}

fn copy_wide(dst: &mut [u16], s: &str) {
    for (d, c) in dst.iter_mut().zip(s.encode_utf16().chain([0])) {
        *d = c;
    }
}

extern "system" fn tray_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY if matches!(lp.0 as u32 & 0xFFFF, WM_LBUTTONUP | WM_RBUTTONUP) => {
            open_settings();
            LRESULT(0)
        }
        WM_OPEN_SETTINGS => {
            open_settings();
            LRESULT(0)
        }
        WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
            ui(|u| u.display_changed = true);
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        WM_POWERBROADCAST if wp.0 as u32 == PBT_POWERSETTINGCHANGE => {
            let ps = unsafe { &*(lp.0 as *const POWERBROADCAST_SETTING) };
            if ps.PowerSetting == GUID_CONSOLE_DISPLAY_STATE && ps.DataLength >= 4 {
                let state = unsafe { std::ptr::read_unaligned(ps.Data.as_ptr() as *const u32) };
                ui(|u| u.display_off = state == 0);
            }
            LRESULT(1)
        }
        WM_WTSSESSION_CHANGE => {
            match wp.0 as u32 {
                WTS_SESSION_LOCK => ui(|u| u.session_locked = true),
                WTS_SESSION_UNLOCK => ui(|u| u.session_locked = false),
                _ => {}
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

/// A small dark tile with a green `@`, drawn at the tray's icon size.
unsafe fn make_icon() -> Result<HICON> {
    unsafe {
        let size = GetSystemMetrics(SM_CXSMICON);
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let colour = CreateCompatibleBitmap(screen, size, size);
        let mask = CreateBitmap(size, size, 1, 1, None);
        ReleaseDC(None, screen);

        let old = SelectObject(dc, mask.into());
        let _ = PatBlt(dc, 0, 0, size, size, BLACKNESS); // all opaque
        SelectObject(dc, colour.into());
        let mut rc = RECT { left: 0, top: 0, right: size, bottom: size };
        let tile = CreateSolidBrush(COLORREF(0x0018_1818));
        FillRect(dc, &rc, tile);
        let font = CreateFontW(-size, 0, 0, 0, FW_BOLD.0 as i32, 0, 0, 0, DEFAULT_CHARSET, OUT_TT_PRECIS, CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY, 0, w!("Consolas"));
        let old_font = SelectObject(dc, font.into());
        SetTextColor(dc, COLORREF(0x0059_D940)); // (64, 217, 89) as 0x00BBGGRR
        SetBkMode(dc, TRANSPARENT);
        let mut text: Vec<u16> = "@".encode_utf16().collect();
        DrawTextW(dc, &mut text, &mut rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        SelectObject(dc, old_font);
        SelectObject(dc, old);

        let icon = CreateIconIndirect(&ICONINFO { fIcon: TRUE, hbmMask: mask, hbmColor: colour, ..Default::default() });
        let _ = DeleteObject(font.into());
        let _ = DeleteObject(tile.into());
        let _ = DeleteObject(mask.into());
        let _ = DeleteObject(colour.into());
        let _ = DeleteDC(dc);
        icon
    }
}

// Layout, in 96-DPI pixels.
const W: i32 = 470;
const MARGIN: i32 = 14;
const LABEL_W: i32 = 100;
const X: i32 = MARGIN + LABEL_W;
const ROW: i32 = 34;
const H: i32 = 23;

unsafe fn create_settings() -> Result<()> {
    unsafe {
        let (hinst, cur) = ui(|u| (u.hinst, u.current.clone()));
        let dpi = GetDpiForSystem();
        let s = |v: i32| v * dpi as i32 / 96;

        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let height = MARGIN + 13 * ROW + 46;
        let mut rc = RECT { left: 0, top: 0, right: s(W), bottom: s(height) };
        AdjustWindowRectExForDpi(&mut rc, style, false, WINDOW_EX_STYLE(0), dpi)?;
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0), SETTINGS_CLASS, w!("asciiwallpaper settings"), style,
            CW_USEDEFAULT, CW_USEDEFAULT, rc.right - rc.left, rc.bottom - rc.top,
            None, None, Some(hinst), None,
        )?;
        let font = CreateFontW(-s(12), 0, 0, 0, FW_NORMAL.0 as i32, 0, 0, 0, DEFAULT_CHARSET, OUT_TT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI"));
        ui(|u| {
            u.settings = hwnd;
            u.font = font;
            u.bg = cur.bg;
            u.photo_dir = cur.photo_dir.clone();
        });

        let add = |class: PCWSTR, text: &str, style: u32, ex: WINDOW_EX_STYLE, x: i32, y: i32, w: i32, h: i32, id: i32| -> HWND {
            let c = CreateWindowExW(
                ex, class, &HSTRING::from(text), WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style),
                s(x), s(y), s(w), s(h), Some(hwnd), Some(HMENU(id as isize as _)), Some(hinst), None,
            )
            .unwrap_or_default();
            SendMessageW(c, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            c
        };
        let label = |text: &str, row: i32| {
            add(w!("STATIC"), text, 0, WINDOW_EX_STYLE(0), MARGIN, MARGIN + row * ROW + 3, LABEL_W - 6, H, -1);
        };
        let tab = WS_TABSTOP.0;
        let edit_style = tab | ES_AUTOHSCROLL as u32;
        let combo_style = tab | WS_VSCROLL.0 | CBS_DROPDOWNLIST as u32;
        let button = tab | BS_PUSHBUTTON as u32;
        let y = |row: i32| MARGIN + row * ROW;

        label("Scene", 0);
        let scene = add(w!("COMBOBOX"), "", combo_style, WINDOW_EX_STYLE(0), X, y(0), 200, 200, ID_SCENE);
        for name in ["Clock", "Sphere", "Photo", "Animation"] {
            combo_add(scene, name);
        }
        combo_select(scene, SCENES.iter().position(|&s| s == cur.scene).unwrap_or(0));

        label("Animation", 1);
        add(w!("EDIT"), &cur.anim, edit_style, WS_EX_CLIENTEDGE, X, y(1), 206, H, ID_ANIM);
        add(w!("BUTTON"), "File...", button, WINDOW_EX_STYLE(0), X + 212, y(1), 66, H + 1, ID_FILE);
        add(w!("BUTTON"), "Folder...", button, WINDOW_EX_STYLE(0), X + 284, y(1), 72, H + 1, ID_FOLDER);

        label("Photo", 2);
        add(w!("COMBOBOX"), "", combo_style, WINDOW_EX_STYLE(0), X, y(2), 206, 300, ID_PHOTO);
        add(w!("BUTTON"), "Folder...", button, WINDOW_EX_STYLE(0), X + 212, y(2), 72, H + 1, ID_PHOTO_FOLDER);
        add(w!("BUTTON"), "Rescan", button, WINDOW_EX_STYLE(0), X + 290, y(2), 66, H + 1, ID_RESCAN);
        fill_photos(hwnd, &cur.photo);

        // Photo look: two rows of three small number fields, from config::LOOK_META.
        label("Photo place", 3);
        label("Photo look", 4);
        let mut look = cur.look;
        for (i, (f, (_, _, name, ..))) in look.fields().into_iter().zip(config::LOOK_META).enumerate() {
            let (row, x) = (3 + i as i32 / 3, X + (i as i32 % 3) * 82);
            add(w!("STATIC"), name, 0, WINDOW_EX_STYLE(0), x, y(row) + 3, 32, H, -1);
            add(w!("EDIT"), &f.to_string(), edit_style, WS_EX_CLIENTEDGE, x + 32, y(row), 42, H, ID_LOOK + i as i32);
        }
        add(w!("STATIC"), "% of screen", 0, WINDOW_EX_STYLE(0), X + 248, y(3) + 3, 100, H, -1);
        add(w!("STATIC"), "%; 1 = default", 0, WINDOW_EX_STYLE(0), X + 248, y(4) + 3, 94, H, -1);

        label("Frame rate", 5);
        add(w!("EDIT"), &cur.fps.to_string(), edit_style, WS_EX_CLIENTEDGE, X, y(5), 50, H, ID_FPS);
        add(w!("STATIC"), &format!("fps (1-{MAX_FPS}, for sphere, photos and animations)"), 0, WINDOW_EX_STYLE(0), X + 58, y(5) + 3, 290, H, -1);

        label("Glyph size", 6);
        add(w!("EDIT"), &cur.glyph_scale.to_string(), edit_style, WS_EX_CLIENTEDGE, X, y(6), 50, H, ID_SCALE);
        add(w!("STATIC"), &format!("scene characters ({MIN_SCALE}-{MAX_SCALE})"), 0, WINDOW_EX_STYLE(0), X + 58, y(6) + 3, 290, H, -1);

        label("Text size", 7);
        add(w!("EDIT"), &cur.text_scale.to_string(), edit_style, WS_EX_CLIENTEDGE, X, y(7), 50, H, ID_TEXT_SCALE);
        add(w!("STATIC"), &format!("usage overlay ({MIN_SCALE}-{MAX_SCALE})"), 0, WINDOW_EX_STYLE(0), X + 58, y(7) + 3, 290, H, -1);

        label("Display", 8);
        let display = add(w!("COMBOBOX"), "", combo_style, WINDOW_EX_STYLE(0), X, y(8), 200, 200, ID_DISPLAY);
        combo_add(display, "Span all monitors");
        combo_add(display, "Mirror on each monitor");
        let chosen = if let Layout::Monitor(n) = cur.layout { n } else { 0 };
        let monitors = (GetSystemMetrics(SM_CMONITORS) as usize).max(chosen);
        for n in 1..=monitors {
            combo_add(display, &format!("Monitor {n} only{}", if n == 1 { " (leftmost)" } else { "" }));
        }
        combo_select(display, match cur.layout {
            Layout::Span => 0,
            Layout::Mirror => 1,
            Layout::Monitor(n) => n + 1,
        });

        label("Background", 9);
        const SS_SUNKEN: u32 = 0x1000; // sunken border (lives in a module we do not enable)
        add(w!("STATIC"), "", SS_SUNKEN, WINDOW_EX_STYLE(0), X, y(9), 34, H, ID_SWATCH);
        add(w!("STATIC"), &config::hex(cur.bg), 0, WINDOW_EX_STYLE(0), X + 42, y(9) + 3, 70, H, ID_BG);
        add(w!("BUTTON"), "Change...", button, WINDOW_EX_STYLE(0), X + 118, y(9), 82, H + 1, ID_COLOUR);
        set_swatch(hwnd, cur.bg);

        label("Usage URL", 10);
        add(w!("EDIT"), &cur.data_url, edit_style, WS_EX_CLIENTEDGE, X, y(10), W - X - MARGIN, H, ID_URL);

        let check = add(w!("BUTTON"), "Start with Windows", tab | BS_AUTOCHECKBOX as u32, WINDOW_EX_STYLE(0), X, y(11), 200, H, ID_AUTOSTART);
        if config::autostart() {
            SendMessageW(check, BM_SETCHECK, Some(WPARAM(BST_CHECKED.0 as usize)), None);
        }

        add(w!("STATIC"), "Leave the URL empty to hide the usage overlay.", 0, WINDOW_EX_STYLE(0), MARGIN, y(12) + 3, W - 2 * MARGIN, H, ID_STATUS);

        let by = height - MARGIN - H - 2;
        add(w!("BUTTON"), "Quit wallpaper", button, WINDOW_EX_STYLE(0), MARGIN, by, 110, H + 2, ID_QUIT);
        add(w!("BUTTON"), "Apply", tab | BS_DEFPUSHBUTTON as u32, WINDOW_EX_STYLE(0), W - MARGIN - 172, by, 82, H + 2, ID_APPLY);
        add(w!("BUTTON"), "Close", button, WINDOW_EX_STYLE(0), W - MARGIN - 82, by, 82, H + 2, ID_CLOSE);

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        Ok(())
    }
}

/// Scenes in the order of the settings list.
const SCENES: [Scene; 4] = [Scene::Clock, Scene::Sphere, Scene::Photo, Scene::Anim];

/// Fill the photo list from the chosen folder, keeping `select` selected if it is still there.
/// Returns a line for the status bar.
unsafe fn fill_photos(hwnd: HWND, select: &str) -> String {
    unsafe {
        let combo = item(hwnd, ID_PHOTO);
        SendMessageW(combo, CB_RESETCONTENT, None, None);
        let dir = crate::photo::folder(&ui(|u| u.photo_dir.clone()));
        let names = crate::photo::list(&dir);
        for n in &names {
            combo_add(combo, n);
        }
        if !names.is_empty() {
            combo_select(combo, names.iter().position(|n| n == select).unwrap_or(0));
        }
        format!("{} photo(s) in {}", names.len(), dir.display())
    }
}

unsafe fn combo_add(combo: HWND, text: &str) {
    let w = HSTRING::from(text);
    unsafe { SendMessageW(combo, CB_ADDSTRING, None, Some(LPARAM(w.as_ptr() as isize))) };
}

unsafe fn combo_select(combo: HWND, i: usize) {
    unsafe { SendMessageW(combo, CB_SETCURSEL, Some(WPARAM(i)), None) };
}

/// Text of the selected item of a drop-down list, or empty if none is selected.
unsafe fn combo_text(combo: HWND) -> String {
    unsafe {
        let i = SendMessageW(combo, CB_GETCURSEL, None, None).0;
        let n = SendMessageW(combo, CB_GETLBTEXTLEN, Some(WPARAM(i as usize)), None).0;
        if i < 0 || n < 0 {
            return String::new();
        }
        let mut buf = vec![0u16; n as usize + 1];
        let n = SendMessageW(combo, CB_GETLBTEXT, Some(WPARAM(i as usize)), Some(LPARAM(buf.as_mut_ptr() as isize))).0;
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}

unsafe fn item(hwnd: HWND, id: i32) -> HWND {
    unsafe { GetDlgItem(Some(hwnd), id).unwrap_or_default() }
}

unsafe fn text(hwnd: HWND, id: i32) -> String {
    unsafe {
        let mut buf = [0u16; 1024];
        let n = GetWindowTextW(item(hwnd, id), &mut buf);
        String::from_utf16_lossy(&buf[..n as usize]).trim().to_string()
    }
}

/// Show `bg` in the swatch and the hex label.
unsafe fn set_swatch(hwnd: HWND, bg: Rgb) {
    unsafe {
        let brush = CreateSolidBrush(colorref(bg));
        let old = ui(|u| {
            u.bg = bg;
            std::mem::replace(&mut u.swatch, brush)
        });
        if !old.is_invalid() {
            let _ = DeleteObject(old.into());
        }
        let _ = SetWindowTextW(item(hwnd, ID_BG), &HSTRING::from(config::hex(bg)));
        let _ = InvalidateRect(Some(item(hwnd, ID_SWATCH)), None, true);
    }
}

fn colorref([r, g, b]: Rgb) -> COLORREF {
    COLORREF(r as u32 | (g as u32) << 8 | (b as u32) << 16)
}

/// Read the window into a config; `Err` is a message for the status line.
unsafe fn read_settings(hwnd: HWND) -> std::result::Result<(Config, bool), String> {
    unsafe {
        let sel = |id| SendMessageW(item(hwnd, id), CB_GETCURSEL, None, None).0 as usize;
        let scene = SCENES[sel(ID_SCENE).min(SCENES.len() - 1)];
        let layout = match sel(ID_DISPLAY) {
            0 => Layout::Span,
            1 => Layout::Mirror,
            n => Layout::Monitor(n - 1),
        };
        let fps = text(hwnd, ID_FPS).parse().ok().filter(|n| (1..=MAX_FPS).contains(n)).ok_or(format!("Frame rate must be a number from 1 to {MAX_FPS}."))?;
        let glyph_scale = text(hwnd, ID_SCALE)
            .parse()
            .ok()
            .filter(|&x| config::valid_scale(x))
            .ok_or(format!("Glyph size must be a number from {MIN_SCALE} to {MAX_SCALE}."))?;
        let text_scale = text(hwnd, ID_TEXT_SCALE)
            .parse()
            .ok()
            .filter(|&x| config::valid_scale(x))
            .ok_or(format!("Text size must be a number from {MIN_SCALE} to {MAX_SCALE}."))?;
        let data_url = text(hwnd, ID_URL);
        if !data_url.is_empty() && !config::valid_url(&data_url) {
            return Err("The usage URL must start with http:// or https://".into());
        }
        let anim = text(hwnd, ID_ANIM);
        if scene == Scene::Anim && anim.is_empty() {
            return Err("Choose an animation file or folder.".into());
        }
        let photo = combo_text(item(hwnd, ID_PHOTO));
        if scene == Scene::Photo && photo.is_empty() {
            return Err("No photos in the photo folder: add some and press Rescan, or pick another folder.".into());
        }
        let mut look = config::PhotoLook::default();
        for (i, (f, (_, _, name, min, max))) in look.fields().into_iter().zip(config::LOOK_META).enumerate() {
            *f = text(hwnd, ID_LOOK + i as i32)
                .parse()
                .ok()
                .filter(|x| (min..=max).contains(x))
                .ok_or(format!("Photo {name} must be a number from {min} to {max}."))?;
        }
        let autostart = SendMessageW(item(hwnd, ID_AUTOSTART), BM_GETCHECK, None, None).0 as u32 == BST_CHECKED.0;
        Ok((Config { scene, anim, photo_dir: ui(|u| u.photo_dir.clone()), photo, look, fps, layout, bg: ui(|u| u.bg), data_url, glyph_scale, text_scale }, autostart))
    }
}

extern "system" fn settings_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_COMMAND => {
                match (wp.0 & 0xFFFF) as i32 {
                    ID_APPLY => match read_settings(hwnd) {
                        Ok((c, autostart)) => {
                            set_status("Applying...");
                            ui(|u| u.requests.push(Request::Apply(c, autostart)));
                        }
                        Err(e) => set_status(&e),
                    },
                    ID_CLOSE => {
                        let _ = DestroyWindow(hwnd);
                    }
                    ID_QUIT => ui(|u| u.requests.push(Request::Quit)),
                    id @ (ID_FILE | ID_FOLDER) => {
                        if let Some(p) = pick_path(hwnd, id == ID_FOLDER, w!("Folder of .txt frames")) {
                            let _ = SetWindowTextW(item(hwnd, ID_ANIM), &HSTRING::from(p));
                            combo_select(item(hwnd, ID_SCENE), 3);
                        }
                    }
                    ID_PHOTO_FOLDER => {
                        if let Some(p) = pick_path(hwnd, true, w!("Folder of photos")) {
                            ui(|u| u.photo_dir = p);
                            set_status(&fill_photos(hwnd, ""));
                            combo_select(item(hwnd, ID_SCENE), 2);
                        }
                    }
                    ID_RESCAN => set_status(&fill_photos(hwnd, &combo_text(item(hwnd, ID_PHOTO)))),
                    ID_PHOTO if (wp.0 >> 16) as u32 == CBN_SELCHANGE => combo_select(item(hwnd, ID_SCENE), 2),
                    ID_COLOUR => {
                        if let Some(c) = pick_colour(hwnd) {
                            set_swatch(hwnd, c);
                        }
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_CTLCOLORSTATIC if HWND(lp.0 as _) == item(hwnd, ID_SWATCH) => LRESULT(ui(|u| u.swatch).0 as isize),
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                let (font, swatch) = ui(|u| {
                    u.settings = HWND::default();
                    u.settings_closed = true;
                    (std::mem::take(&mut u.font), std::mem::take(&mut u.swatch))
                });
                let _ = DeleteObject(font.into());
                let _ = DeleteObject(swatch.into());
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// Standard open dialog for a `.txt` file, or a folder picker titled `title`.
unsafe fn pick_path(owner: HWND, folder: bool, title: PCWSTR) -> Option<String> {
    unsafe {
        // Initialise COM lazily only when a file/folder picker opens (harmless if already done).
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        if folder {
            dlg.SetOptions(dlg.GetOptions().ok()? | FOS_PICKFOLDERS).ok()?;
            let _ = dlg.SetTitle(title);
        } else {
            let types = [
                COMDLG_FILTERSPEC { pszName: w!("Text files"), pszSpec: w!("*.txt") },
                COMDLG_FILTERSPEC { pszName: w!("All files"), pszSpec: w!("*.*") },
            ];
            dlg.SetFileTypes(&types).ok()?;
        }
        dlg.Show(Some(owner)).ok()?; // cancelled -> Err
        let name = dlg.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = name.to_string().ok();
        CoTaskMemFree(Some(name.0 as _));
        path
    }
}

unsafe fn pick_colour(owner: HWND) -> Option<Rgb> {
    unsafe {
        let (bg, mut custom) = ui(|u| (u.bg, u.custom));
        let mut cc = CHOOSECOLORW {
            lStructSize: size_of::<CHOOSECOLORW>() as u32,
            hwndOwner: owner,
            rgbResult: colorref(bg),
            lpCustColors: custom.as_mut_ptr(),
            Flags: CC_RGBINIT | CC_FULLOPEN,
            ..Default::default()
        };
        let ok = ChooseColorW(&mut cc).as_bool();
        ui(|u| u.custom = custom);
        let c = cc.rgbResult.0;
        ok.then_some([c as u8, (c >> 8) as u8, (c >> 16) as u8])
    }
}
