# Handoff: asciiwallpaper

**Last updated:** 2026-11-27 on TS-Desktop (branch `main`, last commit `ad42164`)

## Goal
A native Windows live wallpaper (Rust + Direct3D 11, behind the desktop icons) that draws ASCII
scenes far more cheaply than Wallpaper Engine's web wallpapers. Design work is ongoing; the engine
side is in good shape.

## State now
- Works, verified on this machine (Windows 11 26300, 2x 1920x1080, NVIDIA):
  - Desktop embedding (24H2+ Progman layout), clean exit restores the wallpaper.
  - Scenes: big-digit clock, spinning shaded sphere, photo scene (`--scene photo`,
    `--photo NAME|PATH`; images read at load time from the photo folder, default the nearest
    `refimage/` above the exe; settings has a Photo list, Folder... and Rescan, plus Photo place
    (size, x, y) and Photo look (darkness threshold, sway, wind); coloured ASCII, auto-cropped),
    frame-file animations (`--anim`, ANSI colours).
  - Layouts: span / mirror / one monitor. Per-cell colours, background colour, fps 1-30.
  - Glyph size 0.01-1 (mipmapped atlas) and a separate text size for the usage overlay layer.
  - Usage overlay from a JSON URL (WinHTTP thread, every 60 s), above the taskbar.
  - Tray icon -> native settings window; Apply is live and saves to
    `%APPDATA%\asciiwallpaper\config.json`; Start with Windows (HKCU Run key).
- Cost: about 4-6 MB resident and 0-2% of one core at default sizes; small glyph sizes cost more
  (sphere about 7% of a core at 0.05). A photo scene about 0.2% at glyph size 0.2 / 24 fps.
- Uncommitted: photo scene (new `src/photo.rs`, `refimage/`, config/main/ui wiring, README) and
  this file. Owner's saved config may still say `"scene": "flower"` (gone; falls back to clock).
- Not synced: `target/` (rebuild with cargo). The owner's config lives in `%APPDATA%`, per machine.

## Open / next
1. Owner's call: should the big-digit clock follow Text size (readable at small glyph sizes) or
   keep following Glyph size as now?
2. More design work (owner drives this): scenes, colours, light angle on the sphere. Flower: a
   procedural version was rejected as not photographic; now a photo scene. Owner to judge the
   look; placement, darkness threshold and motion are now settings (`config::PhotoLook`,
   table `LOOK_META`), the rest are constants at the top of `src/photo.rs`. The subject key
   and foliage dimming are tuned for pink/white flowers on green; cut-out PNGs work best.
3. Untested: pre-24H2 WorkerW path, a real mouse click on the tray icon (simulated message works),
   the colour/file picker dialogs, live resolution change, slideshow/Spotlight wallpaper restore.
4. Known limits: Explorer restart exits the program (no re-embed); pause is global across
   monitors; display-scaling changes need a restart; non-ASCII in animations shows `?` (block
   characters would need extra atlas glyphs); animation freezes while a picker dialog is open.

## Decisions and gotchas
- Native app instead of a Wallpaper Engine web/scene wallpaper: Chromium costs hundreds of MB.
  About 50 MB private commit is the NVIDIA driver floor for any D3D11 device, not ours.
- Glyph scaling: GDI tiny fonts were tried first and dropped (integer sizes, wrong proportions,
  floor ~2 px). Now one full-size atlas + mips; cells stay whole pixels, floor 1x2 px (~0.08).
- Cell background is sampled bilinearly (smooth glow), so hard-edged per-cell backgrounds blur.
- Testing on this machine: the owner uses the app, so their `config.json` exists. Back it up
  before any test that presses Apply, and restore it after. Running a second copy opens the
  first copy's settings; `--quit` stops whichever copy is running, including the owner's.
- Use `--preview` (topmost window) to see output when the desktop is covered by windows.
- Testing the settings window from PowerShell: find it with `FindWindowW(class, IntPtr.Zero)`;
  click buttons with BM_CLICK. Cross-process GetWindowText returns empty for its controls.
- Python patch scripts: don't embed Windows paths with `\a`, `\r` in normal strings (turned into
  control characters twice). PowerShell P/Invoke: pass `[NullString]::Value`, not `$null`.

## Run and test
- Build: `cargo build --release` (no tests; check with `cargo clippy --release`, no warnings expected).
- Run: `target\release\asciiwallpaper.exe` (uses saved settings; flags override for one run).
- Debug logs: `cargo run -- <flags>` or the release exe with `--console`.
- Stop: `target\release\asciiwallpaper.exe --quit` or Quit in the settings window.
- Convert video/GIF to frames: `python tools/video2ascii.py in.mp4 frames --color` (needs ffmpeg).

## Pointers
- `src/main.rs`: startup, render loop, desktop embedding, applying settings.
- `src/render.rs`: D3D11, atlas/mips, shader (scene layer + text layer).
- `src/scene.rs`: clock, sphere, usage overlay. `src/photo.rs`: photo scene (folder, WIC
  decode, auto-crop, sway). `src/anim.rs`: frame files and ANSI parsing.
- `src/config.rs`: settings, config file, flags, autostart. `src/ui.rs`: tray and settings window.
- `src/data.rs`: WinHTTP fetch and JSON parsing. `README.md`: user-facing docs for every flag.
