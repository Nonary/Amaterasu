#!/usr/bin/env python3
"""Generate or analyze a controlled flash/stereo-tone qualification signal."""
import array
import bisect
import csv
import math
import pathlib
import subprocess
import sys


def generate(path):
    # The flash and both tones share the same file timeline; play this file
    # once into an isolated window and Pulse sink without changing defaults.
    video = "color=black:s=640x360:r=60:d=10"
    flash = "drawbox=x=0:y=0:w=iw:h=ih:color=white:t=fill:enable='lt(mod(t-1,2),0.25)*gte(t,1)'"
    gate = "gte(t,1)*lt(mod(t-1,2),0.25)"
    audio = f"aevalsrc='{gate}*0.25*sin(2*PI*440*t)|{gate}*0.25*sin(2*PI*880*t)':s=48000:d=10"
    subprocess.run(["ffmpeg", "-y", "-v", "error", "-f", "lavfi", "-i", video,
                    "-f", "lavfi", "-i", audio, "-vf", flash, "-c:v", "ffv1",
                    "-c:a", "pcm_s16le", "-shortest", path], check=True)


def rising(flags):
    # An active marker at capture start has no observable onset in this capture.
    return [i for i in range(1, len(flags)) if flags[i] and not flags[i-1]]


def analyze(video_path, pcm_path, timing_path):
    rows = list(csv.reader(open(timing_path, newline="")))
    videos = [(int(i), int(t)) for kind, i, t in rows if kind == "video"]
    audios = [(int(i), int(t)) for kind, i, t in rows if kind == "audio"]
    if not videos or not audios:
        raise SystemExit("missing video or audio callbacks")
    raw = subprocess.run(["ffmpeg", "-v", "error", "-i", video_path, "-vf", "scale=64:36,format=gray",
                          "-fps_mode", "passthrough", "-f", "rawvideo", "-"], check=True, stdout=subprocess.PIPE).stdout
    size = 64 * 36
    if len(raw) % size or len(raw) // size != len(videos):
        raise SystemExit("decoded picture count does not match video callbacks; cannot align indices")
    flashes = rising([sum(raw[i:i+size]) / size > 180 for i in range(0, len(raw), size)])
    pcm = array.array("h")
    pcm.frombytes(pathlib.Path(pcm_path).read_bytes())
    if len(pcm) % 2:
        raise SystemExit("incomplete stereo PCM")
    chunk = 240  # 5 ms
    level = [math.sqrt(sum(x*x for x in pcm[i:i+chunk*2]) / (chunk*2))
             for i in range(0, len(pcm) - chunk*2 + 1, chunk*2)]
    onsets = [i*chunk for i in rising([x > 500 for x in level])]
    starts = [i for i, _ in audios]
    if not flashes or not onsets:
        raise SystemExit("missing flash or tone onset in captured media")
    audio_events = []
    for index in onsets:
        n = bisect.bisect_right(starts, index) - 1
        if n >= 0:
            audio_events.append((index, audios[n][1]))
    if not audio_events:
        raise SystemExit("tone onset is outside recorded audio callback indices")
    matched = 0
    for frame in flashes:
        frame_time = videos[frame][1]
        if frame_time < audios[0][1] or frame_time > audios[-1][1]:
            print(f"frame={frame} skipped: audio callbacks do not cover this time")
            continue
        sample, audio_time = min(audio_events, key=lambda item: abs(item[1] - frame_time))
        delta_ms = (audio_time - frame_time) / 1e6
        if abs(delta_ms) > 500:
            raise SystemExit("no matching audio callback within 500 ms of flash callback")
        print(f"frame={frame} audio_sample={sample} callback_audio_minus_video_ms={delta_ms:.1f}")
        matched += 1
    if not matched:
        raise SystemExit("no flash and audio onset share the captured time range")
    print("Callback arrival difference only; this excludes decoder/render and playback latency.")


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "generate":
        generate(sys.argv[2])
    elif len(sys.argv) == 5 and sys.argv[1] == "analyze":
        analyze(*sys.argv[2:])
    else:
        raise SystemExit(f"usage: {sys.argv[0]} generate SOURCE.mkv | analyze VIDEO.h264 AUDIO.pcm TIMING.csv")
