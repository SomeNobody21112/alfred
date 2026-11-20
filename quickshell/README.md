# Alfred in the Quickshell (illogical-impulse) desktop

Copies of the shell pieces, so a dotfiles update can't lose them.

- `services/Alfred.qml` polls the follow-up sidecar (`http://127.0.0.1:7342/state`).
- `modules/ii/alfred/AlfredSphere.qml`: the red-dot sphere (listening ripple, thinking swirl, composing ring, speaking waves).
- `modules/ii/alfred/AlfredOrb.qml`: small orb at the bottom of the screen, only while Alfred is awake; click it to open his sidebar tab.
- `modules/ii/sidebarLeft/AlfredPanel.qml`: the "Alfred" tab in the left sidebar.
- `patches/`: edits to stock ii files (tab registration, orb loader, To Do file watching).
- `hypr-layer-rule.lua`: blur behind the orb (`~/.config/hypr/UserConfigs/user_layer_rules.lua`).

Install: copy the files into `~/.config/quickshell/ii/` (same paths), then from that folder
`patch -p1 < patches/<name>.patch` for each patch. Quickshell reloads by itself.
