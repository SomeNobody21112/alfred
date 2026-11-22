#!/usr/bin/env python3
"""Does the follow-up listener hear sir over room noise, music and videos?

Mixes sir's own recordings (~/.local/share/alfred/my-voice) over real background
audio from the same mic (the saved false-wake clips: videos, music, room talk) and
feeds each stream to the follow-up TurnDetector, the way follow_up_turn() does.

    ~/.venvs/alfred/bin/python evals/followup_vad_eval.py          # working tree
    ~/.venvs/alfred/bin/python evals/followup_vad_eval.py --head   # last commit, for comparison

heard   = sir's answer was detected as speech (a miss = his answer is cancelled unheard)
noise   = a background-only window was taken for speech (then Whisper's transcript decides)
end     = seconds from the end of his answer to the detector ending the turn
"""
import array
import importlib.util
import statistics
import subprocess
import sys
import tempfile
import wave
from pathlib import Path

ALFRED = Path(__file__).resolve().parent.parent
VOICE = Path.home() / ".local/share/alfred/my-voice"
CALIB = Path.home() / "Projects/voice-agent/fono/calibration/wakeword"
BACKGROUNDS = sorted((CALIB / "neg-hard").glob("*.wav")) + sorted((CALIB / "negatives/zz_hard").glob("*.wav"))
RATE = 16000
LEAD_S, TAIL_S, WINDOW_S = 0.6, 2.5, 8.5


def load_module(head: bool):
    path = ALFRED / "followup/alfred_followup.py"
    if head:
        src = subprocess.run(["git", "-C", str(ALFRED), "show", "HEAD:followup/alfred_followup.py"],
                             capture_output=True, text=True, check=True).stdout
        path = Path(tempfile.mkdtemp()) / "alfred_followup_head.py"
        path.write_text(src)
    spec = importlib.util.spec_from_file_location("followup_under_test", path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def read(path: Path) -> array.array:
    with wave.open(str(path)) as w:
        assert (w.getframerate(), w.getnchannels(), w.getsampwidth()) == (RATE, 1, 2), path
        return array.array("h", w.readframes(w.getnframes()))


def loop_to(pcm: array.array, n: int) -> array.array:
    out = array.array("h")
    while len(out) < n:
        out.extend(pcm)
    return out[:n]


def mix(speech: array.array, bg: array.array, at: int) -> array.array:
    out = array.array("h", bg)
    for i, s in enumerate(speech):
        out[at + i] = max(-32768, min(32767, out[at + i] + s))
    return out


def run(mod, pcm: array.array):
    """Feed pcm like follow_up_turn() does. Returns (result, heard, seconds consumed)."""
    det = mod.TurnDetector()
    # HEAD's detector takes the loudness of 20 ms frames; the new one Silero's probability per 32 ms.
    silero = hasattr(mod, "SileroVAD")
    frame = mod.VAD_CHUNK if silero else mod.FRAME
    if silero:
        mod.VAD.reset()
    raw = pcm.tobytes()
    for off in range(0, len(raw) - frame * 2 + 1, frame * 2):
        chunk = raw[off:off + frame * 2]
        result = det.feed(mod.VAD(chunk) if silero else mod.rms(array.array("h", chunk)))
        if result:
            return result, det.speaking, (off + frame * 2) / 2 / RATE
    return None, det.speaking, len(pcm) / RATE


def scale(pcm: array.array, gain: float) -> array.array:
    return array.array("h", (max(-32768, min(32767, int(x * gain))) for x in pcm))


# (name, voice gain, background gain, something loud in the first 0.3 s): the loud start is
# Alfred's own voice tail or music, which a noise floor measured there mistakes for the room.
CONDITIONS = [("normal", 1, 1, False), ("soft voice", 0.35, 1, False), ("soft voice, ducked bg", 0.35, 0.2, False),
              ("loud start", 1, 1, True), ("loud start, soft voice", 0.4, 1, True)]


def main():
    mod = load_module("--head" in sys.argv)
    voices = [read(p) for p in sorted(VOICE.glob("*.wav"))]
    bgs = [read(p) for p in BACKGROUNDS]
    assert voices and bgs, "need my-voice clips and false-wake background clips"
    print("HEAD" if "--head" in sys.argv else "working tree")
    lead = int(LEAD_S * RATE)
    for name, vgain, bgain, loud in CONDITIONS:
        heard, ends = 0, []
        for i, v in enumerate(voices):
            v = scale(v, vgain)
            bg = scale(loop_to(bgs[i % len(bgs)], lead + len(v) + int(TAIL_S * RATE)), bgain)
            if loud:
                bg = mix(voices[(i + 7) % len(voices)][RATE // 2:RATE // 2 + int(0.3 * RATE)], bg, 0)
            result, was_heard, t = run(mod, mix(v, bg, lead))
            heard += was_heard
            if was_heard and result == "done":
                ends.append(t - (lead + len(v)) / RATE)
        end = f", turn ends {statistics.median(ends):.2f}s after speech (median)" if ends else ""
        print(f"  {name:24s} heard {heard}/{len(voices)}{end}")
    noise = sum(run(mod, loop_to(bg, int(WINDOW_S * RATE)))[1] for bg in bgs)
    print(f"  background alone taken as speech: {noise}/{len(bgs)} (Whisper's transcript then decides)")


if __name__ == "__main__":
    main()
