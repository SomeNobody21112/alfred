# Alfred

A voice assistant for Linux with the character of Alfred Pennyworth: a loyal,
unflappable English butler with a dry wit, who runs the computer for you and
(soon) answers your phone.

Everything is free and open source, and runs locally by default.

| Part | What it does | State |
|------|--------------|-------|
| [Fono](https://github.com/bogdanr/fono) (upstream, not in this repo) | Ears and mouth: wake word, Whisper speech-to-text, local LLM, Kokoro voice | to install |
| [`linux-hands/`](linux-hands/) | Hands: an MCP server (Rust) with 21 tools for apps, windows, audio, Wi-Fi, Bluetooth, screen reading, timers, weather, Wikipedia, notes, power | ✅ built, 34 tests, running as a user service |
| [`fono/config.toml`](fono/config.toml) | Alfred's character, his British voice (Kokoro `bm_lewis`), and the link to `linux-hands` | ✅ checked against Fono's own config parser |
| [`browser/`](browser/) | Brave extension + native host: Alfred lists, switches and closes tabs ("close the last tab", "the tab using my camera"), reads chats and types or sends replies you approve | ✅ host tested; load the extension once |
| [`followup/`](followup/) | Follow-up listening, voice deep sleep, and the sidebar's **Deep sleep** button (stops Fono and the mic entirely, for noisy places) | ✅ running as a user service |
| [`phone/`](phone/) | Alfred answering calls to your Android phone over Bluetooth | design + hardware verified; needs the phone paired |

## How it fits together

```
 you ──speech──▶ Fono ──tool call (MCP over HTTP)──▶ linux-hands ──▶ the desktop
                  ▲ wake word, Whisper,                     │ hyprctl, wpctl, nmcli,
                  │ LLM with Alfred's prompt                │ systemd timers, OCR…
 you ◀──voice─── Kokoro bm_lewis ◀──── result ──────────────┘
```

## Set up

1. `linux-hands`: see [its README](linux-hands/README.md#install).
2. Fono: install it (`https://github.com/bogdanr/fono#install`), then merge
   [`fono/config.toml`](fono/config.toml) into `~/.config/fono/config.toml`.
3. Phone: see [`phone/README.md`](phone/README.md).
4. Browser tabs: `sh browser/install.sh`, then in Brave open `brave://extensions`,
   turn on Developer mode, **Load unpacked** and pick `browser/extension`. Tabs
   that were already open need a reload before Alfred can tell they use the camera.
   Sending a message always pops up an Allow/Deny prompt first.

## Evals

- `python3 evals/routing_eval.py`: does Alfred's prompt pick the right tool for ~60
  spoken requests? Each case runs 3 times: pass, FLAKY or FAIL.
- `python3 evals/stt_eval.py`: word error rate of the speech-to-text setups on
  Indian-accented and non-Indian English, and whether silence turns into words.
- `python3 evals/record_my_voice.py`: record yourself reading 40 Alfred-style
  sentences, then `stt_eval.py --mine ~/.local/share/alfred/my-voice`.

## Coding tasks

For "write me a script" or "fix this bug", hand the request to a coding
agent: Fono's `agent-setup` connects Goose or Claude Code, and both can use
`linux-hands` too (`linux-hands stdio`).
