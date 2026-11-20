#!/usr/bin/env python3
"""Which speech-recognition setup hears sir best? Word error rate (WER) on
Indian-accented English (Common Voice, speakers who marked an Indian accent) and
non-Indian English (LibriSpeech), plus silent clips that must come back empty
(a prompt can make Whisper invent words from silence).

    python3 evals/stt_eval.py            # 40 Indian + 25 LibriSpeech + 3 silent clips
    python3 evals/stt_eval.py --mine DIR # also sir's own recordings: DIR/*.wav + DIR/*.txt

Clips are cached in ~/.cache/alfred-stt-eval. Uses Fono's Groq key, at the free
tier's 20 requests a minute, so a full run takes about 25 minutes.
"""
import array
import io
import json
import random
import re
import subprocess
import sys
import time
import tomllib
import urllib.error
import urllib.request
import uuid
import wave
from pathlib import Path

SECRETS = Path.home() / ".config/fono/secrets.toml"
CACHE = Path.home() / ".cache/alfred-stt-eval"
VIEWER = "https://datasets-server.huggingface.co/rows"
GROQ = "https://api.groq.com/openai/v1/audio/transcriptions"
PAUSE_S = 3.2  # Groq free tier: 20 requests a minute
VOCAB = ("Alfred, play Loser by Tame Impala on Spotify. Open VS Code and Brave. "
         "Set a timer for ten minutes, sir.")
CONFIGS = [  # (name, model, language, prompt)
    ("turbo auto (now)", "whisper-large-v3-turbo", None, None),
    ("turbo en", "whisper-large-v3-turbo", "en", None),
    ("turbo en+vocab", "whisper-large-v3-turbo", "en", VOCAB),
    ("v3 auto", "whisper-large-v3", None, None),
    ("v3 en", "whisper-large-v3", "en", None),
    ("v3 en+vocab", "whisper-large-v3", "en", VOCAB),
]

UNITS = ("zero one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen "
         "sixteen seventeen eighteen nineteen").split()
TENS = {"twenty": 20, "thirty": 30, "forty": 40, "fifty": 50, "sixty": 60, "seventy": 70, "eighty": 80, "ninety": 90}
ABBR = {"mr": "mister", "mrs": "missus", "dr": "doctor", "st": "saint", "ok": "okay", "vs": "versus",
        "wifi": "wi fi", "colour": "color"}


def norm(text):
    """Same normaliser for every setup, so the comparison is fair: number words become digits,
    so "six thirty", "6.30" and "630" all read 630, and "sixty percent" equals "60%"."""
    t = text.lower().replace("’", "'").replace("%", " percent").replace("p.m.", "pm").replace("a.m.", "am")
    t = re.sub(r"(?<=\d)[.:](?=\d)", "", t)            # 6.30 / 6:30 -> 630
    t = re.sub(r"(?<=[a-z])\.(?=[a-z])", " dot ", t)    # github.com -> github dot com
    t = re.sub(r"[^\w\s']", " ", t.replace("-", " "))
    words = []
    for w in t.split():
        w = ABBR.get(w.strip("'"), w.strip("'"))
        for w in w.split():
            if w in UNITS:
                w = str(UNITS.index(w))
            elif w in TENS:
                w = str(TENS[w])
            if words and w.isdigit() and words[-1].isdigit():
                prev = words.pop()  # "20 5" -> 25, "6 30" -> 630
                w = str(int(prev) + int(w)) if prev.endswith("0") and len(w) == 1 else prev + w
            words.append(w)
    return words


def wer_counts(ref, hyp):
    """(edits, reference length) by word-level Levenshtein."""
    r, h = norm(ref), norm(hyp)
    prev = list(range(len(h) + 1))
    for i, rw in enumerate(r, 1):
        cur = [i]
        for j, hw in enumerate(h, 1):
            cur.append(min(prev[j] + 1, cur[j - 1] + 1, prev[j - 1] + (rw != hw)))
        prev = cur
    return prev[-1], len(r)


def to_wav16k(raw: bytes) -> bytes:
    return subprocess.run(["ffmpeg", "-loglevel", "error", "-i", "pipe:0", "-ac", "1", "-ar", "16000", "-f", "wav", "pipe:1"],
                          input=raw, capture_output=True, check=True).stdout


def fetch(url):
    """GET with retries: the dataset viewer answers 5xx while it prepares a page
    and 429 when asked too fast."""
    req = urllib.request.Request(url, headers={"User-Agent": "alfred-stt-eval"})
    for attempt in range(6):
        time.sleep(1.0)  # stay well under Hugging Face's anonymous rate limit
        try:
            return urllib.request.urlopen(req, timeout=60).read()
        except (urllib.error.HTTPError, urllib.error.URLError, TimeoutError) as e:
            code = getattr(e, "code", None)
            if attempt == 5 or (code is not None and code < 500 and code != 429):
                raise
            wait = e.headers.get("retry-after") if code == 429 else None
            time.sleep(min(float(wait), 300) if wait and wait.isdigit() else 15 * (attempt + 1))


def viewer_rows(dataset, config, split, offset, length):
    q = f"?dataset={dataset}&config={config}&split={split}&offset={offset}&length={length}"
    return json.loads(fetch(VIEWER + q))["rows"]


def audio_src(audio):
    """The viewer gives audio as [{src, type}] (sometimes a bare {src, type})."""
    return (audio[0] if isinstance(audio, list) else audio)["src"]


def indian_clips(n):
    """Common Voice clips whose speaker marked only an Indian accent, one per speaker,
    spread across the dataset so many speakers are heard."""
    out, seen, rng = [], set(), random.Random(7)
    for off in rng.sample(range(0, 110_000, 100), 80):
        if len(out) >= n:
            break
        try:
            rows = viewer_rows("ishands/commonvoice-indian_accent", "default", "train", off, 20)
        except urllib.error.URLError as e:  # this page keeps failing: other offsets will do
            print(f"skipping offset {off}: {e}", flush=True)
            continue
        for r in rows:
            row = r["row"]
            if (row["client_id"] in seen or row["accents"] != "India and South Asia (India, Pakistan, Sri Lanka)"
                    or row["up_votes"] < 2 or row["down_votes"] > 0):
                continue
            seen.add(row["client_id"])
            out.append((f"in-{off}-{r['row_idx']}", audio_src(row["audio"]), row["sentence"]))
            break
    return out


def libri_clips(n):
    rows = viewer_rows("hf-internal-testing/librispeech_asr_dummy", "clean", "validation", 0, 73)
    return [(f"ls-{r['row']['id']}", audio_src(r["row"]["audio"]), r["row"]["text"]) for r in rows[:n]]


def silent_clips():
    """Room-tone level noise, 3 s each: the right transcript is nothing."""
    out = []
    for i, level in enumerate([0, 60, 200]):
        rng = random.Random(i)
        pcm = array.array("h", (int(rng.gauss(0, level)) for _ in range(48000)))
        buf = io.BytesIO()
        with wave.open(buf, "wb") as w:
            w.setnchannels(1)
            w.setsampwidth(2)
            w.setframerate(16000)
            w.writeframes(pcm.tobytes())
        out.append((f"silence-{level}", buf.getvalue(), ""))
    return out


def cached(clips):
    CACHE.mkdir(parents=True, exist_ok=True)
    ready = []
    for cid, src, text in clips:
        f = CACHE / f"{cid}.wav"
        if not f.exists():
            f.write_bytes(src if isinstance(src, bytes) else to_wav16k(fetch(src)))
        ready.append((cid, f.read_bytes(), text))
    return ready


def groq_key():
    sec = tomllib.loads(SECRETS.read_text())
    return sec.get("GROQ_API_KEY") or sec.get("keys", {}).get("GROQ_API_KEY")


def transcribe(key, wav, model, lang, prompt):
    fields = [("model", model), ("response_format", "verbose_json"), ("temperature", "0")]
    fields += [("language", lang)] if lang else []
    fields += [("prompt", prompt)] if prompt else []
    b = uuid.uuid4().hex
    body = b"".join(f'--{b}\r\nContent-Disposition: form-data; name="{k}"\r\n\r\n{v}\r\n'.encode() for k, v in fields)
    body += (f'--{b}\r\nContent-Disposition: form-data; name="file"; filename="a.wav"\r\n'
             "Content-Type: audio/wav\r\n\r\n").encode() + wav + f"\r\n--{b}--\r\n".encode()
    req = urllib.request.Request(GROQ, body, {"Authorization": f"Bearer {key}", "User-Agent": "alfred-stt-eval",
                                              "Content-Type": f"multipart/form-data; boundary={b}"})
    for attempt in range(6):
        try:
            d = json.load(urllib.request.urlopen(req, timeout=60))
            return d.get("text", "").strip(), d.get("language", "")
        except urllib.error.HTTPError as e:
            if e.code != 429 or attempt == 5:
                raise
            time.sleep(min(float(e.headers.get("retry-after") or 20), 120) + 1)


def mine(d: Path):
    """Sir's own recordings: name.wav next to name.txt (what was said)."""
    return [(f"me-{w.stem}", w.read_bytes(), w.with_suffix(".txt").read_text().strip())
            for w in sorted(d.glob("*.wav")) if w.with_suffix(".txt").exists()]


def self_test():
    assert wer_counts("Mr. Smith has 3 cats", "mister smith has three cats") == (0, 5)
    for said, heard in [("Turn the volume up to sixty percent.", "Turn the volume up to 60%."),
                        ("Set a timer for twenty five minutes.", "set a timer for 25 minutes"),
                        ("Wake me up at six thirty", "Wake me up at 6.30"), ("at six thirty", "at 630"),
                        ("Remind me at five pm", "Remind me at 5 p.m."), ("go to github dot com", "go to github.com"),
                        ("turn on Wi-Fi", "turn on wifi"), ("my to do list", "my to-do list")]:
        assert wer_counts(said, heard)[0] == 0, (said, heard, norm(said), norm(heard))
    assert wer_counts("play loser", "play closer") == (1, 2)
    assert wer_counts("a b c", "") == (3, 3)
    assert wer_counts("", "") == (0, 0)
    assert norm("It's Tame-Impala!") == ["it's", "tame", "impala"]
    assert audio_src([{"src": "u", "type": "x"}]) == "u" == audio_src({"src": "u"})


def main(argv):
    self_test()
    if argv == ["--self-test"]:
        print("self-test ok")
        return
    sets = {"indian": cached(indian_clips(40)), "libri": cached(libri_clips(25)), "silence": cached(silent_clips())}
    if "--mine" in argv:
        sets["mine"] = mine(Path(argv[argv.index("--mine") + 1]).expanduser())
    print({k: len(v) for k, v in sets.items()}, flush=True)
    key = groq_key()
    results = {}
    log = CACHE / f"run-{time.strftime('%Y%m%d-%H%M')}.jsonl"
    with log.open("w") as out:
        for name, model, lang, prompt in CONFIGS:
            stats = {}
            for set_name, clips in sets.items():
                edits = words = invented = 0
                langs = {}
                for cid, wav, ref in clips:
                    hyp, got_lang = transcribe(key, wav, model, lang, prompt)
                    time.sleep(PAUSE_S)
                    e, n = wer_counts(ref, hyp)
                    edits, words = edits + e, words + n
                    invented += set_name == "silence" and bool(norm(hyp))
                    langs[got_lang] = langs.get(got_lang, 0) + 1
                    out.write(json.dumps({"config": name, "clip": cid, "ref": ref, "hyp": hyp, "lang": got_lang}) + "\n")
                    out.flush()
                stats[set_name] = {"wer": edits / words if words else None, "invented": invented, "langs": langs}
            results[name] = stats
            s = stats
            print(f"{name:18} Indian WER {s['indian']['wer']:.1%}  LibriSpeech WER {s['libri']['wer']:.1%}  "
                  f"silence->words {s['silence']['invented']}/3"
                  + (f"  mine WER {s['mine']['wer']:.1%}" if s.get("mine", {}).get("wer") is not None else "")
                  + (f"  Indian heard as {s['indian']['langs']}" if lang is None else ""), flush=True)
    (CACHE / "last-results.json").write_text(json.dumps(results, indent=1))
    print(f"\nper-clip log: {log}")


if __name__ == "__main__":
    main(sys.argv[1:])
