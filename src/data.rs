//! Background fetch of usage data (JSON over HTTP) for the on-screen overlay.

use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Networking::WinHttp::*;
use windows::core::*;

/// Shared pause gate for feed threads: skips fetches while paused/locked/display off and wakes
/// promptly on resume so stale data is refreshed right away.
pub struct Pause {
    paused: Mutex<bool>,
    cv: Condvar,
}

impl Pause {
    pub fn new() -> Arc<Self> {
        Arc::new(Pause { paused: Mutex::new(false), cv: Condvar::new() })
    }

    pub fn set(&self, paused: bool) {
        let mut p = self.paused.lock().unwrap();
        if *p != paused {
            *p = paused;
            if !paused {
                self.cv.notify_all();
            }
        }
    }

    /// Wake sleeping feed threads (e.g. so a retired feed exits promptly).
    pub fn wake(&self) {
        let _p = self.paused.lock().unwrap();
        self.cv.notify_all();
    }
}

/// One account's usage, from an object like
/// `{"weekly_used": 88.0, "weekly_pace": 98.7, "five_hour_used": 0.0, "weekly_reset_in_h": 2.2}`.
#[derive(PartialEq)]
pub struct Usage {
    pub name: String,
    pub weekly: f64,
    pub pace: f64,
    pub five_hour: f64,
    pub reset_h: f64,
}

/// Latest data plus the last fetch error, if the most recent fetch failed.
#[derive(Default)]
pub struct Feed {
    pub usage: Vec<Usage>,
    pub error: Option<String>,
    /// Incremented whenever the displayed data changes, so the text layer is only rebuilt then.
    pub generation: u64,
}

/// Start a thread that fetches `url` now and then every `interval`. Skips fetches while `pause`
/// is set and fetches promptly on resume if `interval` has elapsed. Checks that the returned feed
/// is still alive before each fetch and exits once dropped.
pub fn spawn(url: String, interval: Duration, pause: Arc<Pause>) -> Arc<Mutex<Feed>> {
    let feed = Arc::new(Mutex::new(Feed::default()));
    let out: Weak<Mutex<Feed>> = Arc::downgrade(&feed);
    std::thread::spawn(move || {
        let mut last_fetch: Option<Instant> = None;
        let mut client: Option<Client> = None;
        loop {
            {
                let mut p = pause.paused.lock().unwrap();
                loop {
                    if out.strong_count() == 0 {
                        return;
                    }
                    if *p {
                        p = pause.cv.wait(p).unwrap();
                        continue;
                    }
                    match last_fetch {
                        Some(t) => {
                            let rem = interval.saturating_sub(t.elapsed());
                            if rem.is_zero() {
                                break;
                            }
                            let (guard, _) = pause.cv.wait_timeout(p, rem).unwrap();
                            p = guard;
                        }
                        None => break,
                    }
                }
            }
            if out.strong_count() == 0 {
                return;
            }
            let result = fetch(&mut client, &url).map_err(describe).and_then(|body| parse(&body));
            last_fetch = Some(Instant::now());
            let Some(out) = out.upgrade() else { return };
            let mut f = out.lock().unwrap();
            match result {
                Ok(usage) => {
                    if f.usage != usage || f.error.is_some() {
                        f.usage = usage;
                        f.error = None;
                        f.generation += 1;
                    }
                }
                Err(e) => {
                    crate::log!("data: {e}");
                    if f.error.as_deref() != Some(e.as_str()) {
                        f.error = Some(e);
                        f.generation += 1;
                    }
                }
            }
            drop(f);
            drop(out);
        }
    });
    feed
}

/// Every top-level member that looks like a usage object (has `weekly_used`), sorted by name.
fn parse(body: &str) -> std::result::Result<Vec<Usage>, String> {
    let v: serde_json::Value = serde_json::from_str(body).map_err(|e| format!("bad JSON: {e}"))?;
    let obj = v.as_object().ok_or("response is not a JSON object")?;
    let num = |a: &serde_json::Value, k: &str| a.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0);
    let usage: Vec<Usage> = obj
        .iter()
        .filter(|(_, a)| a.get("weekly_used").is_some_and(|x| x.is_number()))
        .map(|(k, a)| Usage {
            name: k.clone(),
            weekly: num(a, "weekly_used"),
            pace: num(a, "weekly_pace"),
            five_hour: num(a, "five_hour_used"),
            reset_h: num(a, "weekly_reset_in_h"),
        })
        .collect();
    if usage.is_empty() { Err("no usage entries in response".into()) } else { Ok(usage) }
}

/// WinHTTP errors carry no system message text, so name the common ones.
fn describe(e: Error) -> String {
    match e.code().0 as u32 & 0xFFFF {
        12002 => "timed out".into(),
        12007 => "host not found".into(),
        12029 => "cannot connect".into(),
        12030 => "connection dropped".into(),
        _ if e.message().is_empty() => format!("error 0x{:08X}", e.code().0),
        _ => e.message(),
    }
}

/// WinHTTP handle that closes itself.
struct Handle(*mut core::ffi::c_void);

impl Handle {
    fn ok(self) -> Result<Self> {
        if self.0.is_null() { Err(Error::from_thread()) } else { Ok(self) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

/// Reusable WinHTTP session and connection for one URL. `conn` is declared before `_session`
/// so Rust drops the connection handle before its parent session handle.
struct Client {
    conn: Handle,
    _session: Handle,
    object: Vec<u16>,
    flags: WINHTTP_OPEN_REQUEST_FLAGS,
}

impl Client {
    fn connect(url: &str) -> Result<Self> {
        unsafe {
            let wurl: Vec<u16> = url.encode_utf16().collect();
            let mut host = [0u16; 256];
            let mut path = [0u16; 2048];
            let mut extra = [0u16; 2048];
            let mut uc = URL_COMPONENTS {
                dwStructSize: size_of::<URL_COMPONENTS>() as u32,
                lpszHostName: PWSTR(host.as_mut_ptr()),
                dwHostNameLength: host.len() as u32,
                lpszUrlPath: PWSTR(path.as_mut_ptr()),
                dwUrlPathLength: path.len() as u32,
                lpszExtraInfo: PWSTR(extra.as_mut_ptr()),
                dwExtraInfoLength: extra.len() as u32,
                ..Default::default()
            };
            WinHttpCrackUrl(&wurl, 0, &mut uc)?;
            // Path plus query string, NUL-terminated.
            let mut object: Vec<u16> = path[..uc.dwUrlPathLength as usize].to_vec();
            object.extend_from_slice(&extra[..uc.dwExtraInfoLength as usize]);
            object.push(0);

            let session = Handle(WinHttpOpen(w!("asciiwallpaper"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0)).ok()?;
            WinHttpSetTimeouts(session.0, 5000, 5000, 5000, 5000)?;
            let conn = Handle(WinHttpConnect(session.0, PCWSTR(host.as_ptr()), uc.nPort, 0)).ok()?;
            let flags = if uc.nScheme == WINHTTP_INTERNET_SCHEME_HTTPS { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) };
            Ok(Client { conn, _session: session, object, flags })
        }
    }

    /// GET `self.object` over the open connection. 5 s timeouts; non-200 is an error.
    fn get(&self) -> Result<String> {
        unsafe {
            let req = Handle(WinHttpOpenRequest(self.conn.0, w!("GET"), PCWSTR(self.object.as_ptr()), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), self.flags)).ok()?;
            WinHttpSendRequest(req.0, None, None, 0, 0, 0)?;
            WinHttpReceiveResponse(req.0, std::ptr::null_mut())?;

            let mut status = 0u32;
            let mut len = size_of::<u32>() as u32;
            WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(&mut status as *mut u32 as *mut _),
                &mut len,
                std::ptr::null_mut(),
            )?;
            if status != 200 {
                return Err(Error::new(E_FAIL, format!("HTTP {status}")));
            }

            let mut body = Vec::new();
            loop {
                let mut avail = 0u32;
                WinHttpQueryDataAvailable(req.0, &mut avail)?;
                if avail == 0 {
                    break;
                }
                let start = body.len();
                body.resize(start + avail as usize, 0);
                let mut read = 0u32;
                WinHttpReadData(req.0, body[start..].as_mut_ptr() as *mut _, avail, &mut read)?;
                body.truncate(start + read as usize);
            }
            Ok(String::from_utf8_lossy(&body).into_owned())
        }
    }
}

/// GET `url`, reusing `client` across fetches and recreating it on error.
fn fetch(client: &mut Option<Client>, url: &str) -> Result<String> {
    if let Some(c) = client.as_ref() {
        match c.get() {
            Ok(body) => return Ok(body),
            Err(_) => *client = None,
        }
    }
    let c = Client::connect(url)?;
    let res = c.get();
    if res.is_ok() {
        *client = Some(c);
    }
    res
}
