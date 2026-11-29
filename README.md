# Alfred

A voice assistant for Linux with the character of Alfred Pennyworth: a loyal,
unflappable English butler with a dry wit, who runs the computer for you and
(soon) answers your phone.

Everything is free and open source, and runs locally by default.

| Part | What it does | State |
|------|--------------|-------|
| [Fono](https://github.com/bogdanr/fono) (upstream, not in this repo) | Ears and mouth: wake word, Whisper speech-to-text, local LLM, Kokoro voice | to install |
| [`linux-hands/`](linux-hands/) | Hands: an MCP server (Rust) with 29 tools for apps (Brave opens in your Personal account, or another account you name), windows, audio, Wi-Fi, Bluetooth, screen reading, timers, weather, Wikipedia, news, notes, to-dos, WhatsApp, your phone, power | ✅ built, 57 tests (CI), running as a user service |
| [`fono/config.toml`](fono/config.toml) | Alfred's character, his British voice (Kokoro `bm_lewis`), and the link to `linux-hands` | ✅ checked against Fono's own config parser |
| [`browser/`](browser/) | Brave extension + native host: Alfred lists, switches and closes tabs ("close the last tab", "the tab using my camera"), brings back the last closed tab (Ctrl+Shift+T), reads chats and types or sends replies you approve, and opens a WhatsApp Web chat by name ("paste this in my chat with Priya") through [WPPConnect wa-js](https://github.com/wppconnect-team/wa-js) (vendored, Apache-2.0). Never touches private windows or Instagram | ✅ load the extension once; reload it after updates |
| [`brain/`](brain/) | Brain router between Fono and the models: plain commands run instantly with no model ("close Brave", "close this workspace", "pause", "volume up"); a fallback chain of free models (3 Gemini quotas, Gemma, Groq; Cerebras/OpenRouter if keyed) so a spent quota never silences him; finishes multi-step tasks; a voice chain (Groq troy, then Gemini Charon voices, then local Piper) so he is never mute; the companion, who notices a break after a late or long stretch of work and offers to plan the morning; watches ("tell me when Priya replies"); your startup-ideas vault (read-only); and web pages read out of sight with the Obscura headless browser (`obscura`, installed separately) | ✅ running as a user service |
| [`followup/`](followup/) | Follow-up listening, voice deep sleep, and the sidebar's **Deep sleep** button (stops Fono and the mic entirely, for noisy places) | ✅ running as a user service |
| [`phone/`](phone/) | Alfred answering calls to your Android phone over Bluetooth | design + hardware verified; needs the phone paired |

## How it fits together

```
 you ──speech──▶ Fono ──chat──▶ brain (127.0.0.1:7343) ──▶ fast path, or Gemini ▸ Gemma ▸ Groq
                  │ wake word,        │ extra steps, context, check-ins
                  │ Whisper           ▼
                  └─tool call (MCP)──▶ linux-hands ──▶ the desktop (hyprctl, wpctl, nmcli, timers, OCR…)
 you ◀──voice─── Fono ◀── brain voice (Wyoming :10210): Groq troy ▸ Gemini Charon ▸ local Piper
```

## Set up

1. `linux-hands`: see [its README](linux-hands/README.md#install).
2. Fono: install it (`https://github.com/bogdanr/fono#install`), then merge
   [`fono/config.toml`](fono/config.toml) into `~/.config/fono/config.toml`.
3. Brain: `ln -s $PWD/brain/alfred-brain.service ~/.config/systemd/user/ &&
   systemctl --user enable --now alfred-brain`; Fono's `[assistant] backend = "network"`
   and `[tts] backend = "wyoming"` in `fono/config.toml` point at it. The local
   last-resort voice reads `~/.config/alfred/local-voice/fono/config.toml` (a copy
   of Fono's config with `[tts] backend = "local"`). Status: `curl 127.0.0.1:7343/health`;
   log: `~/.local/share/alfred/brain.log`; force a check-in: `curl -X POST 127.0.0.1:7343/check-in`.
4. Phone: see [`phone/README.md`](phone/README.md).
5. Browser tabs: `sh browser/install.sh`, then in Brave open `brave://extensions`,
   turn on Developer mode, **Load unpacked** and pick `browser/extension`. Tabs
   that were already open need a reload before Alfred can tell they use the camera.
   Sending a message always pops up an Allow/Deny prompt first. After pulling an
   update to `browser/extension`, press **Reload** on Alfred Browser once.
6. Calls and messages to your phone: fill `~/.config/alfred/notify.env` (CallMeBot,
   free; the file explains each step). `TELEGRAM_USER` alone gives calls and messages;
   CallMeBot's WhatsApp bot is full for now, so "WhatsApp me" goes to Telegram.
7. Gmail and Calendar ([workspace-mcp](https://github.com/taylorwilsdon/google_workspace_mcp),
   MIT; reads mail, writes drafts, never sends): in Google Cloud Console make a project,
   enable the Gmail and Google Calendar APIs, set up the OAuth consent screen (External,
   add yourself as a test user), then create an OAuth client of type **Desktop app**.
   Put its ID and secret and your address in `~/.config/alfred/google.env` (copy
   `google.env.example` next to it, mode 600), then
   `ln -s $PWD/google/workspace-mcp.service ~/.config/systemd/user/ && systemctl --user enable --now workspace-mcp`
   and add `[[assistant.tools.mcp]]` `name = "Google"` `url = "http://127.0.0.1:7344/mcp"`
   to Fono's config. The first Gmail question gives a sign-in link; open it once.

## Evals

CI (`.github/workflows/ci.yml`) runs `linux-hands`' format, lint and tests, the brain and
follow-up self-tests, and checks the extension and its vendored wa-js on every push.

- `python3 evals/routing_eval.py`: does Alfred's prompt pick the right tool for ~60
  spoken requests? Each case runs 3 times: pass, FLAKY or FAIL.
- `python3 evals/brain_routing_eval.py`: the same cases through the brain (fast path
  judged, never executed; otherwise its model chain and context note).
- `python3 brain/alfred_brain.py --self-test`: fast-path routes, activity classes,
  Gemini signature handling, check-in timing, WAV and Wyoming framing.
- `python3 evals/stt_eval.py`: word error rate of the speech-to-text setups on
  Indian-accented and non-Indian English, and whether silence turns into words.
- `python3 evals/record_my_voice.py`: record yourself reading 40 Alfred-style
  sentences, then `stt_eval.py --mine ~/.local/share/alfred/my-voice`.

## Coding tasks

For "write me a script" or "fix this bug", hand the request to a coding
agent: Fono's `agent-setup` connects Goose or Claude Code, and both can use
`linux-hands` too (`linux-hands stdio`).
