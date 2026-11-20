#!/bin/sh
# Register the Alfred Browser native host with Brave (and Chrome/Chromium if present).
# Then load browser/extension once: brave://extensions -> Developer mode -> Load unpacked.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
host="$here/host/alfred_browser_host.py"
chmod +x "$host"
for d in BraveSoftware/Brave-Browser google-chrome chromium; do
  dir="$HOME/.config/$d/NativeMessagingHosts"
  [ -d "$HOME/.config/$d" ] || continue
  mkdir -p "$dir"
  cat > "$dir/com.alfred.browser.json" <<EOF
{
  "name": "com.alfred.browser",
  "description": "Alfred Browser bridge for linux-hands",
  "path": "$host",
  "type": "stdio",
  "allowed_origins": ["chrome-extension://ihmnhimgplimeaohiecnhdcedhhgppic/"]
}
EOF
  echo "registered: $dir/com.alfred.browser.json"
done
