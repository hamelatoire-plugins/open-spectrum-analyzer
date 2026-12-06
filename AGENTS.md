# Open Spectrum Analyzer

A real-time spectrum analyzer plugin (VST3 and CLAP, plus an Audio Unit on macOS) in Rust, built with nice-plug and egui. `README.md` covers the features, how to build it and the release process. `docs/adr/` records why things are the way they are: read the ADR before changing what it covers. An ADR marked `proposed` isn't built on `main`.

## Commands

```sh
cargo test --lib                      # spectrum and display tests on synthetic sines
cargo xtask bundle spectrum_analyzer --release    # target/bundled/<name>.vst3 and .clap
cargo run --release --bin spectrum-analyzer-standalone -- --input-device ""
```

Check changes to the editor in a host or the standalone, since the tests only cover the analysis and the curve maths.

## Rules the code depends on

- **Real-time safe `process`:** the FFT runs on the audio thread (ADR 0004). Allocate every buffer when the sample rate is set, and only ever `try_lock` the shared spectrum there. `assert_process_allocs` fails debug builds that allocate in `process`, so test with a debug build after touching that path.
- **Saved identities are permanent:** hosts save the parameter `#[id]`s, the `Channel`, `View` and `Resolution` variant `#[id]`s, `CLAP_ID`, `VST3_CLASS_ID`, the AU's manufacturer and subtype codes in `au/CMakeLists.txt` (ADR 0008), the installer's `AppId` (ADR 0007), the macOS package identifiers (ADR 0011) and the Linux package names (ADR 0012). Renaming one breaks every saved session or install, so add new ones beside the old ones.
- **GPL-3.0-or-later:** the project's licence (ADR 0002). A new dependency needs a GPL-compatible licence.

## Pull requests

- `main` only accepts pull requests, and a ruleset requires the checks `Build windows`, `Build linux` and `Build macos-universal` by name. Renaming the build job in `.github/workflows/build.yml` means updating the ruleset.
- A merged pull request publishes a release only when it has a `release:patch`, `release:minor` or `release:major` label (ADR 0006). Leave the label to the user unless they name one.
- Commit with the GitHub noreply address. The repository is public, so personal email addresses, local paths and credentials stay out of commits.
- Stage files by exact path.
- Show visible changes with screenshots in the pull request description. For changes with nothing visible, say so instead.
- After a release, `/update-website` brings `site/` up to date with it.
