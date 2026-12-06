//! Maps a spectrum onto the screen: log frequency, fractional-octave smoothing and slope.

pub const MIN_HZ: f32 = 20.0;
pub const MAX_HZ: f32 = 20_000.0;
/// The slope pivots around this frequency, so it doesn't move the level at 1 kHz.
const PIVOT_HZ: f32 = 1000.0;

/// The sonogram's scale setting at and above which it shows the piano range with a keyboard.
pub const PIANO_SCALE: f32 = 0.995;
/// The piano's range: A0 to C8.
pub const PIANO_LOW_HZ: f32 = 27.5;
pub const PIANO_HIGH_HZ: f32 = 4186.01;
/// How much the lows stretch at the top of the scale, just before the piano.
const MAX_LOW_STRETCH: f32 = 3.0;

/// The MIDI note number of `freq`, as a fraction.
pub fn midi_of(freq: f32) -> f32 {
    69.0 + 12.0 * (freq / 440.0).log2()
}

pub fn freq_of_midi(note: f32) -> f32 {
    440.0 * 2f32.powf((note - 69.0) / 12.0)
}

/// Whether a MIDI note is a black key.
pub fn is_black_key(note: i32) -> bool {
    matches!(note.rem_euclid(12), 1 | 3 | 6 | 8 | 10)
}

/// The sonogram's frequency axis. One setting sweeps it from linear in Hz (detail in the highs)
/// through log (equal room per octave) to stretched lows, and its top end shows just the piano's
/// range, on a log scale, so each key gets its own row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FreqAxis {
    lo: f32,
    hi: f32,
    /// Added to the frequency before taking the log: 0 is a log scale, large is nearly linear.
    offset: f32,
    /// Above 1, stretches the bottom of the log scale.
    stretch: f32,
}

impl FreqAxis {
    pub fn new(scale: f32) -> Self {
        let scale = scale.clamp(0.0, 1.0);
        if scale >= PIANO_SCALE {
            return Self { lo: PIANO_LOW_HZ, hi: PIANO_HIGH_HZ, offset: 0.0, stretch: 1.0 };
        }
        let (offset, stretch) = if scale < 0.5 {
            let toward_linear = (0.5 - scale) / 0.5;
            (MIN_HZ * (1e5f32.powf(toward_linear) - 1.0), 1.0)
        } else {
            (0.0, 1.0 + (MAX_LOW_STRETCH - 1.0) * (scale - 0.5) / (PIANO_SCALE - 0.5))
        };
        Self { lo: MIN_HZ, hi: MAX_HZ, offset, stretch }
    }

    pub fn is_piano(&self) -> bool {
        self.lo == PIANO_LOW_HZ
    }

    pub fn range(&self) -> (f32, f32) {
        (self.lo, self.hi)
    }

    /// The frequency at `t`, from 0 at the bottom of the axis to 1 at the top.
    pub fn freq_at(&self, t: f32) -> f32 {
        // In f64: near linear, the offset dwarfs the frequency.
        let t = t.clamp(0.0, 1.0) as f64;
        let log_t = 1.0 - (1.0 - t).powf(1.0 / self.stretch as f64);
        let (a, b) = self.log_ends();
        ((a + log_t * (b - a)).exp() - self.offset as f64) as f32
    }

    fn log_ends(&self) -> (f64, f64) {
        let offset = self.offset as f64;
        ((self.lo as f64 + offset).ln(), (self.hi as f64 + offset).ln())
    }

    /// Where `freq` sits on the axis, from 0 at the bottom to 1 at the top. Outside the range
    /// it's outside 0..1.
    pub fn position_of(&self, freq: f32) -> f32 {
        let (a, b) = self.log_ends();
        let log_t = ((freq as f64 + self.offset as f64).max(1e-6).ln() - a) / (b - a);
        let t = if (0.0..=1.0).contains(&log_t) {
            1.0 - (1.0 - log_t).powf(self.stretch as f64)
        } else {
            log_t
        };
        t as f32
    }
}

/// The frequency at `t`, from 0 at the left edge of the graph to 1 at the right.
pub fn freq_at(t: f32) -> f32 {
    MIN_HZ * (MAX_HZ / MIN_HZ).powf(t)
}

/// Where `freq` sits on the graph, from 0 at the left edge to 1 at the right.
pub fn position_of(freq: f32) -> f32 {
    (freq / MIN_HZ).ln() / (MAX_HZ / MIN_HZ).ln()
}

/// The nearest note to `freq` and how far off it is, like "A4 +3".
pub fn note_name(freq: f32) -> String {
    const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    let midi = 69.0 + 12.0 * (freq / 440.0).log2();
    let nearest = midi.round();
    let cents = ((midi - nearest) * 100.0).round() as i32;
    let note = nearest as i32;
    format!("{}{} {:+}", NAMES[note.rem_euclid(12) as usize], note.div_euclid(12) - 1, cents)
}

/// Turns a spectrum into levels at display frequencies. Keeps its scratch buffer between calls
/// so drawing doesn't allocate every frame.
#[derive(Default)]
pub struct Smoother {
    /// `prefix[k]` is the total power of bins `0..k`.
    prefix: Vec<f64>,
}

impl Smoother {
    /// Writes the level in dB at each of `freqs` into `out`, averaging the power over
    /// `octaves` around each frequency and tilting by `slope` dB per octave around 1 kHz.
    pub fn curve(
        &mut self,
        power: &[f32],
        bin_hz: f32,
        freqs: &[f32],
        octaves: f32,
        slope: f32,
        out: &mut Vec<f32>,
    ) {
        out.clear();
        if power.is_empty() || bin_hz <= 0.0 {
            out.resize(freqs.len(), -200.0);
            return;
        }

        self.fill_prefix(power);

        let half = 2f32.powf(octaves / 2.0);
        for &freq in freqs {
            let center = freq / bin_hz;
            let mut lo = freq / half / bin_hz;
            let mut hi = freq * half / bin_hz;
            // At least one bin wide, which interpolates between neighbouring bins where the
            // bins are wider than the smoothing.
            if hi - lo < 1.0 {
                lo = center - 0.5;
                hi = center + 0.5;
            }
            // Keep to the bins that exist, so the edges don't average in silence.
            let top = power.len() as f32 - 0.5;
            lo = lo.clamp(-0.5, top - 1.0);
            hi = hi.clamp(lo + 1.0, top);
            let mean = (self.cumulative(power, hi) - self.cumulative(power, lo)) / (hi - lo) as f64;
            let db = 10.0 * (mean.max(1e-20)).log10() as f32;
            out.push(db + slope * (freq / PIVOT_HZ).log2());
        }
    }

    /// Writes the level in dB of each band between neighbouring `edges` (in Hz) into `out`, so
    /// `out` is one shorter than `edges`. A band narrower than a bin reads the bin around its
    /// centre, so narrow bands interpolate instead of missing energy between bins.
    pub fn bands(&mut self, power: &[f32], bin_hz: f32, edges: &[f32], out: &mut Vec<f32>) {
        out.clear();
        if power.is_empty() || bin_hz <= 0.0 {
            out.resize(edges.len().saturating_sub(1), -200.0);
            return;
        }
        self.fill_prefix(power);
        let top = power.len() as f32 - 0.5;
        for pair in edges.windows(2) {
            let mut lo = pair[0].min(pair[1]) / bin_hz;
            let mut hi = pair[0].max(pair[1]) / bin_hz;
            if hi - lo < 1.0 {
                let center = (lo + hi) / 2.0;
                lo = center - 0.5;
                hi = center + 0.5;
            }
            lo = lo.clamp(-0.5, top - 1.0);
            hi = hi.clamp(lo + 1.0, top);
            let mean = (self.cumulative(power, hi) - self.cumulative(power, lo)) / (hi - lo) as f64;
            out.push(10.0 * (mean.max(1e-20)).log10() as f32);
        }
    }

    fn fill_prefix(&mut self, power: &[f32]) {
        self.prefix.clear();
        self.prefix.push(0.0);
        let mut total = 0.0;
        for &p in power {
            total += p as f64;
            self.prefix.push(total);
        }
    }

    /// The total power below `x`, in bins, where bin `k` covers `k - 0.5..k + 0.5`.
    fn cumulative(&self, power: &[f32], x: f32) -> f64 {
        let y = (x + 0.5).clamp(0.0, power.len() as f32);
        let k = (y.floor() as usize).min(power.len() - 1);
        self.prefix[k] + (y - k as f32) as f64 * power[k] as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_and_frequencies_round_trip() {
        assert!((freq_at(0.0) - 20.0).abs() < 1e-3);
        assert!((freq_at(1.0) - 20_000.0).abs() < 1.0);
        for f in [20.0, 100.0, 1000.0, 15_000.0] {
            assert!((freq_at(position_of(f)) - f).abs() / f < 1e-4);
        }
    }

    #[test]
    fn every_scale_spans_its_range_and_round_trips() {
        for scale in [0.0, 0.2, 0.5, 0.7, 0.99, 1.0] {
            let axis = FreqAxis::new(scale);
            let (lo, hi) = axis.range();
            assert!((axis.freq_at(0.0) - lo).abs() / lo < 1e-3, "bottom at {scale}");
            assert!((axis.freq_at(1.0) - hi).abs() / hi < 1e-3, "top at {scale}");
            for t in [0.1, 0.3, 0.5, 0.9] {
                let f = axis.freq_at(t);
                assert!((axis.position_of(f) - t).abs() < 1e-3, "{t} at {scale}");
            }
        }
    }

    #[test]
    fn left_gives_the_highs_more_room_and_right_the_lows() {
        let room_below_1k = |scale: f32| FreqAxis::new(scale).position_of(1000.0);
        let log = room_below_1k(0.5);
        assert!((log - position_of(1000.0)).abs() < 1e-4);
        assert!(room_below_1k(0.0) < 0.1, "nearly linear");
        assert!(room_below_1k(0.25) < log);
        assert!(room_below_1k(0.75) > log);
    }

    #[test]
    fn the_piano_gives_each_semitone_the_same_room() {
        let axis = FreqAxis::new(1.0);
        assert!(axis.is_piano());
        let step = |note: f32| axis.position_of(freq_of_midi(note + 1.0)) - axis.position_of(freq_of_midi(note));
        assert!((step(21.0) - step(100.0)).abs() < 1e-5);
        assert!((step(21.0) * 87.0 - 1.0).abs() < 1e-3, "87 steps from A0 to C8");
        assert!(is_black_key(61) && !is_black_key(60) && !is_black_key(64));
    }

    #[test]
    fn bands_average_power_between_edges() {
        let mut power = vec![1e-10; 4097];
        power[100] = 1.0;
        let mut smoother = Smoother::default();
        let mut out = Vec::new();
        // One band of exactly bins 99.5..109.5 holds the peak at a tenth of its power.
        smoother.bands(&power, 10.0, &[995.0, 1095.0, 2000.0], &mut out);
        assert_eq!(out.len(), 2);
        assert!((out[0] + 10.0).abs() < 0.01, "{}", out[0]);
        assert!(out[1] < -90.0);
        // A band narrower than a bin still finds it.
        smoother.bands(&power, 10.0, &[999.0, 1001.0], &mut out);
        assert!(out[0].abs() < 0.01, "{}", out[0]);
    }

    #[test]
    fn names_notes() {
        assert_eq!(note_name(440.0), "A4 +0");
        assert_eq!(note_name(41.2), "E1 +0");
        assert_eq!(note_name(446.0), "A4 +23");
    }

    #[test]
    fn a_flat_spectrum_stays_flat_at_any_smoothing() {
        let power = vec![0.01; 4097];
        let freqs: Vec<f32> = (0..50).map(|i| freq_at(i as f32 / 49.0)).collect();
        let mut smoother = Smoother::default();
        let mut out = Vec::new();
        for octaves in [0.0, 1.0 / 24.0, 1.0 / 3.0, 1.0] {
            smoother.curve(&power, 5.86, &freqs, octaves, 0.0, &mut out);
            for &db in &out {
                assert!((db + 20.0).abs() < 0.01, "{db} dB at {octaves} oct");
            }
        }
    }

    #[test]
    fn smoothing_spreads_a_peak() {
        let mut power = vec![1e-10; 4097];
        power[171] = 1.0;
        let freq = 171.0 * 5.86;
        let mut smoother = Smoother::default();
        let mut out = Vec::new();
        smoother.curve(&power, 5.86, &[freq], 0.0, 0.0, &mut out);
        assert!(out[0].abs() < 0.01);
        smoother.curve(&power, 5.86, &[freq], 1.0, 0.0, &mut out);
        assert!(out[0] < -15.0, "{}", out[0]);
    }

    #[test]
    fn slope_tilts_around_one_kilohertz() {
        let power = vec![1.0; 4097];
        let mut smoother = Smoother::default();
        let mut out = Vec::new();
        smoother.curve(&power, 5.86, &[1000.0, 2000.0, 500.0], 0.0, 4.5, &mut out);
        assert!(out[0].abs() < 0.01);
        assert!((out[1] - 4.5).abs() < 0.01);
        assert!((out[2] + 4.5).abs() < 0.01);
    }
}
