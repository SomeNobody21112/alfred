#!/usr/bin/env python3
"""Routing eval through Alfred's brain router (alfred/brain), without side effects.

Same cases as routing_eval.py, but each one takes the path a real request
takes: the brain's fast path if it matches (judged, never executed), else the
brain's model chain with its context note added to Fono's prompt. Run a
subset when you can: every case spends free-tier requests.

  python3 brain_routing_eval.py [case-id-prefix ...]
"""
import json
import sys
import time
import tomllib
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent / "brain"))
import alfred_brain as brain  # noqa: E402
from routing_eval import CASES, CFG, hands_tools, judge  # noqa: E402

# The brain's own tools (Linux Hands doesn't have them), so only this eval has their cases.
CASES = CASES + [
    ("watch-wa", "Let me know when Priya replies on WhatsApp", "watch", {"action": "add", "source": "whatsapp", "what": "priya"}),
    ("watch-mail", "Tell me when the email from Infosys about my interview comes", "watch",
     {"action": "add", "source": ["gmail", "mail"], "what": "infosys"}),
    ("watch-news", "keep an eye out for news about the GTA 6 trailer", "watch", {"action": "add", "source": "news", "what": "gta"}),
    ("watch-call", "call me when Rahul messages me on Instagram", "watch", {"action": "add", "source": "instagram", "call": True}),
    ("watch-list", "what are you keeping an eye out for?", "watch", {"action": "list"}),
    ("watch-cancel", "stop watching for the GTA news", "watch", {"action": "cancel", "what": "gta"}),
    ("wa-paste", "paste this in my WhatsApp chat with Priya", "whatsapp", {"chat": "priya", "clipboard": True, "send": [False, None]}),
    ("wa-type", "type on my way in the family group on WhatsApp", "whatsapp", {"chat": "family", "text": "on my way", "send": [False, None]}),
    ("wa-send", "WhatsApp Rahul that I'll be late and send it", "whatsapp", {"chat": "rahul", "text": "late", "send": True}),
    ("wa-open", "open my WhatsApp chat with Mom", "whatsapp", {"chat": "mom", "text": None}),
    ("brave-profile", "open Brave in my kannan account", "open_app", {"name": "brave", "profile": "kannan"}),
    ("brave-switch", "switch to my somenobody account in the browser", "open_app", {"name": "brave", "profile": "somenobody"}),
    ("tab-reopen", "oops, I closed that by mistake, get the tab back", "browser", {"action": "reopen"}),
    ("web-page", "what's on the front page of Hacker News right now", "read_web_page", {"url": "ycombinator"}),
    ("kb-type", "type hello team, quick update in here", "keyboard", {"text": "hello team"}),
    ("kb-keys", "press control s", "keyboard", {"keys": lambda v: v is not None and "s" in str(v).lower() and "ctrl" in str(v).lower().replace("control", "ctrl")}),
    ("kb-undo", "undo that", "keyboard", {"keys": lambda v: v is not None and "z" in str(v).lower()}),
    ("brief", "good morning Alfred, brief me", "briefing", {}),
]


def route(prompt, tools, said, classes):
    if fast := brain.fast_route(said, classes):
        return "fast", fast[0], fast[1]
    msg, used = brain.chat(brain.with_context([{"role": "system", "content": prompt}, {"role": "user", "content": said}]), tools)
    if msg is None:
        return "error", None, {"error": used}
    call = (msg.get("tool_calls") or [None])[0]
    if not call:
        return used, None, {"text": msg.get("content", "")[:60]}
    return used, call["function"]["name"], json.loads(call["function"].get("arguments") or "{}")


def main(only):
    prompt = tomllib.loads(CFG.read_text())["assistant"]["prompt_main"]
    tools = hands_tools() + brain.BRAIN_TOOLS
    classes = brain.open_window_classes()
    cases = [c for c in CASES if not only or any(c[0].startswith(o) for o in only)]
    failed = []
    for case in cases:
        how, tool, args = route(prompt, tools, case[1], classes)
        bad = judge(case, tool, args)
        if bad:
            failed.append(case[0])
        print(f"{'FAIL ' if bad else 'pass '} {case[0]:16} {how[:14]:14} {case[1][:40]:40} {bad} {json.dumps(args)[:70] if bad else ''}",
              flush=True)
        time.sleep(0 if how == "fast" else 2)
    print(f"\n{len(cases) - len(failed)}/{len(cases)} pass")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
