#!/usr/bin/env python3
"""Check a captured native-endian s16 48 kHz stereo signal for L=440/R=880 Hz.

Use a dedicated source playing both tones simultaneously at comparable levels.
This checks channel identity, not presentation latency or synchronized playback.
"""
import cmath
import math
import pathlib
import sys
from array import array


def main():
    if len(sys.argv) != 2:
        raise SystemExit(f"usage: {sys.argv[0]} CAPTURE.pcm")
    data = pathlib.Path(sys.argv[1]).read_bytes()
    if len(data) % 4:
        raise SystemExit("incomplete stereo sample frame")
    samples = array("h")
    samples.frombytes(data)
    count = len(samples) // 2
    if count < 12000:
        raise SystemExit("need at least 250 ms of stereo audio")

    def amplitude(channel, frequency):
        # An integral number of tone periods avoids frequency leakage. The
        # whole received buffer is checked so silence and channel swaps fail.
        n = count - count % 1200
        phase = cmath.exp(-2j * math.pi * frequency / 48000)
        oscillator = 1 + 0j
        total = 0j
        for sample in samples[channel : 2 * n : 2]:
            total += sample * oscillator
            oscillator *= phase
        return 2 * abs(total) / n

    ll, lr = amplitude(0, 440), amplitude(0, 880)
    rl, rr = amplitude(1, 440), amplitude(1, 880)
    print(f"frames={count} left 440/880={ll:.1f}/{lr:.1f} "
          f"right 440/880={rl:.1f}/{rr:.1f}")
    if min(ll, rr) < 100 or ll < 3 * lr or rr < 3 * rl:
        raise SystemExit("stereo signal missing, swapped, or excessively mixed")


if __name__ == "__main__":
    main()
