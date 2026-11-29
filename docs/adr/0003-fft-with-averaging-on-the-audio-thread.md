---
status: accepted (built)
---

# One FFT, averaged on the audio thread, shaped in the editor

The analyzer takes a Hann-windowed FFT of the last ~170 ms of audio (8192 samples at 44.1 and 48 kHz, doubling with the sample rate) 60 times a second. That gives about 6 Hz per bin, which separates the low notes of a bass while still following a mix in real time. Power is scaled so a full-scale sine reads 0 dB. Each new spectrum is blended into the previous ones by an exponential average whose time constant is the Averaging setting, so averaging costs one multiply per bin and keeps no history.

Everything that only changes how the spectrum looks happens in the editor: the log-frequency mapping, the fractional-octave smoothing, the slope and the range. Those run once per screen column, not once per bin, and changing them redraws the existing data at once instead of waiting for new audio.

## Considered Options

- **Several FFT sizes blended by frequency (multi-resolution):** sharper at both ends, but several times the work, and seams where the sizes meet. Worth revisiting if the bass end needs more detail.
- **A constant-Q transform:** the natural fit for a log axis, but far costlier, and averaging and smoothing already cover what a mix engineer reads off the curve.
- **Averaging in the editor:** the editor runs at the screen's rate, not the audio's, so the averaging time would depend on the frame rate and on frames the editor misses.

## Consequences

- ADR 0009 adds larger FFT sizes to choose from, allocated up front beside this one.
- The sonogram shows the raw spectrum of each frame, so it stays sharp in time whatever the averaging.
- Smoothing averages power over a band, so a single tone's peak drops as smoothing widens. That's expected: the curve shows energy per band.
