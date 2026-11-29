use crate::display::{self, FreqAxis, Smoother};
use crate::spectrum::ANALYSES_PER_SECOND;
use crate::{AnalyzerParams, Channel, Resolution, Shared, View};
use nice_plug::{context::gui::GuiContext, editor::dpi::LogicalSize, prelude::*};
use egui::{
    self, Align2, Color32, ColorImage, FontId, Mesh, PointerButton, Pos2, Rect, RichText, Sense,
    Shape, Stroke,
    TextureHandle, TextureOptions, Vec2,
};
use nice_plug_egui::{
    create_egui_editor, resizable_window::ResizableWindow, EguiEditor, EguiEditorState,
    EguiNiceSettings, NiceEguiApp, RepaintNotifier,
};
use std::sync::atomic::Ordering;
use std::sync::Arc;

const BACKGROUND: Color32 = Color32::from_rgb(18, 22, 28);
const PANEL: Color32 = Color32::from_rgb(27, 34, 43);
const GRAPH: Color32 = Color32::from_rgb(13, 17, 23);
const GRID: Color32 = Color32::from_rgb(38, 46, 57);
const LABEL: Color32 = Color32::from_rgb(130, 142, 158);
const ACCENT: Color32 = Color32::from_rgb(72, 176, 235);
const HOLD: Color32 = Color32::from_rgb(255, 196, 70);
const CLIP: Color32 = Color32::from_rgb(255, 90, 80);
const METER: Color32 = Color32::from_rgb(90, 200, 120);

/// How fast the level meters fall, in dB per second.
const METER_FALL_DB: f32 = 24.0;
/// The bottom of the level meters.
const METER_FLOOR_DB: f32 = -80.0;
/// The sonogram's history: columns of time, rows of frequency.
const SONOGRAM_COLUMNS: usize = 600;
const SONOGRAM_ROWS: usize = 400;
/// Room left of the sonogram for the frequency labels or the keyboard.
const SONOGRAM_MARGIN: f32 = 46.0;
/// Natural weighting's tilt, which makes pink noise look even.
const NATURAL_DB_PER_OCTAVE: f32 = 3.0;
/// Levels in the sonogram history before anything arrives.
const SILENT_DB: f32 = -200.0;
const METERS_WIDTH: f32 = 190.0;

/// What the display remembers between frames.
struct State {
    smoother: Smoother,
    /// Spectra copied out of the audio thread.
    averaged: Vec<f32>,
    raw: Vec<f32>,
    bin_hz: f32,
    generation: u64,
    /// How many analyses the latest copy covers, as the editor can miss some.
    frames_elapsed: u32,
    paused: bool,

    /// One frequency per pixel column of the graph, and the levels there.
    freqs: Vec<f32>,
    curve: Vec<f32>,
    hold: Vec<f32>,

    meters_db: [f32; 2],
    max_db: f32,
    width: f32,

    sonogram: Sonogram,
    texture: Option<TextureHandle>,
}

/// The sonogram's history and its picture.
struct Sonogram {
    axis: FreqAxis,
    /// Band edges in Hz, from the top row's upper edge down.
    edges: Vec<f32>,
    /// Each row's centre frequency.
    centers: Vec<f32>,
    /// The levels of the analyses not yet written to a column, as the louder of each.
    pending: Vec<f32>,
    band: Vec<f32>,
    /// Columns owed to the picture, as a fraction.
    owed: f32,
    /// Unweighted level in dB per row and column, row-major, newest column on the right.
    levels: Vec<f32>,
    image: ColorImage,
    /// Range, gain and natural weighting the picture was coloured with.
    look: (f32, f32, bool),
    dirty: bool,
}

impl Sonogram {
    fn new(axis: FreqAxis) -> Self {
        let edges: Vec<f32> = (0..=SONOGRAM_ROWS)
            .map(|row| axis.freq_at(1.0 - row as f32 / SONOGRAM_ROWS as f32))
            .collect();
        let centers = (0..SONOGRAM_ROWS)
            .map(|row| axis.freq_at(1.0 - (row as f32 + 0.5) / SONOGRAM_ROWS as f32))
            .collect();
        Self {
            axis,
            edges,
            centers,
            pending: vec![SILENT_DB; SONOGRAM_ROWS],
            band: Vec::with_capacity(SONOGRAM_ROWS),
            owed: 0.0,
            levels: vec![SILENT_DB; SONOGRAM_ROWS * SONOGRAM_COLUMNS],
            image: ColorImage::filled([SONOGRAM_COLUMNS, SONOGRAM_ROWS], Color32::BLACK),
            look: (f32::NAN, 0.0, false),
            dirty: true,
        }
    }

    fn clear(&mut self) {
        *self = Self::new(self.axis);
    }

    /// What weighting adds to the level of `row`, in dB.
    fn weight(&self, row: usize, gain: f32, natural: bool) -> f32 {
        let tilt = if natural {
            NATURAL_DB_PER_OCTAVE * (self.centers[row] / 1000.0).log2()
        } else {
            0.0
        };
        gain + tilt
    }

    fn color(&self, row: usize, db: f32) -> Color32 {
        let (floor, gain, natural) = self.look;
        heat(1.0 - ((db + self.weight(row, gain, natural)) / floor).clamp(0.0, 1.0))
    }

    /// Takes in a new analysis that stands for `frames` analyses, and scrolls by however many
    /// columns showing `span` seconds across the width asks for. Between columns, each row
    /// keeps the loudest analysis, so short sounds don't vanish when it scrolls slowly.
    fn push(&mut self, smoother: &mut Smoother, power: &[f32], bin_hz: f32, frames: u32, span: f32) {
        smoother.bands(power, bin_hz, &self.edges, &mut self.band);
        for (pending, &db) in self.pending.iter_mut().zip(&self.band) {
            *pending = pending.max(db);
        }
        self.owed += frames as f32 * SONOGRAM_COLUMNS as f32 / (span * ANALYSES_PER_SECOND);
        let n = (self.owed.floor() as usize).min(SONOGRAM_COLUMNS);
        if n == 0 {
            return;
        }
        self.owed -= n as f32;
        let w = SONOGRAM_COLUMNS;
        for row in 0..SONOGRAM_ROWS {
            let line = row * w..(row + 1) * w;
            self.levels[line.clone()].copy_within(n.., 0);
            self.image.pixels[line.clone()].copy_within(n.., 0);
            let db = self.pending[row];
            let color = self.color(row, db);
            self.levels[line.end - n..line.end].fill(db);
            self.image.pixels[line.end - n..line.end].fill(color);
        }
        self.pending.fill(SILENT_DB);
        self.dirty = true;
    }

    /// Recolours the whole picture when the range, gain or weighting changes.
    fn set_look(&mut self, look: (f32, f32, bool)) {
        if look == self.look {
            return;
        }
        self.look = look;
        for row in 0..SONOGRAM_ROWS {
            for col in 0..SONOGRAM_COLUMNS {
                let i = row * SONOGRAM_COLUMNS + col;
                self.image.pixels[i] = self.color(row, self.levels[i]);
            }
        }
        self.dirty = true;
    }
}

impl Default for State {
    fn default() -> Self {
        Self {
            smoother: Smoother::default(),
            averaged: Vec::new(),
            raw: Vec::new(),
            bin_hz: 0.0,
            generation: 0,
            frames_elapsed: 0,
            paused: false,
            freqs: Vec::new(),
            curve: Vec::new(),
            hold: Vec::new(),
            meters_db: [METER_FLOOR_DB; 2],
            max_db: f32::NEG_INFINITY,
            width: 0.0,
            sonogram: Sonogram::new(FreqAxis::new(0.5)),
            texture: None,
        }
    }
}

impl State {
    /// Copies the latest spectrum from the audio thread. Returns true if it's a new one.
    fn take_frame(&mut self, shared: &Shared) -> bool {
        if self.paused {
            return false;
        }
        let Ok(frame) = shared.spectrum.lock() else {
            return false;
        };
        if frame.generation == self.generation || frame.bins == 0 {
            return false;
        }
        self.frames_elapsed = frame.generation.saturating_sub(self.generation).clamp(1, 30) as u32;
        self.generation = frame.generation;
        self.averaged.clear();
        self.averaged.extend_from_slice(&frame.averaged[..frame.bins]);
        self.raw.clear();
        self.raw.extend_from_slice(&frame.raw[..frame.bins]);
        self.bin_hz = frame.bin_hz;
        true
    }

    fn clear(&mut self) {
        self.hold.clear();
        self.max_db = f32::NEG_INFINITY;
        self.sonogram.clear();
    }
}

/// The window's size when it first opens.
const WINDOW_SIZE: LogicalSize<f32> = LogicalSize::new(980.0, 460.0);
const MIN_SIZE: LogicalSize<f32> = LogicalSize::new(720.0, 380.0);

pub type Editor = EguiEditor<AnalyzerEditor>;

pub fn default_state() -> Arc<EguiEditorState> {
    EguiEditorState::from_size(WINDOW_SIZE, 1.0)
}

pub fn create(
    editor_state: Arc<EguiEditorState>,
    params: Arc<AnalyzerParams>,
    shared: Arc<Shared>,
) -> Option<Editor> {
    create_egui_editor(
        editor_state,
        RepaintNotifier::new(),
        EguiNiceSettings::new()
            .with_resize_hint(ResizeHint::resizable().with_min_logical_size(MIN_SIZE)),
        AnalyzerEditor {
            params,
            shared,
            gui: None,
            state: State::default(),
        },
    )
}

pub struct AnalyzerEditor {
    params: Arc<AnalyzerParams>,
    shared: Arc<Shared>,
    /// Only set while the window is open.
    gui: Option<GuiContext>,
    state: State,
}

impl NiceEguiApp for AnalyzerEditor {
    fn build(
        &mut self,
        ctx: egui::Context,
        gui: GuiContext,
        _frame: &mut nice_plug_egui::Frame,
    ) -> Result<(), nice_plug_egui::baseview::HandlerError> {
        let mut style = (*ctx.global_style()).clone();
        style.visuals = egui::Visuals::dark();
        style.visuals.panel_fill = BACKGROUND;
        style.visuals.selection.bg_fill = ACCENT.gamma_multiply(0.6);
        ctx.set_global_style(style);
        self.gui = Some(gui);
        Ok(())
    }

    fn editor_closed(&mut self) {
        self.gui = None;
        // The texture belongs to the closed window's egui context.
        self.state.texture = None;
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut nice_plug_egui::Frame) {
        let Some(gui) = self.gui.as_ref() else {
            return;
        };
        let setter = &gui.param_setter();
        let (params, shared, state) = (&*self.params, &*self.shared, &mut self.state);

        // The display moves all the time, so draw every frame.
        ui.ctx().request_repaint();
        let dt = ui.input(|i| i.stable_dt).min(0.1);
        let new_frame = state.take_frame(shared);
        update_meters(state, shared, dt);

        ResizableWindow::new("resize")
            .min_size(Vec2::new(MIN_SIZE.width, MIN_SIZE.height))
            .show(ui, |ui| {
                egui::Frame::default().inner_margin(10.0).show(ui, |ui| {
                    top_bar(ui, setter, params, state);
                    ui.add_space(6.0);
                    knobs(ui, setter, params, params.view.value());
                    ui.add_space(8.0);

                    let full = ui.available_rect_before_wrap();
                    let meters_rect =
                        Rect::from_min_max(Pos2::new(full.right() - METERS_WIDTH, full.top()), full.max);
                    let graph_rect = Rect::from_min_max(
                        full.min,
                        Pos2::new(meters_rect.left() - 10.0, full.bottom()),
                    );
                    let graph = ui.allocate_rect(graph_rect, Sense::click());
                    if graph.clicked_by(PointerButton::Middle) {
                        state.paused = !state.paused;
                    }

                    match params.view.value() {
                        View::Spectrum => spectrum(ui, graph_rect, params, state, new_frame),
                        View::Sonogram => sonogram(ui, graph_rect, params, state, new_frame),
                    }
                    meters(ui, meters_rect, state);
                });
            });
    }
}

fn update_meters(state: &mut State, shared: &Shared, dt: f32) {
    for (meter, peak) in state.meters_db.iter_mut().zip(&shared.peak) {
        let db = util::gain_to_db(peak.swap(0.0, Ordering::Relaxed)).max(METER_FLOOR_DB);
        *meter = db.max(*meter - METER_FALL_DB * dt);
        state.max_db = state.max_db.max(db);
    }
    let width = 1.0 - shared.correlation.load(Ordering::Relaxed);
    state.width += (width - state.width) * (1.0 - (-dt * 8.0).exp());
}

fn set<P: Param>(setter: &ParamSetter, param: &P, value: P::Plain) {
    setter.begin_set_parameter(param);
    setter.set_parameter(param, value);
    setter.end_set_parameter(param);
}

fn top_bar(ui: &mut egui::Ui, setter: &ParamSetter, params: &AnalyzerParams, state: &mut State) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("OPEN SPECTRUM ANALYZER")
                .size(17.0)
                .strong()
                .color(Color32::from_gray(225)),
        );
        ui.add_space(16.0);

        let view = params.view.value();
        for option in [View::Spectrum, View::Sonogram] {
            let name = View::variants()[option.to_index()];
            if ui.selectable_label(view == option, name).clicked() {
                set(setter, &params.view, option);
            }
        }
        ui.separator();
        if view == View::Spectrum {
            let fill = params.fill.value();
            if ui.selectable_label(fill, "Fill").clicked() {
                set(setter, &params.fill, !fill);
            }
            let hold = params.hold.value();
            if ui.selectable_label(hold, "Peak hold").clicked() {
                set(setter, &params.hold, !hold);
                state.hold.clear();
            }
        } else {
            let natural = params.natural.value();
            if ui
                .selectable_label(natural, "Natural")
                .on_hover_text(
                    "Tilts the colours by 3 dB per octave, so pink noise looks even and the highs \
                     don't outshine what you hear",
                )
                .clicked()
            {
                set(setter, &params.natural, !natural);
            }
        }
        ui.separator();
        if ui
            .selectable_label(state.paused, if state.paused { "▶ Resume" } else { "⏸ Pause" })
            .on_hover_text("Freezes the display. Middle-click the graph to do the same.")
            .clicked()
        {
            state.paused = !state.paused;
        }
        if ui.button("⟲ Reset").on_hover_text("Clears the peak hold and the sonogram").clicked() {
            state.clear();
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let channel = params.channel.value();
            egui::ComboBox::from_id_salt("channel")
                .selected_text(Channel::variants()[channel.to_index()])
                .width(110.0)
                .show_ui(ui, |ui| {
                    for (i, name) in Channel::variants().iter().enumerate() {
                        let option = Channel::from_index(i);
                        if ui.selectable_label(option == channel, *name).clicked() {
                            set(setter, &params.channel, option);
                        }
                    }
                });
            ui.label(RichText::new("Channel").color(LABEL));
            ui.add_space(8.0);
            let resolution = params.resolution.value();
            egui::ComboBox::from_id_salt("resolution")
                .selected_text(format!("Res: {}", Resolution::variants()[resolution.to_index()]))
                .width(96.0)
                .show_ui(ui, |ui| {
                    for (i, name) in Resolution::variants().iter().enumerate() {
                        let option = Resolution::from_index(i);
                        if ui.selectable_label(option == resolution, *name).clicked() {
                            set(setter, &params.resolution, option);
                        }
                    }
                })
                .response
                .on_hover_text(
                    "The FFT size. High and Max separate low notes better, but blur fast changes \
                     and use more CPU.",
                );
        });
    });
}

fn knobs(ui: &mut egui::Ui, setter: &ParamSetter, params: &AnalyzerParams, view: View) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 62.0), Sense::hover());
    ui.painter().rect_filled(rect, 6.0, PANEL);
    let knobs: &[(&FloatParam, &str)] = match view {
        View::Spectrum => &[
            (&params.averaging, "AVERAGING"),
            (&params.smoothing, "SMOOTHING"),
            (&params.slope, "SLOPE"),
            (&params.range, "RANGE"),
            (&params.gain, "GAIN"),
        ],
        View::Sonogram => &[
            (&params.sonogram_span, "TIME"),
            (&params.sonogram_scale, "SCALE"),
            (&params.range, "RANGE"),
            (&params.gain, "GAIN"),
        ],
    };
    let cell = rect.width() / knobs.len() as f32;
    for (i, &(param, label)) in knobs.iter().enumerate() {
        let area = Rect::from_min_size(
            Pos2::new(rect.left() + cell * i as f32 + 10.0, rect.top() + 7.0),
            Vec2::new(cell - 20.0, 48.0),
        );
        knob(ui, setter, param, label, area);
    }
}

/// A knob with its name and value beside it. Drag up and down to turn it (hold Shift for fine
/// steps), double-click to reset it.
fn knob(ui: &mut egui::Ui, setter: &ParamSetter, param: &FloatParam, label: &str, area: Rect) {
    let knob_rect = Rect::from_min_size(area.min, Vec2::splat(area.height()));
    let id = ui.scope_id().with(label);
    let response = ui.interact(knob_rect, id, Sense::click_and_drag());

    if response.double_clicked() {
        set(setter, param, param.default_plain_value());
    } else if response.drag_started() {
        setter.begin_set_parameter(param);
        let start = param.unmodulated_normalized_value();
        ui.data_mut(|d| d.insert_temp(id, start));
    } else if response.dragged() {
        // Accumulate the drag separately, since the parameter rounds to its step size.
        let fine = ui.input(|i| i.modifiers.shift);
        let delta = -response.drag_delta().y / if fine { 1000.0 } else { 200.0 };
        let normalized = ui.data_mut(|d| {
            let value = d.get_temp_mut_or(id, param.unmodulated_normalized_value());
            *value = (*value + delta).clamp(0.0, 1.0);
            *value
        });
        setter.set_parameter_normalized(param, normalized);
    }
    if response.drag_stopped() {
        setter.end_set_parameter(param);
    }

    let painter = ui.painter();
    let center = knob_rect.center();
    let radius = knob_rect.width() / 2.0 - 3.0;
    let (start, sweep) = (0.75 * std::f32::consts::PI, 1.5 * std::f32::consts::PI);
    let arc = |from: f32, to: f32| -> Vec<Pos2> {
        (0..=32)
            .map(|i| {
                let a = start + sweep * (from + (to - from) * i as f32 / 32.0);
                center + Vec2::angled(a) * radius
            })
            .collect()
    };
    let value = param.unmodulated_normalized_value();
    painter.add(Shape::line(arc(0.0, 1.0), Stroke::new(4.0_f32, GRID)));
    painter.add(Shape::line(arc(0.0, value), Stroke::new(4.0_f32, ACCENT)));
    let hovered = response.hovered() || response.dragged();
    painter.circle_filled(center, radius - 6.0, Color32::from_gray(if hovered { 70 } else { 55 }));
    let angle = start + sweep * value;
    painter.line_segment(
        [center + Vec2::angled(angle) * (radius - 16.0), center + Vec2::angled(angle) * (radius - 7.0)],
        Stroke::new(3.0_f32, Color32::WHITE),
    );

    let text_x = knob_rect.right() + 10.0;
    painter.text(
        Pos2::new(text_x, area.center().y - 2.0),
        Align2::LEFT_BOTTOM,
        label,
        FontId::proportional(15.0),
        Color32::from_gray(225),
    );
    painter.text(
        Pos2::new(text_x, area.center().y + 2.0),
        Align2::LEFT_TOP,
        param.to_string(),
        FontId::proportional(14.0),
        LABEL,
    );
}

fn x_of(rect: Rect, freq: f32) -> f32 {
    rect.left() + display::position_of(freq) * rect.width()
}

fn y_of(rect: Rect, db: f32, floor: f32) -> f32 {
    let t = (db / floor).clamp(0.0, 1.0);
    rect.top() + t * rect.height()
}

/// Gridlines at 1, 2, 3 … 9 times each power of ten, labelled at 1, 2 and 5.
fn frequency_grid(painter: &egui::Painter, plot: Rect, labels: Rect) {
    for decade in [10.0, 100.0, 1000.0, 10_000.0] {
        for m in 1..10 {
            let freq = decade * m as f32;
            if !(display::MIN_HZ..=display::MAX_HZ).contains(&freq) {
                continue;
            }
            let x = x_of(plot, freq);
            let major = m == 1;
            painter.line_segment(
                [Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())],
                Stroke::new(1.0_f32, if major { GRID.gamma_multiply(1.6) } else { GRID }),
            );
            if matches!(m, 1 | 2 | 5) {
                let text = if freq >= 1000.0 {
                    format!("{}k", freq / 1000.0)
                } else {
                    format!("{freq}")
                };
                painter.text(
                    Pos2::new(x, labels.bottom() - 2.0),
                    Align2::CENTER_BOTTOM,
                    text,
                    FontId::proportional(12.0),
                    LABEL,
                );
            }
        }
    }
}

/// The plot area inside `rect`, leaving room for the scales.
fn plot_area(rect: Rect) -> Rect {
    Rect::from_min_max(rect.min + Vec2::new(48.0, 8.0), rect.max - Vec2::new(8.0, 22.0))
}

fn spectrum(ui: &mut egui::Ui, rect: Rect, params: &AnalyzerParams, state: &mut State, new_frame: bool) {
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 6.0, PANEL);
    let plot = plot_area(rect);
    painter.rect_filled(plot, 0.0, GRAPH);
    let floor = params.range.value();

    let step = if floor < -100.0 { 20 } else { 10 };
    let mut db = 0;
    while db as f32 >= floor {
        let y = y_of(plot, db as f32, floor);
        painter.line_segment([Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)], Stroke::new(1.0_f32, GRID));
        painter.text(
            Pos2::new(plot.left() - 6.0, y),
            Align2::RIGHT_CENTER,
            format!("{db} dB"),
            FontId::proportional(12.0),
            LABEL,
        );
        db -= step;
    }
    frequency_grid(&painter, plot, rect);

    // One point per pixel column.
    let columns = plot.width().max(2.0) as usize;
    if state.freqs.len() != columns {
        state.freqs = (0..columns)
            .map(|i| display::freq_at(i as f32 / (columns - 1) as f32))
            .collect();
        state.hold.clear();
    }
    state.smoother.curve(
        &state.averaged,
        state.bin_hz,
        &state.freqs,
        params.smoothing.value(),
        params.slope.value(),
        &mut state.curve,
    );
    let gain = params.gain.value();
    for db in &mut state.curve {
        *db += gain;
    }
    if state.averaged.is_empty() {
        painter.text(
            plot.center(),
            Align2::CENTER_CENTER,
            "Waiting for audio",
            FontId::proportional(18.0),
            LABEL,
        );
        return;
    }

    let x_at = |i: usize| plot.left() + i as f32 / (columns - 1) as f32 * plot.width();
    let points: Vec<Pos2> = state
        .curve
        .iter()
        .enumerate()
        .map(|(i, &db)| Pos2::new(x_at(i), y_of(plot, db, floor)))
        .collect();

    if params.fill.value() {
        let mut mesh = Mesh::default();
        let top = ACCENT.gamma_multiply(0.55);
        let bottom = ACCENT.gamma_multiply(0.12);
        for p in &points {
            let t = (p.y - plot.top()) / plot.height();
            mesh.colored_vertex(*p, lerp_color(top, bottom, t));
            mesh.colored_vertex(Pos2::new(p.x, plot.bottom()), bottom);
        }
        for i in 0..points.len() as u32 - 1 {
            let (a, b) = (2 * i, 2 * i + 2);
            mesh.add_triangle(a, a + 1, b);
            mesh.add_triangle(b, a + 1, b + 1);
        }
        painter.add(Shape::mesh(mesh));
    }
    painter.add(Shape::line(points, Stroke::new(1.6_f32, ACCENT)));

    if params.hold.value() {
        if state.hold.len() != columns {
            state.hold = state.curve.clone();
        } else if new_frame {
            for (hold, &db) in state.hold.iter_mut().zip(&state.curve) {
                *hold = hold.max(db);
            }
        }
        let points: Vec<Pos2> = state
            .hold
            .iter()
            .enumerate()
            .map(|(i, &db)| Pos2::new(x_at(i), y_of(plot, db, floor)))
            .collect();
        painter.add(Shape::line(points, Stroke::new(1.2_f32, HOLD.gamma_multiply(0.8))));
    }

    if let Some(pointer) = ui.ctx().pointer_hover_pos().filter(|p| plot.contains(*p)) {
        let t = (pointer.x - plot.left()) / plot.width();
        let freq = display::freq_at(t);
        let i = ((t * (columns - 1) as f32).round() as usize).min(columns - 1);
        let level = state.curve[i];
        let crosshair = Stroke::new(1.0_f32, Color32::from_white_alpha(70));
        painter.line_segment([Pos2::new(pointer.x, plot.top()), Pos2::new(pointer.x, plot.bottom())], crosshair);
        painter.circle_filled(Pos2::new(pointer.x, y_of(plot, level, floor)), 3.5, Color32::WHITE);
        let hz = if freq >= 1000.0 {
            format!("{:.2} kHz", freq / 1000.0)
        } else {
            format!("{freq:.1} Hz")
        };
        let text = format!("{hz}   {}   {level:.1} dB", display::note_name(freq));
        let anchor = if t > 0.7 { Align2::RIGHT_TOP } else { Align2::LEFT_TOP };
        let offset = if t > 0.7 { -8.0 } else { 8.0 };
        painter.text(
            Pos2::new(pointer.x + offset, plot.top() + 6.0),
            anchor,
            text,
            FontId::monospace(13.0),
            Color32::WHITE,
        );
    }
}

fn sonogram(ui: &mut egui::Ui, rect: Rect, params: &AnalyzerParams, state: &mut State, new_frame: bool) {
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 6.0, PANEL);
    let plot = Rect::from_min_max(
        rect.min + Vec2::new(SONOGRAM_MARGIN, 8.0),
        rect.max - Vec2::new(8.0, 22.0),
    );
    let span = params.sonogram_span.value();
    let gain = params.gain.value();
    let natural = params.natural.value();

    // A new scale means new rows, so the history starts over.
    let axis = FreqAxis::new(params.sonogram_scale.value());
    if axis != state.sonogram.axis {
        state.sonogram = Sonogram::new(axis);
    }
    let sono = &mut state.sonogram;
    sono.set_look((params.range.value(), gain, natural));
    if new_frame {
        sono.push(&mut state.smoother, &state.raw, state.bin_hz, state.frames_elapsed, span);
    }
    let dirty = std::mem::take(&mut sono.dirty);
    let texture = state.texture.get_or_insert_with(|| {
        ui.ctx()
            .load_texture("sonogram", sono.image.clone(), TextureOptions::LINEAR)
    });
    if dirty {
        texture.set(sono.image.clone(), TextureOptions::LINEAR);
    }
    painter.image(
        texture.id(),
        plot,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        Color32::WHITE,
    );

    if axis.is_piano() {
        keyboard(&painter, plot, &axis);
    } else {
        sonogram_freq_grid(&painter, plot, &axis);
    }
    time_grid(&painter, plot, span);

    if let Some(pointer) = ui.ctx().pointer_hover_pos().filter(|p| plot.contains(*p)) {
        let freq = axis.freq_at((plot.bottom() - pointer.y) / plot.height());
        let ago = (plot.right() - pointer.x) / plot.width() * span;
        let row = (((pointer.y - plot.top()) / plot.height() * SONOGRAM_ROWS as f32) as usize)
            .min(SONOGRAM_ROWS - 1);
        let col = (((pointer.x - plot.left()) / plot.width() * SONOGRAM_COLUMNS as f32) as usize)
            .min(SONOGRAM_COLUMNS - 1);
        let raw = sono.levels[row * SONOGRAM_COLUMNS + col];
        let level = if raw > SILENT_DB {
            format!("{:.1} dB", raw + sono.weight(row, gain, natural))
        } else {
            "-inf".to_owned()
        };
        let hz = if freq >= 1000.0 {
            format!("{:.2} kHz", freq / 1000.0)
        } else {
            format!("{freq:.1} Hz")
        };
        let crosshair = Stroke::new(1.0_f32, Color32::from_white_alpha(60));
        painter.line_segment([Pos2::new(plot.left(), pointer.y), Pos2::new(plot.right(), pointer.y)], crosshair);
        let text = format!("{hz}   {}   {level}   -{ago:.1} s", display::note_name(freq));
        let (anchor, dx) = if pointer.x > plot.center().x {
            (Align2::RIGHT_BOTTOM, -10.0)
        } else {
            (Align2::LEFT_BOTTOM, 10.0)
        };
        let pos = Pos2::new(pointer.x + dx, (pointer.y - 6.0).max(plot.top() + 18.0));
        let galley = painter.layout_no_wrap(text, FontId::monospace(13.0), Color32::WHITE);
        let text_rect = anchor.anchor_size(pos, galley.size());
        painter.rect_filled(text_rect.expand(3.0), 3.0, Color32::from_black_alpha(160));
        painter.galley(text_rect.min, galley, Color32::WHITE);
    }
}

/// Frequency labels down the left of the sonogram, skipping any that would crowd the last.
fn sonogram_freq_grid(painter: &egui::Painter, plot: Rect, axis: &FreqAxis) {
    let mut last_y = f32::INFINITY;
    for freq in [
        20.0, 50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 3000.0, 5000.0, 7000.0, 10_000.0, 15_000.0,
        20_000.0,
    ] {
        let t = axis.position_of(freq);
        if !(-0.001..=1.001).contains(&t) {
            continue;
        }
        let y = plot.bottom() - t * plot.height();
        if last_y - y < 16.0 {
            continue;
        }
        last_y = y;
        painter.line_segment(
            [Pos2::new(plot.left() - 4.0, y), Pos2::new(plot.right(), y)],
            Stroke::new(1.0_f32, Color32::from_white_alpha(28)),
        );
        let text = if freq >= 1000.0 { format!("{}k", freq / 1000.0) } else { format!("{freq}") };
        painter.text(
            Pos2::new(plot.left() - 6.0, y.clamp(plot.top() + 6.0, plot.bottom() - 6.0)),
            Align2::RIGHT_CENTER,
            text,
            FontId::proportional(12.0),
            LABEL,
        );
    }
}

/// A piano keyboard down the left of the sonogram, A0 to C8, with a faint line across the graph
/// below each C. A note's fundamental is usually the lowest of a stack of lines; the ones above
/// it are its harmonics.
fn keyboard(painter: &egui::Painter, plot: Rect, axis: &FreqAxis) {
    let keys = Rect::from_min_max(
        Pos2::new(plot.left() - SONOGRAM_MARGIN + 6.0, plot.top()),
        Pos2::new(plot.left() - 2.0, plot.bottom()),
    );
    let y_of = |note: f32| plot.bottom() - axis.position_of(display::freq_of_midi(note)) * plot.height();
    painter.rect_filled(keys, 0.0, Color32::from_gray(225));
    for note in 21..=108 {
        if display::is_black_key(note) {
            continue;
        }
        // White keys share the room of the black keys beside them.
        let below = if display::is_black_key(note - 1) { 1.0 } else { 0.5 };
        let above = if display::is_black_key(note + 1) { 1.0 } else { 0.5 };
        let bottom = y_of(note as f32 - below).min(keys.bottom());
        let top = y_of(note as f32 + above).max(keys.top());
        painter.line_segment(
            [Pos2::new(keys.left(), bottom), Pos2::new(keys.right(), bottom)],
            Stroke::new(1.0_f32, Color32::from_gray(150)),
        );
        if note % 12 == 0 {
            painter.text(
                Pos2::new(keys.right() - 2.0, (top + bottom) / 2.0),
                Align2::RIGHT_CENTER,
                format!("C{}", note / 12 - 1),
                FontId::proportional(9.0),
                Color32::from_gray(60),
            );
            painter.line_segment(
                [Pos2::new(plot.left(), bottom), Pos2::new(plot.right(), bottom)],
                Stroke::new(1.0_f32, Color32::from_white_alpha(30)),
            );
        }
    }
    for note in 21..=108 {
        if !display::is_black_key(note) {
            continue;
        }
        let key = Rect::from_min_max(
            Pos2::new(keys.left(), y_of(note as f32 + 0.5)),
            Pos2::new(keys.left() + keys.width() * 0.6, y_of(note as f32 - 0.5)),
        );
        painter.rect_filled(key, 1.0, Color32::from_gray(30));
    }
}

/// Seconds-ago marks along the bottom of the sonogram.
fn time_grid(painter: &egui::Painter, plot: Rect, span: f32) {
    let step = [0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0]
        .into_iter()
        .find(|step| span / step <= 8.0)
        .unwrap_or(30.0);
    let mut ago = 0.0;
    while ago <= span + 1e-3 {
        let x = plot.right() - ago / span * plot.width();
        painter.line_segment(
            [Pos2::new(x, plot.bottom()), Pos2::new(x, plot.bottom() + 4.0)],
            Stroke::new(1.0_f32, LABEL),
        );
        let (text, anchor) = if ago == 0.0 {
            ("now".to_owned(), Align2::RIGHT_TOP)
        } else {
            (format!("-{ago}s"), Align2::CENTER_TOP)
        };
        if x - plot.left() > 14.0 || ago == 0.0 {
            painter.text(Pos2::new(x, plot.bottom() + 5.0), anchor, text, FontId::proportional(12.0), LABEL);
        }
        ago += step;
    }
}

/// Black through blue, purple, red and orange to pale yellow.
fn heat(t: f32) -> Color32 {
    const STOPS: [(u8, u8, u8); 6] = [
        (0, 0, 0),
        (20, 30, 110),
        (120, 30, 150),
        (220, 50, 60),
        (250, 160, 40),
        (255, 250, 200),
    ];
    let x = t.clamp(0.0, 1.0) * (STOPS.len() - 1) as f32;
    let i = (x.floor() as usize).min(STOPS.len() - 2);
    let (a, b) = (STOPS[i], STOPS[i + 1]);
    let f = x - i as f32;
    let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * f) as u8;
    Color32::from_rgb(mix(a.0, b.0), mix(a.1, b.1), mix(a.2, b.2))
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t) as u8;
    Color32::from_rgba_premultiplied(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()), mix(a.a(), b.a()))
}

/// Input levels for both channels and the stereo width.
fn meters(ui: &mut egui::Ui, rect: Rect, state: &mut State) {
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 6.0, PANEL);
    let inner = rect.shrink(10.0);
    let top = inner.top() + 22.0;
    let bottom = inner.bottom() - 26.0;

    // Levels.
    let level_area = Rect::from_min_max(Pos2::new(inner.left() + 30.0, top), Pos2::new(inner.left() + 86.0, bottom));
    painter.text(
        Pos2::new(level_area.center().x, inner.top()),
        Align2::CENTER_TOP,
        "In",
        FontId::proportional(15.0),
        Color32::from_gray(220),
    );
    let y_for = |db: f32| top + (db / METER_FLOOR_DB).clamp(0.0, 1.0) * (bottom - top);
    for db in (0..=80).step_by(10) {
        let db = -(db as f32);
        let label = if db == 0.0 { "0".to_owned() } else { format!("{db:.0}") };
        painter.text(
            Pos2::new(level_area.left() - 6.0, y_for(db)),
            Align2::RIGHT_CENTER,
            label,
            FontId::proportional(11.0),
            LABEL,
        );
    }
    let bar_width = (level_area.width() - 6.0) / 2.0;
    for (i, &db) in state.meters_db.iter().enumerate() {
        let x = level_area.left() + i as f32 * (bar_width + 6.0);
        let bar = Rect::from_min_max(Pos2::new(x, top), Pos2::new(x + bar_width, bottom));
        painter.rect_filled(bar, 2.0, GRAPH);
        let filled = Rect::from_min_max(Pos2::new(bar.left(), y_for(db)), bar.max);
        painter.rect_filled(filled, 2.0, if db > -0.1 { CLIP } else { METER });
        painter.line_segment(
            [Pos2::new(bar.left(), y_for(0.0)), Pos2::new(bar.right(), y_for(0.0))],
            Stroke::new(1.0_f32, CLIP.gamma_multiply(0.7)),
        );
    }
    let max_text = if state.max_db.is_finite() {
        format!("{:.1}", state.max_db)
    } else {
        "-inf".to_owned()
    };
    let max_rect = Rect::from_center_size(Pos2::new(level_area.center().x, inner.bottom() - 10.0), Vec2::new(70.0, 20.0));
    let max_response = ui.interact(max_rect, ui.scope_id().with("max"), Sense::click());
    painter.text(
        max_rect.center(),
        Align2::CENTER_CENTER,
        max_text,
        FontId::monospace(14.0),
        if state.max_db > -0.1 { CLIP } else { Color32::from_gray(220) },
    );
    if max_response.on_hover_text("Highest level so far. Click to reset.").clicked() {
        state.max_db = f32::NEG_INFINITY;
    }

    // Width: 0 for mono, 1 for unrelated channels, 2 for one channel inverted.
    let width_area = Rect::from_min_max(Pos2::new(inner.right() - 52.0, top), Pos2::new(inner.right(), bottom));
    painter.text(
        Pos2::new(width_area.center().x, inner.top()),
        Align2::CENTER_TOP,
        "Width",
        FontId::proportional(15.0),
        Color32::from_gray(220),
    );
    painter.rect_filled(width_area, 2.0, GRAPH);
    let y_width = |w: f32| bottom - (w / 2.0).clamp(0.0, 1.0) * (bottom - top);
    let width = state.width.clamp(0.0, 2.0);
    let color = if width > 1.0 { CLIP } else { METER };
    painter.rect_filled(
        Rect::from_min_max(Pos2::new(width_area.left(), y_width(width)), width_area.max),
        2.0,
        color.gamma_multiply(0.85),
    );
    for (w, label) in [(2.0, "inv"), (1.0, "100%"), (0.0, "mono")] {
        let y = y_width(w);
        painter.line_segment(
            [Pos2::new(width_area.left(), y), Pos2::new(width_area.right(), y)],
            Stroke::new(1.0_f32, Color32::from_white_alpha(40)),
        );
        painter.text(
            Pos2::new(width_area.left() - 6.0, y),
            Align2::RIGHT_CENTER,
            label,
            FontId::proportional(11.0),
            LABEL,
        );
    }
    painter.text(
        Pos2::new(width_area.center().x, inner.bottom() - 10.0),
        Align2::CENTER_CENTER,
        format!("{:.0}%", width * 100.0),
        FontId::monospace(14.0),
        Color32::from_gray(220),
    );
}
