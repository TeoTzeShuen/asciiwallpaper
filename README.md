# asciiwallpaper

An attempt at the most efficient ASCII live wallpaper possible on Windows.

Live wallpapers usually run on a browser engine, which costs hundreds of megabytes and a steady
slice of CPU and GPU, just to animate a background nobody is looking at most of the time. This
is the opposite approach: a small native program in Rust (only the `windows` crate) that draws
ASCII scenes with Direct3D 11 behind the desktop icons, does as little work as it can per frame,
and does no work at all when nothing changes or nobody can see it.

Every optimisation in it was profiled before and after; see [Benchmarks](#benchmarks).

## Features

- **Scenes**: a big-digit clock, a shaded sphere spinning on a tilted axis with a soft glow, any
  photo turned into coloured ASCII (gently swaying in the wind), and frame-file animations with
  ANSI colours. `tools/video2ascii.py` turns any video, GIF or image into frames.
- **Behind the icons**: embeds into the desktop like a real wallpaper (Windows 11 24H2+ and older
  layouts) and restores your normal wallpaper on exit.
- **Multi-monitor**: one canvas across all monitors, the same picture on each, or one monitor only.
- **Glyph size from 1 down to 0.01**: smaller glyphs give more, finer cells. Glyphs come from one
  full-size font atlas with mipmaps, so small characters keep their shape.
- **Usage overlay**: an optional line of usage bars from a JSON URL, drawn on its own text layer
  above the taskbar.
- **Settings window** from a tray icon: live Apply, saved per user, Start with Windows.
- **Does nothing when it can**: still scenes draw once; nothing redraws while a fullscreen app,
  presentation mode, the lock screen or the screensaver is up; no timer at all while the display
  is off or the session is locked.

## Benchmarks

Measured on one 1920x1080 monitor (Ryzen 5 5600, RTX 4060, Windows 11), with the usage overlay
on, glyph size 0.25 and 24 fps unless the scenario says otherwise. "Before" is the code before the
performance pass (mean of 2 runs); "after" is the current code. Each run measures 20 s after a 6 s
warm-up.

| Scenario | CPU before | CPU after | Change | % of one core (after) | GPU 3D | Working set | Private |
|---|---:|---:|---:|---:|---:|---:|---:|
| Clock | 3.1 | 2.3 | -28% | 0.07% | 0.2% | 8.5 MB | 56.0 MB |
| Photo, swaying (24 fps) | 82.4 | 53.8 | -35% | 1.5% | 4.4% | 9.0 MB | 55.4 MB |
| Photo, still | 83.6 | 1.6 | -98% | 0.04% | 0% | 3.8 MB | 56.1 MB |
| Photo, glyph 0.05 (15 fps) | 343.1 | 194.7 | -43% | 5.6% | 7.0% | 20.4 MB | 81.0 MB |
| Sphere (24 fps) | 54.8 | 25.9 | -53% | 0.7% | 4.4% | 9.6 MB | 55.3 MB |
| Sphere, glyph 0.05 (15 fps) | 187.5 | 50.4 | -73% | 1.4% | 6.7% | 19.8 MB | 81.7 MB |
| Sphere, mirrored on 2 monitors | 94.1 | 44.5 | -53% | 1.3% | 7.4% | 10.5 MB | 59.6 MB |
| Animation, 30 frames 160x45 colour | 34.6 | 25.1 | -27% | 0.7% | 3.9% | 9.9 MB | 56.4 MB |
| Animation, 1 frame | 2.9 | 1.8 | -40% | 0.05% | 0% | 4.5 MB | 56.4 MB |

CPU is in **megacycles per second** of the whole process, from `QueryProcessCycleTime`. The
usual "CPU time" counter is useless for a program like this: Windows charges CPU time in
15.6 ms clock ticks, so a thread that wakes on a precise timer and finishes between ticks gets
charged almost nothing, and the same scene read 0% in one run and 14% in the next. "% of one
core" divides by the 3.5 GHz base clock. GPU 3D is the process's share of the GPU's 3D engine.

About 1-2 Mcycles/s and ~70 wake-ups per second are the floor for any process holding a
Direct3D device on this machine (the GPU driver's own threads), and most of the ~56 MB private
memory is the NVIDIA driver's allocation, not ours. What the pass changed:

- Still photos and one-frame animations draw once; the usage text is rebuilt and uploaded only
  when its data changes; the monitor layout is re-read only on display-change messages.
- The photo's wind ripple uses a noise lattice computed once per frame instead of hashing per
  cell, and is skipped when wind is 0.
- The sphere's surface comes from a precomputed table plus per-cell geometry cached per grid
  size (one in about 250 sphere cells differs by one shading step from the old exact noise).
- Each cell's glyph is packed into the colour texture's spare byte, and the pixel shader skips
  blank cells.
- No timer at all while the display is off or the session is locked; no network fetches while
  paused.
- Full-resolution photo pixels are freed after fitting; animation frames are stored flat.
- Mirrored monitors of the same size render once and copy the frame.
- Shaders are compiled at build time, so the 4.7 MB shader compiler DLL is never loaded.

## Build

```
cargo build --release
```

Needs the Rust MSVC toolchain and the Windows 10/11 SDK: `build.rs` compiles the HLSL shader with
the SDK's `fxc.exe` (it picks the newest under `C:\Program Files (x86)\Windows Kits\10\bin\<version>\x64`).
The binary is `target\release\asciiwallpaper.exe` (about 480 KB). Release builds use the
Windows subsystem, so they open no console window.

## Run

```
target\release\asciiwallpaper.exe            # run silently in the background
target\release\asciiwallpaper.exe --console  # same, plus a console window with logs (Ctrl+C stops it)
cargo run                                    # debug build, logs to the current console
```

Only one instance runs at a time; a second launch opens the running copy's settings window.

### Scene

| Flag | Result |
|---|---|
| *(none)* or `--scene clock` | Big-digit `HH:MM:SS` clock. Redraws once a second. |
| `--scene sphere` | A shaded ASCII sphere spinning on a tilted axis, with a soft glow behind it. Redraws at `--fps`. |
| `--scene photo` | A photo from the photo folder in coloured ASCII in the bottom-right corner, swaying gently with a slow wind ripple. Redraws at `--fps`, or only when needed if sway and wind are 0. |
| `--photo NAME` | Show that photo: a file name in the photo folder (`--photo flower.png`) or a path to any image. Implies `--scene photo`. |
| `--photo-size N` | Photo height, % of the screen height (5-100, default 56). |
| `--photo-x N`, `--photo-y N` | Photo centre, % across the screen and % down to the taskbar (0-100, default 82 and 70). |
| `--photo-dark N` | Darkness threshold, % brightness (0-100, default 0 = off): photo areas darker than this go blank. Use it to drop a dark background. |
| `--photo-sway N`, `--photo-wind N` | Stem sway and wind ripple, as multiples of the default (0-10, default 1; 0 = still). |

`--fps N` sets the frame rate of animated scenes, from 1 to 30 (default 15). CPU use scales
roughly with it. It has no effect on the clock, which always redraws once a second, or on still
scenes, which draw once and then only when something changes.

Tuning constants (sphere size, light direction, spin speed, glow) are at the top of the
sphere section in `src/scene.rs`. The photo scene's (auto-crop, placement, background dimming,
sway) are at the top of `src/photo.rs`.

Photos are read from the photo folder: by default the nearest `refimage` folder in or above the
program's folder (create `refimage/` in the project to use it when running from
`target\release`; it is git-ignored, and no photos ship with the repo), or any folder chosen in
settings. Formats: bmp, gif, jpg, png, tif, webp, jxr. No rebuild is needed: add files,
press Rescan in settings, pick one and Apply. Each photo is cropped automatically to its bright
subject, and green, dark areas are dimmed, which suits flowers on foliage. Cut-out PNGs with a
transparent background work best.

### Glyph size

`--scale X` (or Glyph size in settings) shrinks the characters, from 1 (the default size) down
to 0.01. The grid fills the same screen with more, smaller cells, so the clock and animations get
smaller while the sphere keeps its size and gains detail.

`--text-scale X` (or Text size in settings, same range) sizes the usage overlay separately. It
is drawn as its own layer on top of the scene, so it stays readable however small the scene
glyphs are. The font is rasterised once at full size; smaller glyphs are drawn from its mipmaps,
so they keep their shape.

Cells are whole pixels and at least one pixel wide, so the size moves in small steps and stops
shrinking around 0.08 (a 1x2-pixel cell at the default font size); smaller values look the same.
Small sizes cost more, since there are more cells to fill: see [Benchmarks](#benchmarks).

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
Frames are loaded into memory at startup, stored flat: one byte per character, plus colours
only for frames that use them.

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
server never stalls drawing. It skips fetches while the wallpaper is paused and fetches
straight away on resume if the data is stale.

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

Layout changes (resolution, monitors added or removed, taskbar moved) are picked up when Windows
reports them, with a 2 s check as a fallback. With `--monitor N`, if monitor N goes away the
program exits and restores the wallpaper.

## Settings

A tray icon (a green `@`) appears while the wallpaper runs. Click it, with either button, to
open the settings window:

- Scene (clock, sphere, photo or animation), with File... and Folder... pickers for animations;
  Photo list with Folder... and Rescan
- Photo place (size, x, y) and Photo look (darkness threshold, sway, wind)
- Frame rate
- Glyph size and text size
- Display: span all monitors, mirror on each, or one monitor only
- Background colour (Windows colour picker)
- Usage URL for the overlay (empty hides it)
- Start with Windows (a per-user `Run` registry entry; no admin rights needed)

Apply switches to the new settings straight away and saves them to
`%APPDATA%\asciiwallpaper\config.json`. If they can't be applied (say, the animation path
doesn't exist), the old settings keep running and the window says why. Quit wallpaper
stops the program.

Command-line flags override the saved settings for that run only. If the saved settings can't
load at startup, the wallpaper falls back to the clock and opens the settings window with the
reason.

On Windows 11, new tray icons start in the overflow area (the `^` next to the clock). Drag the
icon onto the taskbar to keep it visible.

## Stop

```
target\release\asciiwallpaper.exe --quit
```

Or use Quit wallpaper in the settings window. `--quit` signals the running instance through a
named event (`Local\AsciiWallpaperQuit`). The instance destroys its window and re-applies the
current wallpaper so the desktop isn't left black. Ctrl+C or closing the console does the same
when started with `--console` or as a debug build. As a last resort,
`taskkill /im asciiwallpaper.exe /f` works, but the desktop then stays black until the wallpaper
is next repainted (e.g. re-select it in Settings).

## How it works

- **Embedding**: sends `0x052C` to `Progman`. On Windows 11 24H2+ the icon view
  (`SHELLDLL_DefView`) is a child of Progman; our window becomes a child of Progman
  z-ordered just below it. On older builds it becomes a child of the top-level `WorkerW`
  behind the icons. Span uses one child window over the parent's client area (all monitors);
  `--monitor` and `--mirror` use one child window per monitor, each with its own flip-model
  swapchain on one shared D3D11 device.
- **Rendering**: a GDI-rasterised Consolas atlas (16x8 glyphs, R8, with mipmaps) and small grid
  textures per window: text colour with the glyph byte in its alpha, background colour, and the
  same for the overlay's text layer. One fullscreen triangle; the precompiled pixel shader maps
  pixel → cell → glyph → atlas texel, reading cell sizes from a constant buffer, and skips blank
  cells. Background colours are sampled bilinearly, so they blend into smooth gradients between
  cells. The background and text grids are uploaded only when they change.
- **Pacing**: each scene has a cadence. Animated scenes wake on a high-resolution waitable timer
  every 1/fps s; the clock wakes on a coalescable timer at the next wall-clock second; still
  scenes set no frame timer and redraw only on a change (resume, layout change, Apply, new usage
  data). The timer is re-armed only when its deadline changes.
- **Pause**: every 2 s it checks `SHQueryUserNotificationState` and stops rendering for
  fullscreen apps and games, presentation mode, the lock screen and the screensaver. Display
  power and session lock notifications put it fully to sleep: no timer until they end.
- **Memory**: after the first frame, after Apply and after the settings window closes, unused
  pages are handed back (`SetProcessWorkingSetSize`). COM starts only when a picker dialog opens.
  Most of the remaining private commit is the GPU driver's own allocations.

Constants (font size, clock colour, poll interval) are at the top of `src/main.rs`.

## Known limitations

- If Explorer restarts, the window is destroyed with its parent and the program exits
  (it does not re-embed).
- Pause is global: a fullscreen app on any monitor pauses the wallpaper on every monitor.
- The font size uses the system DPI at startup. Changing display scaling needs a restart.
- If the GPU device is lost (driver update, TDR), the program exits and restores the wallpaper.
- Restoring re-applies the path from `SPI_GETDESKWALLPAPER`, which suits a static picture.
  Slideshow or Spotlight users may see the current image re-applied as a static one until
  the next change.
- In span mode on two side-by-side monitors, the centre of the canvas is the seam between
  them, so the clock straddles the bezel.

## License

MIT, see [LICENSE](LICENSE).
