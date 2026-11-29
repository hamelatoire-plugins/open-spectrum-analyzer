//! Turns a stream of samples into a power spectrum, on the audio thread.

use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};
use std::f32::consts::TAU;
use std::sync::Arc;

/// How often a new spectrum is measured.
const ANALYSES_PER_SECOND: f32 = 60.0;
/// Power below this counts as silence, so `log10` never sees zero.
pub const POWER_FLOOR: f32 = 1e-15;

/// The FFT size for a sample rate: about 170 ms of audio, so 8192 at 44.1 and 48 kHz. That
/// resolves about 6 Hz per bin, enough to separate the low notes of a bass.
pub fn fft_size_for(sample_rate: f32) -> usize {
    ((sample_rate * 0.17) as usize).next_power_of_two().clamp(1024, 65536)
}

/// Keeps the most recent frame of input and measures its spectrum at a fixed rate. Allocates
/// only in [`new()`][Self::new()], so [`push()`][Self::push()] is safe on the audio thread.
pub struct SpectrumAnalyzer {
    sample_rate: f32,
    fft: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
    /// Scales an FFT magnitude so a full-scale sine reads 1.0.
    norm: f32,
    /// The last `size` samples as a circular buffer; `ring_pos` is the oldest.
    ring: Vec<f32>,
    ring_pos: usize,
    input: Vec<f32>,
    output: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    /// Power per bin of the latest frame.
    raw: Vec<f32>,
    /// `raw` averaged over time.
    averaged: Vec<f32>,
    hop: usize,
    since_analysis: usize,
}

impl SpectrumAnalyzer {
    pub fn new(sample_rate: f32) -> Self {
        let size = fft_size_for(sample_rate);
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(size);
        // Hann.
        let window: Vec<f32> = (0..size)
            .map(|i| 0.5 - 0.5 * (TAU * i as f32 / size as f32).cos())
            .collect();
        let norm = 2.0 / window.iter().sum::<f32>();
        let bins = size / 2 + 1;
        Self {
            sample_rate,
            input: fft.make_input_vec(),
            output: fft.make_output_vec(),
            scratch: fft.make_scratch_vec(),
            fft,
            window,
            norm,
            ring: vec![0.0; size],
            ring_pos: 0,
            raw: vec![POWER_FLOOR; bins],
            averaged: vec![POWER_FLOOR; bins],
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

    /// The width of one bin in Hz.
    pub fn bin_hz(&self) -> f32 {
        self.sample_rate / self.ring.len() as f32
    }

    pub fn bins(&self) -> usize {
        self.raw.len()
    }

    /// Power per bin of the latest frame, where 1.0 is a full-scale sine.
    pub fn raw(&self) -> &[f32] {
        &self.raw
    }

    /// The latest frames averaged with a time constant of `averaging` seconds.
    pub fn averaged(&self) -> &[f32] {
        &self.averaged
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
        let (newer, older) = self.ring.split_at(self.ring_pos);
        let frame = older.iter().chain(newer);
        for ((x, s), w) in self.input.iter_mut().zip(frame).zip(&self.window) {
            *x = s * w;
        }
        // Only fails when the buffers have the wrong length, which `new()` rules out.
        let _ = self
            .fft
            .process_with_scratch(&mut self.input, &mut self.output, &mut self.scratch);

        let keep = if averaging > 0.0 {
            (-(self.hop as f32) / (self.sample_rate * averaging)).exp()
        } else {
            0.0
        };
        for ((raw, avg), c) in self.raw.iter_mut().zip(&mut self.averaged).zip(&self.output) {
            let power = (c.norm_sqr() * self.norm * self.norm).max(POWER_FLOOR);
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
    fn silence_reads_the_floor() {
        let mut analyzer = SpectrumAnalyzer::new(SR);
        feed(&mut analyzer, 1000.0, 0.0, 0.3, 0.0);
        assert!(analyzer.raw().iter().all(|&p| p == POWER_FLOOR));
    }
}
