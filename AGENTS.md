# Agent guide

wf-unpack reads Warframe assets for developers studying, exporting or loading their own installation in another game engine.
Its optional `bridge` feature implements a rewrite-bridge provider; the workspace also contains a Bevy viewer.

## Toolchain, build and CI

- The README requires Rust 1.90+ and reports testing with 1.99; CI uses stable Rust.
- Library CI runs on Linux, macOS and Windows; viewer compilation runs on macOS.
- `bridge` is optional and off by default.
- Exact library and viewer CI commands:

```sh
cargo build -p wf-unpack --release
cargo test -p wf-unpack
cargo test -p wf-unpack --features bridge
cargo test -p wf-unpack --release --lib bc6h
cargo build -p wf-viewer
```

CI also runs `cargo check --locked` with `fuzz/` as the working directory.
The fuzz crate builds on stable; running its fuzz targets uses nightly, as documented there.
Release CI builds with `cargo build --release --locked --target <target> -p wf-unpack --features bridge`.
Its targets are `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-gnu` and `x86_64-pc-windows-msvc`.

## Code map

The library (`src/lib.rs` lists its modules):

- `src/toc.rs`, `cache.rs`, `header.rs`, `bytes.rs`: package indexes, entry reads and decompression, the
  common header of every `H.` entry, and the bounds-checked byte reader.
- `src/packages.rs`, `ee.rs`: `Packages.bin` and the attribute-text notation it and the levels use.
- `src/build.rs`: which game build an install is on and whether the reader supports it. It is a library
  module (`wf_unpack::build`), not a Cargo build script.
- `src/model.rs`, `scene.rs`, `gltf.rs`: models; `scene.rs` turns a model into a right-handed scene with flat
  vertex arrays, shared by the glTF writer, the viewer and the provider; `gltf.rs` writes glTF.
- `src/texture.rs`, `bc6h.rs`, `material.rs`, `pbr.rs`, `palette.rs`: textures (and the BC6H decoder),
  materials, their baking into glTF PBR textures, and a Warframe's default colours.
- `src/animation.rs`, `animtree.rs`, `clipspec.rs`, `player.rs`: clips, state machines and trees, what
  Packages.bin says about a clip, and the player's movement values.
- `src/level.rs`, `level_export.rs`, `collision.rs`, `physx.rs`: levels and their placements, the glTF level
  export, and collision shapes.
- `src/lightmap.rs`, `probe.rs`, `postprocess.rs`, `atmosphere.rs`, `pipeline.rs`: baked lighting, reflection
  probes, post-process settings, a level's sky, sun, fog and GI, and (`pipeline.rs`, called by no command) the
  game's shader formulas written as code.
- `src/audio.rs`: sounds (type 139) to WAV, Ogg Vorbis or Ogg Opus; `src/vorbis_setup/` holds the Vorbis
  identification and setup headers the game leaves out of each sound.
- `src/groupkey.rs`: groups error messages by their wording for the sweep commands.
- `src/bridge.rs`, `bridge_anim.rs`, `bridge_scene.rs`, `resolve.rs`: the rewrite-bridge provider (`bridge`
  feature): models, clips, scenes, and entity names to model ids.

The command-line program: `src/main.rs` and its modules `anim_cmd.rs`, `animtree_cmd.rs`, `bridge_cmd.rs`
(`bridge` feature), `export_cmd.rs` (`export-all`), `level_cmd.rs`, `lighting_cmd.rs`, `player_cmd.rs`, `resolve_cmd.rs` (`bridge` feature) and
`version_cmd.rs`.

Elsewhere:

- `viewer/`, `tests/`, `fuzz/`, `docs/`: the Bevy viewer, integration and hardening tests, fuzz targets and
  format notes.
- `tools/check_public_tree.py`: the public-tree gate (below). `tools/verify-release.sh`: checks the signature
  and checksums of a downloaded release. `tools/render/`: a headless three.js renderer for the exported glTF
  (`node shot.cjs`); it finds Chromium in Playwright's cache on an arm64 Mac and needs `CHROME` elsewhere, and
  `package.json` has no lockfile.
- `packaging/package.sh`: packs one release binary with the README and licences; the release workflow runs it.

## Project rules

- Read `.toc`/`.cache` and `Packages.bin` from the user's `Cache.Windows` directory.
- Game-data tests use `WF_GAME_DIR` and skip if the installation is absent; other tests need no game data.
  Most are in `tests/game_data.rs`; two are in `src/` (`player.rs` and `bridge.rs`). They assert the numbers of
  the 2026-10-22 build, so on another build some of them fail.
- Large levels with full-size textures can need several GB; use `--max-texture 512` or `--no-textures` when appropriate.
- Keep asset caches and reads incremental rather than expanding the whole game installation.
- Oodle decoding is supplied by clean-room lztans; its implementation derives from prose, not existing decoder source.
- Keep format evidence and limitations documented in `docs/FORMATS.md`, `LEVELS.md` and related guides.
- Models, textures, extracts and screenshots remain local; none are repository fixtures (README captures: see Public files).

## Public files

- Never commit game files, extracted assets, renders, decompiled code or secrets. The one exception is
  `docs/showcase/`: a few JPEG captures of this project's own renderer, chosen by the maintainer for the README.
  Never a capture of the game itself, never raw assets; do not add to it without the maintainer's decision.
- The public-tree gate needs Python 3.9+ and Git; run it from the repository root:
  `python3 tools/check_public_tree.py` (checks Git's index, including staged new files).
- CI checks committed changes with `python3 tools/check_public_tree.py --range BASE..HEAD`.

## Contributing, license and AI

- Open an issue to discuss a problem or send a pull request with the change.
- Before a pull request, run the applicable CI commands above and the public-tree gate.
- License: MIT OR Apache-2.0, at your option; see `LICENSE-MIT` and `LICENSE-APACHE`.

The code was written with AI coding agents (Anthropic's Claude and OpenAI's GPT models) under the maintainer's direction.
AI-assisted contributions are welcome when their use is disclosed and the changes are reviewed.
