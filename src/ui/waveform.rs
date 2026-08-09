use crate::analysis;
use crate::audio::visual_playhead_frames;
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

#[derive(Debug, Default)]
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

pub struct Waveform<'a> {
	data: &'a [analysis::WaveformPoint],
	anchor: Arc<AtomicU64>,
	anchor_ns: Arc<AtomicU64>,
	speed: Arc<AtomicU32>,
	duration_frames: f64,
	bpm: f32,
	beat_offset: f32,
	sample_rate: u32,
	zoom: f32,
	is_playing: bool,
}

impl<'a> Waveform<'a> {
	pub fn new(
		data: &'a [analysis::WaveformPoint],
		anchor: Arc<AtomicU64>,
		anchor_ns: Arc<AtomicU64>,
		speed: Arc<AtomicU32>,
		duration_frames: f64,
		bpm: f32,
		beat_offset: f32,
		sample_rate: u32,
		zoom: f32,
		is_playing: bool,
	) -> Self {
		Self {
			data,
			anchor,
			anchor_ns,
			speed,
			duration_frames,
			bpm,
			beat_offset,
			sample_rate,
			zoom,
			is_playing,
		}
	}

	fn pos(&self) -> f64 {
		playhead_ratio(
			&self.anchor,
			&self.anchor_ns,
			&self.speed,
			self.sample_rate,
			self.is_playing,
			self.duration_frames,
		)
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
						let bpm = if self.bpm > 0.0 { self.bpm } else { 120.0 };
						let pps = 128.0 * self.zoom * (bpm / 60.0);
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

		if !self.data.is_empty() {
			let count = self.data.len() as f64;
			let current_index = self.pos() * count;
			let center_x = width / 2.0;

			const PIXELS_PER_BAR: f64 = 1.0;
			let target_beat_width = 128.0 * self.zoom as f64;
			let samples_per_point = 64.0;
			let data_step = if self.bpm > 0.0 && self.sample_rate > 0 {
				let samples_per_beat = (60.0 / self.bpm as f64) * self.sample_rate as f64;
				let points_per_beat = samples_per_beat / samples_per_point;
				(points_per_beat / target_beat_width) * PIXELS_PER_BAR
			} else {
				0.75 / self.zoom as f64
			};
			let pixels_per_point = if data_step > 0.0 {
				PIXELS_PER_BAR / data_step
			} else {
				0.0
			};

			if pixels_per_point > 0.0 {
				let mid_y = height / 2.0;

				if pixels_per_point >= 1.0 {
					// Zoomed in: place each analysis point at a floating X so the
					// strip slides continuously instead of jumping one bar at a time.
					let half_w = width as f64 / 2.0;
					let i_first = ((current_index - half_w / pixels_per_point).floor() as isize - 1)
						.max(0) as usize;
					let i_last = ((current_index + half_w / pixels_per_point).ceil() as usize + 2)
						.min(self.data.len());
					// Overlap slightly so float rounding doesn't leave hairline gaps.
					let bar_w = (pixels_per_point as f32) + 0.75;

					for i in i_first..i_last {
						let p = &self.data[i];
						let x = center_x + ((i as f64 - current_index) * pixels_per_point) as f32;
						let amp = (p.amplitude * mid_y).max(0.5);
						frame.fill_rectangle(
							Point::new(x, mid_y - amp),
							Size::new(bar_w, amp * 2.0),
							Color::from_rgb(p.color[0], p.color[1], p.color[2]),
						);
					}
				} else {
					// Zoomed out: one screen column may cover many points.
					let cols = width.ceil() as usize;
					for col in 0..cols {
						let x = col as f32;
						let index_f = current_index + (x as f64 - center_x as f64) / pixels_per_point;
						if index_f < 0.0 {
							continue;
						}
						let i0 = index_f as usize;
						if i0 >= self.data.len() {
							continue;
						}
						let i1 = ((index_f + data_step).ceil() as usize)
							.min(self.data.len())
							.max(i0 + 1);

						let mut peak = 0.0f32;
						let mut r = 0.0f32;
						let mut g = 0.0f32;
						let mut b = 0.0f32;
						let mut n = 0.0f32;
						for p in &self.data[i0..i1] {
							peak = peak.max(p.amplitude);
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

						let amp = (peak * mid_y).max(0.5);
						frame.fill_rectangle(
							Point::new(x, mid_y - amp),
							Size::new(1.0, amp * 2.0),
							Color::from_rgb(r, g, b),
						);
					}
				}

				frame.fill_rectangle(
					Point::new(center_x - 1.0, 0.0),
					Size::new(2.0, height),
					CENTER_LINE_COLOR,
				);

				if self.bpm > 0.0 {
					let samples_per_beat = (60.0 / self.bpm as f64) * self.sample_rate as f64;
					let points_per_beat = samples_per_beat / samples_per_point;
					let beat_offset_in_points =
						self.beat_offset as f64 * self.sample_rate as f64 / samples_per_point;
					let visible_points = (width as f64 / 2.0) / pixels_per_point + 2.0;
					let min_index = current_index - visible_points;
					let max_index = current_index + visible_points;
					let start_beat = ((min_index - beat_offset_in_points) / points_per_beat).ceil() as i32;
					let end_beat = ((max_index - beat_offset_in_points) / points_per_beat).floor() as i32;

					for beat in start_beat..=end_beat {
						let beat_index = beat_offset_in_points + beat as f64 * points_per_beat;
						let x = center_x + ((beat_index - current_index) * pixels_per_point) as f32;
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
	bpm: f32,
	sample_rate: u32,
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
		let mut peak = 0.0f32;
		let mut r = 0.0f32;
		let mut g = 0.0f32;
		let mut b = 0.0f32;
		let mut n = 0.0f32;
		for p in &data[i0..i1] {
			peak = peak.max(p.amplitude);
			r += p.color[0];
			g += p.color[1];
			b += p.color[2];
			n += 1.0;
		}
		if n > 0.0 {
			out.push(analysis::WaveformPoint {
				amplitude: peak,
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
		bpm: f32,
		sample_rate: u32,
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
			bpm,
			sample_rate,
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

			for col in 0..cols {
				let t0 = col as f32 / cols as f32;
				let t1 = (col + 1) as f32 / cols as f32;
				let i0 = ((t0 * count as f32) as usize).min(count - 1);
				let i1 = ((t1 * count as f32) as usize).min(count).max(i0 + 1);

				let mut peak = 0.0f32;
				let mut r = 0.0f32;
				let mut g = 0.0f32;
				let mut b = 0.0f32;
				let mut n = 0.0f32;
				for p in &self.data[i0..i1] {
					peak = peak.max(p.amplitude);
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

				let amp = (peak * (height * 0.45)).max(0.5);
				frame.fill_rectangle(
					Point::new(col as f32, mid_y - amp),
					Size::new(1.0, amp * 2.0),
					Color::from_rgb(r, g, b),
				);
			}
		});

		let mut overlay = canvas::Frame::new(renderer, bounds.size());
		let width = bounds.width;
		let height = bounds.height;
		let full_len = self.full_len.max(1) as f32;
		let pos = self.pos();

		let target_beat_width = 128.0 * self.zoom;
		let samples_per_point = 64.0;
		let pixels_per_point = if self.bpm > 0.0 && self.sample_rate > 0 {
			let samples_per_beat = (60.0 / self.bpm) * self.sample_rate as f32;
			let points_per_beat = samples_per_beat / samples_per_point;
			target_beat_width / points_per_beat
		} else {
			self.zoom / 0.75
		};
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
