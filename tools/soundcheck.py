"""Scores a sound tap (32-bit float stereo at 48 kHz, no header): gaps, clicks and clipping."""
import sys
import numpy as np

path = sys.argv[1]
rate = int(sys.argv[2]) if len(sys.argv) > 2 else 48000
a = np.fromfile(path, dtype="<f4").reshape(-1, 2)
# Skip the silence before the song starts.
loud = np.nonzero(np.abs(a).max(axis=1) > 1e-4)[0]
if len(loud) == 0:
    print("no sound at all")
    sys.exit()
a = a[loud[0]: loud[-1] + 1]
m = a.mean(axis=1)
print(f"length {len(a) / rate:.1f} s, peak {np.abs(a).max():.3f}, rms {np.sqrt((a ** 2).mean()):.3f}")
print(f"frames at the ceiling (>= 0.96): {np.mean(np.abs(a).max(axis=1) >= 0.96) * 100:.2f}%")

# Gaps: runs of exact silence (>= 32 frames) inside the music.
z = (np.abs(a).max(axis=1) == 0).astype(np.int8)
d = np.diff(np.concatenate([[0], z, [0]]))
starts, ends = np.nonzero(d == 1)[0], np.nonzero(d == -1)[0]
runs = [(s, e - s) for s, e in zip(starts, ends) if e - s >= 32]
print(f"gaps of exact silence: {len(runs)}" + (f" (first at {runs[0][0] / rate:.2f} s, longest {max(r[1] for r in runs) / rate * 1000:.1f} ms)" if runs else ""))

# Clicks: a jump far bigger than the music's normal sample-to-sample change around it.
d2 = np.abs(np.diff(a, n=2, axis=0)).max(axis=1)
win = 2048
n = len(d2) // win
if n:
    blocks = d2[: n * win].reshape(n, win)
    med = np.median(blocks, axis=1, keepdims=True) + 1e-4
    ratio = blocks / med
    hits = np.argwhere((ratio > 30) & (blocks > 0.08))
    times = sorted(set(int((b * win + i) / rate * 10) / 10 for b, i in hits))
    print(f"clicks: {len(hits)} samples in {len(times)} moments" + (f"; first at {times[:8]} s" if times else ""))

# Holes: the sound standing still (>= 128 frames) in the middle of music (gaps after filters).
d1 = np.abs(np.diff(a, axis=0)).max(axis=1)
still = (d1 < 0.0015).astype(np.int8)
dd = np.diff(np.concatenate([[0], still, [0]]))
st, en = np.nonzero(dd == 1)[0], np.nonzero(dd == -1)[0]
level = np.convolve(np.abs(a).max(axis=1), np.ones(4800) / 4800, "same")
holes = [(s, e - s) for s, e in zip(st, en) if e - s >= 128 and level[max(s - 2400, 0)] > 0.03]
print(f"holes inside music: {len(holes)}" + (f"; at {[round(s / rate, 2) for s, _ in holes[:10]]} s, lengths {[round(l / rate * 1000, 1) for _, l in holes[:10]]} ms" if holes else ""))
