"""encode-launch.py RAW OUT MS STILL...: a launch's frames, as chasm-app's
launch_demo.rs leaves them in RAW, as OUT.mp4 at real speed and 60 Hz, with
OUT-STILL.png of what showed STILL ms in."""

import subprocess
import sys
from pathlib import Path

raw, out, ms = Path(sys.argv[1]), sys.argv[2], int(sys.argv[3])
frames = [line.split() for line in (raw / "frames.txt").read_text().splitlines()]
size = f"{frames[0][2]}x{frames[0][3]}"
times = [int(f[1]) / 1000 for f in frames]


def shown(at):
    return (raw / frames[max(sum(t <= at for t in times) - 1, 0)][0]).read_bytes()


pixels = ["-f", "rawvideo", "-pix_fmt", "rgba", "-s", size]
encode = subprocess.Popen(
    ["ffmpeg", "-v", "error", "-y", *pixels, "-r", "60", "-i", "-",
     "-c:v", "libx264", "-preset", "veryfast", "-crf", "14", "-pix_fmt", "yuv420p",
     "-movflags", "+faststart", f"{out}.mp4"],
    stdin=subprocess.PIPE,
)
for tick in range(ms * 60 // 1000):
    encode.stdin.write(shown(tick * 1000 / 60))
encode.stdin.close()
if encode.wait():
    sys.exit("ffmpeg failed")
for still in sys.argv[4:]:
    subprocess.run(
        ["ffmpeg", "-v", "error", "-y", *pixels, "-i", "-", "-frames:v", "1", f"{out}-{still}.png"],
        input=shown(int(still)), check=True,
    )
gaps = sorted(b - a for a, b in zip(times, times[1:]))
print(f"{out}: {len(frames)} frames, first at {times[0]:.0f} ms, "
      f"median gap {gaps[len(gaps) // 2]:.0f} ms, longest {gaps[-1]:.0f} ms")
