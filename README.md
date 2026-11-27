# asciiwallpaper

A tiny native Windows live wallpaper: ASCII scenes (a big-digit clock, a spinning sphere, swaying flowers, frame-file animations) rendered with
Direct3D 11 behind the desktop icons. Written in Rust with only the `windows` crate. The
aim is to use far less than browser-based wallpapers: it redraws once a second, sleeps in
between, and pauses while a fullscreen app is in front.

## Build

```
cargo build --release
```

The binary is `target\release\asciiwallpaper.exe` (about 160 KB). Release builds use the
Windows subsystem, so they open no console window.

## Run

```
target\release\asciiwallpaper.exe            # run silently in the background
target\release\asciiwallpaper.exe --console  # same, plus a console window with logs (Ctrl+C stops it)
cargo run                                    # debug build, logs to the current console
```

Only one instance runs at a time; a second launch exits straight away.

### Scene

| Flag | Result |
|---|---|
| *(none)* or `--scene clock` | Big-digit `HH:MM:SS` clock. Redraws once a second. |
| `--scene sphere` | A shaded ASCII sphere spinning on a tilted axis, with a soft glow behind it. Redraws at 15 fps by default (about 1% of one CPU core). |
| `--scene photo` | A photo from the photo folder in coloured ASCII in the bottom-right corner, swaying gently with a slow wind ripple. Redraws at `--fps`. |
| `--photo NAME` | Show that photo: a file name in the photo folder (`--photo oriental-stargazer.webp`) or a path to any image. Implies `--scene photo`. |
| `--photo-size N` | Photo height, % of the screen height (5-100, default 56). |
| `--photo-x N`, `--photo-y N` | Photo centre, % across the screen and % down to the taskbar (0-100, default 82 and 70). |
| `--photo-dark N` | Darkness threshold, % brightness (0-100, default 0 = off): photo areas darker than this go blank. Use it to drop a dark background. |
| `--photo-sway N`, `--photo-wind N` | Stem sway and wind ripple, as multiples of the default (0-10, default 1; 0 = still). |

`--fps N` sets the frame rate of animated scenes, from 1 to 30 (default 15). CPU use scales
roughly with it. It has no effect on the clock, which always redraws once a second.

Tuning constants (sphere size, light direction, spin speed, glow) are at the top of the
sphere section in `src/scene.rs`. The photo scenes' (auto-crop, placement, background dimming, sway) are at the top of
`src/photo.rs`.

Photos are read from the photo folder: by default the nearest `refimage` folder in or above the
program's folder (the project's `refimage/` when running from `target
elease`), or any folder
chosen in settings. Formats: bmp, gif, jpg, png, tif, webp, jxr. No rebuild is needed: add files,
press Rescan in settings, pick one and Apply. Each photo
is cropped automatically to its bright subject, and green, dark areas are dimmed, which suits
flowers on foliage. Cut-out PNGs with a transparent background work best.

### Glyph size

`--scale X` (or Glyph size in settings) shrinks the characters, from 1 (the default size) down
to 0.01. The grid fills the same screen with more, smaller cells, so the clock and animations get
smaller while the sphere keeps its size and gains detail.

`--text-scale X` (or Text size in settings, same range) sizes the usage overlay separately. It
is drawn as its own layer on top of the scene, so it stays readable however small the scene
glyphs are. The font is rasterised
once at full size; smaller glyphs are drawn from its mipmaps, so they keep their shape.

Cells are whole pixels and at least one pixel wide, so the size moves in small steps and stops
shrinking around 0.08 (a 1x2-pixel cell at the default font size); smaller values look the same.
Small sizes cost more: on one 1920x1080 monitor at 15 fps the sphere uses about 1.5% of a CPU
core at 0.25, 4.5% at 0.1 and 7% at 0.05, against under 1% at 1.

### Animations

`--anim PATH` plays a frame-file animation at `--fps` (default 15), looping and centred.
`PATH` is either:

- a folder of `.txt` files, one frame each, played in file-name order (`0001.txt`, `0002.txt`, ...), or
- one text file with frames separated by lines reading exactly `---frame---`.

Frames are plain text. Printable ASCII is drawn as is, tabs expand to 8 columns, and any other
character shows as `?`. ANSI colour codes set per-character colours: 24-bit
(`ESC[38;2;R;G;Bm`), 256-colour (`ESC[38;5;Nm`), the 16 basic colours, backgrounds (`48`/`4x`)
and reset (`ESC[0m`). Other escape sequences are ignored. Text without a colour is light
grey on the `--bg` colour. Backgrounds blend between cells, so a coloured background block
has soft edges. A file with a single frame is shown as a still image.

`tools/video2ascii.py` turns any video, GIF or image into frame files (needs ffmpeg and
ffprobe on PATH):

```
python tools/video2ascii.py clip.mp4 frames --cols 120 --fps 15 --color
target\release\asciiwallpaper.exe --anim frames --fps 15
```

Options: `--cols` (width in characters), `--fps` (sampling rate; match it when playing),
`--color` (keep source colours), `--invert` (for dark-on-light sources), `--max-frames`.
Frames are loaded into memory at startup: at 120x34 characters each frame is about 40 KB,
so a 10-second loop at 15 fps is around 6 MB.

### Usage overlay

`--data URL` fetches a JSON document over HTTP(S) once a minute and shows usage in the
bottom-left corner, above the taskbar. Every top-level member with a numeric `weekly_used`
becomes one line:

```json
{"claude": {"weekly_used": 88.0, "weekly_pace": 98.7, "five_hour_used": 0.0, "weekly_reset_in_h": 2.2}}
```

```
claude [#################-|]  88%  pace  99%  5h   0%  reset 2.2h
```

`#` is weekly usage and `|` marks the pace. The bar is green at or under pace and amber
over it. If a fetch fails, the last good data stays up with a red `usage (stale): <reason>`
line above it. The fetch runs on its own thread with WinHTTP and 5 s timeouts, so a slow
server never stalls drawing.

### Preview

`--preview` draws in a normal topmost window instead of behind the desktop icons, which is
handy for trying out scenes when the desktop is covered. Combine it with `--monitor N`, and
stop it with `--quit` as usual.

### Layout

| Flag | Result |
|---|---|
| *(none)* or `--span` | One canvas across all monitors (32:9 on two 16:9 screens). The clock is centred on the whole canvas. |
| `--monitor N` | Only monitor N (1 = leftmost, counting left to right). The other monitors keep the normal wallpaper. |
| `--mirror` | Each monitor gets its own window with the same picture, centred on that monitor. |

### Colours

`--bg RRGGBB` sets the background colour as hex, e.g. `--bg 102030`. The default is black.
In PowerShell, leave out the `#` or quote it (`--bg '#102030'`); otherwise PowerShell reads
it as the start of a comment.

Layout changes (resolution, monitors added or removed) are picked up on the next tick. With
`--monitor N`, if monitor N goes away the program exits and restores the wallpaper.

## Settings

A tray icon (a green `@`) appears while the wallpaper runs. Click it, with either button, to
open the settings window:

- Scene (clock, sphere, photo or animation), with File... and Folder... pickers for animations;
  Photo list with Folder... and Rescan
- Photo place (size, x, y) and Photo look (darkness threshold, sway, wind)
- Frame rate
- Glyph size and text size (see below)
- Display: span all monitors, mirror on each, or one monitor only
- Background colour (Windows colour picker)
- Usage URL for the overlay (empty hides it)
- Start with Windows (a per-user `Run` registry entry; no admin rights needed)

Apply switches to the new settings straight away and saves them to
`%APPDATA%\asciiwallpaper\config.json`. If they can't be applied (say, the animation path
doesn't exist), the old settings keep running and the window says why. Quit wallpaper
stops the program.

Starting the program again while it runs opens the running copy's settings window. Command-line
flags override the saved settings for that run only. If the saved settings can't load at
startup, the wallpaper falls back to the clock and opens the settings window with the reason.

On Windows 11, new tray icons start in the overflow area (the `^` next to the clock). Drag the
icon onto the taskbar to keep it visible.

## Stop

```
target\release\asciiwallpaper.exe --quit
```

Or use Quit wallpaper in the settings window. `--quit` signals the running instance through a named event (`Local\AsciiWallpaperQuit`). The
instance destroys its window and re-applies the current wallpaper so the desktop isn't
left black. Ctrl+C or closing the console does the same when started with `--console` or
as a debug build. As a last resort, `taskkill /im asciiwallpaper.exe /f` works, but the
desktop then stays black until the wallpaper is next repainted (e.g. re-select it in
Settings).

## How it works

- **Embedding**: sends `0x052C` to `Progman`. On Windows 11 24H2+ the icon view
  (`SHELLDLL_DefView`) is a child of Progman; our window becomes a child of Progman
  z-ordered just below it. On older builds it becomes a child of the top-level `WorkerW`
  behind the icons. Span uses one child window over the parent's client area (all monitors);
  `--monitor` and `--mirror` use one child window per monitor, each with its own swapchain
  on a shared D3D11 device.
- **Rendering**: a GDI-rasterised Consolas atlas (16x8 glyphs, R8) and three small grid
  textures per window: glyph (one ASCII byte per cell), text colour and background colour
  (RGBA8 per cell). One fullscreen triangle, and the pixel shader maps
  pixel → cell → glyph → atlas texel. Background colours are sampled bilinearly, so they
  blend into smooth gradients between cells. Each frame is three small uploads, one draw
  and `Present`.
- **Pacing**: a high-resolution waitable timer (with `MsgWaitForMultipleObjects`) wakes the
  program for the next frame: the next wall-clock second for the clock, every 1/fps s for
  animated scenes.
- **Pause**: every 2 s it checks `SHQueryUserNotificationState`. It stops rendering for
  fullscreen apps and games, presentation mode, the lock screen and the screensaver.
- **Memory**: after the first frame the startup pages are released (`SetProcessWorkingSetSize`).
  Most of the remaining private commit is the GPU driver's own allocations.

Constants (font size, clock colour, frame rate, poll interval) are at the top of `src/main.rs`.

## Known limitations

- If Explorer restarts, the window is destroyed with its parent and the program exits
  (it does not re-embed).
- Pause is global: a fullscreen app on any monitor pauses the clock on every monitor.
- The font size uses the system DPI at startup. Changing display scaling needs a restart.
  Resolution and layout changes are picked up on the next tick.
- If the GPU device is lost (driver update, TDR), the program exits and restores the wallpaper.
- Restoring re-applies the path from `SPI_GETDESKWALLPAPER`, which suits a static picture.
  Slideshow or Spotlight users may see the current image re-applied as a static one until
  the next change.
- In span mode on two side-by-side monitors, the centre of the canvas is the seam between
  them, so the clock straddles the bezel.
