# README media credits

The screenshots in this folder are in-game captures of Crescent Siege's own content, the `crescent.base`
package from the Crescent Siege assets repository. Nothing in them was painted over or composited. The banner
is concept art, not a screenshot.

The JPEG screenshots were rendered for this README by engine commit `ee3b77a2cb93ae045dc65d8754b134ba0ab8c8da`
from the package at assets commit `b24c2d6672fe2c747d53c183ca75ad21b3455e3a`, then downscaled (world shots)
and encoded as JPEG; times are zone-local and the weather is clear. The two WebP screenshots are full-window
captures of the live client and server taken for the assets repository, copied here unchanged from assets
commit `76456a8051858b30907b25d1aedadcafc3e09de5`, where `media/provenance.toml` records their capture.

| File | What it shows | Kind | Engine commit | Assets commit | Capture manifest |
|---|---|---|---|---|---|
| `banner.webp` | Title banner, concept art. Combines the original Crescent Siege crescent-and-water-gauge emblem, Noto Serif lettering and a crop of *The crossing at Siltglass Weir* (concept art). Illustration and composition by Crescent Siege, CC BY 4.0. Generated with OpenAI ImageGen, model family gpt-image, request exec-e4f61b3b-657b-4058-b0bc-b20a1c1fe36c; the complete prompt is request A in the assets repository's CREDITS.md (README gallery section). Copied from assets commit 2002c0388ef1cee1812aa5b5a11af6fd8340bee8. | concept art | — | `2002c0388ef1cee1812aa5b5a11af6fd8340bee8` | — |
| `stillmere-quay.jpg` | Stillmere Quay, market road, 13:48. Two Lunar Accord travellers on the road above the shore: a human Warrior (Crescent Sabre, Reed Shield, Tideguard) and an elf Mage (Forked Reed Staff, Stillwater). The quay residents stand at their home positions. Eye moved 8.6 m along the road from the planned (38, 7.56, 109), because a market stall hid the travellers. | in-game capture | `ee3b77a2cb93ae045dc65d8754b134ba0ab8c8da` | `b24c2d6672fe2c747d53c183ca75ad21b3455e3a` | [`captures/stillmere-quay.capture.toml`](captures/stillmere-quay.capture.toml) |
| `embercut-court.jpg` | Embercut Court, caravan turn, 13:48. A Solar Dominion beastfolk Warrior in the Solar starter kit (Sun Cleaver, Disc Shield, Gatekeeper) walking towards the crimson awning. Eye moved about 6 m along the view line from the planned (118, 13.49, 62), so the Warrior is larger and a brazier leaves the frame edge. | in-game capture | `ee3b77a2cb93ae045dc65d8754b134ba0ab8c8da` | `b24c2d6672fe2c747d53c183ca75ad21b3455e3a` | [`captures/embercut-court.capture.toml`](captures/embercut-court.capture.toml) |
| `bellwater-green.webp` | Bellwater Green market well, Bellwater Reach (zone 1) at (30, 36). A traveller by the well with one local chat line, the market residents around the square and the in-game interface. Native 1600 × 900 window. | in-game capture | `46edf796ccd0399d4f41b8b02b96f24193b9664c` | `76456a8051858b30907b25d1aedadcafc3e09de5` | none: live client capture (assets `media/provenance.toml`) |
| `gate-step.webp` | The Cistern Stair, Embercut Court (zone 10) at (105, 92). A Solar Dominion warrior casting Gate Step: the expanding ring, with the cast and its 4 MP cost in the Activity panel. Native 1600 × 900 window. | in-game capture | `46edf796ccd0399d4f41b8b02b96f24193b9664c` | `76456a8051858b30907b25d1aedadcafc3e09de5` | none: live client capture (assets `media/provenance.toml`) |
| `siltglass-weir.jpg` | Siltglass Weir, the Crown gate at dusk, 17:30. A Lunar Accord human Warrior in the Hingeward set (Hinge Sabre, Glass Board) and a Solar Dominion human Priest shield bearer in the Dawn Scale set (Knuckle Maul, Sun Buckler) on the court before the closed gate, with the standard on the gate tower. Eye raised from the planned 10.19 m to 11.2 m so the gate's lift arm does not cross the shield bearer's head. | in-game capture | `ee3b77a2cb93ae045dc65d8754b134ba0ab8c8da` | `b24c2d6672fe2c747d53c183ca75ad21b3455e3a` | [`captures/siltglass-weir.capture.toml`](captures/siltglass-weir.capture.toml) |
| `embercut-inventory.jpg` | Embercut Court, 13:48. The inventory window of the Solar Dominion beastfolk Warrior: the equipped Solar starter kit on the paper doll and a filled travel pack. The inventory opens as a full-screen view, so the awning behind it is not visible. | in-game capture (live session, 1024 × 768) | `ee3b77a2cb93ae045dc65d8754b134ba0ab8c8da` | `b24c2d6672fe2c747d53c183ca75ad21b3455e3a` | [`captures/embercut-inventory/`](captures/embercut-inventory/) |

## Reproducing the captures

Build the tools and pack the assets checkout into a scratch folder outside both repositories:

```sh
cargo build --locked --release -p cs-pack -p cs-viewer
cargo build --locked --release -p cs-client --features dev
target/release/cs-pack build /path/to/assets/package --out /tmp/readme-store --set pack.compression_level=3
target/release/cs-pack release --out /tmp/readme-store --realm readme --channel live --number 1 \
  --created 2026-12-08T00:00:00Z --package crescent.base@0.1.0
```

The world shots render at 3200 × 1800 with the highest video settings in each manifest (4× multisampling,
high textures, shadows, full effects) and are downscaled to 1600 × 900 with a Lanczos filter:

```sh
target/release/cs-viewer /tmp/readme-store --unsigned \
  --capture docs/media/captures/stillmere-quay.capture.toml --out stillmere-quay.png
magick stillmere-quay.png -filter Lanczos -resize 1600x -strip -sampling-factor 4:2:0 \
  -quality 90 -interlace Plane stillmere-quay.jpg
```

The inventory is a live session: the developer client starts a disposable local server, creates
the character from `start.toml`, plays `steps.toml` and keeps the frame at the `image` mark. The session
renderer draws at a fixed 1024 × 768. Copy its folder under `windows/` in a new capture root that also has an
empty `session/` folder, add a placeholder `image.png` (any 1024 × 768 PNG; the comparison against it is
expected to fail), and run:

```sh
target/release/cs-client --dev --run-captures <capture-root> \
  --content /tmp/readme-store/channels/live.release --report <report-dir>
```

The rendered frame is `<report-dir>/<name>/image/actual.png`, encoded with the same JPEG settings.
