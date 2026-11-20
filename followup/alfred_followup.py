#!/usr/bin/env python3
"""Alfred follow-up listener: after Alfred finishes a spoken reply, listen again
without the wake word, so a conversation can continue.

Fono has no follow-up mode for non-realtime models, so this sidecar watches the
daemon's state (`fono use show`) and, when a reply ends (AssistantSpeaking ->
Idle), opens a short window with `fono assistant press`. It ends the turn itself
with `fono assistant release` once the user stops talking, or `fono cancel` if
they say nothing. Follow-ups never chain on noise: a new window opens only
after a turn where the user really spoke.

It also keeps the last few seconds of mic audio. Every wake-word wake is
double-checked: that audio goes to Whisper, and if "Alfred" isn't in it (a
video or someone in the room fooled the wake model) the wake is cancelled at
once. Clips of false wakes are saved to NEG_DIR as hard negatives for the next
wake-word retrain. Stdlib only.

Run: python3 alfred_followup.py           (needs the fono daemon running)
Test: python3 alfred_followup.py --self-test
"""
import array
import collections
import http.server
import io
import json
import math
import random
import re
import sqlite3
import subprocess
import sys
import threading
import time
import tomllib
import urllib.request
import uuid
import wave
from datetime import datetime
from pathlib import Path

MIC = "alfred_mic"          # PipeWire noise-suppressed source (60-alfred-mic.conf)
RATE = 16000
FRAME = 320                 # 20 ms at 16 kHz
POLL_S = 0.3                # daemon state poll interval
SETTLE_S = 0.3              # let Alfred's last word fade before listening
WAIT_SPEECH_S = 8.0         # silence this long after a reply = conversation over
END_SILENCE_S = 1.0         # pause that ends the user's turn
MAX_TURN_S = 30.0           # hard cap on one follow-up turn
CALIB_FRAMES = 10           # first 200 ms = noise floor
START_RATIO, END_RATIO = 4.0, 2.5
MIN_SPEECH_RMS = 300        # absolute floor so a near-silent room can't trigger
SPEECH_CONFIRM = 8          # 160 ms of loud frames = speech started
WAKE_MAX_S = 15.0           # a wake recording still open this long = false wake
PRE_WAKE_S = 3.0            # audio kept from before a wake, saved if it was false
NEG_DIR = Path.home() / "Projects/voice-agent/fono/calibration/wakeword/neg-hard"
SECRETS = Path.home() / ".config/fono/secrets.toml"   # Fono's own Groq key
VERIFY_URL = "https://api.groq.com/openai/v1/audio/transcriptions"
HERE = Path(__file__).resolve().parent
SIGNOFFS = sorted((HERE / "signoff").glob("*.wav"))   # pre-rendered, so no TTS quota
FONO_DB = Path.home() / ".local/share/fono/conversations.sqlite"
TODO_FILE = Path.home() / ".local/state/quickshell/user/todo.json"  # the sidebar's To Do tab
DASH_ADDR = ("127.0.0.1", 7342)

# Shared with the dashboard thread (GIL-atomic dict/deque updates are enough here).
STATUS = {"state": "", "phase": "", "level": 0.0, "score": 0.0, "listening": False}
EVENTS = collections.deque(maxlen=80)


def log(kind: str, text: str) -> None:
    EVENTS.append({"t": time.time(), "kind": kind, "text": text})
    print(f"{kind}: {text}", flush=True)


class MicRing:
    """Always-on pw-record into a ring buffer of the last PRE_WAKE_S seconds."""

    def __init__(self):
        self.buf = collections.deque(maxlen=int(PRE_WAKE_S * RATE / FRAME))
        threading.Thread(target=self._run, daemon=True).start()

    def _run(self):
        while True:
            rec = subprocess.Popen(
                ["pw-record", "--raw", "--target", MIC, "--rate", str(RATE), "--channels", "1", "--format", "s16", "-"],
                stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
            while (raw := rec.stdout.read(FRAME * 2)) and len(raw) == FRAME * 2:
                self.buf.append(raw)
                STATUS["level"] = rms(array.array("h", raw))
            rec.kill()
            time.sleep(2)  # source gone (suspend, PipeWire restart): retry

    def snapshot(self) -> bytes:
        return b"".join(self.buf)


def save_negative(pcm: bytes) -> None:
    if len(pcm) < RATE:  # under 0.5 s: the ring was still filling
        return
    NEG_DIR.mkdir(parents=True, exist_ok=True)
    path = NEG_DIR / f"false-wake-{datetime.now():%Y%m%d-%H%M%S}.wav"
    with wave.open(str(path), "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(RATE)
        w.writeframes(pcm)
    log("negative", f"saved {path.name} for wake-word retraining")


def rms(frame) -> float:
    return math.sqrt(sum(x * x for x in frame) / len(frame)) if frame else 0.0


class TurnDetector:
    """Energy VAD over 20 ms frames: returns 'done', 'no_speech' or None (keep going)."""

    def __init__(self):
        self.floor_samples, self.floor = [], None
        self.loud = 0
        self.speaking = False
        self.quiet_frames = 0
        self.frames = 0

    def feed(self, level: float):
        self.frames += 1
        if self.floor is None:
            self.floor_samples.append(level)
            if len(self.floor_samples) >= CALIB_FRAMES:
                self.floor = max(sorted(self.floor_samples)[len(self.floor_samples) // 2], 1.0)
            return None
        elapsed = self.frames * FRAME / RATE
        if not self.speaking:
            self.loud = self.loud + 1 if level > max(self.floor * START_RATIO, MIN_SPEECH_RMS) else 0
            if self.loud >= SPEECH_CONFIRM:
                self.speaking = True
            elif elapsed >= WAIT_SPEECH_S:
                return "no_speech"
            return None
        quiet = level < max(self.floor * END_RATIO, MIN_SPEECH_RMS * 0.6)
        self.quiet_frames = self.quiet_frames + 1 if quiet else 0
        if self.quiet_frames * FRAME / RATE >= END_SILENCE_S or elapsed >= MAX_TURN_S:
            return "done"
        return None


def fsm_state() -> str:
    try:
        out = subprocess.run(["fono", "use", "show"], capture_output=True, text=True, timeout=3).stdout
    except (OSError, subprocess.TimeoutExpired):
        return ""
    m = re.search(r"fsm=(\w+)", out)
    STATUS["state"] = m.group(1) if m else ""  # every poll, also inside the guard and follow-up loops
    return STATUS["state"]


def follow_up_turn() -> bool:
    """One follow-up window. True only if the user actually spoke in it."""
    time.sleep(SETTLE_S)
    if fsm_state() != "Idle":  # user already re-woke him or pressed F8
        log("follow-up", "skipped, Alfred busy")
        return False
    rec = subprocess.Popen(
        ["pw-record", "--raw", "--target", MIC, "--rate", str(RATE), "--channels", "1", "--format", "s16", "-"],
        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    subprocess.run(["fono", "assistant", "press"], capture_output=True)
    # The daemon flips to AssistantRecording a moment after `press` returns;
    # checking before that once read as "Fono already ended it" and dropped a real answer.
    deadline = time.monotonic() + 1.5
    while fsm_state() != "AssistantRecording":
        if time.monotonic() > deadline:
            rec.terminate()
            log("follow-up", "Alfred did not start listening")
            return False
        time.sleep(0.05)
    STATUS["listening"] = True
    log("listen", "listening for your answer (no wake word needed)")
    det, result = TurnDetector(), None
    try:
        while result is None:
            raw = rec.stdout.read(FRAME * 2)
            if len(raw) < FRAME * 2:
                result = "no_speech"
                break
            result = det.feed(rms(array.array("h", raw)))
            if det.frames % 15 == 0 and fsm_state() != "AssistantRecording":
                if det.speaking:
                    log("follow-up", "heard you")
                    return True
                # Fono's own energy auto-stop sent room noise off as a question: drop the reply.
                subprocess.run(["fono", "cancel"], capture_output=True)
                log("sleep", "only noise, back to sleep")
                return False
    finally:
        rec.terminate()
        STATUS["listening"] = False
    if result == "done":
        subprocess.run(["fono", "assistant", "release"], capture_output=True)
        log("follow-up", "heard you")
        return True
    subprocess.run(["fono", "cancel"], capture_output=True)
    log("sleep", "no answer, back to sleep")
    if SIGNOFFS:
        subprocess.run(["pw-play", str(random.choice(SIGNOFFS))], capture_output=True, timeout=10)
    return False


# Short replies that end the conversation ("that's all", "thanks Alfred", "goodnight").
DISMISS = re.compile(
    r"^(no|nope|nah|no sir|no thanks?( you)?|that'?s (all|it|everything)|that (will|'ll) be all|"
    r"(ok(ay)?|thanks?|thank you|cheers|great|perfect|cool)( so much| very much)?|"
    r"nothing( else)?|i'?m (good|done|fine)|we'?re done|never ?mind|go (back )?to sleep|"
    r"(good ?night|good ?bye|bye|see you|later)|dismissed|stop listening|that'?s fine)"
    r"([ ,]+(alfred|sir|mate|man|buddy|then|for now|thanks?|thank you))*$",
    re.I)


def dismissed(text: str) -> bool:
    words = re.sub(r"[^\w\s']", " ", text).split()
    return 0 < len(words) <= 7 and bool(DISMISS.match(" ".join(words)))


def last_user_words(max_age_s: float = 120) -> str:
    """What sir said last, from Fono's own conversation log (read-only)."""
    try:
        db = sqlite3.connect(f"file:{FONO_DB}?mode=ro", uri=True, timeout=1)
        row = db.execute("select text, ts from turn where role='user' order by id desc limit 1").fetchone()
        db.close()
    except sqlite3.Error:
        return ""
    return row[0] if row and time.time() - row[1] <= max_age_s else ""


def wav_bytes(pcm: bytes) -> bytes:
    buf = io.BytesIO()
    with wave.open(buf, "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(RATE)
        w.writeframes(pcm)
    return buf.getvalue()


def edit_distance(a: str, b: str) -> int:
    d = list(range(len(b) + 1))
    for i, x in enumerate(a, 1):
        prev, d[0] = d[0], i
        for j, y in enumerate(b, 1):
            prev, d[j] = d[j], min(d[j] + 1, d[j - 1] + 1, prev + (x != y))
    return d[-1]


def heard_alfred(text: str) -> bool:
    """Whisper spells the name a few ways ("Alfred", "Al Fred", "Alfread")."""
    w = re.findall(r"[a-z]+", text.lower())
    return any(len(c) >= 4 and edit_distance(c, "alfred") <= 2 for c in w + [a + b for a, b in zip(w, w[1:])])


def verify_wake(pcm: bytes):
    """(said_alfred, transcript). said_alfred is None when the check couldn't run,
    and then the wake stands: better a false wake than ignoring sir."""
    try:
        sec = tomllib.loads(SECRETS.read_text())
        key = sec.get("GROQ_API_KEY") or sec.get("keys", {}).get("GROQ_API_KEY")
        b = uuid.uuid4().hex
        fields = [("model", "whisper-large-v3-turbo"), ("language", "en"), ("temperature", "0")]
        body = b"".join(f'--{b}\r\nContent-Disposition: form-data; name="{k}"\r\n\r\n{v}\r\n'.encode() for k, v in fields)
        body += (f'--{b}\r\nContent-Disposition: form-data; name="file"; filename="wake.wav"\r\n'
                 f'Content-Type: audio/wav\r\n\r\n').encode() + wav_bytes(pcm) + f"\r\n--{b}--\r\n".encode()
        req = urllib.request.Request(VERIFY_URL, body, {"Authorization": f"Bearer {key}", "User-Agent": "alfred-followup",
                                                        "Content-Type": f"multipart/form-data; boundary={b}"})
        text = json.load(urllib.request.urlopen(req, timeout=4))["text"].strip()
    except Exception as e:  # no key, offline, rate limit: let the wake stand
        print(f"wake check skipped: {e}", flush=True)
        return None, ""
    return heard_alfred(text), text


def guard_wake(pre_wake: bytes) -> bool:
    """Fono's silence auto-stop only arms after speech, so a false wake with
    nobody talking records forever. Cancel if a wake recording runs too long,
    and keep the audio that fooled the wake model. True = it was cancelled.
    (A VAD here calibrated its noise floor on the user's own voice right after
    "Alfred" and cancelled real commands.)"""
    # Only wake-word wakes are checked; an F8 press is never second-guessed.
    last_wake = next((e["t"] for e in reversed(EVENTS) if e["kind"] == "wake"), 0)
    if time.time() - last_wake < 4 and len(pre_wake) >= RATE:
        said, text = verify_wake(pre_wake)
        if said is False and fsm_state() != "Idle":
            subprocess.run(["fono", "cancel"], capture_output=True)
            log("false-wake", f"no \"Alfred\" in what I heard (\"{text[:60]}\"), back to sleep")
            save_negative(pre_wake)
            return True
    deadline = time.monotonic() + WAKE_MAX_S
    while fsm_state() == "AssistantRecording":
        if time.monotonic() > deadline:
            subprocess.run(["fono", "cancel"], capture_output=True)
            log("false-wake", f"nobody spoke for {WAKE_MAX_S:.0f}s, back to sleep")
            save_negative(pre_wake)
            return True
        time.sleep(POLL_S)
    return False


def tail_fono_log() -> None:
    """Wake scores and turn timings from the daemon's journal (wake debug logging is on)."""
    proc = subprocess.Popen(["journalctl", "--user", "-u", "app-fono@autostart", "-f", "-n", "0", "-o", "cat"],
                            stdout=subprocess.PIPE, text=True)
    for line in proc.stdout:
        if m := re.search(r"wake: fired .*score=([\d.]+)", line):
            STATUS["score"] = float(m.group(1))
            log("wake", f"heard \"Alfred\" (confidence {float(m.group(1)):.0%})")
        elif m := re.search(r"wake: candidate max_score=([\d.]+)", line):
            STATUS["score"] = float(m.group(1))
        elif "THINKING → SYNTHESISING" in line:
            STATUS["phase"] = "synthesising"  # words are coming, voice not started yet
        elif re.search(r"assistant: .* [1-9]\d* chars in .* 0 chars out", line):
            # The brain answered a real question with nothing: never leave sir hanging in silence.
            log("error", "the brain returned an empty reply; asked sir to repeat")
            threading.Thread(target=subprocess.run, daemon=True, kwargs={
                "args": ["fono", "speak", "stream"], "input": "I beg your pardon, sir. Could you say that again?",
                "text": True, "capture_output": True, "timeout": 30}).start()
        elif m := re.search(r"assistant: ([\d.]+m?s) \|.*stt (\d+)ms .*llm (\d+)ms ttfb", line):
            log("reply", f"answered in {m.group(1)} (ears {m.group(2)} ms, brain {m.group(3)} ms)")
        elif "assistant stream error" in line or "assistant turn failed" in line or "TTS synth failed" in line:
            log("error", re.sub(r"^.*?(WARN|ERROR)\s+", "", line.strip())[:140])


def recent_turns(n: int = 14) -> list:
    try:
        db = sqlite3.connect(f"file:{FONO_DB}?mode=ro", uri=True, timeout=1)
        rows = db.execute("select role, text, ts from turn order by id desc limit ?", (n,)).fetchall()
        db.close()
    except sqlite3.Error:
        return []
    return [{"role": r, "text": t, "t": ts} for r, t, ts in reversed(rows)]


def read_todos() -> list:
    """The sidebar's To Do list, which Linux Hands' `todo` tool also writes."""
    try:
        raw = json.loads(TODO_FILE.read_text())
    except (OSError, ValueError):
        return []
    return [{"done": bool(i.get("done")), "text": i.get("content", "")} for i in raw if isinstance(i, dict)]


def tick_todo(index: int) -> bool:
    """Tick off item `index` (position in read_todos()); keeps the file's format."""
    try:
        raw = json.loads(TODO_FILE.read_text())
    except (OSError, ValueError):
        return False  # never rewrite a list we can't read
    if not (0 <= index < len(raw) and isinstance(raw[index], dict)) or raw[index].get("done"):
        return False
    raw[index]["done"] = True
    TODO_FILE.write_text(json.dumps(raw))
    log("todo", f"ticked off: {raw[index].get('content', '')}")
    return True


class Dashboard(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        # Only this page may tick items: a JSON body forces a CORS preflight we never
        # answer, and a foreign Origin is refused, so other websites can't write here.
        origin = self.headers.get("Origin", "")
        if (self.path != "/todo/done" or self.headers.get("Content-Type") != "application/json"
                or origin not in ("", f"http://{DASH_ADDR[0]}:{DASH_ADDR[1]}")):
            self.send_error(403)
            return
        try:
            n = int(self.headers.get("Content-Length", 0))
            ok = tick_todo(int(json.loads(self.rfile.read(min(n, 1000)))["index"]))
        except (ValueError, KeyError, TypeError):
            ok = False
        self.send_response(200 if ok else 409)
        self.end_headers()

    def do_GET(self):
        if self.path == "/state?lite":  # fast poll for the shell orb: no disk reads
            body = json.dumps({**STATUS, "lastWake": next((e["t"] for e in reversed(EVENTS) if e["kind"] == "wake"), 0)}).encode()
            ctype = "application/json"
        elif self.path == "/state":
            body = json.dumps({**STATUS, "events": list(EVENTS), "turns": recent_turns(),
                               "todos": read_todos()}).encode()
            ctype = "application/json"
        elif self.path in ("/", "/index.html"):
            body, ctype = (HERE / "dashboard.html").read_bytes(), "text/html; charset=utf-8"
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", ctype)
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):  # keep the journal clean
        pass


def main() -> None:
    ring = MicRing()
    threading.Thread(target=tail_fono_log, daemon=True).start()
    server = http.server.ThreadingHTTPServer(DASH_ADDR, Dashboard)  # loopback only
    threading.Thread(target=server.serve_forever, daemon=True).start()
    log("start", f"dashboard on http://{DASH_ADDR[0]}:{DASH_ADDR[1]}")
    prev, spoke = "", False
    while True:
        state = fsm_state()
        STATUS["state"] = state
        if state != "AssistantThinking":
            STATUS["phase"] = ""
        if prev == "AssistantSpeaking" and state == "Idle":
            said = last_user_words()
            if spoke and dismissed(said):
                log("sleep", f"you said \"{said}\", back to sleep")
                spoke = False
            elif spoke:
                spoke = follow_up_turn()
            state = fsm_state()
        elif prev == "Idle" and state == "AssistantRecording":
            spoke = not guard_wake(ring.snapshot())
            state = fsm_state()
        prev = state
        time.sleep(POLL_S)


def self_test() -> None:
    def frames(level, secs):
        return [level] * int(secs * RATE / FRAME)

    def run(levels):
        d = TurnDetector()
        for lv in levels:
            r = d.feed(lv)
            if r:
                return r, round(d.frames * FRAME / RATE, 2)
        return None, None

    # quiet room, nobody talks -> gives up after WAIT_SPEECH_S
    assert run(frames(50, 10)) == ("no_speech", WAIT_SPEECH_S), run(frames(50, 10))
    # talks 2 s, then pauses -> turn ends 1 s into the pause
    r = run(frames(50, 0.5) + frames(3000, 2) + frames(50, 3))
    assert r[0] == "done" and 3.4 <= r[1] <= 3.6, r
    # a short pause inside a sentence doesn't end the turn
    r = run(frames(50, 0.5) + frames(3000, 1) + frames(60, 0.6) + frames(3000, 1) + frames(50, 2))
    assert r[0] == "done" and r[1] > 3.0, r
    # a single click (shorter than SPEECH_CONFIRM) is not speech
    assert run(frames(50, 0.5) + frames(5000, 0.1) + frames(50, 8))[0] == "no_speech"
    # never-ending talk is capped
    assert run(frames(50, 0.5) + frames(3000, 40))[0] == "done"
    # going back to sleep: short dismissals yes, real requests no
    for s in ["That's all, Alfred.", "no thanks", "Thank you so much.", "Goodnight Alfred",
              "go to sleep", "nothing else, sir", "Okay, thanks.", "never mind"]:
        assert dismissed(s), s
    for s in ["thank you, now open firefox", "no, open the other folder", "Yo Alfred.", "",
              "what's the weather", "okay start Claude on the alfred project and fix the wake loop"]:
        assert not dismissed(s), s
    # second-stage wake check: names Whisper writes for "Alfred" pass, video chatter doesn't
    for s in [" Alfred", " Yo Alfred.", " Hey man Alfred", "Al Fred, open Brave", "Alfread?"]:
        assert heard_alfred(s), s
    for s in [" Thank you.", " Okay.", " and probably", "It's the best city in the world.", "", "I am a good salesman"]:
        assert not heard_alfred(s), s
    assert wav_bytes(b"\0\0" * 16)[:4] == b"RIFF"
    print("self-test ok")


if __name__ == "__main__":
    self_test() if "--self-test" in sys.argv else main()
