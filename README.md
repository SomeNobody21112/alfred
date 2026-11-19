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

## Coding tasks

For "write me a script" or "fix this bug", hand the request to a coding
agent: Fono's `agent-setup` connects Goose or Claude Code, and both can use
`linux-hands` too (`linux-hands stdio`).
