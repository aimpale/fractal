# Fractal — entry for agents working in this repository

This repository is the product source of Fractal: a Windows desktop workspace where a human runs one primary AI session and delegates parts of the work to background executors.

## Ground rules

- The unit of work is the logical work, not the chat: read the relevant code and the `fractal.md` passport of the project before changing behaviour.
- The host (`execution`) is the single writer of session state. The window (`window`) renders a projection and sends typed commands; it does not mutate state directly.
- Rights, editions and results belong to `control`. Do not widen a caller's rights inside a composed operation.
- Memory (`mem`) keeps knowledge with its grounds, scope and revocation condition. Do not store a fact without its source.
- Build with `.\build.ps1 -TargetDir <dir>` (offline, all ten manifests) or per package with `cargo build --release --manifest-path <crate>/Cargo.toml`.
- `target/` is build output and is not committed. Do not commit build artefacts or local machine paths.

## Where the product is described

- `README.md` — the English overview: what Fractal is, the architecture, the executors, the build.
- `window/DESIGN.md`, `window/DESIGN-SYSTEM.md` — the window design and its system.
- Per-crate `README.md` — the component's own description (in Russian, as the working documentation of the product).
