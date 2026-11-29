#!/usr/bin/env python3
"""Enrol sir's voice for the voice lock (alfred_followup.py), and calibrate it.

Builds a voiceprint (mean CAM++ speaker embedding, via sherpa-onnx) from his own
recordings (evals/record_my_voice.py), then scores:
  * each of his clips against a voiceprint of the *other* clips (and its first 2 s,
    as short as a real "Alfred, ..." wake), so his own scores are honest;
  * the saved false wakes (videos, other people; some may be him).
The threshold sits safely under his lowest honest score. Writes
~/.local/share/alfred/voiceprint.json (private; never in the repo).

Run: ~/.venvs/alfred/bin/python followup/enroll_voice.py
"""
import glob
import json
import sys
import wave
from pathlib import Path

import numpy as np

HOME = Path.home()
MODEL = HOME / ".local/share/alfred/models/wespeaker_en_voxceleb_CAM++.onnx"
MINE = HOME / ".local/share/alfred/my-voice"
NEG = HOME / "Projects/voice-agent/fono/calibration/wakeword/neg-hard"
OUT = HOME / ".local/share/alfred/voiceprint.json"
MARGIN = 0.10   # under his lowest honest score: a bad mic day must not lock him out


def load(path: Path) -> np.ndarray:
    with wave.open(str(path)) as w:
        assert w.getframerate() == 16000 and w.getnchannels() == 1 and w.getsampwidth() == 2, path
        return np.frombuffer(w.readframes(w.getnframes()), dtype=np.int16).astype(np.float32) / 32768


def extractor():
    import sherpa_onnx
    return sherpa_onnx.SpeakerEmbeddingExtractor(
        sherpa_onnx.SpeakerEmbeddingExtractorConfig(model=str(MODEL), num_threads=1))


def embed(ex, pcm: np.ndarray) -> np.ndarray:
    s = ex.create_stream()
    s.accept_waveform(16000, pcm)
    s.input_finished()
    v = np.array(ex.compute(s), dtype=np.float32)
    return v / np.linalg.norm(v)


def unit(v: np.ndarray) -> np.ndarray:
    return v / np.linalg.norm(v)


def main() -> None:
    mine = sorted(MINE.glob("*.wav"))
    if len(mine) < 10:
        sys.exit(f"need at least 10 recordings in {MINE} (evals/record_my_voice.py), found {len(mine)}")
    ex = extractor()
    full = [embed(ex, load(p)) for p in mine]
    short = [embed(ex, load(p)[:32000]) for p in mine]
    honest = []
    for i in range(len(mine)):
        rest = unit(np.mean([e for j, e in enumerate(full) if j != i], axis=0))
        honest += [float(full[i] @ rest), float(short[i] @ rest)]
    voiceprint = unit(np.mean(full, axis=0))
    negs = sorted(glob.glob(str(NEG / "*.wav")))
    neg = sorted(float(embed(ex, load(Path(p))) @ voiceprint) for p in negs)
    lo = min(honest)
    threshold = round(lo - MARGIN, 3)
    print(f"sir, honest scores ({len(honest)}): min {lo:.3f}  median {np.median(honest):.3f}")
    if neg:
        print(f"false wakes ({len(neg)}): max {neg[-1]:.3f}  median {np.median(neg):.3f}  "
              f"blocked at {threshold}: {sum(s < threshold for s in neg)}/{len(neg)}")
        print("highest false-wake scores (may be sir himself):", [round(s, 3) for s in neg[-5:]])
    OUT.write_text(json.dumps({"model": MODEL.name, "threshold": threshold, "clips": len(mine),
                               "voiceprint": [round(float(x), 6) for x in voiceprint]}))
    OUT.chmod(0o600)
    print(f"wrote {OUT} (threshold {threshold})")


if __name__ == "__main__":
    main()
