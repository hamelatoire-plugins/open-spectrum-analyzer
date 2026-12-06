---
status: accepted (built)
---

# The spectrum is measured on the audio thread and handed over with `try_lock`

We measure on the audio thread, as the tuner does, because each measurement is one FFT of 8192 samples, and doing it in place avoids a worker thread. It stays real-time safe because the analyzer allocates everything when the sample rate is set, and nice-plug's `assert_process_allocs` fails debug builds that allocate during `process`. The plugin only measures while its window is open.

The audio thread hands each new spectrum to the editor through a `Mutex` that it only ever `try_lock`s. If the editor is copying the previous frame at that moment, the audio thread skips this one, and the editor gets the next one 16 ms later. Levels and the stereo correlation go through atomics.

## Considered Options

- **A lock-free triple buffer:** never skips a frame, but adds a dependency for a frame the eye wouldn't miss.
- **A ring of samples read by the editor, with the FFT on the GUI thread:** keeps the FFT off the audio thread, but the averaging would then depend on the editor's frame rate ([ADR 0003](0003-fft-with-averaging-on-the-audio-thread.md)).

## Consequences

- Nothing on the audio thread may wait for the lock, allocate or block. Test with a debug build after touching `process` or `spectrum.rs`.
- If analysis grows expensive (bigger FFTs, several sizes), it should move to a background thread.
