---
status: accepted (built)
---

# A time-scrolling sonogram with its own scale, and a selectable FFT size

The sonogram reads like a score: time runs right to left with the newest audio at the right, and frequency runs up the left edge. Its controls are its own, since the analyzer's averaging, smoothing and slope don't help it:

- **Time** sets how many seconds fit across the width (2 to 60). Analyses arrive 60 times a second. Slow settings keep the loudest analysis of each row between columns, so short sounds don't vanish. Fast settings repeat a column.
- **Scale** sweeps the frequency axis from nearly linear in Hz (room for the highs), through log in the middle, to stretched lows. At the top it shows only the piano's range, A0 to C8, on a log scale with a keyboard beside it, so each key gets its own band and a note's fundamental and harmonics can be read off the keys. The axis is `display::FreqAxis`: `ln(f + offset)` for the linear side, and a power curve on the log position for the bass side, both inverting exactly.
- **Natural** tilts the colours by 3 dB per octave around 1 kHz, so pink noise looks even and the highs don't outshine what you hear. It's on by default.
- **Range** and **Gain** are shared with the analyzer: the bottom of the scale and an offset added to every level shown.

Each row is the mean power across that row's band of bins (`Smoother::bands`). Taking the bin under each row's centre would miss tones that fall between rows. The editor keeps the unweighted levels of the whole picture, so changing the range, gain or weighting recolours what's already there and the readout under the mouse gives a level. Changing the scale starts the history over, since the rows then mean other frequencies.

**Resolution** (Normal, High, Max) picks an FFT of one, two or four times the size in ADR 0003, for both views. It separates low notes better and blurs fast changes more. All three FFTs, their windows and a ring buffer for the largest are allocated in `activate()`, and the shared frame is sized for the largest. Switching only changes an index and clears the average, so it's real-time safe (ADR 0004).

## Considered Options

- **Keep the top-down sonogram:** it suited a frequency axis shared with the analyzer, but a piano keyboard and a long time span read better with frequency vertical.
- **Reallocate the FFT when the resolution changes:** simpler, but it would allocate on the audio thread or need a hand-off to another thread.
- **A separate range for the sonogram:** one more knob, and the analyzer's range already means the same thing.

## Consequences

- The `resolution`, `gain`, `sono_span`, `sono_scale` and `natural` parameter IDs and the `Resolution` variant IDs are saved by hosts, so they're permanent.
- At Max and 48 kHz the FFT spans about 680 ms, so the analyzer reacts that much slower to changes.
- The sonogram ignores Averaging, Smoothing and Slope.
