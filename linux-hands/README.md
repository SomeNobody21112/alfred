# linux-hands

An MCP server that lets a voice assistant control a Linux desktop: open apps,
manage windows, change volume, join Wi-Fi, read the screen, set timers, look
things up, and more. It is the "hands" for [Fono](https://github.com/bogdanr/fono)
(wake word, speech-to-text, local LLM, text-to-speech), and works with any MCP
client: Goose, Claude Code, Cursor.

Written in Rust. One small binary, no runtime, typically answers in 30–60 ms.
Built for Hyprland 0.57+ on Wayland with PipeWire and NetworkManager.

## Tools

| Tool | What you can say | Uses |
|------|------------------|------|
| `open_app` | "open Firefox", "open my browser", "open vs code" | `.desktop` files, `gtk-launch` |
| `window` | "what's open", "close Spotify", "fullscreen this", "move Brave to workspace 3" | `hyprctl` |
| `switch_workspace` | "go to workspace 2" | `hyprctl` |
| `volume` | "volume 30", "mute", "turn the mic down" | `wpctl` |
| `brightness` | "brightness up", "set brightness to 40" | `brightnessctl` |
| `media` | "pause", "next song", "what's playing" | `playerctl` |
| `wifi` | "am I online", "list networks", "connect to Home" | `nmcli` |
| `bluetooth` | "connect my headphones", "turn Bluetooth off" | `bluetoothctl` |
| `clipboard` | "what's on my clipboard", "copy this" | `wl-copy`, `wl-paste` |
| `read_screen` | "read me what's on screen" | `grim` + `tesseract` OCR |
| `screenshot` | "take a screenshot" | `grim` → `~/Pictures/Screenshots` |
| `find_files` | "find my resume" | `plocate`, falling back to `fd` |
| `open` | "open that link", "open ~/Documents/notes.pdf" | `xdg-open` |
| `web_search` | "search the web for…" | DuckDuckGo in your browser |
| `lookup` | "who was Ramanujan", "tell me about Chennai in Tamil" | Wikipedia (free, no key) |
| `weather` | "weather tomorrow", "weather in Delhi" | Open-Meteo (free, no key) |
| `timer` | "timer for 10 minutes", "remind me at 9am tomorrow to call Amma", "cancel the tea timer" | `systemd-run --user` |
| `system_status` | "how's my battery", "how much disk is free" | `upower`, `/proc` |
| `power` | "lock the screen", "shut down", "suspend" | `loginctl`, `systemctl` |
| `run_command` | "run `df -h`" | `sh` in your home directory |
| `notes` | "remember the wifi password is on the fridge", "what did I tell you about the wifi" | `~/.local/share/linux-hands/notes.md` |

Timers are real systemd timers: they survive the server restarting, and when
one goes off you get a notification that stays until dismissed, an alarm
sound, and (with Fono installed) the reminder spoken aloud.

## Safety

A voice assistant mishears and a small model guesses, so:

- **Destructive actions need a click.** `power` (except lock) and
  `run_command` show a desktop notification with **Allow / Deny** that
  expires after 9 seconds. Only a human can press it; no answer means no.
  The prompt shows the exact command that will run.
- **Model text never reaches a shell or Hyprland's Lua.** Windows are
  addressed by hex address, apps by `.desktop` ID, workspaces by number.
  Only `run_command` runs a shell, and only after you allowed it.
- **Changes are read back.** "Volume is at 30%" is what `wpctl` reports after
  the change, not what was asked for. A Hyprland warning counts as failure.
- **The port is local only.** It listens on `127.0.0.1`, rejects other `Host`
  headers (DNS rebinding), and rejects any request carrying a browser
  `Origin`, so a web page cannot reach it.
- **Network lookups send only the place or topic asked about.**

## Install

```sh
cargo install --path .
linux-hands doctor            # checks the programs each tool needs
mkdir -p ~/.config/systemd/user
cp packaging/linux-hands.service ~/.config/systemd/user/
systemctl --user enable --now linux-hands
```

Optional packages on Arch: `tesseract tesseract-data-eng grim plocate fd playerctl brightnessctl`.

### Connect Fono

In `~/.config/fono/config.toml`:

```toml
[assistant.tools]
enabled = true

[[assistant.tools.mcp]]
name = "Linux Hands"
url = "http://127.0.0.1:7341/mcp"
```

Fono discovers the tools on its next start. Small local models choose tools
more accurately when there are fewer of them, so switch off the ones you do
not use on Fono's settings page.

### Connect Claude Code, Goose or any stdio client

```sh
claude mcp add linux-hands -- linux-hands stdio
```

In Goose: `goose configure` → Add Extension → Command-line Extension →
command `linux-hands stdio`.

## Configuration

| Variable | Default | Meaning |
|----------|---------|---------|
| `LINUX_HANDS_ADDR` | `127.0.0.1:7341` | Where `serve` listens (`--addr` overrides) |
| `LINUX_HANDS_HOME_CITY` | unset | City used when the weather is asked for without one |
| `LINUX_HANDS_DRY_RUN` | unset | `1` logs commands instead of running them |
| `RUST_LOG` | `info,rmcp=warn` | Log level; logs go to stderr (`journalctl --user -u linux-hands`) |

## Development

```sh
cargo test       # 34 tests, no desktop needed
cargo clippy --all-targets -- -D warnings
```

Every command goes through one `Runner`. Tests swap in a fake that records
the exact argv and returns canned output, so the whole server, including
the HTTP transport and the Allow/Deny flow, is tested end to end in CI
without a desktop. The parsers are tested against output captured from the
real programs.

## License

MIT
