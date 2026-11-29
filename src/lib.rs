use nice_plug::prelude::*;
use nice_plug_egui::EguiEditorState;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub mod display;
mod editor;
pub mod spectrum;

use spectrum::SpectrumAnalyzer;

/// How long the stereo correlation is measured over, in seconds.
const CORRELATION_SECONDS: f32 = 0.3;

/// The latest spectrum, copied out of the audio thread for the editor.
#[derive(Default)]
pub struct SpectrumFrame {
    /// Power per bin of the latest frame, where 1.0 is a full-scale sine. Sized for the largest
    /// FFT, so changing the resolution never allocates; only `..bins` is in use.
    pub raw: Vec<f32>,
    /// `raw` averaged over the averaging time.
    pub averaged: Vec<f32>,
    pub bins: usize,
    pub bin_hz: f32,
    /// Counts up with each new frame, so the editor knows when one arrives.
    pub generation: u64,
}

/// What the audio thread hands to the editor.
pub struct Shared {
    /// The audio thread only ever `try_lock`s this and skips a frame if the editor holds it.
    pub spectrum: Mutex<SpectrumFrame>,
    /// The highest sample per channel since the editor last took it, as a gain.
    pub peak: [AtomicF32; 2],
    /// Stereo correlation, from 1 for mono to -1 for out of phase.
    pub correlation: AtomicF32,
    pub generation: AtomicU64,
}

#[derive(Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    #[id = "mid"]
    #[name = "Mid (L+R)"]
    Mid,
    #[id = "left"]
    #[name = "Left"]
    Left,
    #[id = "right"]
    #[name = "Right"]
    Right,
    #[id = "side"]
    #[name = "Side (L-R)"]
    Side,
}

#[derive(Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    #[id = "spectrum"]
    #[name = "Analyzer"]
    Spectrum,
    #[id = "sonogram"]
    #[name = "Sonogram"]
    Sonogram,
}

#[derive(Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    #[id = "normal"]
    #[name = "Normal"]
    Normal,
    #[id = "high"]
    #[name = "High"]
    High,
    #[id = "max"]
    #[name = "Max"]
    Max,
}

pub struct SpectrumPlugin {
    params: Arc<AnalyzerParams>,
    shared: Arc<Shared>,
    editor_state: Arc<EguiEditorState>,

    /// Created in `activate()`, once the sample rate is known.
    analyzer: Option<SpectrumAnalyzer>,
    /// Running means of L², R² and L·R for the correlation.
    stereo: [f32; 3],
    stereo_keep: f32,
    peak: [f32; 2],
}

#[derive(Params)]
pub struct AnalyzerParams {
    /// The averaging time constant in milliseconds.
    #[id = "averaging"]
    pub averaging: FloatParam,

    /// The smoothing width in octaves.
    #[id = "smoothing"]
    pub smoothing: FloatParam,

    /// Tilt in dB per octave around 1 kHz. 4.5 makes pink noise look flat.
    #[id = "slope"]
    pub slope: FloatParam,

    /// The bottom of the level scale in dB.
    #[id = "range"]
    pub range: FloatParam,

    #[id = "channel"]
    pub channel: EnumParam<Channel>,

    #[id = "view"]
    pub view: EnumParam<View>,

    /// The FFT size: larger ones resolve low notes better but blur fast changes and cost CPU.
    #[id = "resolution"]
    pub resolution: EnumParam<Resolution>,

    /// Added to every level on the display, in dB.
    #[id = "gain"]
    pub gain: FloatParam,

    /// How many seconds of history the sonogram shows across its width.
    #[id = "sono_span"]
    pub sonogram_span: FloatParam,

    /// The sonogram's frequency scale, from linear (0) through log (0.5) to stretched lows, and
    /// a piano keyboard at 1.
    #[id = "sono_scale"]
    pub sonogram_scale: FloatParam,

    /// Tilts the sonogram by 3 dB per octave so pink noise, rather than white, looks even.
    #[id = "natural"]
    pub natural: BoolParam,

    #[id = "fill"]
    pub fill: BoolParam,

    /// Draws the highest level reached at each frequency.
    #[id = "hold"]
    pub hold: BoolParam,
}

fn format_octaves(octaves: f32) -> String {
    if octaves < 0.005 {
        "Off".to_owned()
    } else {
        format!("1/{:.0} oct", 1.0 / octaves)
    }
}

fn format_scale(scale: f32) -> String {
    if scale >= display::PIANO_SCALE {
        "Piano".to_owned()
    } else if (scale - 0.5).abs() < 0.01 {
        "Log".to_owned()
    } else if scale < 0.5 {
        format!("Highs {:.0}%", (0.5 - scale) * 200.0)
    } else {
        format!("Lows {:.0}%", (scale - 0.5) * 200.0)
    }
}

impl Default for AnalyzerParams {
    fn default() -> Self {
        Self {
            averaging: FloatParam::new(
                "Averaging",
                400.0,
                FloatRange::Skewed {
                    min: 0.0,
                    max: 5000.0,
                    factor: FloatRange::skew_factor(-2.0),
                },
            )
            .with_step_size(1.0)
            .with_unit(" ms"),
            smoothing: FloatParam::new(
                "Smoothing",
                1.0 / 12.0,
                FloatRange::Skewed {
                    min: 0.0,
                    max: 1.0,
                    factor: FloatRange::skew_factor(-2.0),
                },
            )
            .with_value_to_string(Arc::new(format_octaves)),
            slope: FloatParam::new("Slope", 0.0, FloatRange::Linear { min: -6.0, max: 6.0 })
                .with_step_size(0.5)
                .with_unit(" dB/oct"),
            range: FloatParam::new(
                "Range",
                -90.0,
                FloatRange::Linear {
                    min: -140.0,
                    max: -30.0,
                },
            )
            .with_step_size(1.0)
            .with_unit(" dB"),
            channel: EnumParam::new("Channel", Channel::Mid),
            view: EnumParam::new("View", View::Spectrum),
            resolution: EnumParam::new("Resolution", Resolution::Normal),
            gain: FloatParam::new("Display Gain", 0.0, FloatRange::Linear { min: -24.0, max: 24.0 })
                .with_step_size(0.5)
                .with_unit(" dB"),
            sonogram_span: FloatParam::new(
                "Sonogram Time",
                10.0,
                FloatRange::Skewed {
                    min: 2.0,
                    max: 60.0,
                    factor: FloatRange::skew_factor(-1.5),
                },
            )
            .with_step_size(0.1)
            .with_unit(" s"),
            sonogram_scale: FloatParam::new("Sonogram Scale", 0.5, FloatRange::Linear { min: 0.0, max: 1.0 })
                .with_step_size(0.01)
                .with_value_to_string(Arc::new(format_scale)),
            natural: BoolParam::new("Natural Weighting", true),
            fill: BoolParam::new("Fill", true),
            hold: BoolParam::new("Peak Hold", false),
        }
    }
}

impl Default for SpectrumPlugin {
    fn default() -> Self {
        Self {
            params: Arc::new(AnalyzerParams::default()),
            shared: Arc::new(Shared {
                spectrum: Mutex::new(SpectrumFrame::default()),
                peak: [AtomicF32::new(0.0), AtomicF32::new(0.0)],
                correlation: AtomicF32::new(1.0),
                generation: AtomicU64::new(0),
            }),
            editor_state: editor::default_state(),
            analyzer: None,
            stereo: [0.0; 3],
            stereo_keep: 0.0,
            peak: [0.0; 2],
        }
    }
}

impl SpectrumPlugin {
    fn publish(&mut self) {
        let Some(analyzer) = self.analyzer.as_ref() else {
            return;
        };
        for (shared, local) in self.shared.peak.iter().zip(&mut self.peak) {
            if *local > shared.load(Ordering::Relaxed) {
                shared.store(*local, Ordering::Relaxed);
            }
            *local = 0.0;
        }
        let [ll, rr, lr] = self.stereo;
        let correlation = if ll * rr > 1e-12 {
            (lr / (ll * rr).sqrt()).clamp(-1.0, 1.0)
        } else {
            1.0
        };
        self.shared.correlation.store(correlation, Ordering::Relaxed);

        // Never wait for the editor here: it's fine to skip a frame.
        if let Ok(mut frame) = self.shared.spectrum.try_lock() {
            let bins = analyzer.bins();
            if frame.raw.len() >= bins {
                frame.raw[..bins].copy_from_slice(analyzer.raw());
                frame.averaged[..bins].copy_from_slice(analyzer.averaged());
                frame.bins = bins;
                frame.bin_hz = analyzer.bin_hz();
                frame.generation = self.shared.generation.fetch_add(1, Ordering::Relaxed) + 1;
            }
        }
    }
}

impl Plugin for SpectrumPlugin {
    const NAME: &'static str = "Open Spectrum Analyzer";
    const VENDOR: &'static str = "hamelatoire";
    const URL: &'static str = "";
    const EMAIL: &'static str = "";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[
        AudioIOLayout {
            main_input_channels: NonZeroU32::new(2),
            main_output_channels: NonZeroU32::new(2),
            ..AudioIOLayout::const_default()
        },
        AudioIOLayout {
            main_input_channels: NonZeroU32::new(1),
            main_output_channels: NonZeroU32::new(1),
            ..AudioIOLayout::const_default()
        },
    ];

    type Editor = editor::Editor;
    type SysExMessage = ();
    type BackgroundTask = ();

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn editor(&mut self, _async_executor: AsyncExecutor<Self>) -> Option<Self::Editor> {
        editor::create(self.editor_state.clone(), self.params.clone(), self.shared.clone())
    }

    fn activate(
        &mut self,
        _audio_io_layout: &AudioIOLayout,
        buffer_config: &BufferConfig,
        _context: &mut impl ActivateContext<Self>,
    ) -> bool {
        let sample_rate = buffer_config.sample_rate;
        let mut analyzer = SpectrumAnalyzer::new(sample_rate);
        analyzer.set_resolution(self.params.resolution.value().to_index());
        {
            let mut frame = self.shared.spectrum.lock().unwrap_or_else(|e| e.into_inner());
            frame.raw = vec![spectrum::POWER_FLOOR; analyzer.max_bins()];
            frame.averaged = frame.raw.clone();
            frame.bins = analyzer.bins();
            frame.bin_hz = analyzer.bin_hz();
        }
        self.analyzer = Some(analyzer);
        self.stereo_keep = (-1.0 / (sample_rate * CORRELATION_SECONDS)).exp();
        true
    }

    fn reset(&mut self) {
        if let Some(analyzer) = self.analyzer.as_mut() {
            analyzer.reset();
        }
        self.stereo = [0.0; 3];
        self.peak = [0.0; 2];
    }

    fn process(
        &mut self,
        buffer: &mut Buffer,
        _aux: &mut AuxiliaryBuffers,
        _context: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        // Measuring only matters while someone can see the result.
        if !self.editor_state.is_open() {
            return ProcessStatus::Normal;
        }
        let channel = self.params.channel.value();
        let averaging = self.params.averaging.value() / 1000.0;
        let keep = self.stereo_keep;
        let resolution = self.params.resolution.value().to_index();
        if let Some(analyzer) = self.analyzer.as_mut() {
            analyzer.set_resolution(resolution);
        }

        for samples in buffer.iter_samples() {
            let mut it = samples.into_iter();
            let left = it.next().map_or(0.0, |s| *s);
            let right = it.next().map_or(left, |s| *s);

            self.peak[0] = self.peak[0].max(left.abs());
            self.peak[1] = self.peak[1].max(right.abs());
            let [ll, rr, lr] = &mut self.stereo;
            *ll = keep * *ll + (1.0 - keep) * left * left;
            *rr = keep * *rr + (1.0 - keep) * right * right;
            *lr = keep * *lr + (1.0 - keep) * left * right;

            let sample = match channel {
                Channel::Mid => 0.5 * (left + right),
                Channel::Left => left,
                Channel::Right => right,
                Channel::Side => 0.5 * (left - right),
            };
            let measured = self
                .analyzer
                .as_mut()
                .is_some_and(|analyzer| analyzer.push(sample, averaging));
            if measured {
                self.publish();
            }
        }

        ProcessStatus::Normal
    }
}

impl ClapPlugin for SpectrumPlugin {
    const CLAP_ID: &'static str = "com.hamelatoire.spectrum-analyzer";
    const CLAP_DESCRIPTION: Option<&'static str> = Some("A real-time spectrum analyzer");
    const CLAP_MANUAL_URL: Option<&'static str> = None;
    const CLAP_SUPPORT_URL: Option<&'static str> = None;
    const CLAP_FEATURES: &'static [ClapFeature] = &[
        ClapFeature::AudioEffect,
        ClapFeature::Analyzer,
        ClapFeature::Mono,
        ClapFeature::Stereo,
    ];
}

impl Vst3Plugin for SpectrumPlugin {
    const VST3_CLASS_ID: [u8; 16] = *b"HamelatoireSpctr";
    const VST3_SUBCATEGORIES: &'static [Vst3SubCategory] =
        &[Vst3SubCategory::Fx, Vst3SubCategory::Analyzer];
}

nice_export_clap!(SpectrumPlugin);
nice_export_vst3!(SpectrumPlugin);
