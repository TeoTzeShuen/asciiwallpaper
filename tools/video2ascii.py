"""Convert a video, GIF or image into asciiwallpaper frame files (needs ffmpeg and ffprobe).

    python tools/video2ascii.py input.mp4 frames/ --cols 120 --fps 15 --color

writes frames/0001.txt, frames/0002.txt, ... Play them with:

    asciiwallpaper --anim frames --fps 15
"""

import argparse
import json
import subprocess
from pathlib import Path

RAMP = " .:!/r(l1Z4H9W8$@"  # dark to bright, same as the sphere scene


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("input")
    ap.add_argument("out", help="output folder (created if missing; existing .txt frames are replaced)")
    ap.add_argument("--cols", type=int, default=120, help="width in characters (default 120)")
    ap.add_argument("--fps", type=float, default=15, help="frames per second to sample (default 15)")
    ap.add_argument("--color", action="store_true", help="keep the source colours (24-bit ANSI codes)")
    ap.add_argument("--invert", action="store_true", help="bright source pixels become sparse characters")
    ap.add_argument("--aspect", type=float, default=0.5, help="character width / height (default 0.5)")
    ap.add_argument("--max-frames", type=int, default=0, help="stop after this many frames (0 = all)")
    a = ap.parse_args()

    probe = subprocess.run(
        ["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height", "-of", "json", a.input],
        capture_output=True, text=True, check=True,
    )
    stream = json.loads(probe.stdout)["streams"][0]
    cols = a.cols
    rows = max(1, round(stream["height"] / stream["width"] * cols * a.aspect))

    out = Path(a.out)
    out.mkdir(parents=True, exist_ok=True)
    for old in out.glob("*.txt"):
        old.unlink()

    cmd = ["ffmpeg", "-v", "error", "-i", a.input, "-vf", f"fps={a.fps},scale={cols}:{rows}:flags=area",
           "-f", "rawvideo", "-pix_fmt", "rgb24", "-"]
    if a.max_frames:
        cmd[5:5] = ["-frames:v", str(a.max_frames)]
    proc = subprocess.Popen(cmd, stdout=subprocess.PIPE)
    size = cols * rows * 3
    n = 0
    while True:
        buf = proc.stdout.read(size)
        if len(buf) < size:
            break
        n += 1
        (out / f"{n:04d}.txt").write_text(frame_text(buf, cols, rows, a.color, a.invert), encoding="utf-8")
    proc.wait()
    if proc.returncode:
        raise SystemExit(f"ffmpeg failed ({proc.returncode})")
    print(f"{n} frames, {cols}x{rows} characters -> {out}")


def frame_text(buf, cols, rows, color, invert):
    lines = []
    for y in range(rows):
        parts, last = [], None
        for x in range(cols):
            i = (y * cols + x) * 3
            r, g, b = buf[i], buf[i + 1], buf[i + 2]
            lum = (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255
            if invert:
                lum = 1 - lum
            ch = RAMP[min(len(RAMP) - 1, int(lum * len(RAMP)))]
            if color and ch != " " and (r, g, b) != last:
                parts.append(f"\x1b[38;2;{r};{g};{b}m")
                last = (r, g, b)
            parts.append(ch)
        lines.append("".join(parts).rstrip())
    return "\n".join(lines) + "\n"


if __name__ == "__main__":
    main()
