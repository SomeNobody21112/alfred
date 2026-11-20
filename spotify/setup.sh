#!/bin/sh
# One-time: install Spicetify and Alfred's extension into the Spotify desktop app,
# so "Alfred, play <song>" starts the song (Spotify Free works). Re-run after a
# Spotify update if songs stop starting by themselves.
set -e
here=$(dirname "$(realpath "$0")")
command -v spicetify >/dev/null || yay -S --needed spicetify-cli
# Spicetify patches Spotify's own files, which pacman installs root-owned.
sudo chmod a+wr /opt/spotify
sudo chmod -R a+wr /opt/spotify/Apps
spicetify config >/dev/null            # first run writes ~/.config/spicetify
mkdir -p ~/.config/spicetify/Extensions
ln -sf "$here/alfred-play.js" ~/.config/spicetify/Extensions/alfred-play.js
spicetify config extensions alfred-play.js
pkill -x spotify || true
# --no-restart: Spicetify would relaunch plain Spotify (with ads); Alfred opens the ad-free one.
spicetify backup apply --no-restart || spicetify apply --no-restart
echo "Done. Say: Alfred, play Loser by Tame Impala."
