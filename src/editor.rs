use crate::display::{self, Smoother};
use crate::{AnalyzerParams, Channel, Shared, View};
use nih_plug::prelude::*;
use nih_plug_egui::egui::{
    self, Align2, Color32, ColorImage, FontId, Mesh, Pos2, Rect, RichText, Sense, Shape, Stroke,
    TextureHandle, TextureOptions, Vec2,
};
use nih_plug_egui::{create_egui_editor, resizable_window::ResizableWindow};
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
const SONOGRAM_COLUMNS: usize = 512;
const SONOGRAM_ROWS: usize = 320;
const METERS_WIDTH: f32 = 190.0;

/// What the display remembers between frames.
struct State {
    smoother: Smoother,
    /// Spectra copied out of the audio thread.
    averaged: Vec<f32>,
    raw: Vec<f32>,
    bin_hz: f32,
    generation: u64,
    paused: bool,

    /// One frequency per pixel column of the graph, and the levels there.
    freqs: Vec<f32>,
    curve: Vec<f32>,
    hold: Vec<f32>,

    meters_db: [f32; 2],
    max_db: f32,
    width: f32,

    sonogram_freqs: Vec<f32>,
    sonogram_row: Vec<f32>,
    sonogram: ColorImage,
    texture: Option<TextureHandle>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            smoother: Smoother::default(),
            averaged: Vec::new(),
            raw: Vec::new(),
            bin_hz: 0.0,
            generation: 0,
            paused: false,
            freqs: Vec::new(),
            curve: Vec::new(),
            hold: Vec::new(),
            meters_db: [METER_FLOOR_DB; 2],
            max_db: f32::NEG_INFINITY,
            width: 0.0,
            sonogram_freqs: (0..SONOGRAM_COLUMNS)
                .map(|i| display::freq_at(i as f32 / (SONOGRAM_COLUMNS - 1) as f32))
                .collect(),
            sonogram_row: Vec::new(),
            sonogram: ColorImage::new([SONOGRAM_COLUMNS, SONOGRAM_ROWS], Color32::BLACK),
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
        if frame.generation == self.generation || frame.raw.is_empty() {
            return false;
        }
        self.generation = frame.generation;
        self.averaged.clone_from(&frame.averaged);
        self.raw.clone_from(&frame.raw);
        self.bin_hz = frame.bin_hz;
        true
    }

    fn clear(&mut self) {
        self.hold.clear();
        self.max_db = f32::NEG_INFINITY;
        self.sonogram.pixels.fill(Color32::BLACK);
        if let Some(texture) = self.texture.as_mut() {
            texture.set(self.sonogram.clone(), TextureOptions::LINEAR);
        }
    }
}

pub fn create(params: Arc<AnalyzerParams>, shared: Arc<Shared>) -> Option<Box<dyn Editor>> {
    let egui_state = params.editor_state.clone();
    create_egui_editor(
        params.editor_state.clone(),
        State::default(),
        |ctx, _| {
            let mut style = (*ctx.style()).clone();
            style.visuals = egui::Visuals::dark();
            style.visuals.panel_fill = BACKGROUND;
            style.visuals.selection.bg_fill = ACCENT.gamma_multiply(0.6);
            ctx.set_style(style);
        },
        move |ctx, setter, state| {
            ctx.request_repaint();
            let dt = ctx.input(|i| i.stable_dt).min(0.1);
            let new_frame = state.take_frame(&shared);
            update_meters(state, &shared, dt);

            ResizableWindow::new("resize")
                .min_size(Vec2::new(720.0, 380.0))
                .show(ctx, &egui_state, |ui| {
                    egui::Frame::default().inner_margin(10.0).show(ui, |ui| {
                        top_bar(ui, setter, &params, state);
                        ui.add_space(6.0);
                        knobs(ui, setter, &params);
                        ui.add_space(8.0);

                        let full = ui.available_rect_before_wrap();
                        let meters_rect =
                            Rect::from_min_max(Pos2::new(full.right() - METERS_WIDTH, full.top()), full.max);
                        let graph_rect = Rect::from_min_max(
                            full.min,
                            Pos2::new(meters_rect.left() - 10.0, full.bottom()),
                        );
                        ui.allocate_rect(full, Sense::hover());

                        match params.view.value() {
                            View::Spectrum => spectrum(ui, graph_rect, &params, state, new_frame),
                            View::Sonogram => sonogram(ui, graph_rect, &params, state, new_frame),
                        }
                        meters(ui, meters_rect, state);
                    });
                });
        },
    )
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
        let fill = params.fill.value();
        if ui.selectable_label(fill, "Fill").clicked() {
            set(setter, &params.fill, !fill);
        }
        let hold = params.hold.value();
        if ui.selectable_label(hold, "Peak hold").clicked() {
            set(setter, &params.hold, !hold);
            state.hold.clear();
        }
        ui.separator();
        if ui
            .selectable_label(state.paused, if state.paused { "▶ Resume" } else { "⏸ Pause" })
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
        });
    });
}

fn knobs(ui: &mut egui::Ui, setter: &ParamSetter, params: &AnalyzerParams) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 62.0), Sense::hover());
    ui.painter().rect_filled(rect, 6.0, PANEL);
    let knobs = [
        (&params.averaging, "AVERAGING"),
        (&params.smoothing, "SMOOTHING"),
        (&params.slope, "SLOPE"),
        (&params.range, "RANGE"),
    ];
    let cell = rect.width() / knobs.len() as f32;
    for (i, (param, label)) in knobs.into_iter().enumerate() {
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
    let id = ui.id().with(label);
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
    let plot = Rect::from_min_max(rect.min + Vec2::new(8.0, 8.0), rect.max - Vec2::new(8.0, 22.0));
    let floor = params.range.value();

    if new_frame {
        let mut row = std::mem::take(&mut state.sonogram_row);
        state.smoother.curve(
            &state.raw,
            state.bin_hz,
            &state.sonogram_freqs,
            params.smoothing.value(),
            params.slope.value(),
            &mut row,
        );
        // Scroll down a row and put the newest at the top.
        let w = SONOGRAM_COLUMNS;
        state.sonogram.pixels.copy_within(0..(SONOGRAM_ROWS - 1) * w, w);
        for (pixel, &db) in state.sonogram.pixels[..w].iter_mut().zip(&row) {
            *pixel = heat(1.0 - (db / floor).clamp(0.0, 1.0));
        }
        state.sonogram_row = row;
    }
    let texture = state.texture.get_or_insert_with(|| {
        ui.ctx()
            .load_texture("sonogram", state.sonogram.clone(), TextureOptions::LINEAR)
    });
    if new_frame {
        texture.set(state.sonogram.clone(), TextureOptions::LINEAR);
    }
    painter.image(
        texture.id(),
        plot,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        Color32::WHITE,
    );
    frequency_grid(&painter.with_clip_rect(rect), plot, rect);

    if let Some(pointer) = ui.ctx().pointer_hover_pos().filter(|p| plot.contains(*p)) {
        let freq = display::freq_at((pointer.x - plot.left()) / plot.width());
        painter.text(
            pointer + Vec2::new(10.0, -10.0),
            Align2::LEFT_BOTTOM,
            format!("{freq:.0} Hz  {}", display::note_name(freq)),
            FontId::monospace(13.0),
            Color32::WHITE,
        );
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
    let max_response = ui.interact(max_rect, ui.id().with("max"), Sense::click());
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
