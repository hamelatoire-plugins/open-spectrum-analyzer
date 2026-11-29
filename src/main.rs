use nih_plug::prelude::*;
use spectrum_analyzer::SpectrumPlugin;

fn main() {
    nih_export_standalone::<SpectrumPlugin>();
}
