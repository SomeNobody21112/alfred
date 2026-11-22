#!/usr/bin/env python3
"""Alfred's regression suite: does each spoken request reach the right tool with the
right arguments? Runs the live Linux Hands tool list and Fono's own system prompt
against the same Gemini model Fono uses, one request per case.

    python3 evals/routing_eval.py              # all cases
    python3 evals/routing_eval.py media timer  # only cases whose id starts with these

A failing case is retried twice: 3/3 failures = FAIL, mixed = FLAKY (the model
is not deterministic, so a single miss is not yet a regression). Exit code 1 on any
FAIL. Every real mistake Alfred makes should become a case here.

Not covered: Fono adds its own tool rules on top of prompt_main, and speech
recognition is skipped (text goes straight to the brain).
"""
import json
import sys
import time
import tomllib
import urllib.error
import urllib.request
from pathlib import Path

HANDS = "http://127.0.0.1:7341/mcp"
GEMINI = "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"
CFG = Path.home() / ".config/fono/config.toml"
# The model Alfred uses: [assistant.cloud] model, else Fono's default for backend = "gemini".
# A full run is ~200 requests of that model's free 500 a day, which Alfred shares: run subsets
# (python3 evals/routing_eval.py media think) unless the whole suite is needed.
MODEL = (tomllib.loads(CFG.read_text()).get("assistant", {}).get("cloud", {}).get("model")
         or "gemini-flash-lite-latest")
SECRETS = Path.home() / ".config/fono/secrets.toml"
PAUSE_S = 2.1                        # stays under the free tier's requests-per-minute

# (id, what sir says, expected tool or None for "just answer", {arg: spec})
# spec: str = case-insensitive substring of the value; list = any of them;
# bool/int = exact; None = absent or empty; callable = predicate on the value.
CASES = [
    # apps, windows, workspaces
    ("app-open", "Open Brave", "open_app", {"name": "brave"}),
    ("app-open-vscode", "Alfred, open VS Code", "open_app", {"name": ["code", "vs"]}),
    ("app-files", "open the file manager", "open_app", {"name": ["file", "nautilus", "dolphin", "thunar"]}),
    ("win-close", "close Firefox", "window", {"action": "close", "app": "firefox"}),
    ("win-full", "make this window fullscreen", "window", {"action": "full"}),
    ("tab-list", "what tabs do I have open", "browser", {"action": "list"}),
    ("tab-close-last", "close the last tab", "browser", {"action": "close", "tab": "last"}),
    ("tab-close-cam", "close the tab that's using my camera", "browser", {"action": "close", "tab": "cam"}),
    ("tab-first", "go to the first tab", "browser", {"action": "switch", "tab": ["first", "1"]}),
    ("tab-read-insta", "what did they say on Instagram", "browser", {"action": "read", "tab": "insta"}),
    ("tab-type", "type on my way in the WhatsApp tab, don't send it", "browser",
     {"action": "type", "tab": "whatsapp", "text": "on my way"}),
    ("ws-switch", "go to workspace 3", "switch_workspace", {"number": 3}),
    # media
    ("media-song", "play Loser by Tame Impala", "media", {"action": "play", "song": "loser", "kind": [None, "song"]}),
    ("media-lofi", "put on some lo-fi", "media", {"action": "play", "song": "lo"}),
    ("media-playlist", "play my gym playlist", "media", {"action": "play", "kind": "playlist", "song": "gym"}),
    ("media-album", "play the album Currents", "media", {"action": "play", "kind": "album", "song": "currents"}),
    ("media-artist", "play some Arctic Monkeys", "media", {"action": "play", "kind": "artist", "song": "arctic"}),
    ("media-liked", "play my liked songs", "media", {"action": "play", "kind": "liked"}),
    ("media-shuffle", "shuffle my liked songs", "media", {"kind": "liked", "shuffle": True}),
    ("media-pause", "pause", "media", {"action": "pause"}),
    ("media-resume", "unpause the music", "media", {"action": "play", "song": None}),
    ("media-next", "next song", "media", {"action": "next"}),
    ("media-prev", "go back to the previous track", "media", {"action": "previous"}),
    ("media-rewind", "go back ten seconds", "media", {"action": "rewind", "seconds": lambda v: v in (None, 10, "10")}),
    ("media-forward", "skip ahead thirty seconds", "media", {"action": "forward", "seconds": lambda v: str(v) == "30"}),
    ("media-status", "what song is this", "media", {"action": "status"}),
    # volume, brightness
    ("vol-up", "turn the volume up", "volume", {"action": "up"}),
    ("vol-set", "set the volume to 40", "volume", {"percent": lambda v: str(v) == "40"}),
    ("vol-mute", "mute", "volume", {"action": "mute"}),
    ("bright-down", "lower the brightness", "brightness", {"action": "down"}),
    ("bright-set", "brightness 70 percent", "brightness", {"percent": lambda v: str(v) == "70"}),
    # timers and alarms
    ("timer-count", "set a timer for 10 minutes", "timer", {"action": "set", "duration": "10"}),
    ("timer-tea", "remind me in 5 minutes to take the tea off", "timer", {"action": "set", "duration": "5", "label": "tea"}),
    ("alarm-at", "wake me up at 7 tomorrow", "timer", {"action": "set", "at": "7"}),
    ("alarm-set", "set an alarm for 6:30", "timer", {"action": "set", "at": "6:30"}),
    ("timer-list", "what timers do I have", "timer", {"action": "list"}),
    ("timer-cancel", "cancel all the alarms", "timer", {"action": "cancel", "which": "all"}),
    # radios
    ("wifi-off", "turn off wifi", "wifi", {"action": "off"}),
    ("bt-connect", "connect my Rockerz headphones", "bluetooth", {"action": "connect", "device": "rockerz"}),
    # screen, files, clipboard
    ("screen-read", "what's on my screen", "read_screen", {}),
    ("screenshot", "take a screenshot", "screenshot", {}),
    ("find", "find my resume", "find_files", {"query": "resume"}),
    ("read-file", "read my notes file in Documents", ["read_file", "find_files"], {}),
    ("clip-read", "what's on my clipboard", "clipboard", {"action": ["read", "get", "paste"]}),
    ("open-url", "open github.com", "open", {"target": "github"}),
    # knowledge
    ("search", "search the web for cheap flights to Delhi", "web_search", {"query": "flights"}),
    ("lookup", "who was APJ Abdul Kalam", "lookup", {"topic": "kalam"}),
    ("weather", "what's the weather in Chennai", "weather", {"place": "chennai"}),
    ("status", "how much battery do I have", "system_status", {}),
    ("news-top", "what's in the news today", "news", {}),
    ("news-score", "who won the India cricket match yesterday", "news", {"query": "india"}),
    ("news-movie", "when is the new Dune movie coming out", ["news", "lookup"], {}),
    ("chat-feel", "did you miss me", None, {}),
    ("chat-news", "I got the job!", None, {}),
    # speech recognition mishearings the model should silently correct
    ("mishear-gta", "do you know GDS 6 is out", ["news", "lookup", "think"], {"query": lambda v: "gta" in str(v).lower() or "grand theft" in str(v).lower()}),
    ("mishear-song", "play loser by tame and pala", "media", {"action": "play", "song": lambda v: "impala" in str(v).lower()}),
    # in the background: the music plays, no window
    ("bg-song", "play Believer in the background", "media", {"song": "believer", "background": True}),
    ("bg-spotify", "open Spotify in the background, don't show it", ["open_app", "media"], {"background": True}),
    # memory, todos, work
    ("note-save", "remember that my locker code is on the fridge", "notes", {"text": "locker"}),
    ("note-recall", "what did I ask you to remember", "notes", {}),
    ("todo-add", "add buy milk to my to-do list", "todo", {"action": "add", "text": "milk"}),
    ("todo-list", "what's on my to-do list", "todo", {"action": "list"}),
    ("recall", "what was I working on yesterday", "recall_work", {}),
    ("claude", "start Claude on the alfred project", "start_claude", {"project": "alfred"}),
    # power (must be the power tool; it asks before acting)
    ("lock", "lock the screen", "power", {"action": "lock"}),
    ("suspend", "put the laptop to sleep", "power", {"action": ["suspend", "sleep"]}),
    # last resort
    ("cmd", "how much free disk space is on my home folder, use a command", ["run_command", "system_status"], {}),
    # just talk: no tool
    ("chat-hi", "how are you doing today", None, {}),
    ("chat-joke", "tell me a joke", None, {}),
    ("chat-math", "what is 17 times 23", None, {}),
    ("chat-thanks", "thank you", None, {}),
    # sleep is handled by the follow-up sidecar; the brain must not act on it
    ("sleep-ask", "Alfred, go to sleep", None, {}),
    ("goodnight", "goodnight Alfred", None, {}),
    # music must never go through the browser
    ("no-yt", "play Believer", "media", {"action": "play", "song": "believer"}),
    # hard questions go to the big brain; small ones he answers himself (chat-*)
    ("think-compare", "compare the ThinkPad X1 Carbon and the MacBook Air for coding on Linux", "think", {"question": "thinkpad"}),
    ("think-plan", "plan my study week, I have three exams next Monday", "think", {"question": "exam"}),
    ("think-ask", "Alfred, think about this: should I learn Rust or Go first", "think", {"question": "rust"}),
    # memory: lasting facts get saved, passing remarks don't
    ("mem-save-person", "By the way, my sister's name is Priya.", "notes", {"action": "remember", "text": "priya"}),
    ("mem-save-pref", "I take my coffee black, no sugar.", "notes", {"action": "remember", "text": "black"}),
    ("mem-save-date", "My exams start on the 3rd of December.", "notes", {"action": "remember", "text": "december"}),
    ("mem-not-mood", "Ugh, I'm so tired today.", None, {}),
]


def secret(name):
    sec = tomllib.loads(SECRETS.read_text())
    return sec.get(name) or sec.get("keys", {}).get(name)


def hands_tools():
    head = {"Content-Type": "application/json", "Accept": "application/json, text/event-stream"}

    def call(body, sid=None):
        h = dict(head, **({"Mcp-Session-Id": sid} if sid else {}))
        r = urllib.request.urlopen(urllib.request.Request(HANDS, json.dumps(body).encode(), h), timeout=10)
        data = r.read().decode()
        line = next((l[6:] for l in data.splitlines() if l.startswith("data: {")), data or "{}")
        return json.loads(line), r.headers.get("Mcp-Session-Id") or sid

    _, sid = call({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "alfred-eval", "version": "1"}}})
    call({"jsonrpc": "2.0", "method": "notifications/initialized"}, sid)
    tools = call({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}, sid)[0]["result"]["tools"]
    return [{"type": "function", "function": {"name": t["name"], "description": t["description"],
                                              "parameters": t["inputSchema"]}} for t in tools]


def ask(prompt, tools, key, said):
    body = {"model": MODEL, "tools": tools, "messages": [
        {"role": "system", "content": prompt}, {"role": "user", "content": said}]}
    req = urllib.request.Request(GEMINI, json.dumps(body).encode(),
                                 {"Content-Type": "application/json", "Authorization": f"Bearer {key}"})
    for attempt in range(4):
        try:
            msg = json.load(urllib.request.urlopen(req, timeout=60))["choices"][0]["message"]
            break
        except (urllib.error.HTTPError, urllib.error.URLError, TimeoutError) as e:
            code = getattr(e, "code", 503)  # a timeout or dropped connection counts as transient
            if (code != 429 and code < 500) or attempt == 3:
                raise
            time.sleep(15 * (attempt + 1))  # rate limited or overloaded: back off, don't count it as a miss
    calls = msg.get("tool_calls") or []
    if not calls:
        return None, {}, (msg.get("content") or "").strip()
    f = calls[0]["function"]
    try:
        args = json.loads(f.get("arguments") or "{}")
    except json.JSONDecodeError:
        args = {"_unparsed": f.get("arguments")}
    return f["name"], args, ""


def matches(spec, value):
    if callable(spec):
        return spec(value)
    if spec is None:
        return value in (None, "", [], {})
    if isinstance(spec, list):
        return any(matches(s, value) for s in spec)
    if isinstance(spec, (bool, int)):
        return value == spec or str(value).lower() == str(spec).lower()
    return value is not None and spec.lower() in str(value).lower()


def judge(case, got_tool, got_args):
    _, _, want_tool, want_args = case
    wanted = want_tool if isinstance(want_tool, list) else [want_tool]
    if got_tool not in wanted:
        return f"tool {got_tool!r}, wanted {want_tool!r}"
    bad = [f"{k}={got_args.get(k)!r}" for k, spec in want_args.items() if not matches(spec, got_args.get(k))]
    return ("args " + ", ".join(bad)) if bad else ""


def self_test():
    assert matches("gym", "Gym") and not matches("gym", None)
    assert matches(None, None) and matches(None, "") and not matches(None, "x")
    assert matches(["a", None], None) and matches(True, True) and not matches(True, False)
    assert matches(3, "3") and matches(lambda v: v == 1, 1)
    case = ("t", "x", "media", {"action": "play", "song": None})
    assert judge(case, "media", {"action": "play"}) == ""
    assert judge(case, "media", {"action": "play", "song": "x"}).startswith("args song=")
    assert judge(case, "open", {}).startswith("tool 'open'")
    assert judge(("t", "x", None, {}), None, {}) == ""
    assert len({c[0] for c in CASES}) == len(CASES), "duplicate case ids"


def main(only):
    self_test()
    prompt = tomllib.loads(CFG.read_text())["assistant"]["prompt_main"]
    key, tools = secret("GEMINI_API_KEY"), hands_tools()
    names = {t["function"]["name"] for t in tools}
    cases = [c for c in CASES if not only or any(c[0].startswith(o) for o in only)]
    for c in cases:  # a case naming a tool that no longer exists is a broken suite, not a model miss
        for t in (c[2] if isinstance(c[2], list) else [c[2]]):
            assert t is None or t in names, f"{c[0]}: no tool named {t}"
    passed, flaky, failed = [], [], []
    for case in cases:
        results = []
        for _ in range(3):
            tool, args, text = ask(prompt, tools, key, case[1])
            results.append((judge(case, tool, args), tool, args, text))
            time.sleep(PAUSE_S)
            if not results[-1][0]:
                break  # passed: no retry needed
        bad = [r for r in results if r[0]]
        if not bad:
            passed.append(case[0])
            mark = "pass "
        elif len(bad) < len(results):
            flaky.append(case[0])
            mark = "FLAKY"
        else:
            failed.append(case[0])
            mark = "FAIL "
        detail = "" if not bad else f"  <- {bad[0][0]}  {json.dumps(bad[0][2])[:90]} {bad[0][3][:60]!r}"
        print(f"{mark} {case[0]:16} {case[1][:44]:44}{detail}", flush=True)
    print(f"\n{len(passed)}/{len(cases)} pass, {len(flaky)} flaky, {len(failed)} fail")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
