# Fireworks

A realistic fireworks simulator written in Rust with [Bevy](https://bevyengine.org/) 0.19.1.

<p align="center">
  <img src="docs/screenshots/demo.gif" alt="Fireworks finale over the Front Range" width="1280" />
</p>

The scene is a moonlit night over the Front Range of Colorado —
distant peaks with snowfields, dark hogback foothills, and foreground hills that
catch light from each burst. Shells launch from the valley floor behind the near
ridgeline; rising tails and falling embers appear and disappear around it.
Tap the ground to fire a mine — a five-second spray of bright yellow stars.
Comets climb as large stars with a thick spark streamer and burn out at the
top, with no aerial break. Flying fish dart and zigzag after a quiet aerial
break, like a school dispersing. Bees break into a dense gold swarm that mills
and crackles, like a hive spilling into the sky. Spinners corkscrew upward
in a spiral of sparks and often spray at the top.

## Requirements

- [Rust](https://rustup.rs/) 1.95 or newer (edition 2024)

## Run

```bash
cargo run --release
```

The app starts in borderless fullscreen on the primary monitor. Press **F11** to
toggle windowed mode, or **Esc** to quit.

For 1:1 pixel mapping at your monitor's resolution (larger fireworks and
landscape detail on high-DPI displays):

```bash
FIREWORKS_NATIVE=1 cargo run --release
```

Native mode scales the 1280×800 design space to match your display and updates
when you resize the window or toggle fullscreen.

## Web (WASM)

Build a WebAssembly bundle for embedding in a webpage:

```bash
./scripts/build_web.sh
```

Requires [wasm-bindgen](https://rustwasm.github.io/wasm-bindgen/) and
[Binaryen](https://github.com/WebAssembly/binaryen) (`wasm-opt`). `brotli` is
optional and writes a smaller transfer copy when present:

```bash
cargo install wasm-bindgen-cli
rustup target add wasm32-unknown-unknown   # one-time
pacman -S binaryen brotli                  # Arch/CachyOS; or your OS package
```

The script builds with a size-tuned `wasm-release` profile (LTO, `opt-level = z`,
`panic = abort`) and runs `wasm-opt -Oz` with debug/producer stripping. The
current bundle is about 18 MiB WASM after `wasm-opt`, 5.8 MiB with gzip, and
4.1 MiB with brotli. Serve the compressed files from your web server so the
browser downloads the smaller transfer.

The loading page fetches the WASM with a progress bar, then starts Bevy.
Bloom and HDR stay on the native build; the web build uses LDR so it can run
on WebGL2.

Output lands in `dist/` (`index.html`, `fireworks.js`, `fireworks_bg.wasm`,
plus the gzip/brotli copies). Serve locally to try it:

```bash
cd dist && python -m http.server 8080
```

Then open http://127.0.0.1:8080. Controls match the desktop build except
fullscreen (F11) is handled by the browser.

**Play online:** [jtslay.com/fireworks/](https://jtslay.com/fireworks/)

If you use [Trunk](https://trunkrs.dev/), `trunk serve --release` also works
with the root `index.html` (pass `--no-default-features` via Trunk config).

### Releases

GitHub Actions runs [CI](.github/workflows/ci.yml) on pull requests and the
[Release workflow](.github/workflows/release.yml) on every push to `main`. Each
main push builds the macOS universal binary, macOS screensaver (WebAssembly
embedded in a `.saver`), Linux binary, and web bundle, publishes a versioned
GitHub Release (`fireworks-macos-universal.tar.gz`,
`fireworks-macos-screensaver.zip`, `fireworks-linux-x86_64.tar.gz`, and
`fireworks-web.tar.gz`), and refreshes the
rolling [`web`](https://github.com/jasonslay/fireworks/releases/tag/web)
release that [jtslay.com](https://jtslay.com/fireworks/) downloads for
`/fireworks/`.

Version tags are generated automatically from `Cargo.toml` plus the workflow
run number (for example `v0.1.0.42`).

You can also run the Release workflow manually from the **Actions** tab to
rebuild without pushing to `main`.

### macOS screensaver

Releases include `fireworks-macos-screensaver.zip`. The `.saver` embeds the
WebAssembly build in a `WKWebView` (macOS’s screensaver sandbox cannot launch
the native binary as a child process).

**Do not double-click the `.saver` from Downloads** — Gatekeeper will block
unsigned plugins and `xattr` alone often is not enough on Sonoma/Sequoia.

**Install (recommended):**

1. Unzip `fireworks-macos-screensaver.zip`
2. Right-click **Install Fireworks Screensaver.command** → **Open** (confirm)
3. Pick **Fireworks** under System Settings → Screen Saver

That installer clears quarantine, ad-hoc re-signs the bundle on your Mac, and
copies it to `~/Library/Screen Savers/`.

If macOS still shows a malware warning:

1. Trigger the warning once (open/select Fireworks)
2. System Settings → **Privacy & Security** → scroll to **Security** → **Open Anyway**
3. Run the installer again

Or from Terminal after unzipping:

```bash
./scripts/install_macos_saver.sh ./Fireworks.saver
# or:
./scripts/install_macos_saver.sh ./fireworks-macos-screensaver.zip
```

To build the `.saver` locally:

```bash
./scripts/build_web.sh
./scripts/create_macos_saver.sh dist
```

#### Signing & notarization (removes the malware warning)

Ad-hoc signed builds trigger *“Apple could not verify … malware”* for anything
downloaded from the internet. To ship a Gatekeeper-clean `.saver`, add these
GitHub Actions secrets (Apple Developer Program required):

| Secret | Value |
|--------|--------|
| `MACOS_CERTIFICATE` | Base64-encoded Developer ID Application `.p12` |
| `MACOS_CERTIFICATE_PASSWORD` | Password for that `.p12` |
| `MACOS_CODESIGN_IDENTITY` | e.g. `Developer ID Application: Your Name (TEAMID)` |
| `APPLE_API_KEY` | Contents of App Store Connect API `.p8` key |
| `APPLE_API_KEY_ID` | Key ID |
| `APPLE_API_ISSUER_ID` | Issuer UUID |
| `APPLE_TEAM_ID` | 10-character Team ID |

Export the cert: `base64 -i Certificates.p12 | pbcopy`. Create an App Store
Connect API key with Developer access. The Release workflow imports the cert,
signs with Hardened Runtime, notarizes via `notarytool`, and staples before
zipping.

## Controls

| Input | Action |
|-------|--------|
| Left click / tap | Launch a shell at that point, or a mine if you hit the ground |
| Two-finger tap | Finale salvo (8 shells at once) |
| Space | Finale salvo (8 shells at once) |
| A | Toggle automatic launching (on by default) |
| M | Mute / unmute sound |
| F | Toggle FPS overlay (top-left corner) |
| F11 | Toggle borderless fullscreen |
| Esc | Quit |

On the web build, sound starts after the first click, tap, or key press
(browsers block autoplay until then).

The window is freely resizable. The scene uses a fixed 1280×800 virtual view
that scales uniformly to fit; taller or wider screens reveal extra sky and
horizon rather than stretching the composition.

## What makes it look real

- **Spherical bursts** – stars are sampled on a 3D sphere and projected to the
  screen, reproducing the dense-rimmed silhouette of real shell breaks.
- **Pyrotechnic colors** – palettes based on real emitters (strontium red,
  barium green, copper blue, sodium gold, magnesium silver), with white-hot
  ignition fading through the star's color into a dim orange ember.
- **Twelve shell types** – peony, chrysanthemum, willow, palm, ring, crossette
  (stars that split mid-flight), strobe, mine (tap the ground for a 5-second
  spray of very bright yellow stars), flying fish (self-propelled fuse pieces
  that dart and zigzag like a school dispersing), comet (a large rising
  star with a thick spark streamer and no aerial break; some fork at the top),
  bees (a dense gold swarm that mills and crackles after the break), and
  spinner (a tourbillion that corkscrews up in a spiral of sparks and often
  sprays at the top).
- **Physics** – gravity, per-star aerodynamic drag, and a slowly wandering wind.
- **Sound** – a mortar thump on launch, a break boom delayed by distance, crackle
  on bees and strobes, and a sustained hiss while a mine sprays. Press **M** to mute.
- **Smoke** – each break leaves a drifting cloud that later bursts relight.
- **HDR + bloom** – on the native build, particles render at HDR intensities
  through a soft radial texture and a bloom pass, so bright stars genuinely
  glow. The web build keeps bloom off for WebGL2.
- **Night sky** – twinkling stars, a cratered moon, occasional faint satellite
  passes, and a soft horizon glow.
- **Landscape** – layered mountain silhouettes with moonlit snow, plus
  foreground hills whose mottled surface is relit by each burst.

## Development

### Regenerating the README demo GIF

```bash
./scripts/capture_screenshots.sh
```

Requires [ffmpeg](https://ffmpeg.org/). [gifski](https://gif.ski/) is optional
and produces a smaller, cleaner GIF when installed (`cargo install gifski`).
The script opens on a finale, skips a short warmup, records auto-launch
gameplay via `FIREWORKS_FRAME_DIR`, then assembles a 1280×800 GIF at 16 fps.
Named scene presets (`FIREWORKS_SCENE=night|burst|finale`) remain available
for stills.

## License

MIT — see [LICENSE](LICENSE).
