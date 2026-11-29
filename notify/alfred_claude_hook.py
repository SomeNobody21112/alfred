#!/usr/bin/env python3
"""Claude Code hook for the sessions Alfred starts (Linux Hands `start_claude`
passes it with `claude --settings`, so normal sessions never call it).

Stop          -> Claude finished a turn: Alfred says so out loud, a WhatsApp
                 message goes out, and a long job also rings Telegram.
Notification  -> Claude is waiting on sir (permission, question): spoken + WhatsApp.

Keys live in ~/.config/alfred/notify.env (mode 600, never in the repo):
    WHATSAPP_PHONE=+91XXXXXXXXXX     WHATSAPP_APIKEY=123456     (CallMeBot WhatsApp)
    TELEGRAM_USER=@yourname                                      (CallMeBot Telegram call)
Any missing key just skips that channel. Stdlib only.

Test: alfred_claude_hook.py --self-test       (parsing, no network)
      alfred_claude_hook.py --send "hello"    (real WhatsApp + call, checks the keys)
"""
import json
import os
import subprocess
import sys
import urllib.parse
import urllib.request
from datetime import datetime, timezone
from pathlib import Path

ENV_FILE = Path.home() / ".config/alfred/notify.env"
JOBS = Path.home() / ".local/share/linux-hands/claude_jobs.md"
TEXT_AFTER_S = 60       # a turn shorter than this, sir was watching: no WhatsApp
CALL_AFTER_S = 300      # only long jobs are worth a phone call


def load_env() -> dict:
    env = {}
    if ENV_FILE.exists():
        for line in ENV_FILE.read_text().splitlines():
            k, sep, v = line.partition("=")
            if sep and not k.strip().startswith("#"):
                env[k.strip()] = v.strip().strip('"')
    return env


def read_transcript(path: str):
    """(seconds since sir's last prompt, Claude's last text) from a session jsonl."""
    last_prompt_at, last_text = None, ""
    try:
        lines = Path(path).read_text(errors="replace").splitlines()
    except OSError:
        return None, ""
    for line in lines:
        try:
            v = json.loads(line)
        except ValueError:
            continue
        msg = v.get("message") or {}
        content = msg.get("content")
        if v.get("type") == "user" and not v.get("isMeta"):
            typed = content if isinstance(content, str) else next(
                (p.get("text") for p in content or [] if isinstance(p, dict) and p.get("type") == "text"), None)
            if typed and not typed.lstrip().startswith("<") and v.get("timestamp"):
                last_prompt_at = v["timestamp"]
        elif v.get("type") == "assistant" and isinstance(content, list):
            texts = [p.get("text", "") for p in content if isinstance(p, dict) and p.get("type") == "text"]
            if any(t.strip() for t in texts):
                last_text = " ".join(t.strip() for t in texts if t.strip())
    if not last_prompt_at:
        return None, last_text
    started = datetime.fromisoformat(last_prompt_at.replace("Z", "+00:00"))
    return (datetime.now(timezone.utc) - started).total_seconds(), last_text


def clip(s: str, n: int) -> str:
    s = " ".join(s.split())
    return s if len(s) <= n else s[: n - 1].rstrip() + "…"


def get(url: str) -> str:
    with urllib.request.urlopen(url, timeout=20) as r:  # noqa: S310 (fixed https host)
        return r.read(300).decode(errors="replace")


def whatsapp(env: dict, text: str) -> None:
    if env.get("WHATSAPP_PHONE") and env.get("WHATSAPP_APIKEY"):
        q = urllib.parse.urlencode({"phone": env["WHATSAPP_PHONE"], "text": text, "apikey": env["WHATSAPP_APIKEY"]})
        print("whatsapp:", clip(get(f"https://api.callmebot.com/whatsapp.php?{q}"), 120))
    elif env.get("TELEGRAM_USER"):  # CallMeBot's free WhatsApp bot is full: a Telegram text instead
        q = urllib.parse.urlencode({"user": env["TELEGRAM_USER"], "text": text})
        print("telegram:", clip(get(f"https://api.callmebot.com/text.php?{q}"), 120))


def call(env: dict, text: str) -> None:
    if env.get("TELEGRAM_USER"):
        q = urllib.parse.urlencode({"user": env["TELEGRAM_USER"], "text": text, "lang": "en-GB-Standard-B", "rpt": "2"})
        print("call:", clip(get(f"https://api.callmebot.com/start.php?{q}"), 120))


def speak(line: str) -> None:
    # Fono's cloud voice has a daily character budget, so keep this line short.
    try:
        subprocess.run(["fono", "speak", "stream"], input=line, text=True, timeout=30,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    except (OSError, subprocess.TimeoutExpired):
        pass


def plan(event: dict, elapsed, last_text: str):
    """What to say where: (spoken line, whatsapp text or None, call text or None, jobs-log line or None)."""
    project = Path(event.get("cwd") or ".").name or "the project"
    if event.get("hook_event_name") == "Notification":
        why = clip(event.get("message") or "Claude is waiting for you", 200)
        return (f"Sir, Claude needs you in {project}.", f"Claude needs you in {project}: {why}", None, None)
    long_enough = elapsed is None or elapsed >= TEXT_AFTER_S
    mins = "" if elapsed is None else f" after {round(elapsed / 60)} min"
    summary = clip(last_text, 300) or "(no summary)"
    return (f"Sir, Claude has finished in {project}.",
            f"Claude finished in {project}{mins}: {summary}" if long_enough else None,
            f"Sir, Claude has finished the job in {project}." if elapsed is not None and elapsed >= CALL_AFTER_S else None,
            f"finished {project}{mins}: {clip(last_text, 160)}")


def main() -> None:
    event = json.load(sys.stdin)
    if event.get("stop_hook_active"):
        return
    # Return to Claude at once; the network calls and speech happen in the background.
    if os.fork():
        return
    os.setsid()
    elapsed, last_text = read_transcript(event.get("transcript_path", ""))
    spoken, text, call_text, job = plan(event, elapsed, event.get("last_assistant_message") or last_text)
    if job:
        JOBS.parent.mkdir(parents=True, exist_ok=True)
        with JOBS.open("a") as f:
            f.write(f"- {datetime.now().strftime('%Y-%m-%d %H:%M')} — {job}\n")
    env = load_env()
    for send, arg in ((whatsapp, text), (call, call_text)):
        if arg:
            try:
                send(env, arg)
            except OSError as e:
                print(f"{send.__name__} failed: {e}", file=sys.stderr)
    speak(spoken)


def self_test() -> None:
    import tempfile
    now = datetime.now(timezone.utc)
    ago = lambda s: datetime.fromtimestamp(now.timestamp() - s, timezone.utc).isoformat().replace("+00:00", "Z")
    rows = [
        {"type": "user", "timestamp": ago(900), "message": {"content": "old prompt"}},
        {"type": "user", "timestamp": ago(400), "message": {"content": [{"type": "text", "text": "fix the tests"}]}},
        {"type": "user", "timestamp": ago(10), "message": {"content": [{"type": "tool_result", "content": "x"}]}},
        {"type": "user", "timestamp": ago(5), "message": {"content": "<task-notification>x</task-notification>"}},
        {"type": "assistant", "message": {"content": [{"type": "text", "text": "All 38 tests pass."}]}},
        {"type": "assistant", "message": {"content": [{"type": "tool_use", "name": "Bash"}]}},
    ]
    with tempfile.NamedTemporaryFile("w", suffix=".jsonl", delete=False) as f:
        f.write("\n".join(json.dumps(r) for r in rows) + "\nnot json\n")
    elapsed, text = read_transcript(f.name)
    os.unlink(f.name)
    assert 395 <= elapsed <= 420 and text == "All 38 tests pass.", (elapsed, text)
    stop = {"hook_event_name": "Stop", "cwd": "/h/Projects/alfred"}
    spoken, wa, ring, job = plan(stop, elapsed, text)
    assert spoken == "Sir, Claude has finished in alfred." and wa.startswith("Claude finished in alfred after 7 min: All 38"), wa
    assert ring and job.startswith("finished alfred after 7 min"), (ring, job)
    _, wa, ring, _ = plan(stop, 20, "quick answer")      # sir was watching: speak only
    assert wa is None and ring is None
    _, wa, ring, _ = plan(stop, 120, "x")                # medium job: text, no call
    assert wa and ring is None
    note = {"hook_event_name": "Notification", "cwd": "/h/x", "message": "Claude needs your permission to use Bash"}
    spoken, wa, ring, job = plan(note, None, "")
    assert "needs you in x" in spoken and wa.endswith("permission to use Bash") and ring is None and job is None
    print("self-test ok")


if __name__ == "__main__":
    if "--self-test" in sys.argv:
        self_test()
    elif "--send" in sys.argv:
        env, msg = load_env(), " ".join(sys.argv[sys.argv.index("--send") + 1:]) or "Alfred test"
        if not env:
            sys.exit(f"no keys yet: create {ENV_FILE}")
        whatsapp(env, msg)
        call(env, msg)
    else:
        main()
