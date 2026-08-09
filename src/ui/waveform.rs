use crate::analysis;
use iced::mouse;
use iced::widget::canvas::{self, Cache, Geometry};
use iced::{Color, Point, Rectangle, Size, Theme};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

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
	pixels: std::cell::RefCell<Vec<u8>>,
}

fn playhead_ratio(cursor: &AtomicU64, duration_frames: f64) -> f64 {
	if duration_frames <= 0.0 {
		return 0.0;
	}
	(f64::from_bits(cursor.load(Ordering::Relaxed)) / duration_frames).clamp(0.0, 1.0)
}

pub struct Waveform<'a> {
	data: &'a [analysis::WaveformPoint],
	cursor: Arc<AtomicU64>,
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
		cursor: Arc<AtomicU64>,
		duration_frames: f64,
		bpm: f32,
		beat_offset: f32,
		sample_rate: u32,
		zoom: f32,
		is_playing: bool,
	) -> Self {
		Self {
			data,
			cursor,
			duration_frames,
			bpm,
			beat_offset,
			sample_rate,
			zoom,
			is_playing,
		}
	}

	fn pos(&self) -> f64 {
		playhead_ratio(&self.cursor, self.duration_frames)
	}

	fn pixels_per_point(&self) -> f64 {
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
		if data_step > 0.0 {
			PIXELS_PER_BAR / data_step
		} else {
			0.0
		}
	}

	/// Bake the visible window into RGBA. Sub-pixel `pos` is sampled in float index space
	/// so motion does not depend on integer geometry snaps or a downsampled strip.
	fn bake_viewport(&self, pixels: &mut Vec<u8>, width: u32, height: u32) {
		let needed = (width * height * 4) as usize;
		if pixels.len() != needed {
			pixels.resize(needed, 0);
		}
		pixels.fill(0);

		if self.data.is_empty() || width == 0 || height == 0 {
			return;
		}

		let ppp = self.pixels_per_point();
		if ppp <= 0.0 {
			return;
		}

		let count = self.data.len() as f64;
		let current_index = self.pos() * count;
		let center_x = width as f64 / 2.0;
		let mid_y = height as f64 / 2.0;
		let data_step = 1.0 / ppp;

		// Background ~0.2 alpha
		for px in pixels.chunks_exact_mut(4) {
			px[0] = 0;
			px[1] = 0;
			px[2] = 0;
			px[3] = 51;
		}

		for x in 0..width {
			let index_f = current_index + (x as f64 - center_x) / ppp;
			if index_f < 0.0 || index_f >= count {
				continue;
			}
			let i0 = index_f as usize;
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

			let amp = (peak as f64 * mid_y).max(1.0);
			let y0 = ((mid_y - amp).floor() as i32).clamp(0, height as i32 - 1) as u32;
			let y1 = ((mid_y + amp).ceil() as i32).clamp(0, height as i32) as u32;
			let ru = (r * 255.0).clamp(0.0, 255.0) as u8;
			let gu = (g * 255.0).clamp(0.0, 255.0) as u8;
			let bu = (b * 255.0).clamp(0.0, 255.0) as u8;

			for y in y0..y1 {
				let idx = ((y * width + x) * 4) as usize;
				pixels[idx] = ru;
				pixels[idx + 1] = gu;
				pixels[idx + 2] = bu;
				pixels[idx + 3] = 255;
			}
		}

		// Center line (fixed in viewport — no snap jitter relative to waveform).
		let cx0 = ((center_x - 1.0).floor() as i32).clamp(0, width as i32 - 1) as u32;
		let cx1 = ((center_x + 1.0).ceil() as i32).clamp(0, width as i32) as u32;
		for x in cx0..cx1 {
			for y in 0..height {
				let idx = ((y * width + x) * 4) as usize;
				pixels[idx] = 255;
				pixels[idx + 1] = 255;
				pixels[idx + 2] = 255;
				pixels[idx + 3] = 255;
			}
		}

		// Beat grid with 2-column coverage for fractional x (reduces stair-step).
		if self.bpm > 0.0 {
			let samples_per_point = 64.0;
			let samples_per_beat = (60.0 / self.bpm as f64) * self.sample_rate as f64;
			let points_per_beat = samples_per_beat / samples_per_point;
			let beat_offset_in_points =
				self.beat_offset as f64 * self.sample_rate as f64 / samples_per_point;
			let visible_points = (width as f64 / 2.0) / ppp + 2.0;
			let min_index = current_index - visible_points;
			let max_index = current_index + visible_points;
			let start_beat = ((min_index - beat_offset_in_points) / points_per_beat).ceil() as i32;
			let end_beat = ((max_index - beat_offset_in_points) / points_per_beat).floor() as i32;

			for beat in start_beat..=end_beat {
				let beat_index = beat_offset_in_points + beat as f64 * points_per_beat;
				let x_f = center_x + (beat_index - current_index) * ppp;
				let is_bar = beat.rem_euclid(4) == 0;
				let (cr, cg, cb, ca) = if is_bar {
					(255u8, 255, 255, 178) // ~0.7
				} else {
					(255, 255, 255, 77) // ~0.3
				};
				let half = if is_bar { 1.0 } else { 0.5 };
				let x0 = ((x_f - half).floor() as i32).clamp(0, width as i32 - 1);
				let x1 = ((x_f + half).ceil() as i32).clamp(0, width as i32);
				for x in x0..x1 {
					// Coverage weight by distance to center of line.
					let cover = (1.0 - ((x as f64 + 0.5) - x_f).abs() / half.max(0.5)).clamp(0.0, 1.0);
					let a = (ca as f64 * cover) as u8;
					if a == 0 {
						continue;
					}
					for y in 0..height {
						let idx = ((y * width + x as u32) * 4) as usize;
						// Alpha-over white-ish grid onto existing pixel.
						let src_a = a as f64 / 255.0;
						let dst_a = pixels[idx + 3] as f64 / 255.0;
						let out_a = src_a + dst_a * (1.0 - src_a);
						if out_a <= 0.0 {
							continue;
						}
						let blend = |s: u8, d: u8| -> u8 {
							(((s as f64 * src_a) + (d as f64 * dst_a * (1.0 - src_a))) / out_a)
								.round()
								.clamp(0.0, 255.0) as u8
						};
						pixels[idx] = blend(cr, pixels[idx]);
						pixels[idx + 1] = blend(cg, pixels[idx + 1]);
						pixels[idx + 2] = blend(cb, pixels[idx + 2]);
						pixels[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
					}
				}
			}
		}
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
			canvas::Event::Window(iced::window::Event::RedrawRequested(_)) if self.is_playing => {
				return Some(canvas::Action::request_redraw());
			}
			_ => {}
		}

		let cursor_position = cursor.position_in(bounds)?;

		match event {
			canvas::Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
				match delta {
					mouse::ScrollDelta::Lines { y, .. } | mouse::ScrollDelta::Pixels { y, .. } => {
						let zoom_sensitivity = 0.02;
						let new_zoom = (self.zoom + y * zoom_sensitivity).clamp(0.2, 5.0);
						if (new_zoom - self.zoom).abs() > 0.001 {
							return Some(canvas::Action::publish(WaveformOutput::Zoom(new_zoom)).and_capture());
						}
					}
				}
				None
			}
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
						let target_beat_width = 128.0 * self.zoom;
						let bpm = if self.bpm > 0.0 { self.bpm } else { 120.0 };
						let pixels_per_second = target_beat_width * (bpm / 60.0);
						let sensitivity = if pixels_per_second > 0.0 {
							1.0 / pixels_per_second
						} else {
							0.005
						};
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
		state: &Self::State,
		renderer: &iced::Renderer,
		_theme: &Theme,
		bounds: Rectangle,
		_cursor: mouse::Cursor,
	) -> Vec<Geometry> {
		let width = bounds.width.max(1.0).round() as u32;
		let height = bounds.height.max(1.0).round() as u32;

		let handle = {
			let mut pixels = state.pixels.borrow_mut();
			self.bake_viewport(&mut pixels, width, height);
			iced::widget::image::Handle::from_rgba(width, height, pixels.clone())
		};

		let mut frame = canvas::Frame::new(renderer, bounds.size());
		let img = iced::advanced::image::Image::new(handle)
			.filter_method(iced::advanced::image::FilterMethod::Nearest)
			.snap(false);
		frame.draw_image(
			Rectangle::new(Point::ORIGIN, Size::new(width as f32, height as f32)),
			img,
		);

		vec![frame.into_geometry()]
	}
}

/// 曲全体を圧縮表示する俯瞰波形（クリック／ドラッグでシーク）。
///
/// `data` は予めダウンサンプル済みの短い配列を渡すこと（毎フレーム全波形を渡さない）。
pub struct OverviewWaveform<'a> {
	data: &'a [analysis::WaveformPoint],
	full_len: usize,
	cursor: Arc<AtomicU64>,
	duration_frames: f64,
	bpm: f32,
	sample_rate: u32,
	zoom: f32,
	is_playing: bool,
	cache: &'a Cache,
}

pub const OVERVIEW_POINTS: usize = 2048;

/// 俯瞰表示用にピーク保持で間引く。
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
		cursor: Arc<AtomicU64>,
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
			cursor,
			duration_frames,
			bpm,
			sample_rate,
			zoom,
			is_playing,
			cache,
		}
	}

	fn pos(&self) -> f32 {
		playhead_ratio(&self.cursor, self.duration_frames) as f32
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
		if matches!(
			event,
			canvas::Event::Window(iced::window::Event::RedrawRequested(_))
		) && self.is_playing
		{
			return Some(canvas::Action::request_redraw());
		}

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
