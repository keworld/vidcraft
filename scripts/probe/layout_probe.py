#!/usr/bin/env python3
"""Real-screen layout probe for VidCraft.

Runs the actual binary on the X display (no mocks), one scenario per
throw-away config, screenshots the window with ImageMagick `import`, and
measures the pixels:

  - playlist edge : the dock's left edge (contiguous run from the right edge)
  - control panel : the top edge and the rightmost painted column

and asserts the Layout Space Contract (see src/ui/layout.rs) on the screen:

  A1  the control panel never paints right of the playlist edge
  A2  the video column keeps its 200 px floor whenever the window can hold it
  A3  the app does not crash (the debug build's layout asserts hold too)
  A4  the dock width matches the plan: requested / clamped / strip / hidden

Requirements: built debug binary, X display (DISPLAY), xdotool, ImageMagick
`import`, Python Pillow. ffmpeg is used for the media scenarios when present.

Usage:
    python3 scripts/probe/layout_probe.py                # all scenarios
    python3 scripts/probe/layout_probe.py stacked_default overlay_narrow
    python3 scripts/probe/layout_probe.py --workdir /tmp/my-probe
    python3 scripts/probe/layout_probe.py --app target/debug/vidcraft

Screenshots and per-scenario logs stay in the work directory (default: a
fresh directory under the system temp dir) for inspection.
"""

import argparse
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from PIL import Image

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_APP = REPO_ROOT / "target" / "debug" / "vidcraft"
DISPLAY = os.environ.get("DISPLAY", ":0")

# name, geometry x,y,w,h, settings, env, expectations[, extra app args]
# expectations: dock = px (tolerance 2) | "collapsed" | "hidden" | "min" | "any",
#               control = False when the panel must not be shown.
SCENARIOS = [
    ("stacked_default", (100, 100, 900, 600),
     {"playlist/width": 260}, {}, {"dock": 260}),
    ("stacked_screenshot_case", (100, 100, 623, 520),
     {"playlist/width": 411}, {}, {"dock": 411}),
    ("stacked_clamped", (100, 100, 400, 300),
     {"playlist/width": 411}, {}, {"dock": "collapsed"}),
    ("stacked_min_window", (100, 100, 320, 240),
     {"playlist/width": 411}, {}, {"dock": "collapsed"}),
    # The viewport min (320x240) clamps this request: below-min is unreachable
    # on screen, the strip is the correct result at the clamped size.
    ("stacked_size_clamped", (100, 100, 200, 150),
     {"playlist/width": 411}, {}, {"dock": "collapsed"}),
    ("stacked_huge_request", (100, 100, 1000, 700),
     {"playlist/width": 4000}, {}, {"dock": 799}),
    ("stacked_tiny_request", (100, 100, 1000, 700),
     {"playlist/width": 10}, {}, {"dock": "min"}),
    ("stacked_no_toolbar", (100, 100, 623, 520),
     {"playlist/width": 411, "ui/toolbarsVisible": "false"}, {}, {"dock": 411}),
    ("stacked_playlist_hidden", (100, 100, 500, 400),
     {"ui/playlistVisible": "false"}, {}, {"dock": "hidden"}),
    ("stacked_minimal", (100, 100, 500, 400),
     {"ui/minimalMode": "true"}, {}, {"dock": "hidden", "control": False}),
    ("overlay_default", (100, 100, 900, 600),
     {"controls/placement": "overlay"}, {}, {"dock": 260}),
    ("overlay_narrow", (100, 100, 400, 300),
     {"controls/placement": "overlay", "playlist/width": 411}, {}, {"dock": "collapsed"}),
    ("overlay_min_window", (100, 100, 320, 240),
     {"controls/placement": "overlay", "playlist/width": 411}, {}, {"dock": "collapsed"}),
    ("fullscreen_overlay", (100, 100, 900, 600),
     {}, {"PV_FULLSCREEN": "1"}, {"dock": "hidden"}),
    ("media_stacked_narrow", (100, 100, 420, 320),
     {"playlist/width": 300}, {}, {"dock": "any"}, "media"),
    ("media_overlay_narrow", (100, 100, 420, 320),
     {"controls/placement": "overlay", "playlist/width": 300}, {}, {"dock": "any"}, "media"),
]


def config_text(geometry, settings):
    x, y, w, h = geometry
    lines = [f"window/normalGeometry={x},{y},{w},{h}"]
    lines += [f"{key}={value}" for key, value in settings.items()]
    return "\n".join(lines) + "\n"


def find_window(env, pid):
    """Visible `vidcraft` window owned by this exact process (never a stale one)."""
    for _ in range(120):
        out = subprocess.run(
            ["xdotool", "search", "--onlyvisible", "--pid", str(pid),
             "--name", "^vidcraft$"],
            env=env, capture_output=True, text=True,
        )
        ids = out.stdout.split()
        if ids:
            return ids[-1]
        time.sleep(0.2)
    return None


def make_media(workdir):
    """A short test clip for the media scenarios (skipped without ffmpeg)."""
    path = workdir / "sample.mp4"
    if path.exists():
        return path
    if shutil.which("ffmpeg") is None:
        return None
    result = subprocess.run(
        ["ffmpeg", "-y", "-loglevel", "error",
         "-f", "lavfi", "-i", "testsrc=duration=10:size=640x360:rate=30",
         "-f", "lavfi", "-i", "sine=frequency=440:duration=10",
         "-c:v", "libx264", "-preset", "ultrafast", "-c:a", "aac", "-shortest",
         str(path)],
        capture_output=True,
    )
    return path if result.returncode == 0 else None


def run_scenario(case, app, workdir, media):
    name, geometry, settings, extra_env, expect = case[:5]
    extra = case[5] if len(case) > 5 else None
    args = [str(media)] if extra == "media" and media else []
    if extra == "media" and not media:
        return None, "skipped (no media)"
    case_dir = workdir / name
    (case_dir / "VidCraft").mkdir(parents=True, exist_ok=True)
    (case_dir / "VidCraft" / "config").write_text(config_text(geometry, settings))
    log_path = case_dir / "app.log"
    env = dict(os.environ, XDG_CONFIG_HOME=str(case_dir), DISPLAY=DISPLAY,
               PV_LAYOUT_PROBE="1", **extra_env)
    with open(log_path, "w") as log:
        proc = subprocess.Popen([str(app), *args], env=env, stdout=log, stderr=log)
        try:
            wid = find_window(env, proc.pid)
            if wid is None:
                return False, "window never appeared"
            time.sleep(1.5)  # let fonts and the first frames settle
            png = case_dir / "screen.png"
            shot = subprocess.run(["import", "-display", DISPLAY, "-window", wid, str(png)],
                                  capture_output=True, text=True)
            if shot.returncode != 0 or not png.exists():
                return False, f"screenshot failed: {shot.stderr.strip()}"
            if proc.poll() is not None:
                return False, f"app died (exit {proc.returncode})"
            ok, detail = analyze(png, geometry, expect, log_path)
            text = log_path.read_text(errors="replace")
            if "panic" in text.lower():
                return False, f"panic in log: {text[-400:]}"
            return ok, detail
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
    time.sleep(0.5)  # the X window is gone before the next scenario starts


def analyze(png, geometry, expect, log_path):
    im = Image.open(png).convert("RGB")
    w, h = im.size
    _x, _y, want_w, want_h = geometry
    size_note = "" if (w, h) == (want_w, want_h) else f" (requested {want_w}x{want_h})"
    px = im.load()

    # Region top and planned dock width from the app's own probe log.
    region_top = None
    plan_dock = None
    for line in log_path.read_text(errors="replace").splitlines():
        if "LAYOUT region=" in line:
            try:
                region_top = float(line.split("[[")[1].split()[1])
            except (IndexError, ValueError):
                region_top = None
            try:
                plan_dock = float(line.split("taken=")[1].split()[0])
            except (IndexError, ValueError):
                plan_dock = None

    # Control panel: top edge from the bottom at x=5 (inside the left margin).
    bottom = h - 6
    bg = px[5, bottom]

    def same(c, ref, tol=3):
        return all(abs(c[i] - ref[i]) <= tol for i in range(3))

    top = bottom
    while top > 0 and same(px[5, top - 1], bg):
        top -= 1

    # Playlist edge. The strip only paints near the top of the region and the
    # expanded dock spans the full height, so scan every row above the control
    # panel: the dock is the contiguous run that touches the right edge.
    first_row = int((region_top if region_top is not None else 70.0) + 2)
    playlist_left = None
    for y in range(first_row, max(top - 10, first_row + 1)):
        if max(px[w - 2, y]) <= 10:
            continue
        x = w - 2
        while x > 0 and max(px[x - 1, y]) > 10:
            x -= 1
        if playlist_left is None or x < playlist_left:
            playlist_left = x

    if max(bg) < 10:
        top = h  # nothing but the video at the bottom: no control panel

    # A column belongs to the panel while the panel's top boundary is a real
    # color change there (1-value AA noise is not an edge).
    def has_edge(x):
        y0, y1 = max(top - 1, 0), min(top + 1, h - 1)
        a, b = px[x, y0], px[x, y1]
        return sum(abs(a[i] - b[i]) for i in range(3)) > 5

    control_right = 0
    last_edge = -100
    for x in range(w if top < h else 0):
        if has_edge(x):
            if control_right and x - last_edge > 10:
                break
            control_right = x + 1
            last_edge = x

    control_wanted = expect.get("control", True)
    if not control_wanted:
        if control_right:
            return False, f"control panel should be hidden, detected to x={control_right}"
    elif control_right == 0:
        return False, "control panel not detected"

    # A1: no overlap between the control panel and the playlist dock. With a
    # video loaded the dock edge cannot be told from the picture by color, so
    # the plan's own width is the reference there.
    if expect["dock"] == "any" and plan_dock is not None:
        dock_left = int(w - plan_dock)
    else:
        dock_left = playlist_left if playlist_left is not None else w
    if control_right > dock_left + 2:  # egui rounding
        return False, (f"OVERLAP: control panel paints to x={control_right}, "
                       f"playlist starts at x={dock_left}")

    # A2: the video column keeps its floor unless the window itself is tiny.
    if dock_left < 200 and w >= 320:
        return False, f"video column only {dock_left} px wide"

    # A4: dock width against the plan.
    dock = None if playlist_left is None else w - playlist_left
    want = expect["dock"]
    if want == "any":
        pass
    elif want in ("hidden", "collapsed"):
        if dock is not None:
            return False, f"playlist should be gone, measured dock={dock}"
        # The floating toggle is the only thing left when collapsed; it sits
        # at the video's top-right corner and is absent when hidden.
        if region_top is not None:
            corner = px[int(w - 8 - 13), int(region_top + 8 + 13)]
            if want == "collapsed" and max(corner) <= 20:
                return False, f"floating toggle missing at the top-right (pixel {corner})"
            if want == "hidden" and max(corner) > 20:
                return False, f"no toggle expected when hidden (pixel {corner})"
    elif want == "min":
        if dock is None or not (196 <= dock <= 240):
            return False, f"playlist should sit at its measured minimum, measured {dock}"
    elif dock is None or abs(dock - want) > 2:
        return False, f"playlist should be {want} px, measured {dock}"
    return True, (f"window {w}x{h}{size_note}  playlist_left={playlist_left}  "
                  f"dock={dock}  control=0..{control_right}  control_top={top}")


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("scenarios", nargs="*", help="scenario names (default: all)")
    parser.add_argument("--app", default=str(DEFAULT_APP), help="VidCraft binary")
    parser.add_argument("--workdir", help="where screenshots and logs are written")
    args = parser.parse_args()

    app = Path(args.app)
    if not app.exists():
        sys.exit(f"app binary not found: {app} (cargo build first)")
    for tool in ("xdotool", "import"):
        if shutil.which(tool) is None:
            sys.exit(f"missing tool: {tool}")
    workdir = Path(args.workdir) if args.workdir else Path(
        tempfile.mkdtemp(prefix="vidcraft-layout-probe-"))
    workdir.mkdir(parents=True, exist_ok=True)
    media = make_media(workdir)
    print(f"app={app}\ndisplay={DISPLAY}\nworkdir={workdir}\nmedia={media}")

    wanted = args.scenarios
    selected = [s for s in SCENARIOS if not wanted or s[0] in wanted]
    failures = 0
    skipped = 0
    for case in selected:
        started = time.time()
        ok, detail = run_scenario(case, app, workdir, media)
        if ok is None:
            skipped += 1
            print(f"[SKIP] {case[0]}: {detail}", flush=True)
            continue
        failures += 0 if ok else 1
        print(f"[{'PASS' if ok else 'FAIL'}] {case[0]} ({time.time() - started:.1f}s): {detail}",
              flush=True)
    total = len(selected) - skipped
    print(f"\n{total - failures}/{total} scenarios passed")
    return 0 if failures == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
