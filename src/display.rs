//! Maps a spectrum onto the screen: log frequency, fractional-octave smoothing and slope.

pub const MIN_HZ: f32 = 20.0;
pub const MAX_HZ: f32 = 20_000.0;
/// The slope pivots around this frequency, so it doesn't move the level at 1 kHz.
const PIVOT_HZ: f32 = 1000.0;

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

        self.prefix.clear();
        self.prefix.push(0.0);
        let mut total = 0.0;
        for &p in power {
            total += p as f64;
            self.prefix.push(total);
        }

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
