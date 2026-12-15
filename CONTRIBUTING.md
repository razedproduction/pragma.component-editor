# Contributing

## Before a PR

```bash
cargo fmt --all
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo doc --workspace --no-deps --all-features
python tools/audit_workspace.py .
cargo deny check
cargo +1.88 test --workspace --all-features --all-targets   # MSRV
```

The headless editor session, as CI runs it (it checks itself and fails on a mismatch):

```bash
cargo run --release -p pragma_editor --example editor_demo -- target/editor-e3-media
ffmpeg -framerate 30 -i target/editor-e3-media/frames/frame_%04d.png -pix_fmt yuv420p editor.mp4
```

## Rules

- Pure Rust, no C/C++ (`deny.toml`, the audit); `#![forbid(unsafe_code)]` in every crate.
- No `unwrap` / `expect` / `panic!` / indexing in libraries; errors are `#[non_exhaustive]`
  `thiserror` enums. A failing editor request is logged and skipped, never fatal.
- Layers (`layers.toml`): a crate depends only on lower layers. The renderer is never a
  dependency: the engine implements the viewport contract (DECISIONS #3, #9).
- Every world change is an `EditorCommand` through the `CommandStack`; panels only queue
  `EditorRequest`s (DECISIONS #4, #12).
- Field access only through the runtime's `TypeRegistry` (DECISIONS #5, #13); no editor-only reflection.
- Decisions are appended to `DECISIONS.md`; the changelog follows Keep a Changelog; commits are
  conventional.
