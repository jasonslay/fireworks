#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

mkdir -p docs/screenshots
cargo build --release

BIN=./target/release/fireworks
OUT=docs/screenshots/demo.gif
CAPTURE_WIDTH=1280
CAPTURE_HEIGHT=800
FPS=16
# Skip ~0.8s so the opening salvo is already climbing, then record 6 seconds.
# STEP=4 at a 60 fps sim yields 16 fps; 16 fps keeps the README GIF smaller.
FRAME_STEP=4
FRAME_SKIP=48
FRAME_END=384

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

FIREWORKS_FRAME_DIR="$tmp" \
FIREWORKS_FRAME_END="$FRAME_END" \
FIREWORKS_FRAME_STEP="$FRAME_STEP" \
FIREWORKS_FRAME_SKIP="$FRAME_SKIP" \
"$BIN"

if command -v gifski >/dev/null 2>&1; then
  gifski --output "$OUT" --fps "$FPS" --width "$CAPTURE_WIDTH" --height "$CAPTURE_HEIGHT" \
    --quality 80 "$tmp"/frame_*.png
else
  echo "gifski not found; falling back to ffmpeg (install gifski for a smaller GIF)" >&2
  ffmpeg -y -loglevel error \
    -framerate "$FPS" -i "$tmp/frame_%04d.png" \
    -vf "scale=${CAPTURE_WIDTH}:${CAPTURE_HEIGHT}:flags=lanczos,split[s0][s1];[s0]palettegen=max_colors=96:stats_mode=diff[p];[s1][p]paletteuse=dither=none" \
    -loop 0 "$OUT"
  if command -v gifsicle >/dev/null 2>&1; then
    gifsicle -O3 --lossy=40 "$OUT" -o "$OUT"
  fi
fi

echo "Wrote ${OUT} ($(du -h "$OUT" | cut -f1), ${CAPTURE_WIDTH}x${CAPTURE_HEIGHT}, ${FPS} fps)"
