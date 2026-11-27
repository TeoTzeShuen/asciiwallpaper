# asciiwallpaper

A tiny native Windows live wallpaper: an ASCII big-digit clock (`HH:MM:SS`) rendered with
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

## Stop

```
target\release\asciiwallpaper.exe --quit
```

This signals the running instance through a named event (`Local\AsciiWallpaperQuit`). The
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
- **Rendering**: a GDI-rasterised Consolas atlas (16x8 glyphs, R8) and an R8_UINT grid
  texture (one ASCII byte per cell). One fullscreen triangle, and the pixel shader maps
  pixel → cell → glyph → atlas texel. Each frame is a grid upload, one draw and `Present`.
- **Pacing**: `MsgWaitForMultipleObjects` sleeps until the next wall-clock second, so there is
  exactly one frame per second.
- **Pause**: every 2 s it checks `SHQueryUserNotificationState`. It stops rendering for
  fullscreen apps and games, presentation mode, the lock screen and the screensaver.
- **Memory**: after the first frame the startup pages are released (`SetProcessWorkingSetSize`).
  Most of the remaining private commit is the GPU driver's own allocations.

Constants (font size, colours, poll interval) are at the top of `src/main.rs`.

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
