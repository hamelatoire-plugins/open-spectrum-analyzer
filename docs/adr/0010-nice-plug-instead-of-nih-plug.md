---
status: accepted (built)
---

# nice-plug instead of nih-plug

[ADR 0001](0001-rust-and-nih-plug.md) chose nih-plug, which is no longer developed much. We moved to [nice-plug](https://codeberg.org/RustAudio/nice-plug), the RustAudio community's fork, which is maintained and is now the recommended Rust plugin framework. All the plugins in the family moved together, so they keep sharing a build, release and installer setup.

The port follows nice-plug's API: `initialize()` became `activate()`, the editor is an `EguiEditor` driven by a `NiceEguiApp`, and its `EguiEditorState` lives on the plugin instead of in the parameters. egui is now a direct dependency, kept on the version nice-plug-egui uses (0.37), with its emoji font for the icon glyphs. The `unsafe_standalone_dpi_fix` feature fixes window scaling in the Windows standalone; it's safe here because the plugin doesn't host other plugins.

## Considered Options

- **Stay on nih-plug:** it works, but bug fixes and new host and egui versions no longer reach it.

## Consequences

- nice-plug is pinned to a git commit on Codeberg in `Cargo.toml`, the same commit across the plugins.
- The window size is no longer saved with the host session's plugin state; the host remembers it instead. Sessions saved before the move still load, and their stored size is ignored.
- nice-plug's VST3 bindings are MIT/Apache-2.0, not GPLv3, so the GPL is no longer forced by the framework ([ADR 0002](0002-gpl-licence.md)). The project stays GPL-3.0-or-later until someone decides otherwise.
