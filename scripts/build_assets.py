#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Build zero-repetition full-motion 30fps 480x1920 H.264 Frieren scenes for RunaPanel."""

from __future__ import annotations

import math
import subprocess
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter

ROOT = Path(__file__).resolve().parent.parent
THEMES_DIR = ROOT / "assets" / "themes"
SOURCES_DIR = ROOT / "assets" / "sources"
RIVER_VIDEO = SOURCES_DIR / "frieren_stream_2k.mp4"
CLONE_VIDEO = SOURCES_DIR / "frieren_clone_4k.mp4"

W, H = 1920, 480
FPS = 30


def build_frieren_clone() -> None:
    print("[1/2] Building frieren_clone.h264 (30fps full-screen baroque video)...")
    THEMES_DIR.mkdir(parents=True, exist_ok=True)
    h264_out = THEMES_DIR / "frieren_clone.h264"
    preview_bg = THEMES_DIR / "frieren_clone_bg.png"

    subprocess.run(
        [
            "ffmpeg", "-y", "-v", "error",
            "-ss", "45", "-i", str(CLONE_VIDEO),
            "-vf", f"scale={W}:{H}:flags=lanczos",
            "-frames:v", "1",
            str(preview_bg),
        ],
        check=True,
    )

    subprocess.run(
        [
            "ffmpeg", "-y", "-v", "error",
            "-ss", "12", "-t", "45", "-i", str(CLONE_VIDEO),
            "-vf", f"fps={FPS},scale={W}:{H}:flags=lanczos,transpose=1,format=yuv420p",
            "-c:v", "libx264",
            "-profile:v", "high",
            "-level:v", "3.1",
            "-preset", "medium",
            "-crf", "20",
            "-maxrate", "2500k",
            "-bufsize", "5000k",
            "-bf", "0",
            "-g", "90",
            "-keyint_min", "90",
            "-sc_threshold", "0",
            "-x264-params", "sliced-threads=0:slices=1:repeat-headers=1",
            "-colorspace", "smpte170m",
            "-color_primaries", "smpte170m",
            "-color_trc", "smpte170m",
            "-an",
            "-f", "h264",
            str(h264_out),
        ],
        check=True,
    )
    print(f"  -> {h264_out.name}: {h264_out.stat().st_size / 1024:.1f} KB")


def make_twilight_water_base() -> Image.Image:
    """Create a deep organic twilight stream water canvas (zero repeated video frames)
    matching the exact dark blue-green stream depth on the right edge of Frieren's river.
    """
    im = Image.new("RGBA", (W, H), (10, 18, 24, 255))
    px = im.load()
    for y in range(H):
        ty = y / (H - 1)
        for x in range(W):
            tx = x / (W - 1)
            # Subtle organic depth: slightly brighter misty teal near stream junction (x~800),
            # serene deep midnight-stream water toward right edge
            wave = 4.0 * math.sin(tx * 4.5 + ty * 2.0) + 3.0 * math.cos(ty * 5.0 - tx * 2.5)
            r = int(11 + 6 * (1.0 - tx) + 3 * (1.0 - ty) + wave * 0.4)
            g = int(20 + 11 * (1.0 - tx) + 6 * (1.0 - ty) + wave * 0.6)
            b = int(27 + 12 * (1.0 - tx) + 6 * (1.0 - ty) + wave * 0.7)
            px[x, y] = (max(6, min(42, r)), max(12, min(58, g)), max(16, min(68, b)), 255)

    # Very subtle sunlit water caustic pools on the right so it feels atmospheric & organic
    caustic = Image.new("RGBA", (W, H), (0, 0, 0, 0))
    cd = ImageDraw.Draw(caustic)
    cd.ellipse((780, -80, 1460, 260), fill=(46, 86, 102, 42))
    cd.ellipse((1180, 240, 1840, 560), fill=(36, 72, 96, 36))
    cd.ellipse((1480, -60, 2060, 280), fill=(58, 92, 98, 28))
    caustic = caustic.filter(ImageFilter.GaussianBlur(radius=68))
    return Image.alpha_composite(im, caustic)


def build_aureole_stream_zero_repeat() -> None:
    """Build Aureole Stream (1920x480 30fps H.264) with ZERO frame repetition:
    - Uses full uncropped 16:9 [Live Wallpaper 2K] Frieren video scaled generously to 960x540
      and cropped cleanly to 960x480 (showing more of the stream, foliage & sunbeams without squishing).
    - Smooth cosine feather melts the right riverbank edge into deep twilight stream water
      (no duplicated/mirrored frame!) with gentle, organically drifting glowing blue-white
      stream firefly motes matching the exact fireflies beside Frieren.
    """
    print("[2/2] Building aureole_stream.h264 (zero-repeat full-width stream + drifting fireflies)...")
    THEMES_DIR.mkdir(parents=True, exist_ok=True)
    h264_out = THEMES_DIR / "aureole_stream.h264"
    preview_bg = THEMES_DIR / "aureole_stream_bg.png"

    fg_w = 820
    # Smooth cosine alpha feather from x=530 to x=819 so CPU column (x=840+) sits over 100% calm twilight water
    feather = Image.new("L", (fg_w, H), 255)
    fpx = feather.load()
    for x in range(fg_w):
        if x < 530:
            a = 255
        else:
            t = (x - 530) / float(fg_w - 1 - 530)
            a = int(255 * 0.5 * (1.0 + math.cos(math.pi * t)))
        for y in range(H):
            fpx[x, y] = a

    base_water = make_twilight_water_base()
    base_path = THEMES_DIR / "_water_base.png"
    feather_path = THEMES_DIR / "_feather_820.png"
    base_water.save(base_path)
    feather.save(feather_path)

    # Probe exact duration of RIVER_VIDEO so our seamless firefly loop matches it 1:1
    dur_str = subprocess.check_output(
        [
            "ffprobe", "-v", "error",
            "-show_entries", "format=duration",
            "-of", "default=noprint_wrappers=1:nokey=1",
            str(RIVER_VIDEO),
        ],
        text=True,
    ).strip()
    duration = float(dur_str)
    n_frames = max(60, int(round(duration * FPS)))

    # Generate a tiny seamless 30fps looping firefly/mote overlay on the right half (x: 780..1900)
    # piped directly to ffmpeg? Even cleaner & faster: build a 1-second-per-frame procedural RGBA
    # overlay video via rawvideo pipe into ffmpeg, then composite in one crisp ffmpeg pass!
    mote_specs = [
        # (base_x, base_y, radius, drift_amp_x, drift_amp_y, freq_mult, phase, is_gold)
        (860, 120, 4.5, 24, 14, 1, 0.2, False),
        (940, 355, 5.5, 30, 16, 1, 1.4, False),
        (1040, 230, 3.8, 18, 12, 2, 2.1, True),
        (1145, 92, 4.2, 22, 15, 1, 3.0, False),
        (1240, 395, 5.0, 28, 14, 1, 0.9, False),
        (1340, 165, 3.6, 20, 10, 2, 4.2, True),
        (1455, 310, 4.8, 26, 16, 1, 2.7, False),
        (1560, 110, 4.0, 22, 12, 1, 5.1, False),
        (1665, 385, 4.6, 24, 15, 1, 1.8, True),
        (1770, 225, 4.2, 20, 13, 2, 3.6, False),
        (1855, 145, 3.5, 16, 10, 1, 0.5, False),
        (1090, 420, 4.4, 24, 12, 1, 4.8, False),
        (1405, 72, 3.8, 18, 11, 2, 1.1, False),
        (1710, 88, 3.6, 20, 10, 1, 2.4, True),
    ]

    # Pre-render 2 soft glowing particle sprites (stream-aqua firefly + warm champagne mote)
    def make_sprite(core_rgb: tuple[int, int, int], halo_rgb: tuple[int, int, int], sz: int = 36) -> Image.Image:
        sp = Image.new("RGBA", (sz, sz), (0, 0, 0, 0))
        d = ImageDraw.Draw(sp)
        c = sz // 2
        d.ellipse((c - 10, c - 10, c + 10, c + 10), fill=(*halo_rgb, 68))
        sp = sp.filter(ImageFilter.GaussianBlur(radius=5))
        d2 = ImageDraw.Draw(sp)
        d2.ellipse((c - 3, c - 3, c + 3, c + 3), fill=(*core_rgb, 205))
        sp = sp.filter(ImageFilter.GaussianBlur(radius=1.2))
        return sp

    sp_aqua = make_sprite((210, 244, 255), (120, 206, 248))
    sp_gold = make_sprite((255, 244, 208), (232, 198, 118))

    # Render looping background + motes directly into a temporary lossless/near-lossless mp4
    # (only the right half changes; super fast ~3s!)
    motes_mp4 = THEMES_DIR / "_water_motes.mp4"
    enc_proc = subprocess.Popen(
        [
            "ffmpeg", "-y", "-v", "error",
            "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", f"{W}x{H}", "-r", str(FPS),
            "-i", "pipe:0",
            "-c:v", "libx264", "-preset", "ultrafast", "-crf", "16", "-pix_fmt", "yuv420p",
            str(motes_mp4),
        ],
        stdin=subprocess.PIPE,
    )
    assert enc_proc.stdin is not None
    base_rgb_cache = base_water.convert("RGBA")
    for f in range(n_frames):
        tau = 2.0 * math.pi * (f / float(n_frames))
        frame = base_rgb_cache.copy()
        for bx, by, rad, ax, ay, fm, ph, is_gold in mote_specs:
            # Periodic trigonometric orbit so frame N seamlessly loops back to frame 0!
            x = int(bx + ax * math.sin(tau * fm + ph))
            y = int(by + ay * math.cos(tau * fm + ph * 1.3))
            pulse = 0.45 + 0.55 * (0.5 + 0.5 * math.sin(tau * (fm + 1) + ph * 2.0))
            sp = sp_gold if is_gold else sp_aqua
            scale_sz = max(14, int(rad * 6.5))
            sp_r = sp.resize((scale_sz, scale_sz), Image.Resampling.BILINEAR)
            # Modulate alpha cleanly by pulse
            r_ch, g_ch, b_ch, a_ch = sp_r.split()
            a_ch = a_ch.point(lambda v, p=pulse: int(v * p * 0.72))
            sp_r = Image.merge("RGBA", (r_ch, g_ch, b_ch, a_ch))
            frame.alpha_composite(sp_r, (x - scale_sz // 2, y - scale_sz // 2))
        enc_proc.stdin.write(frame.convert("RGB").tobytes())
    enc_proc.stdin.close()
    enc_proc.wait()
    if enc_proc.returncode != 0:
        raise RuntimeError("ffmpeg motes encode failed")

    # Now composite crisp Frieren stream (820x480, framed cleanly left of x=820)
    # feathered organically over the drifting-firefly twilight water canvas!
    vf = (
        f"[0:v]fps={FPS},scale=860:484:flags=lanczos,crop=820:480:16:2,format=rgba[fg];"
        f"[2:v]format=gray[mask];"
        f"[fg][mask]alphamerge[fg_soft];"
        f"[1:v][fg_soft]overlay=0:0:shortest=1[land]"
    )

    subprocess.run(
        [
            "ffmpeg", "-y", "-v", "error",
            "-ss", "2.0", "-i", str(RIVER_VIDEO),
            "-ss", "2.0", "-i", str(motes_mp4),
            "-i", str(feather_path),
            "-filter_complex", vf,
            "-map", "[land]", "-frames:v", "1",
            str(preview_bg),
        ],
        check=True,
    )

    subprocess.run(
        [
            "ffmpeg", "-y", "-v", "error",
            "-i", str(RIVER_VIDEO),
            "-i", str(motes_mp4),
            "-i", str(feather_path),
            "-filter_complex", f"{vf};[land]transpose=1,format=yuv420p[out]",
            "-map", "[out]",
            "-c:v", "libx264",
            "-profile:v", "high",
            "-level:v", "3.1",
            "-preset", "medium",
            "-crf", "19",
            "-maxrate", "2500k",
            "-bufsize", "5000k",
            "-bf", "0",
            "-g", "90",
            "-keyint_min", "90",
            "-sc_threshold", "0",
            "-x264-params", "sliced-threads=0:slices=1:repeat-headers=1",
            "-colorspace", "smpte170m",
            "-color_primaries", "smpte170m",
            "-color_trc", "smpte170m",
            "-an",
            "-f", "h264",
            str(h264_out),
        ],
        check=True,
    )

    base_path.unlink(missing_ok=True)
    feather_path.unlink(missing_ok=True)
    motes_mp4.unlink(missing_ok=True)
    print(f"  -> {h264_out.name}: {h264_out.stat().st_size / 1024:.1f} KB")


def main() -> None:
    build_frieren_clone()
    build_aureole_stream_zero_repeat()
    print("ALL ZERO-REPEAT VIDEO ASSETS BUILT!")


if __name__ == "__main__":
    main()
