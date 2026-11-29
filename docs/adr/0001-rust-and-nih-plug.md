---
status: accepted (built); the framework is superseded by ADR 0010
---

# Rust and nih-plug for the plugin

The analyzer ships as VST3 and CLAP plugins for Windows, macOS and Linux. We chose Rust with [nih-plug](https://github.com/robbert-vdh/nih-plug) and an egui editor, the same stack as Open Guitar Tuner, so the two projects share their build, release and installer setup. nih-plug builds both formats and a standalone app from one crate. egui redraws every frame, which suits a display that changes 60 times a second.

## Considered Options

- **JUCE (C++):** the industry standard, with AU and AAX and the fewest host surprises, but C++ and a heavy framework for one analyzer.
- **A GPU-drawn editor (wgpu or raw OpenGL):** faster for very dense sonograms, but egui's meshes and one texture upload per frame are well within budget at this size.

## Consequences

- No native AU or AAX. The Audio Unit is the CLAP wrapped by clap-wrapper ([ADR 0008](0008-audio-unit-through-clap-wrapper.md)).
- nih-plug isn't on crates.io, so it's pinned to a git commit in `Cargo.toml`, the same commit as the tuner.
- The licence follows from nih-plug's VST3 bindings ([ADR 0002](0002-gpl-licence.md)).
