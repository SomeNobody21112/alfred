#!/usr/bin/env python3
"""Text Alfred on Telegram (@sh1m13_alfred_bot) and he answers like a spoken request.

Long-polls the bot, takes text only from sir's Telegram id, and sends it to the brain
(127.0.0.1:7343) the way Fono does: Fono's Alfred prompt plus Linux Hands' tools. The
brain runs every tool step but the first, which it hands back (Fono's job when he
speaks), so this runs that one through Linux Hands. The reply goes back as a text.

Keys in ~/.config/alfred/telegram.env (mode 600, never in the repo):
    ALFRED_BOT_TOKEN=123:abc       SIR_TELEGRAM_ID=123456789
Anyone else who finds the bot gets no answer at all.

Run:  python3 alfred_telegram.py        Test: python3 alfred_telegram.py --self-test
Stdlib only.
"""
import json
import sys
import time
import tomllib
import urllib.request
from pathlib import Path

ENV_FILE = Path.home() / ".config/alfred/telegram.env"
FONO_CONFIG = Path.home() / ".config/fono/config.toml"
BRAIN = "http://127.0.0.1:7343/v1/chat/completions"
HANDS = "http://127.0.0.1:7341/mcp"
HISTORY_S = 20 * 60        # like Fono's history window: "yes" / "send it" follow the last request
MAX_TOOL_ROUNDS = 4        # the brain runs the rest; this only covers the first step it hands back
NOTE = ("Sir is texting you on Telegram, not speaking, and may be away from the laptop. Reply in text, "
        "briefly. Anything that needs his Allow click on the laptop screen will wait for him there.")


def load_env() -> dict:
    env = {}
    for line in ENV_FILE.read_text().splitlines():
        k, sep, v = line.partition("=")
        if sep and not k.strip().startswith("#"):
            env[k.strip()] = v.strip().strip('"')
    return env


def post(url: str, body: dict, headers=None, timeout: float = 120):
    h = {"Content-Type": "application/json", **(headers or {})}
    r = urllib.request.urlopen(urllib.request.Request(url, json.dumps(body).encode(), h), timeout=timeout)
    return r.read().decode(), r.headers


def tg(token: str, method: str, http_timeout: float = 30, **params):
    body, _ = post(f"https://api.telegram.org/bot{token}/{method}", params, timeout=http_timeout)
    return json.loads(body)


def mcp(method: str, params: dict | None = None):
    """One Linux Hands request in its own session: the result object."""
    head = {"Accept": "application/json, text/event-stream"}

    def rpc(body, sid=None):
        data, h = post(HANDS, body, dict(head, **({"Mcp-Session-Id": sid} if sid else {})), timeout=90)
        line = next((l[6:] for l in data.splitlines() if l.startswith("data: {")), data or "{}")
        return json.loads(line), h.get("Mcp-Session-Id") or sid

    _, sid = rpc({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "alfred-telegram", "version": "1"}}})
    rpc({"jsonrpc": "2.0", "method": "notifications/initialized"}, sid)
    res, _ = rpc({"jsonrpc": "2.0", "id": 2, "method": method, **({"params": params} if params else {})}, sid)
    if "error" in res:
        raise RuntimeError(res["error"].get("message", res["error"]))
    return res["result"]


def openai_tools(mcp_tools: list) -> list:
    return [{"type": "function", "function": {"name": t["name"], "description": t.get("description", ""),
                                              "parameters": t.get("inputSchema") or {"type": "object"}}}
            for t in mcp_tools]


def run_tool(call: dict) -> str:
    try:
        args = json.loads(call["function"].get("arguments") or "{}")
        r = mcp("tools/call", {"name": call["function"]["name"], "arguments": args})
        return " ".join(c.get("text", "") for c in r.get("content", []) if c.get("type") == "text").strip() or "Done."
    except Exception as e:  # noqa: BLE001 - the model hears the failure and says so
        return f"That failed: {e}"


def ask_alfred(history: list, tools: list, prompt: str) -> tuple:
    """(reply text, messages to keep). history ends with sir's new message."""
    msgs = [{"role": "system", "content": f"{prompt}\n\n{NOTE}"}] + history
    for _ in range(MAX_TOOL_ROUNDS):
        body, _ = post(BRAIN, {"model": "alfred", "messages": msgs, "tools": tools, "stream": False}, timeout=300)
        msg = json.loads(body)["choices"][0]["message"]
        calls = msg.get("tool_calls") or []
        if not calls:
            reply = (msg.get("content") or "").strip() or "Done, sir."
            return reply, history + [{"role": "assistant", "content": reply}]
        call = calls[0]
        out = run_tool(call)
        step = [{"role": "assistant", "content": msg.get("content") or "", "tool_calls": [call]},
                {"role": "tool", "tool_call_id": call.get("id", "call_0"), "content": out}]
        msgs, history = msgs + step, history + step
    return "That took more steps than I'd like, sir, so I've stopped here.", history


def chunks(text: str, n: int = 4000) -> list:
    return [text[i:i + n] for i in range(0, len(text), n)] or [""]


def sir_text(update: dict, sir: int):
    """The text of a private message from sir, else None (anyone else is ignored entirely)."""
    m = update.get("message") or {}
    if (m.get("from") or {}).get("id") != sir or (m.get("chat") or {}).get("id") != sir:
        return None
    return m.get("text")


def main() -> None:
    env = load_env()
    token, sir = env["ALFRED_BOT_TOKEN"], int(env["SIR_TELEGRAM_ID"])
    prompt = tomllib.loads(FONO_CONFIG.read_text())["assistant"]["prompt_main"].strip()
    offset, history, last_t = None, [], 0.0
    print("alfred-telegram: listening", flush=True)
    while True:
        try:
            r = tg(token, "getUpdates", http_timeout=70, timeout=50, **({"offset": offset} if offset else {}))
        except Exception as e:  # noqa: BLE001 - offline or asleep: try again shortly
            print(f"poll: {e}", flush=True)
            time.sleep(10)
            continue
        for u in r.get("result", []):
            offset = u["update_id"] + 1
            text = sir_text(u, sir)
            if not text:
                continue
            try:
                if text.strip() == "/start":
                    tg(token, "sendMessage", chat_id=sir, text="At your service, sir. Text me as you would speak to me.")
                    continue
                tg(token, "sendChatAction", chat_id=sir, action="typing")
                if time.time() - last_t > HISTORY_S:
                    history = []
                last_t = time.time()
                try:
                    tools = openai_tools(mcp("tools/list")["tools"])
                    reply, history = ask_alfred(history + [{"role": "user", "content": text}], tools, prompt)
                except Exception as e:  # noqa: BLE001
                    reply = f"I'm afraid something on the laptop isn't answering, sir ({e})."
                print(f"telegram: {text[:60]!r} -> {reply[:60]!r}", flush=True)
                for part in chunks(reply):
                    tg(token, "sendMessage", chat_id=sir, text=part)
            except Exception as e:  # noqa: BLE001 - one bad message must not stop the bot
                print(f"message failed: {e}", flush=True)


def self_test() -> None:
    sir = 42
    msg = lambda frm, chat, text: {"update_id": 1, "message": {"from": {"id": frm}, "chat": {"id": chat}, "text": text}}
    assert sir_text(msg(42, 42, "close brave"), sir) == "close brave"
    assert sir_text(msg(7, 7, "close brave"), sir) is None           # a stranger
    assert sir_text(msg(42, -100, "hi"), sir) is None                # sir, but in a group
    assert sir_text({"update_id": 2, "edited_message": {}}, sir) is None
    t = openai_tools([{"name": "media", "description": "d", "inputSchema": {"type": "object", "properties": {}}}])
    assert t[0]["function"]["name"] == "media" and t[0]["function"]["parameters"]["type"] == "object"
    assert chunks("a" * 9000) == ["a" * 4000, "a" * 4000, "a" * 1000] and chunks("") == [""]
    print("self-test ok")


if __name__ == "__main__":
    self_test() if "--self-test" in sys.argv else main()
