use crate::analysis;
use crate::audio::{self, visual_playhead_frames};
use iced::mouse;
use iced::widget::canvas::{self, Cache, Geometry};
use iced::{Color, Point, Rectangle, Size, Theme};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64};

const CENTER_LINE_COLOR: Color = Color::from_rgba(1.0, 1.0, 1.0, 1.0);
const BEAT_GRID_COLOR: Color = Color::from_rgba(1.0, 1.0, 1.0, 0.3);
const BAR_GRID_COLOR: Color = Color::from_rgba(1.0, 1.0, 1.0, 0.7);

#[derive(Debug, Clone, Copy)]
pub enum WaveformOutput {
	Seek(f32),
	Scratch(f32),
	Zoom(f32),
	Released,
}

#[derive(Debug, Clone, Copy)]
struct Drag {
	last_x: f32,
	last_time: std::time::Instant,
}

#[derive(Default)]
pub struct WaveformState {
	drag: Option<Drag>,
}

fn playhead_ratio(
	anchor: &AtomicU64,
	anchor_ns: &AtomicU64,
	speed: &AtomicU32,
	sample_rate: u32,
	is_playing: bool,
	duration_frames: f64,
) -> f64 {
	if duration_frames <= 0.0 {
		return 0.0;
	}
	(visual_playhead_frames(anchor, anchor_ns, speed, sample_rate, is_playing) / duration_frames)
		.clamp(0.0, 1.0)
}

/// Analysis walks interleaved samples by `WAVEFORM_STRIDE`, so each point spans
/// `stride / channels` audio frames.
fn frames_per_point(channels: u16) -> f64 {
	(analysis::WAVEFORM_STRIDE as f64 / channels.max(1) as f64).max(1.0)
}

/// Horizontal scale is time-based (not BPM). zoom=1 → this many px per second of audio.
const PIXELS_PER_SECOND: f64 = 256.0;

fn pixels_per_point(channels: u16, sample_rate: u32, zoom: f32) -> f64 {
	if sample_rate == 0 {
		return 0.0;
	}
	let points_per_second = sample_rate as f64 / frames_per_point(channels);
	if points_per_second <= 0.0 {
		return 0.0;
	}
	(PIXELS_PER_SECOND * zoom as f64) / points_per_second
}

pub struct Waveform<'a> {
	data: &'a [analysis::WaveformPoint],
	anchor: Arc<AtomicU64>,
	anchor_ns: Arc<AtomicU64>,
	speed: Arc<AtomicU32>,
	bpm: f32,
	beat_offset: f32,
	sample_rate: u32,
	channels: u16,
	zoom: f32,
	is_playing: bool,
}

impl<'a> Waveform<'a> {
	pub fn new(
		data: &'a [analysis::WaveformPoint],
		anchor: Arc<AtomicU64>,
		anchor_ns: Arc<AtomicU64>,
		speed: Arc<AtomicU32>,
		bpm: f32,
		beat_offset: f32,
		sample_rate: u32,
		channels: u16,
		zoom: f32,
		is_playing: bool,
	) -> Self {
		Self {
			data,
			anchor,
			anchor_ns,
			speed,
			bpm,
			beat_offset,
			sample_rate,
			channels,
			zoom,
			is_playing,
		}
	}

	fn playhead_index(&self) -> f64 {
		let fpp = frames_per_point(self.channels);
		let mut idx = visual_playhead_frames(
			&self.anchor,
			&self.anchor_ns,
			&self.speed,
			self.sample_rate,
			self.is_playing,
		) / fpp;
		if audio::dummy_scroll_enabled() && !self.data.is_empty() {
			idx %= self.data.len() as f64;
		}
		idx
	}

	fn pixels_per_point(&self) -> f64 {
		pixels_per_point(self.channels, self.sample_rate, self.zoom)
	}
}

impl<'a> canvas::Program<WaveformOutput> for Waveform<'a> {
	type State = WaveformState;

	fn update(
		&self,
		state: &mut Self::State,
		event: &canvas::Event,
		bounds: Rectangle,
		cursor: mouse::Cursor,
	) -> Option<canvas::Action<WaveformOutput>> {
		match event {
			canvas::Event::Window(iced::window::Event::RedrawRequested(_))
				if self.is_playing && !audio::dummy_scroll_enabled() =>
			{
				return Some(canvas::Action::request_redraw());
			}
			_ => {}
		}

		let cursor_position = cursor.position_in(bounds)?;

		match event {
			canvas::Event::Mouse(mouse::Event::WheelScrolled { delta }) => match delta {
				mouse::ScrollDelta::Lines { y, .. } | mouse::ScrollDelta::Pixels { y, .. } => {
					let new_zoom = (self.zoom + *y * 0.02).clamp(0.2, 5.0);
					if (new_zoom - self.zoom).abs() > 0.001 {
						Some(canvas::Action::publish(WaveformOutput::Zoom(new_zoom)).and_capture())
					} else {
						None
					}
				}
			},
			canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
				state.drag = Some(Drag {
					last_x: cursor_position.x,
					last_time: std::time::Instant::now(),
				});
				if !self.data.is_empty() {
					Some(canvas::Action::publish(WaveformOutput::Scratch(0.0)).and_capture())
				} else {
					Some(canvas::Action::capture())
				}
			}
			canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
				state.drag = None;
				Some(canvas::Action::publish(WaveformOutput::Released).and_capture())
			}
			canvas::Event::Mouse(mouse::Event::CursorMoved { .. }) => {
				if let Some(drag) = state.drag.as_mut() {
					let now = std::time::Instant::now();
					let dt = now.duration_since(drag.last_time).as_secs_f32();
					if dt > 0.001 {
						let dx = cursor_position.x - drag.last_x;
						let pps = (PIXELS_PER_SECOND as f32) * self.zoom;
						let sensitivity = if pps > 0.0 { 1.0 / pps } else { 0.005 };
						let speed = -(dx / dt) * sensitivity;
						drag.last_x = cursor_position.x;
						drag.last_time = now;
						return Some(canvas::Action::publish(WaveformOutput::Scratch(speed)).and_capture());
					}
				}
				None
			}
			_ => None,
		}
	}

	fn draw(
		&self,
		_state: &Self::State,
		renderer: &iced::Renderer,
		_theme: &Theme,
		bounds: Rectangle,
		_cursor: mouse::Cursor,
	) -> Vec<Geometry> {
		let mut frame = canvas::Frame::new(renderer, bounds.size());
		frame.fill_rectangle(Point::ORIGIN, bounds.size(), Color::from_rgba(0.0, 0.0, 0.0, 0.2));

		let width = bounds.width;
		let height = bounds.height;
		let ppp = self.pixels_per_point();

		// Dummy isolation: dense fine lines — period ≪ perception, so any remaining
		// 緩急 must be frame-time jitter, not features crossing the playhead.
		if audio::dummy_scroll_enabled() {
			let center_x = width / 2.0;
			let idx = self.playhead_index();
			let spacing_px = 4.0f64;
			let phase = (idx * ppp).rem_euclid(spacing_px);
			let mut x = center_x - phase as f32;
			while x > -1.0 {
				x -= spacing_px as f32;
			}
			while x < width + 1.0 {
				frame.fill_rectangle(
					Point::new(x, height * 0.25),
					Size::new(1.0, height * 0.5),
					Color::from_rgba(0.45, 0.8, 1.0, 0.55),
				);
				x += spacing_px as f32;
			}
			frame.fill_rectangle(
				Point::new(center_x - 1.0, 0.0),
				Size::new(2.0, height),
				CENTER_LINE_COLOR,
			);
			return vec![frame.into_geometry()];
		}

		if !self.data.is_empty() && ppp > 0.0 && width > 0.0 && height > 0.0 {
			let count = self.data.len() as f64;
			let current_index = self.playhead_index();
			let center_x = width / 2.0;
			let frames_per_point = frames_per_point(self.channels);
			let mid_y = height / 2.0;
			let y_scale = (mid_y - 1.0).max(1.0);

			if ppp >= 1.0 {
				// Zoomed in: one bar per point at continuous X (no column quantization drift).
				let half = width as f64 * 0.5;
				let i_first = ((current_index - half / ppp).floor() as i64).max(0) as usize;
				let i_last = ((current_index + half / ppp).ceil() as usize).min(self.data.len());
				let bar_w = ppp as f32;
				for i in i_first..i_last {
					let p = &self.data[i];
					let x = center_x + ((i as f64 - current_index) * ppp) as f32;
					let y_top = (mid_y - p.max.clamp(-1.0, 1.0) * y_scale).clamp(0.0, height - 1.0);
					let y_bot = (mid_y - p.min.clamp(-1.0, 1.0) * y_scale).clamp(0.0, height - 1.0);
					let top = y_top.min(y_bot);
					let h = (y_bot - y_top).abs().max(1.0);
					frame.fill_rectangle(
						Point::new(x, top),
						Size::new(bar_w.max(1.0), h),
						Color::from_rgb(p.color[0], p.color[1], p.color[2]),
					);
				}
			} else {
				// Zoomed out: peak-aggregate per screen column; window centered on pixel time.
				let data_step = 1.0 / ppp;
				let cols = width.ceil().max(1.0) as u32;
				for col in 0..cols {
					let index_center = current_index + (col as f64 + 0.5 - center_x as f64) / ppp;
					let i0 = (index_center - data_step * 0.5).floor().max(0.0) as usize;
					let i1 = (index_center + data_step * 0.5)
						.ceil()
						.min(count)
						.max(i0 as f64 + 1.0) as usize;
					let i1 = i1.min(self.data.len());
					if i0 >= i1 {
						continue;
					}

					let mut lo = f32::INFINITY;
					let mut hi = f32::NEG_INFINITY;
					let mut best_color = [0.5f32, 0.5, 0.5];
					let mut best_amp = -1.0f32;
					for p in &self.data[i0..i1] {
						lo = lo.min(p.min);
						hi = hi.max(p.max);
						let amp = p.min.abs().max(p.max.abs());
						if amp >= best_amp {
							best_amp = amp;
							best_color = p.color;
						}
					}

					let y_top = (mid_y - hi.clamp(-1.0, 1.0) * y_scale).clamp(0.0, height - 1.0);
					let y_bot = (mid_y - lo.clamp(-1.0, 1.0) * y_scale).clamp(0.0, height - 1.0);
					let top = y_top.min(y_bot);
					let h = (y_bot - y_top).abs().max(1.0);
					frame.fill_rectangle(
						Point::new(col as f32, top),
						Size::new(1.0, h),
						Color::from_rgb(best_color[0], best_color[1], best_color[2]),
					);
				}
			}

			frame.fill_rectangle(
				Point::new(center_x - 1.0, 0.0),
				Size::new(2.0, height),
				CENTER_LINE_COLOR,
			);

			if self.bpm > 0.0 {
				let frames_per_beat = (60.0 / self.bpm as f64) * self.sample_rate as f64;
				let points_per_beat = frames_per_beat / frames_per_point;
				let beat_offset_in_points =
					self.beat_offset as f64 * self.sample_rate as f64 / frames_per_point;
				let visible_points = (width as f64 / 2.0) / ppp + 2.0;
				let min_index = current_index - visible_points;
				let max_index = current_index + visible_points;
				let start_beat = ((min_index - beat_offset_in_points) / points_per_beat).ceil() as i32;
				let end_beat = ((max_index - beat_offset_in_points) / points_per_beat).floor() as i32;

				for beat in start_beat..=end_beat {
					let beat_index = beat_offset_in_points + beat as f64 * points_per_beat;
					let x = center_x + ((beat_index - current_index) * ppp) as f32;
					let is_bar = beat.rem_euclid(4) == 0;
					let (w, color) = if is_bar {
						(2.0, BAR_GRID_COLOR)
					} else {
						(1.0, BEAT_GRID_COLOR)
					};
					frame.fill_rectangle(Point::new(x - w / 2.0, 0.0), Size::new(w, height), color);
				}
			}
		}

		vec![frame.into_geometry()]
	}
}

/// 曲全体を圧縮表示する俯瞰波形（クリック／ドラッグでシーク）。
pub struct OverviewWaveform<'a> {
	data: &'a [analysis::WaveformPoint],
	full_len: usize,
	anchor: Arc<AtomicU64>,
	anchor_ns: Arc<AtomicU64>,
	speed: Arc<AtomicU32>,
	duration_frames: f64,
	sample_rate: u32,
	channels: u16,
	zoom: f32,
	is_playing: bool,
	cache: &'a Cache,
}

pub const OVERVIEW_POINTS: usize = 2048;

pub fn build_overview(data: &[analysis::WaveformPoint]) -> Vec<analysis::WaveformPoint> {
	if data.len() <= OVERVIEW_POINTS {
		return data.to_vec();
	}
	let mut out = Vec::with_capacity(OVERVIEW_POINTS);
	for i in 0..OVERVIEW_POINTS {
		let i0 = i * data.len() / OVERVIEW_POINTS;
		let i1 = ((i + 1) * data.len() / OVERVIEW_POINTS).max(i0 + 1);
		let mut lo = f32::INFINITY;
		let mut hi = f32::NEG_INFINITY;
		let mut r = 0.0f32;
		let mut g = 0.0f32;
		let mut b = 0.0f32;
		let mut n = 0.0f32;
		for p in &data[i0..i1] {
			lo = lo.min(p.min);
			hi = hi.max(p.max);
			r += p.color[0];
			g += p.color[1];
			b += p.color[2];
			n += 1.0;
		}
		if n > 0.0 {
			out.push(analysis::WaveformPoint {
				min: lo,
				max: hi,
				color: [r / n, g / n, b / n],
			});
		}
	}
	out
}

impl<'a> OverviewWaveform<'a> {
	pub fn new(
		data: &'a [analysis::WaveformPoint],
		full_len: usize,
		anchor: Arc<AtomicU64>,
		anchor_ns: Arc<AtomicU64>,
		speed: Arc<AtomicU32>,
		duration_frames: f64,
		sample_rate: u32,
		channels: u16,
		zoom: f32,
		is_playing: bool,
		cache: &'a Cache,
	) -> Self {
		Self {
			data,
			full_len,
			anchor,
			anchor_ns,
			speed,
			duration_frames,
			sample_rate,
			channels,
			zoom,
			is_playing,
			cache,
		}
	}

	fn pos(&self) -> f32 {
		playhead_ratio(
			&self.anchor,
			&self.anchor_ns,
			&self.speed,
			self.sample_rate,
			self.is_playing,
			self.duration_frames,
		) as f32
	}

	fn seek_at(bounds: Rectangle, cursor: mouse::Cursor) -> Option<f32> {
		let p = cursor.position_in(bounds)?;
		Some((p.x / bounds.width).clamp(0.0, 1.0))
	}
}

#[derive(Debug, Clone, Copy, Default)]
pub enum OverviewState {
	#[default]
	Idle,
	Dragging,
}

impl<'a> canvas::Program<WaveformOutput> for OverviewWaveform<'a> {
	type State = OverviewState;

	fn update(
		&self,
		state: &mut Self::State,
		event: &canvas::Event,
		bounds: Rectangle,
		cursor: mouse::Cursor,
	) -> Option<canvas::Action<WaveformOutput>> {
		match event {
			canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
				let pos = Self::seek_at(bounds, cursor)?;
				*state = OverviewState::Dragging;
				Some(canvas::Action::publish(WaveformOutput::Seek(pos)).and_capture())
			}
			canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
				if !matches!(*state, OverviewState::Dragging) {
					return None;
				}
				*state = OverviewState::Idle;
				Some(canvas::Action::capture())
			}
			canvas::Event::Mouse(mouse::Event::CursorMoved { .. }) => {
				if !matches!(*state, OverviewState::Dragging) {
					return None;
				}
				let pos = Self::seek_at(bounds, cursor)?;
				Some(canvas::Action::publish(WaveformOutput::Seek(pos)).and_capture())
			}
			_ => None,
		}
	}

	fn draw(
		&self,
		_state: &Self::State,
		renderer: &iced::Renderer,
		_theme: &Theme,
		bounds: Rectangle,
		_cursor: mouse::Cursor,
	) -> Vec<Geometry> {
		let bars = self.cache.draw(renderer, bounds.size(), |frame| {
			frame.fill_rectangle(Point::ORIGIN, bounds.size(), Color::from_rgba(0.0, 0.0, 0.0, 0.35));

			let width = bounds.width;
			let height = bounds.height;
			let count = self.data.len();
			if count == 0 || width <= 0.0 {
				return;
			}

			let cols = width.ceil() as usize;
			let mid_y = height / 2.0;
			let scale = height * 0.45;

			for col in 0..cols {
				let t0 = col as f32 / cols as f32;
				let t1 = (col + 1) as f32 / cols as f32;
				let i0 = ((t0 * count as f32) as usize).min(count - 1);
				let i1 = ((t1 * count as f32) as usize).min(count).max(i0 + 1);

				let mut lo = f32::INFINITY;
				let mut hi = f32::NEG_INFINITY;
				let mut r = 0.0f32;
				let mut g = 0.0f32;
				let mut b = 0.0f32;
				let mut n = 0.0f32;
				for p in &self.data[i0..i1] {
					lo = lo.min(p.min);
					hi = hi.max(p.max);
					r += p.color[0];
					g += p.color[1];
					b += p.color[2];
					n += 1.0;
				}
				if n <= 0.0 {
					continue;
				}
				r /= n;
				g /= n;
				b /= n;

				// Min–max span per column: signed wave envelope, not mirrored volume bars.
				let y_hi = mid_y - hi * scale;
				let y_lo = mid_y - lo * scale;
				let top = y_hi.min(y_lo);
				let h = (y_hi - y_lo).abs().max(1.0);
				frame.fill_rectangle(
					Point::new(col as f32, top),
					Size::new(1.0, h),
					Color::from_rgb(r, g, b),
				);
			}
		});

		let mut overlay = canvas::Frame::new(renderer, bounds.size());
		let width = bounds.width;
		let height = bounds.height;
		let full_len = self.full_len.max(1) as f32;
		let pos = self.pos();

		let pixels_per_point =
			pixels_per_point(self.channels, self.sample_rate, self.zoom) as f32;
		if pixels_per_point > 0.0 {
			let visible_points = width / pixels_per_point;
			let visible_frac = (visible_points / full_len).clamp(0.0, 1.0);
			let half = visible_frac * 0.5;
			let left = ((pos - half) * width).clamp(0.0, width);
			let right = ((pos + half) * width).clamp(0.0, width);
			let vw = (right - left).max(2.0);
			overlay.fill_rectangle(
				Point::new(left, 0.0),
				Size::new(vw, height),
				Color::from_rgba(1.0, 1.0, 1.0, 0.12),
			);
			overlay.fill_rectangle(
				Point::new(left, 0.0),
				Size::new(1.0, height),
				Color::from_rgba(1.0, 1.0, 1.0, 0.35),
			);
			overlay.fill_rectangle(
				Point::new(right - 1.0, 0.0),
				Size::new(1.0, height),
				Color::from_rgba(1.0, 1.0, 1.0, 0.35),
			);
		}

		let play_x = pos.clamp(0.0, 1.0) * width;
		overlay.fill_rectangle(
			Point::new(play_x - 1.0, 0.0),
			Size::new(2.0, height),
			Color::from_rgba(1.0, 1.0, 1.0, 0.95),
		);

		vec![bars, overlay.into_geometry()]
	}
}
