# Open Spectrum Analyzer

A real-time spectrum analyzer plugin, in VST3 and CLAP formats (plus Audio Unit on macOS),
written in Rust with [nice-plug](https://codeberg.org/RustAudio/nice-plug) and egui.

<img src="docs/screenshots/plugin-analyzer.png" alt="The analyzer showing a bass-heavy spectrum, with input meters and stereo width" width="720">

- A filled spectrum curve from 20 Hz to 20 kHz on a log scale, or a sonogram that scrolls
  right to left with frequency up the side.
- **Resolution** of Normal, High or Max (FFTs two and four times larger) to separate low notes,
  at the cost of CPU and timing detail.
- In the sonogram: **Time** from 2 to 60 seconds across the window, a **Scale** that sweeps
  from linear through log to stretched lows, with a **piano keyboard** at full right for
  reading notes and harmonics, and **Natural** weighting that tilts the colours 3 dB per octave
  so pink noise looks even.
- A display **Gain** of ±24 dB, shared by both views.

<img src="docs/screenshots/plugin-sonogram-piano.png" alt="The sonogram on its piano scale, showing a sequence of notes and their harmonics against a keyboard" width="720">

- **Averaging** from 0 to 5000 ms, to follow transients or read the long-term balance.
- **Smoothing** from off to a full octave.
- **Slope** of up to ±6 dB per octave around 1 kHz (4.5 dB makes pink noise look flat), and an
  adjustable **range** for the bottom of the scale.
- Analyze mid (L+R), side (L−R), left or right.
- Peak hold, pause (or middle-click the graph) and a readout under the mouse of the frequency,
  nearest note and level, plus how long ago in the sonogram.
- Peak meters for both channels with the highest level so far, and a stereo width meter from
  mono through 100% (unrelated channels) to inverted.
- Drag the corner to resize the window. Drag a knob up or down to turn it, hold Shift for fine
  steps, and double-click to reset it.
- Passes audio through untouched.

## How it works

`src/spectrum.rs` keeps the last ~170 ms of audio (8192 samples at 48 kHz) and takes a
Hann-windowed FFT of it 60 times a second (two or four times as much audio at the higher
resolutions), scaled so a full-scale sine reads 0 dB. It averages
each spectrum into the previous ones with the Averaging time. `src/display.rs` maps the
spectrum onto the screen: log frequency, fractional-octave smoothing and slope.
`src/editor.rs` draws the graph, sonogram, knobs and meters. Measuring only happens while the
plugin window is open, and every buffer is allocated before playback starts, so the audio
thread never allocates.

Decisions behind the design, and the alternatives that were turned down, are recorded in
[`docs/adr/`](docs/adr). Check there before changing how something works. An ADR marked
`proposed` isn't built on `main` yet.

## Building

```sh
cargo xtask bundle spectrum_analyzer --release
```

This writes `target/bundled/SpectrumAnalyzer.vst3` and `SpectrumAnalyzer.clap`. On Windows, copy them to
`C:\Program Files\Common Files\VST3` and `C:\Program Files\Common Files\CLAP`, or use the
installer below.

Every push to `main` and every pull request is built for Windows, Linux and macOS (universal:
Apple Silicon and Intel) by `.github/workflows/build.yml`. The bundles are attached to each run
as artifacts. A pull request that only changes the website or documentation (`site/`, `docs/`,
`.claude/`, `.github/workflows/pages.yml` or any `.md` file) skips the build steps, so its
required checks pass at once.

The macOS build also has `SpectrumAnalyzer.component`, an Audio Unit for Logic,
GarageBand and other hosts that only load Audio Units. It's the CLAP wrapped with
[clap-wrapper](https://github.com/free-audio/clap-wrapper), with the CLAP inside it, so it works
on its own. To build it on a Mac, run `./au/build.sh` after
`cargo xtask bundle-universal spectrum_analyzer --release`. CI checks it with Apple's `auval`.

The macOS builds aren't signed, so macOS blocks them at first. After copying them to
`~/Library/Audio/Plug-Ins/VST3`, `~/Library/Audio/Plug-Ins/CLAP` and
`~/Library/Audio/Plug-Ins/Components`, clear the quarantine flag with
`xattr -dr com.apple.quarantine` on each bundle.

There's also a standalone app:

```sh
cargo run --release --bin spectrum-analyzer-standalone -- --input-device ""
```

An empty `--input-device` lists the available inputs. Pass one of the names to analyze it. If
WASAPI complains about the buffer size, pass `--sample-rate` and `--period-size` to match the
interface, such as `--sample-rate 44100 --period-size 1024`.

### Installing on Windows with the wizard

Download `open-spectrum-analyzer-<version>-windows-setup.exe` from the
[latest release](https://github.com/hamelatoire-plugins/open-spectrum-analyzer/releases/latest) and run
it. It asks for administrator rights, then has a checkbox for each format: VST3 goes to
`C:\Program Files\Common Files\VST3` and CLAP to `C:\Program Files\Common Files\CLAP`. Run it
again to update. The installer isn't signed, so SmartScreen may warn about it. Choose
"More info", then "Run anyway".

To build the installer yourself, install [Inno Setup](https://jrsoftware.org/isinfo.php) 6,
bundle the plugin, then run `installer/windows/build.ps1`:

```powershell
cargo xtask bundle spectrum_analyzer --release
./installer/windows/build.ps1
```

It writes the installer to `target/installer/`.

### Installing on Linux with a package

Each release has a package for each distribution family, from the
[latest release](https://github.com/hamelatoire-plugins/open-spectrum-analyzer/releases/latest):

- Debian and Ubuntu: `open-spectrum-analyzer-<version>-linux-amd64.deb`, with `sudo apt install ./<file>`
- Fedora: `open-spectrum-analyzer-<version>-linux-x86_64.rpm`, with `sudo dnf install ./<file>`
- Arch: `open-spectrum-analyzer-<version>-linux-x86_64.pkg.tar.zst`, with `sudo pacman -U ./<file>`

The plugins go to `/usr/lib/vst3/SpectrumAnalyzer.vst3` and `/usr/lib/clap/SpectrumAnalyzer.clap`, where
hosts look by default. Installing needs root. Remove the plugin with the same package manager:
`sudo apt remove open-spectrum-analyzer`, `sudo dnf remove open-spectrum-analyzer` or
`sudo pacman -R open-spectrum-analyzer`.

Without root, copy the bundles into `~/.vst3` and `~/.clap` from the zip instead. Then your host
may list the plugin twice if the package is installed too.

To build the packages yourself, bundle the plugin, then run `./installer/linux/build.sh`. It
builds whichever of `dpkg-deb`, `rpmbuild` and `makepkg` is installed, and writes to
`target/installer/`. Run `makepkg` as a normal user. See
[ADR 0012](docs/adr/0012-linux-packages.md).

### Installing on macOS with the installer

Download `open-spectrum-analyzer-<version>-macos.pkg` from the
[latest release](https://github.com/hamelatoire-plugins/open-spectrum-analyzer/releases/latest) and open it.
Choose **Customize** to untick formats. The plugin (universal: Apple Silicon and Intel) goes to
`/Library/Audio/Plug-Ins/VST3`, `.../CLAP` and `.../Components` (the Audio Unit),
so the installer asks for an administrator password. Open a newer one to update.

The package isn't signed or notarized yet, so macOS refuses to open it at first:

- **macOS 15 Sequoia and later:** click **Done**, open **System Settings → Privacy & Security**,
  scroll down to the message about the package and click **Open Anyway**, then confirm with your
  password.
- **macOS 14 and earlier:** Control-click (or right-click) the package in Finder, choose
  **Open**, then **Open** again in the dialog.

Plugins installed by the package aren't quarantined, so they load without the `xattr` step the
zip needs. If you copied the plugin to `~/Library/Audio/Plug-Ins` before, delete that copy so
your host doesn't list it twice. macOS has no uninstaller for packages: to remove the plugin,
delete its bundles from the folders above, then forget its receipts:

```sh
pkgutil --pkgs | grep com.hamelatoire.open-spectrum-analyzer
sudo pkgutil --forget com.hamelatoire.open-spectrum-analyzer.vst3   # and .clap, .au
```

To build the package yourself on a Mac, bundle the plugin and the Audio Unit as above, then run
`./installer/macos/build.sh`. It writes the package to `target/installer/`. See
[ADR 0011](docs/adr/0011-macos-installer-with-pkgbuild.md).

## Tests

```sh
cargo test --lib
```

The tests feed synthetic sines to the analyzer and check where the peak lands and its level to
within 0.1 dB, that averaging rises slower than the raw spectrum, and that smoothing and slope
shape the curve as expected.

## Releases

To publish a [release](https://github.com/hamelatoire-plugins/open-spectrum-analyzer/releases), add a
label to the pull request before merging it:

| Label           | Example         |
| --------------- | --------------- |
| `release:patch` | 0.1.4 → 0.1.5   |
| `release:minor` | 0.1.4 → 0.2.0   |
| `release:major` | 0.1.4 → 1.0.0   |

A merge without one of these labels publishes nothing. The release has the VST3 and CLAP
bundles for Windows, Linux and macOS attached, the Audio Unit in the macOS zip, the Windows and macOS
installers, and the Linux packages (.deb, .rpm and Arch). To publish a specific version, push a tag
such as `v0.2.0`. See [ADR 0006](docs/adr/0006-release-label-on-the-pull-request.md).

After a release, run `/update-website` in Claude Code. The skill in
`.claude/skills/update-website/` compares the site in `site/` with what the release contains,
then opens a pull request for whatever is out of date.

## Licence

GPL-3.0-or-later; see `COPYING`.
