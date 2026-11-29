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
wake-word retrain.

Deep sleep: "go to sleep" / "goodnight" / "stop listening" puts him to sleep
until sir says "Alfred, wake up". While asleep every wake is cancelled at
once and only "wake up" in the next breath brings him back (an F8 press still
works). The state is a file, so it survives restarts. Stdlib only.

Deep sleep button (sidebar, POST /deep-sleep): for noisy places. Fono is
stopped and the mic ring closed, so nothing is heard at all, not even "wake up"
or F8; only the button brings him back. Also a file, so it survives restarts.

Run: ~/.venvs/alfred/bin/python alfred_followup.py   (needs the fono daemon; numpy + onnxruntime)
Test: ~/.venvs/alfred/bin/python alfred_followup.py --self-test
"""
import array
import atexit
import collections
import difflib
import http.server
import io
import json
import math
import random
import re
import signal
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
import socket

import numpy as np
import onnxruntime  # from ~/.venvs/alfred (the unit runs that python)

# This Wi-Fi hands out IPv6 that doesn't route: urllib waited ~30 s per IPv6 address before trying
# IPv4 (Gemini replies took 200 s, Alfred went silent). Try IPv4 addresses first.
_getaddrinfo = socket.getaddrinfo
socket.getaddrinfo = lambda *a, **k: sorted(_getaddrinfo(*a, **k), key=lambda r: r[0] != socket.AF_INET)

MIC = "alfred_mic"          # PipeWire noise-suppressed source (60-alfred-mic.conf)
RATE = 16000
FRAME = 320                 # 20 ms at 16 kHz
POLL_S = 0.3                # daemon state poll interval
SETTLE_S = 0.3              # let Alfred's last word fade before listening
WAIT_SPEECH_S = 8.0         # silence this long after a reply = conversation over
END_SILENCE_S = 1.0         # pause that ends the user's turn
MAX_TURN_S = 30.0           # hard cap on one follow-up turn
VAD_CHUNK = 512             # Silero VAD's fixed chunk: 32 ms at 16 kHz
SPEECH_PROB, QUIET_PROB = 0.5, 0.35   # Silero speech probability: start / end of speech
SPEECH_CONFIRM = 8          # 256 ms of speech chunks = speech started
WAKE_MAX_S = 15.0           # a wake recording still open this long = false wake
DUCK_TO = 20                # other apps' volume (%) while Alfred listens (speakers only)
DUCK_HOLD_S = 1.5           # not listening this long before restoring (bridges short gaps)
THINK_MAX_S = 90.0          # a reply still "thinking" this long is stuck (multi-step tasks run ~30 s)
PRE_WAKE_S = 3.0            # audio kept from before a wake, saved if it was false
STT_WAIT_S = 6.0            # how long to wait for Fono's transcript of a follow-up turn
ASLEEP_HEAR_S = 8.0         # asleep: "wake up" anywhere in the last 8 s counts (Fono can fire late)
NEG_DIR = Path.home() / "Projects/voice-agent/fono/calibration/wakeword/neg-hard"
SECRETS = Path.home() / ".config/fono/secrets.toml"   # Fono's own Groq key
SLEEP_FILE = Path.home() / ".local/state/alfred/asleep"   # exists = deep sleep
MUTE_FILE = Path.home() / ".local/state/alfred/muted"     # exists = deep sleep button: Fono stopped
FONO_UNIT = "app-fono@autostart.service"
WAKE_LISTEN_S = 2.0         # while asleep: how long after "Alfred" to wait for "wake up"
VERIFY_URL = "https://api.groq.com/openai/v1/audio/transcriptions"
HERE = Path(__file__).resolve().parent
SIGNOFFS = sorted((HERE / "signoff").glob("*.wav"))   # pre-rendered, so no TTS quota
FONO_DB = Path.home() / ".local/share/fono/conversations.sqlite"
TODO_FILE = Path.home() / ".local/state/quickshell/user/todo.json"  # the sidebar's To Do tab
DASH_ADDR = ("127.0.0.1", 7342)

# Shared with the dashboard thread (GIL-atomic dict/deque updates are enough here).
STATUS = {"state": "", "phase": "", "level": 0.0, "score": 0.0, "listening": False, "asleep": SLEEP_FILE.exists(),
          "muted": MUTE_FILE.exists()}
EVENTS = collections.deque(maxlen=80)
RING = None                       # MicRing, set in main()
LAST_FIRE = 0.0                   # monotonic time the wake model last fired
LAST_CANCEL = 0.0                 # monotonic time we last cancelled a turn
LAST_STT = (0.0, "")              # (monotonic time, text) of Fono's latest transcript
FOLLOW_UP = threading.Event()     # woken from deep sleep: main loop opens a listening window


def fono_cancel(**kw) -> None:
    global LAST_CANCEL
    LAST_CANCEL = time.monotonic()
    subprocess.run(["fono", "cancel"], capture_output=True, **kw)


def log(kind: str, text: str) -> None:
    EVENTS.append({"t": time.time(), "kind": kind, "text": text})
    print(f"{kind}: {text}", flush=True)


class MicRing:
    """Always-on pw-record into a ring buffer of the last ASLEEP_HEAR_S seconds."""

    def __init__(self):
        self.buf = collections.deque(maxlen=int(ASLEEP_HEAR_S * RATE / FRAME))
        threading.Thread(target=self._run, daemon=True).start()

    def _run(self):
        while True:
            if STATUS["muted"]:  # deep sleep button: the mic stays closed
                self.buf.clear()
                STATUS["level"] = 0.0
                time.sleep(0.5)
                continue
            rec = subprocess.Popen(
                ["pw-record", "--raw", "--target", MIC, "--rate", str(RATE), "--channels", "1", "--format", "s16", "-"],
                stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
            while not STATUS["muted"] and (raw := rec.stdout.read(FRAME * 2)) and len(raw) == FRAME * 2:
                self.buf.append(raw)
                STATUS["level"] = rms(array.array("h", raw))
            rec.kill()
            time.sleep(2)  # source gone (suspend, PipeWire restart): retry

    def snapshot(self, seconds: float = PRE_WAKE_S) -> bytes:
        frames = list(self.buf)
        return b"".join(frames[-max(1, int(seconds * RATE / FRAME)):])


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


class SileroVAD:
    """Speech probability of each 32 ms chunk (Silero VAD v5, MIT licence, silero_vad.onnx).
    Replaces a loudness check: when its 200 ms noise floor caught Alfred's own tail or music,
    it heard 5/40 of sir's answers; Silero 40/40 (evals/followup_vad_eval.py)."""

    def __init__(self):
        opts = onnxruntime.SessionOptions()
        opts.inter_op_num_threads = opts.intra_op_num_threads = 1
        self.session = onnxruntime.InferenceSession(str(HERE / "silero_vad.onnx"), opts,
                                                    providers=["CPUExecutionProvider"])
        self.reset()

    def reset(self) -> None:
        self.state = np.zeros((2, 1, 128), np.float32)
        self.context = np.zeros((1, 64), np.float32)  # the model expects the last 64 samples prepended

    def __call__(self, raw: bytes) -> float:
        x = np.frombuffer(raw, np.int16).astype(np.float32)[None] / 32768
        x = np.concatenate([self.context, x], axis=1)
        prob, self.state = self.session.run(None, {"input": x, "state": self.state, "sr": np.array(RATE, np.int64)})
        self.context = x[:, -64:]
        return float(prob[0][0])


VAD = SileroVAD()  # one session; follow_up_turn() resets its state per turn


class TurnDetector:
    """Speech probability per 32 ms chunk in: returns 'done', 'no_speech' or None (keep going)."""

    def __init__(self):
        self.run = 0
        self.speaking = False
        self.quiet_frames = 0
        self.frames = 0

    def feed(self, prob: float):
        self.frames += 1
        elapsed = self.frames * VAD_CHUNK / RATE
        if not self.speaking:
            self.run = self.run + 1 if prob >= SPEECH_PROB else 0
            if self.run >= SPEECH_CONFIRM:
                self.speaking = True
            elif elapsed >= WAIT_SPEECH_S:
                return "no_speech"
            return None
        self.quiet_frames = self.quiet_frames + 1 if prob < QUIET_PROB else 0
        if self.quiet_frames * VAD_CHUNK / RATE >= END_SILENCE_S or elapsed >= MAX_TURN_S:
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
    det, result, started = TurnDetector(), None, time.monotonic()
    VAD.reset()
    try:
        while result is None:
            raw = rec.stdout.read(VAD_CHUNK * 2)
            if len(raw) < VAD_CHUNK * 2:
                result = "no_speech"
                break
            result = det.feed(VAD(raw))
            if det.frames % 10 == 0 and fsm_state() != "AssistantRecording":
                # Fono's own auto-stop ended the turn. Loudness can't tell sir from music or
                # room noise here (it cancelled real answers), so judge by what Whisper heard.
                return judge_words(started)
    finally:
        rec.terminate()
        STATUS["listening"] = False
    if result == "done":
        subprocess.run(["fono", "assistant", "release"], capture_output=True)
        return judge_words(started)
    fono_cancel()
    log("sleep", "no answer, back to sleep")
    if SIGNOFFS:
        subprocess.run(["pw-play", str(random.choice(SIGNOFFS))], capture_output=True, timeout=10)
    return False


# What Whisper makes up from noise or silence.
NOISE_WORDS = {"", "you", "thank you", "thanks for watching", "bye", "so", "uh", "um", "hmm", "oh"}


def is_noise(text: str) -> bool:
    return " ".join(re.sub(r"[^\w\s']", " ", text.lower()).split()) in NOISE_WORDS


def judge_words(since: float) -> bool:
    """After a follow-up turn ends: True if sir said something. Noise is cancelled.
    No transcript in time = leave Fono's reply alone but don't chain another window."""
    deadline = time.monotonic() + STT_WAIT_S
    while LAST_STT[0] < since:
        if time.monotonic() > deadline or fsm_state() == "Idle":
            log("follow-up", "no transcript in time; letting Fono answer")
            return False
        time.sleep(0.1)
    if is_noise(LAST_STT[1]):
        fono_cancel()
        log("sleep", f"only noise (\"{LAST_STT[1]}\"), back to sleep")
        return False
    log("follow-up", "heard you")
    return True


# Short replies that end the conversation ("that's all", "thanks Alfred", "goodnight").
DISMISS = re.compile(
    r"^(no|nope|nah|no sir|no thanks?( you)?|that'?s (all|it|everything)|that (will|'ll) be all|"
    r"(ok(ay)?|thanks?|thank you|cheers|great|perfect|cool)( so much| very much)?|"
    r"nothing( else)?|i'?m (good|done|fine)|we'?re done|never ?mind|go (back )?to sleep|"
    r"(good ?night|good ?bye|bye|see you|later)|dismissed|stop listening|that'?s fine)"
    r"([ ,]+(alfred|sir|mate|man|buddy|then|for now|thanks?|thank you))*$",
    re.I)


# Clear closings anywhere in a short reply: sir rarely says them alone ("yeah that'll be all for now
# Alfred, thank you bye" kept him listening). Not "it's fine"/"okay": those often lead into a request.
CLOSING = re.compile(
    r"\b(that ?('?s|is|will be|'?ll be) (all|it|everything)|nothing else|i'?m (good|done)|we'?re done|"
    r"no thanks?|(good ?)?bye|good ?night|see you|dismissed|stop listening)\b", re.I)


def dismissed(text: str) -> bool:
    words = re.sub(r"[^\w\s']", " ", text).split()
    if not 0 < len(words) <= 12:
        return False
    return (len(words) <= 7 and bool(DISMISS.match(" ".join(words)))) or bool(CLOSING.search(" ".join(words)))


SLEEP_ASK = re.compile(r"\bgo (back )?to (sleep|bed)\b|^(alfred )?sleep\b|\bsleep (now|mode)\b|\bgood ?night\b|"
                       r"\bstop listening\b|\btake a nap\b", re.I)
WAKE_ASK = re.compile(r"\bwake ?(up|y)\b|\brise and shine\b|\bget up\b", re.I)


def mentions_alfred(text: str) -> bool:
    """Loose on purpose (Whisper writes "Alfread", "Al Fred", "Elfred"): a clip that might hold
    the name must never be saved as a wake-word negative."""
    words = re.findall(r"[a-z]+", text.lower())
    return any(difflib.SequenceMatcher(None, w, "alfred").ratio() >= 0.7
               for w in words + [a + b for a, b in zip(words, words[1:])])


def asks_sleep(text: str) -> bool:
    words = re.sub(r"[^\w\s']", " ", text).split()
    return 0 < len(words) <= 8 and bool(SLEEP_ASK.search(" ".join(words)))


def set_asleep(asleep: bool) -> None:
    SLEEP_FILE.parent.mkdir(parents=True, exist_ok=True)
    SLEEP_FILE.touch() if asleep else SLEEP_FILE.unlink(missing_ok=True)
    STATUS["asleep"] = asleep


def set_muted(on: bool) -> bool:
    """The deep-sleep button. Returns True once Fono is in the wanted state."""
    MUTE_FILE.parent.mkdir(parents=True, exist_ok=True)
    MUTE_FILE.touch() if on else MUTE_FILE.unlink(missing_ok=True)
    STATUS["muted"] = on
    if on:
        fono_cancel(timeout=5)
        STATUS["listening"] = False
    else:
        set_asleep(False)  # the button wakes him fully, voice deep sleep included
    r = subprocess.run(["systemctl", "--user", "stop" if on else "start", FONO_UNIT],
                       capture_output=True, text=True, timeout=30)
    if r.returncode:
        log("error", f"deep sleep button: systemctl failed: {r.stderr.strip()[:120]}")
        return False
    log("mute" if on else "wake", "deep sleep button: not listening at all" if on
        else "deep sleep button off: listening again")
    return True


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


def transcribe(pcm: bytes):
    """Whisper's text for a short clip, or None if it couldn't run (no key, offline, rate limit)."""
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
        return json.load(urllib.request.urlopen(req, timeout=4))["text"].strip()
    except Exception as e:
        print(f"transcription skipped: {e}", flush=True)
        return None


def guard_wake(pre_wake: bytes) -> bool:
    """Fono's silence auto-stop only arms after speech, so a false wake with
    nobody talking records forever. Cancel if a wake recording runs too long,
    and keep the audio that fooled the wake model. True = it was cancelled.
    (A VAD here calibrated its noise floor on the user's own voice right after
    "Alfred" and cancelled real commands.)"""
    deadline = time.monotonic() + WAKE_MAX_S
    while fsm_state() == "AssistantRecording":
        if time.monotonic() > deadline:
            fono_cancel()
            log("false-wake", f"nobody spoke for {WAKE_MAX_S:.0f}s, back to sleep")
            save_negative(pre_wake)
            return True
        time.sleep(POLL_S)
    return False


def on_wake() -> None:
    """Runs the moment the wake model fires (from the journal, not the 0.3 s state
    poll, which missed short commands). Only acts while asleep: then only "wake up" counts.
    (Awake wakes are not second-guessed: Whisper missed sir's own "Alfred" most of the time,
    and with "Alfred" as a hint it invented the name from silence.)"""
    if STATUS["asleep"]:
        fono_cancel()
        fired_on = RING.snapshot()  # the audio that set off the wake model
        time.sleep(WAKE_LISTEN_S)  # "Alfred, wake up" is said in one breath; the ring keeps it
        pcm = RING.snapshot(ASLEEP_HEAR_S)
        text = transcribe(pcm) or ""
        if WAKE_ASK.search(text):
            set_asleep(False)
            log("wake", "sir woke me from deep sleep")
            subprocess.run(["fono", "speak", "stream"], input="I'm here, sir. What can I do for you?",
                           text=True, capture_output=True, timeout=30)
            FOLLOW_UP.set()
        else:
            log("asleep", f"stayed asleep (heard \"{text[:50]}\"); say \"Alfred, wake up\"")
            # Several words and no "Alfred": a video or the room fired the model. Keep it for
            # retraining. Short or empty transcripts don't count: Whisper hears sir's "Alfred" as "Oh".
            if len(text.split()) >= 3 and not mentions_alfred(text):
                save_negative(fired_on)


# ───── voice lock, shadow mode: measures, blocks nothing yet ─────
# Calibration (enroll_voice.py, 2026-11-29) found no safe gap: sir's own short clips scored as
# low as 0.48 while saved false wakes spread 0.30-0.94. So every wake-word wake is scored and
# logged with what was said after it; a threshold comes from those real rows, or never.
VOICEPRINT = Path.home() / ".local/share/alfred/voiceprint.json"
SPK_MODEL = Path.home() / ".local/share/alfred/models/wespeaker_en_voxceleb_CAM++.onnx"
VOICE_LOG = Path.home() / ".local/share/alfred/voice-lock.jsonl"


def voice_score(v, voiceprint) -> float:
    return float(np.dot(v, voiceprint) / (np.linalg.norm(v) * np.linalg.norm(voiceprint)))


class VoiceLock:
    """Fails open: no model, no voiceprint or any error means no score, never a refusal."""

    def __init__(self, voiceprint: Path = VOICEPRINT, model: Path = SPK_MODEL):
        self.ex = self.print = None
        try:
            import sherpa_onnx  # only in ~/.venvs/alfred; CI and old venvs run without it
            self.print = np.array(json.loads(voiceprint.read_text())["voiceprint"], dtype=np.float32)
            self.ex = sherpa_onnx.SpeakerEmbeddingExtractor(
                sherpa_onnx.SpeakerEmbeddingExtractorConfig(model=str(model), num_threads=1))
        except Exception as e:  # noqa: BLE001 - optional feature
            print(f"voice lock off: {e}", flush=True)

    def score(self, pcm: bytes):
        if self.ex is None or len(pcm) < RATE * 2:  # under a second: too little voice to judge
            return None
        try:
            s = self.ex.create_stream()
            s.accept_waveform(RATE, np.frombuffer(pcm, dtype=np.int16).astype(np.float32) / 32768)
            s.input_finished()
            return voice_score(np.array(self.ex.compute(s), dtype=np.float32), self.print)
        except Exception as e:  # noqa: BLE001
            print(f"voice lock: {e}", flush=True)
            return None


LOCK = None


def voice_note(asleep: bool) -> None:
    global LOCK
    fired = time.monotonic()
    time.sleep(1.5)  # "Alfred" and the start of what follows are now in the ring
    LOCK = LOCK or VoiceLock()
    score = LOCK.score(RING.snapshot(3.0))
    if score is None:
        return
    while time.monotonic() < fired + 20 and LAST_STT[0] < fired:
        time.sleep(0.5)
    said = LAST_STT[1] if LAST_STT[0] >= fired else ""
    log("voice", f"voice match {score:.2f}")
    with VOICE_LOG.open("a") as f:
        f.write(json.dumps({"t": round(time.time()), "score": round(score, 3), "asleep": asleep, "said": said[:120]}) + "\n")
    VOICE_LOG.chmod(0o600)


def go_to_sleep(said: str) -> None:
    """Straight from the transcript, so it works even when the brain fails to reply."""
    set_asleep(True)
    fono_cancel()
    log("sleep", f"you said \"{said}\": deep sleep until \"Alfred, wake up\"")
    subprocess.run(["fono", "speak", "stream"], input="Very good, sir. Goodnight. Say \"Alfred, wake up\" when you need me.",
                   text=True, capture_output=True, timeout=30)


DUCKED: dict = {}  # sink-input index -> volume % to restore


def wp_remember(on: bool) -> None:
    """WirePlumber saves each app's stream volume; off while ducked, or an app that reopens its stream
    mid-duck (Brave does on pause/seek) misses the restore and starts at 20% forever after. Runtime only."""
    subprocess.run(["wpctl", "settings", "node.stream.restore-props", "true" if on else "false"], capture_output=True)


def pactl_list(what: str):
    """`pactl list <what>` as JSON, or None when pactl failed."""
    try:
        return json.loads(subprocess.run(["pactl", "-f", "json", "list", what],
                                         capture_output=True, text=True, timeout=3).stdout or "[]")
    except (OSError, ValueError, subprocess.TimeoutExpired):
        return None


def stream_volume(st: dict) -> int:
    return min(int(str(v["value_percent"]).rstrip("%")) for v in st["volume"].values())


def duck(on: bool) -> None:
    """Turn other apps' audio (Spotify, Brave...) down while Alfred listens, back up after.
    Per-stream, so Alfred's own voice stays at full volume; streams that start later are left alone.
    Never headphones: the laptop mic can't hear them, so a dip there only made sir chase the volume."""
    if on and not DUCKED:
        streams, sinks = pactl_list("sink-inputs"), pactl_list("sinks")
        if streams is None or sinks is None:
            return
        # Bluetooth headset (icon "audio-headset-bluetooth") or the jack's "[Out] Headphones" port.
        in_ears = {s["index"] for s in sinks if re.search(
            r"head(set|phone)", f'{s.get("active_port")} {s.get("properties", {}).get("device.icon_name")}', re.I)}
        for st in streams:
            p = st.get("properties", {})
            name = p.get("application.name")
            # Fono speaks through pw-play (application.name "pw-play", no binary); ducking it once also made
            # WirePlumber remember 20% for every later reply.
            if not name or name in ("fono", "pw-play") or p.get("application.process.binary") in ("fono", "pw-play"):
                continue  # echo-cancel plumbing, Alfred's own voice, his sign-off clips
            if st.get("sink") in in_ears:
                continue
            vol = stream_volume(st)
            if vol > DUCK_TO:
                if not DUCKED:
                    wp_remember(False)
                DUCKED[st["index"]] = vol
                subprocess.run(["pactl", "set-sink-input-volume", str(st["index"]), f"{DUCK_TO}%"], capture_output=True)
    elif not on and DUCKED:
        streams = pactl_list("sink-inputs")
        now = None if streams is None else {st["index"]: stream_volume(st) for st in streams}
        for idx, vol in DUCKED.items():
            # Ended meanwhile, or sir set its volume himself while it was down: leave it as it is.
            if now is None or now.get(idx) == DUCK_TO:
                subprocess.run(["pactl", "set-sink-input-volume", str(idx), f"{vol}%"], capture_output=True)
        wp_remember(True)
        DUCKED.clear()


def watch_state() -> None:
    """Keeps the orb's state fresh while main() is busy in a follow-up window
    (the orb froze on "composing"), and cancels a reply stuck thinking."""
    thinking_since, idle_since = None, time.monotonic()
    while True:
        if STATUS["muted"]:
            duck(False)
            time.sleep(POLL_S)
            continue
        state = fsm_state()
        # Only while he listens: music can't hurt him thinking or talking, and a dip through a
        # 30-90 s reply had sir turning the volume up, then down again when it came back.
        if state == "AssistantRecording" and not STATUS["asleep"]:
            idle_since = None
            duck(True)
        elif idle_since is None:
            idle_since = time.monotonic()
        elif time.monotonic() - idle_since > DUCK_HOLD_S:
            duck(False)
        if state != "AssistantThinking":
            STATUS["phase"], thinking_since = "", None
        elif thinking_since is None:
            thinking_since = time.monotonic()
        elif time.monotonic() - thinking_since > THINK_MAX_S:
            fono_cancel()
            log("error", f"a reply was stuck thinking for {THINK_MAX_S:.0f}s; cancelled it")
            thinking_since = None
        time.sleep(POLL_S)


def tail_fono_log() -> None:
    """Wake scores and turn timings from the daemon's journal (wake debug logging is on)."""
    global LAST_FIRE, LAST_STT
    proc = subprocess.Popen(["journalctl", "--user", "-u", "app-fono@autostart", "-f", "-n", "0", "-o", "cat"],
                            stdout=subprocess.PIPE, text=True)
    for line in proc.stdout:
        if m := re.search(r'STT: "(.*)" stt_ms', line):
            LAST_STT = (time.monotonic(), m.group(1))
        if m := re.search(r"wake: fired .*score=([\d.]+)", line):
            STATUS["score"] = float(m.group(1))
            log("wake", f"heard \"Alfred\" (confidence {float(m.group(1)):.0%})")
            if "-> AssistantPressed" in line:
                LAST_FIRE = time.monotonic()
                threading.Thread(target=on_wake, daemon=True).start()
                threading.Thread(target=voice_note, args=(STATUS["asleep"],), daemon=True).start()
        elif (m := re.search(r'STT: "(.*)" stt_ms', line)) and not STATUS["asleep"] and asks_sleep(m.group(1)):
            threading.Thread(target=go_to_sleep, args=(m.group(1),), daemon=True).start()
        elif m := re.search(r"wake: candidate max_score=([\d.]+)", line):
            STATUS["score"] = float(m.group(1))
        elif "THINKING → SYNTHESISING" in line:
            STATUS["phase"] = "synthesising"  # words are coming, voice not started yet
        elif re.search(r"assistant: .* [1-9]\d* chars in .* 0 chars out", line) and time.monotonic() - LAST_CANCEL > 10:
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
        # get_content_type() drops parameters: Quickshell sends "application/json;charset=UTF-8".
        if (self.path not in ("/todo/done", "/deep-sleep", "/follow-up") or self.headers.get_content_type() != "application/json"
                or origin not in ("", f"http://{DASH_ADDR[0]}:{DASH_ADDR[1]}")):
            self.send_error(403)
            return
        try:
            n = int(self.headers.get("Content-Length", 0))
            body = json.loads(self.rfile.read(min(n, 1000)))
            if self.path == "/deep-sleep":
                ok = isinstance(body["on"], bool) and set_muted(body["on"])
            elif self.path == "/follow-up":
                # Alfred spoke first (alfred_brain's check-in): listen for sir's answer.
                ok = not (STATUS["muted"] or STATUS["asleep"])
                if ok:
                    log("listen", str(body.get("why", "Alfred asked you something"))[:80])
                    FOLLOW_UP.set()
            else:
                ok = tick_todo(int(body["index"]))
        except (ValueError, KeyError, TypeError, subprocess.TimeoutExpired):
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
    global RING
    ring = RING = MicRing()
    threading.Thread(target=tail_fono_log, daemon=True).start()
    threading.Thread(target=watch_state, daemon=True).start()
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))  # so a restart never leaves the music quiet
    atexit.register(duck, False)
    wp_remember(True)  # a crash or SIGKILL mid-duck would otherwise leave it off until wireplumber restarts
    server = http.server.ThreadingHTTPServer(DASH_ADDR, Dashboard)  # loopback only
    threading.Thread(target=server.serve_forever, daemon=True).start()
    log("start", f"dashboard on http://{DASH_ADDR[0]}:{DASH_ADDR[1]}")
    if STATUS["muted"]:
        set_muted(True)  # Fono autostarts with the session: keep the button's promise
    prev, spoke = "", False
    while True:
        if STATUS["muted"]:
            prev, spoke = "", False
            STATUS["state"] = ""
            time.sleep(POLL_S)
            continue
        state = fsm_state()
        STATUS["state"] = state
        if state != "AssistantThinking":
            STATUS["phase"] = ""
        if FOLLOW_UP.is_set() and state == "Idle":
            FOLLOW_UP.clear()
            spoke = follow_up_turn()
            state = fsm_state()
        elif STATUS["asleep"] and prev == "Idle" and state == "AssistantRecording":
            time.sleep(1.0)  # let the journal thread report a wake-word fire first
            if time.monotonic() - LAST_FIRE > 3:
                # No wake word: sir pressed F8, which is deliberate. Wake for good.
                set_asleep(False)
                log("wake", "you pressed F8: awake again")
                spoke = not guard_wake(ring.snapshot())
            state = fsm_state()
        elif STATUS["asleep"]:
            spoke = False  # the wake thread handles everything while asleep
        elif prev == "AssistantSpeaking" and state == "Idle":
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
    def frames(prob, secs):
        return [prob] * int(secs * RATE / VAD_CHUNK)

    def run(probs):
        d = TurnDetector()
        for p in probs:
            r = d.feed(p)
            if r:
                return r, round(d.frames * VAD_CHUNK / RATE, 2)
        return None, None

    # quiet room, nobody talks -> gives up after WAIT_SPEECH_S
    r = run(frames(0.02, 10))
    assert r[0] == "no_speech" and abs(r[1] - WAIT_SPEECH_S) < 0.05, r
    # talks 2 s, then pauses -> turn ends 1 s into the pause
    r = run(frames(0.02, 0.5) + frames(0.95, 2) + frames(0.02, 3))
    assert r[0] == "done" and 3.4 <= r[1] <= 3.6, r
    # a short pause inside a sentence doesn't end the turn
    r = run(frames(0.02, 0.5) + frames(0.95, 1) + frames(0.1, 0.6) + frames(0.95, 1) + frames(0.02, 2))
    assert r[0] == "done" and r[1] > 3.0, r
    # a single blip (shorter than SPEECH_CONFIRM) is not speech
    assert run(frames(0.02, 0.5) + frames(0.99, 0.1) + frames(0.02, 8))[0] == "no_speech"
    # never-ending talk is capped
    assert run(frames(0.02, 0.5) + frames(0.95, 40))[0] == "done"
    # the real model: silence and a loud steady tone are not speech
    VAD.reset()
    assert VAD(b"\0\0" * VAD_CHUNK) < 0.1
    tone = array.array("h", (int(12000 * math.sin(i * 0.3)) for i in range(VAD_CHUNK))).tobytes()
    assert max(VAD(tone) for _ in range(10)) < SPEECH_PROB
    # going back to sleep: short dismissals yes, real requests no
    for s in ["That's all, Alfred.", "no thanks", "Thank you so much.", "Goodnight Alfred",
              "go to sleep", "nothing else, sir", "Okay, thanks.", "never mind",
              # real ones the old whole-sentence rule missed
              "yeah that'll be all for now Alfred, thank you bye", "nothing else also thank you bye",
              "It's fine, Alfred, thank you, bye-bye", "That will be all.", "that is all Alfred"]:
        assert dismissed(s), s
    for s in ["thank you, now open firefox", "no, open the other folder", "Yo Alfred.", "",
              "what's the weather", "okay start Claude on the alfred project and fix the wake loop",
              "It's fine, open Instagram", "is that all the tabs I have open", "is it fine to leave it on"]:
        assert not dismissed(s), s
    for s in [".", "", "you", "Thank you.", " Uh...", "Thanks for watching!"]:
        assert is_noise(s), s
    for s in ["yeah", "No.", "It's fine, open Instagram if you have", "Exactly.", "play it louder"]:
        assert not is_noise(s), s
    assert wav_bytes(b"\0\0" * 16)[:4] == b"RIFF"
    # deep sleep: asked to sleep vs. ordinary requests; and what wakes him
    for s in ["Go to sleep.", "Goodnight Alfred", "good night sir", "Alfred, go to sleep now", "Stop listening.",
              "sleep", "Sleep now, Alfred.", "go to bed alfred", "Alfred, sleep."]:
        assert asks_sleep(s), s
    for s in ["That's all.", "thanks", "set a sleep timer for 20 minutes and play some music please",
              "what time should I sleep", "remind me to sleep at 11", ""]:
        assert not asks_sleep(s), s
    for s in [" Alfred, wake up.", "Wake up Alfred", "Alfred wakey wakey", "rise and shine"]:
        assert WAKE_ASK.search(s), s
    for s in [" Thank you.", "It's the best city in the world.", "Alfred, open Brave", "I woke up late"]:
        assert not WAKE_ASK.search(s), s
    # wake-word negatives: anything that may hold the name is never saved
    for s in ["Alfred, play music", "hey alfread", "Al Fred, wake up", "Elfred?", "ALFRED."]:
        assert mentions_alfred(s), s
    for s in ["Do you have any recent viewers?", "I'm going to go to Biomax.", "They have Spotify and message.", ""]:
        assert not mentions_alfred(s), s
    assert abs(voice_score(np.array([1.0, 0.0]), np.array([2.0, 0.0])) - 1.0) < 1e-6
    assert abs(voice_score(np.array([1.0, 0.0]), np.array([0.0, 3.0]))) < 1e-6
    off = VoiceLock(Path("/nonexistent/voiceprint.json"), Path("/nonexistent/model.onnx"))
    assert off.score(b"\x00\x00" * RATE * 3) is None      # no model or voiceprint: fail open
    print("self-test ok")


if __name__ == "__main__":
    self_test() if "--self-test" in sys.argv else main()
