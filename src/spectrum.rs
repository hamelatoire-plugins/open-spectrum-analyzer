//! Turns a stream of samples into a power spectrum, on the audio thread.

use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};
use std::f32::consts::TAU;
use std::sync::Arc;

/// How often a new spectrum is measured.
pub const ANALYSES_PER_SECOND: f32 = 60.0;
/// Power below this counts as silence, so `log10` never sees zero.
pub const POWER_FLOOR: f32 = 1e-15;

/// The FFT size for a sample rate: about 170 ms of audio, so 8192 at 44.1 and 48 kHz. That
/// resolves about 6 Hz per bin, enough to separate the low notes of a bass.
pub fn fft_size_for(sample_rate: f32) -> usize {
    ((sample_rate * 0.17) as usize).next_power_of_two().clamp(1024, 65536)
}

/// How many times larger than [`fft_size_for()`] each resolution's FFT is.
pub const RESOLUTION_FACTORS: [usize; 3] = [1, 2, 4];

/// One FFT size with its window and buffers.
struct Plan {
    fft: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
    /// Scales an FFT magnitude so a full-scale sine reads 1.0.
    norm: f32,
    input: Vec<f32>,
    output: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
}

impl Plan {
    fn new(planner: &mut RealFftPlanner<f32>, size: usize) -> Self {
        let fft = planner.plan_fft_forward(size);
        // Hann.
        let window: Vec<f32> = (0..size)
            .map(|i| 0.5 - 0.5 * (TAU * i as f32 / size as f32).cos())
            .collect();
        let norm = 2.0 / window.iter().sum::<f32>();
        Self {
            input: fft.make_input_vec(),
            output: fft.make_output_vec(),
            scratch: fft.make_scratch_vec(),
            fft,
            window,
            norm,
        }
    }

    fn size(&self) -> usize {
        self.window.len()
    }
}

/// Keeps the most recent input and measures its spectrum at a fixed rate, at one of several
/// FFT sizes. Allocates only in [`new()`][Self::new()], for every size at once, so
/// [`push()`][Self::push()] and [`set_resolution()`][Self::set_resolution()] are safe on the
/// audio thread.
pub struct SpectrumAnalyzer {
    sample_rate: f32,
    plans: Vec<Plan>,
    /// Index into `plans`.
    resolution: usize,
    /// The last samples, enough for the largest FFT, as a circular buffer; `ring_pos` is the
    /// oldest.
    ring: Vec<f32>,
    ring_pos: usize,
    /// Power per bin of the latest frame, sized for the largest FFT.
    raw: Vec<f32>,
    /// `raw` averaged over time.
    averaged: Vec<f32>,
    hop: usize,
    since_analysis: usize,
}

impl SpectrumAnalyzer {
    pub fn new(sample_rate: f32) -> Self {
        let base = fft_size_for(sample_rate);
        let mut planner = RealFftPlanner::<f32>::new();
        let plans: Vec<Plan> = RESOLUTION_FACTORS
            .iter()
            .map(|factor| Plan::new(&mut planner, base * factor))
            .collect();
        let largest = plans.iter().map(Plan::size).max().unwrap_or(base);
        let max_bins = largest / 2 + 1;
        Self {
            sample_rate,
            plans,
            resolution: 0,
            ring: vec![0.0; largest],
            ring_pos: 0,
            raw: vec![POWER_FLOOR; max_bins],
            averaged: vec![POWER_FLOOR; max_bins],
            hop: (sample_rate / ANALYSES_PER_SECOND).round().max(1.0) as usize,
            since_analysis: 0,
        }
    }

    pub fn reset(&mut self) {
        self.ring.fill(0.0);
        self.ring_pos = 0;
        self.since_analysis = 0;
        self.raw.fill(POWER_FLOOR);
        self.averaged.fill(POWER_FLOOR);
    }

    /// Picks the FFT size: 0 for the normal size, then twice and four times as large. Bins
    /// change meaning, so the average starts over.
    pub fn set_resolution(&mut self, resolution: usize) {
        let resolution = resolution.min(self.plans.len() - 1);
        if resolution != self.resolution {
            self.resolution = resolution;
            self.raw.fill(POWER_FLOOR);
            self.averaged.fill(POWER_FLOOR);
        }
    }

    pub fn fft_size(&self) -> usize {
        self.plans[self.resolution].size()
    }

    /// The width of one bin in Hz.
    pub fn bin_hz(&self) -> f32 {
        self.sample_rate / self.fft_size() as f32
    }

    pub fn bins(&self) -> usize {
        self.fft_size() / 2 + 1
    }

    /// The most bins any resolution has, for sizing buffers ahead of time.
    pub fn max_bins(&self) -> usize {
        self.raw.len()
    }

    /// Power per bin of the latest frame, where 1.0 is a full-scale sine.
    pub fn raw(&self) -> &[f32] {
        &self.raw[..self.bins()]
    }

    /// The latest frames averaged with a time constant of `averaging` seconds.
    pub fn averaged(&self) -> &[f32] {
        &self.averaged[..self.bins()]
    }

    /// Adds one sample. Returns true when this sample triggered a new measurement, averaged
    /// over `averaging` seconds.
    pub fn push(&mut self, sample: f32, averaging: f32) -> bool {
        self.ring[self.ring_pos] = sample;
        self.ring_pos = (self.ring_pos + 1) % self.ring.len();
        self.since_analysis += 1;
        if self.since_analysis < self.hop {
            return false;
        }
        self.since_analysis = 0;
        self.analyse(averaging);
        true
    }

    fn analyse(&mut self, averaging: f32) {
        let bins = self.bins();
        let plan = &mut self.plans[self.resolution];
        let size = plan.size();
        // The newest `size` samples, oldest first.
        let start = (self.ring_pos + self.ring.len() - size) % self.ring.len();
        let (head, tail) = if start + size <= self.ring.len() {
            (&self.ring[start..start + size], &self.ring[..0])
        } else {
            (&self.ring[start..], &self.ring[..self.ring_pos])
        };
        let frame = head.iter().chain(tail);
        for ((x, s), w) in plan.input.iter_mut().zip(frame).zip(&plan.window) {
            *x = s * w;
        }
        // Only fails when the buffers have the wrong length, which `new()` rules out.
        let _ = plan
            .fft
            .process_with_scratch(&mut plan.input, &mut plan.output, &mut plan.scratch);

        let keep = if averaging > 0.0 {
            (-(self.hop as f32) / (self.sample_rate * averaging)).exp()
        } else {
            0.0
        };
        let norm = plan.norm * plan.norm;
        for ((raw, avg), c) in self.raw[..bins]
            .iter_mut()
            .zip(&mut self.averaged[..bins])
            .zip(&plan.output)
        {
            let power = (c.norm_sqr() * norm).max(POWER_FLOOR);
            *raw = power;
            *avg = keep * *avg + (1.0 - keep) * power;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    fn feed(analyzer: &mut SpectrumAnalyzer, freq: f32, amplitude: f32, seconds: f32, averaging: f32) {
        for i in 0..(seconds * SR) as usize {
            let t = i as f32 / SR;
            analyzer.push(amplitude * (TAU * freq * t).sin(), averaging);
        }
    }

    fn peak(analyzer: &SpectrumAnalyzer, spectrum: &[f32]) -> (f32, f32) {
        let (bin, power) = spectrum
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .unwrap();
        (bin as f32 * analyzer.bin_hz(), 10.0 * power.log10())
    }

    #[test]
    fn picks_a_size_for_each_sample_rate() {
        assert_eq!(fft_size_for(44_100.0), 8192);
        assert_eq!(fft_size_for(48_000.0), 8192);
        assert_eq!(fft_size_for(96_000.0), 16384);
    }

    #[test]
    fn a_full_scale_sine_reads_zero_db_at_its_frequency() {
        // Exactly on a bin, so no scalloping loss.
        let mut analyzer = SpectrumAnalyzer::new(SR);
        let freq = 171.0 * analyzer.bin_hz();
        feed(&mut analyzer, freq, 1.0, 0.5, 0.0);
        let (at, db) = peak(&analyzer, analyzer.raw());
        assert!((at - freq).abs() < 0.1, "peak at {at}");
        assert!(db.abs() < 0.1, "read {db} dB");
    }

    #[test]
    fn a_quieter_sine_reads_its_level() {
        let mut analyzer = SpectrumAnalyzer::new(SR);
        let freq = 400.0 * analyzer.bin_hz();
        feed(&mut analyzer, freq, 0.1, 0.5, 0.0);
        let (_, db) = peak(&analyzer, analyzer.raw());
        assert!((db + 20.0).abs() < 0.1, "read {db} dB");
    }

    #[test]
    fn averaging_rises_slower_than_the_raw_spectrum() {
        let mut analyzer = SpectrumAnalyzer::new(SR);
        let freq = 100.0 * analyzer.bin_hz();
        feed(&mut analyzer, freq, 1.0, 0.2, 1.0);
        let (_, raw) = peak(&analyzer, analyzer.raw());
        let (_, averaged) = peak(&analyzer, analyzer.averaged());
        assert!(raw > -0.5);
        assert!(averaged < raw - 3.0, "averaged {averaged}, raw {raw}");

        // Given time, it settles on the same level.
        feed(&mut analyzer, freq, 1.0, 6.0, 1.0);
        let (_, averaged) = peak(&analyzer, analyzer.averaged());
        assert!(averaged > -0.5, "averaged {averaged}");
    }

    #[test]
    fn higher_resolutions_narrow_the_bins_and_keep_the_level() {
        let mut analyzer = SpectrumAnalyzer::new(SR);
        let normal = analyzer.bin_hz();
        for (resolution, factor) in RESOLUTION_FACTORS.iter().enumerate() {
            analyzer.set_resolution(resolution);
            assert!((analyzer.bin_hz() * *factor as f32 - normal).abs() < 1e-3);
            assert_eq!(analyzer.raw().len(), analyzer.fft_size() / 2 + 1);
            // On a bin of the normal size, so on a bin of every size.
            let freq = 171.0 * normal;
            feed(&mut analyzer, freq, 0.5, 1.0, 0.0);
            let (at, db) = peak(&analyzer, analyzer.raw());
            assert!((at - freq).abs() < 0.1, "peak at {at} at resolution {resolution}");
            assert!((db + 6.02).abs() < 0.1, "read {db} dB at resolution {resolution}");
        }
    }

    #[test]
    fn silence_reads_the_floor() {
        let mut analyzer = SpectrumAnalyzer::new(SR);
        feed(&mut analyzer, 1000.0, 0.0, 0.3, 0.0);
        assert!(analyzer.raw().iter().all(|&p| p == POWER_FLOOR));
    }
}
