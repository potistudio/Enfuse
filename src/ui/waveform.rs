use crate::analysis;
use iced::mouse;
use iced::widget::canvas::{self, Cache, Geometry};
use iced::{Color, Point, Rectangle, Size, Theme};

const CENTER_LINE_COLOR: Color = Color::from_rgba(1.0, 1.0, 1.0, 1.0);
const BEAT_GRID_COLOR: Color = Color::from_rgba(1.0, 1.0, 1.0, 0.3); // 通常の拍（薄め）
const BAR_GRID_COLOR: Color = Color::from_rgba(1.0, 1.0, 1.0, 0.7); // 小節の最初の拍（強調）

/// Raster height for the prebaked detail waveform strip.
pub const WAVEFORM_IMAGE_HEIGHT: u32 = 100;
/// Cap strip width so memory stays bounded (~6.5MB RGBA at max).
const WAVEFORM_IMAGE_MAX_WIDTH: u32 = 16384;

#[derive(Debug, Clone, Copy)]
pub enum WaveformOutput {
	Seek(f32),
	Scratch(f32),
	Zoom(f32),
	Released,
}

#[derive(Debug, Clone, Copy, Default)]
pub enum WaveformState {
	#[default]
	Idle,
	Dragging {
		last_x: f32,
		last_time: std::time::Instant,
	},
}

/// Bake the full-track waveform into a single RGBA image (1 column ≈ peak of a data slice).
/// Drawn each frame via `draw_image` (one textured quad) instead of hundreds of canvas rects.
pub fn rasterize_waveform(data: &[analysis::WaveformPoint]) -> Option<iced::widget::image::Handle> {
	if data.is_empty() {
		return None;
	}

	let width = (data.len() as u32).min(WAVEFORM_IMAGE_MAX_WIDTH).max(1);
	let height = WAVEFORM_IMAGE_HEIGHT;
	let mid_y = height as f32 / 2.0;
	let mut pixels = vec![0u8; (width * height * 4) as usize];

	for px in pixels.chunks_exact_mut(4) {
		px[0] = 0;
		px[1] = 0;
		px[2] = 0;
		px[3] = 51; // ~0.2 alpha over black UI
	}

	for x in 0..width {
		let t0 = x as f32 / width as f32;
		let t1 = (x + 1) as f32 / width as f32;
		let i0 = ((t0 * data.len() as f32) as usize).min(data.len() - 1);
		let i1 = ((t1 * data.len() as f32) as usize).min(data.len()).max(i0 + 1);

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
		if n <= 0.0 {
			continue;
		}
		r /= n;
		g /= n;
		b /= n;

		let amp = (peak * mid_y).max(1.0);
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

	Some(iced::widget::image::Handle::from_rgba(width, height, pixels))
}

pub struct Waveform<'a> {
	data_len: usize,
	image: Option<&'a iced::widget::image::Handle>,
	pos: f32,
	bpm: f32,
	beat_offset: f32,
	sample_rate: u32,
	zoom: f32,
	is_playing: bool,
}

impl<'a> Waveform<'a> {
	pub fn new(
		data_len: usize,
		image: Option<&'a iced::widget::image::Handle>,
		pos: f32,
		bpm: f32,
		beat_offset: f32,
		sample_rate: u32,
		zoom: f32,
		is_playing: bool,
	) -> Self {
		Self {
			data_len,
			image,
			pos,
			bpm,
			beat_offset,
			sample_rate,
			zoom,
			is_playing,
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
		let cursor_position = cursor.position_in(bounds)?;

		match event {
			// Keep the vsync redraw loop alive while the playhead is moving.
			canvas::Event::Window(iced::window::Event::RedrawRequested(_)) if self.is_playing => {
				Some(canvas::Action::request_redraw())
			}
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
				*state = WaveformState::Dragging {
					last_x: cursor_position.x,
					last_time: std::time::Instant::now(),
				};

				if self.data_len > 0 {
					Some(canvas::Action::publish(WaveformOutput::Scratch(0.0)).and_capture())
				} else {
					Some(canvas::Action::capture())
				}
			}
			canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
				*state = WaveformState::Idle;
				Some(canvas::Action::publish(WaveformOutput::Released).and_capture())
			}
			canvas::Event::Mouse(mouse::Event::CursorMoved { .. }) => {
				if let WaveformState::Dragging { last_x, last_time } = *state {
					let now = std::time::Instant::now();
					let dt = now.duration_since(last_time).as_secs_f32();

					if dt > 0.001 {
						let dx = cursor_position.x - last_x;

						let target_beat_width = 128.0 * self.zoom;
						let bpm = if self.bpm > 0.0 { self.bpm } else { 120.0 };
						let pixels_per_second = target_beat_width * (bpm / 60.0);

						let sensitivity = if pixels_per_second > 0.0 {
							1.0 / pixels_per_second
						} else {
							0.005
						};

						let speed = -(dx / dt) * sensitivity;

						*state = WaveformState::Dragging {
							last_x: cursor_position.x,
							last_time: now,
						};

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
		let center_x = width / 2.0;

		if self.data_len > 0 {
			let count = self.data_len as f32;
			let current_index = self.pos * count;

			const PIXELS_PER_BAR: f32 = 1.0;
			let target_beat_width = 128.0 * self.zoom;
			let samples_per_point = 64.0;

			let data_step = if self.bpm > 0.0 && self.sample_rate > 0 {
				let samples_per_beat = (60.0 / self.bpm) * self.sample_rate as f32;
				let points_per_beat = samples_per_beat / samples_per_point;
				(points_per_beat / target_beat_width) * PIXELS_PER_BAR
			} else {
				0.75 / self.zoom
			};

			let pixels_per_point = if data_step > 0.0 {
				PIXELS_PER_BAR / data_step
			} else {
				0.0
			};

			if pixels_per_point > 0.0 {
				if let Some(handle) = self.image {
					let track_px = count * pixels_per_point;
					let x = center_x - current_index * pixels_per_point;
					let img = iced::advanced::image::Image::new(handle.clone())
						.filter_method(iced::advanced::image::FilterMethod::Linear)
						.snap(false);
					frame.draw_image(
						Rectangle::new(Point::new(x, 0.0), Size::new(track_px, height)),
						img,
					);
				}

				frame.fill_rectangle(Point::new(center_x, 0.0), Size::new(2.0, height), CENTER_LINE_COLOR);

				if self.bpm > 0.0 {
					let visible_width = width / 2.0;
					let visible_points = (visible_width / pixels_per_point).ceil() as usize + 2;

					let samples_per_beat = (60.0 / self.bpm) * self.sample_rate as f32;
					let points_per_beat = samples_per_beat / samples_per_point;
					let beat_offset_in_points = self.beat_offset * self.sample_rate as f32 / samples_per_point;

					let min_index = current_index - visible_points as f32;
					let max_index = current_index + visible_points as f32;

					let start_beat = ((min_index - beat_offset_in_points) / points_per_beat).ceil() as i32;
					let end_beat = ((max_index - beat_offset_in_points) / points_per_beat).floor() as i32;

					for beat in start_beat..=end_beat {
						let beat_index = beat_offset_in_points + beat as f32 * points_per_beat;
						let x = center_x + (beat_index - current_index) * pixels_per_point;

						let is_bar_start = beat.rem_euclid(4) == 0;
						let (line_width, color) = if is_bar_start {
							(2.0, BAR_GRID_COLOR)
						} else {
							(1.0, BEAT_GRID_COLOR)
						};

						frame.fill_rectangle(
							Point::new(x - line_width / 2.0, 0.0),
							Size::new(line_width, height),
							color,
						);
					}
				}
			}
		}

		vec![frame.into_geometry()]
	}
}

/// 曲全体を圧縮表示する俯瞰波形（クリック／ドラッグでシーク）。
///
/// `data` は予めダウンサンプル済みの短い配列を渡すこと（毎フレーム全波形を渡さない）。
pub struct OverviewWaveform<'a> {
	data: &'a [analysis::WaveformPoint],
	/// 元波形点数（詳細ビューの可視範囲計算用）
	full_len: usize,
	pos: f32,
	bpm: f32,
	sample_rate: u32,
	zoom: f32,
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
		pos: f32,
		bpm: f32,
		sample_rate: u32,
		zoom: f32,
		cache: &'a Cache,
	) -> Self {
		Self {
			data,
			full_len,
			pos,
			bpm,
			sample_rate,
			zoom,
			cache,
		}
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
			let left = ((self.pos - half) * width).clamp(0.0, width);
			let right = ((self.pos + half) * width).clamp(0.0, width);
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

		let play_x = self.pos.clamp(0.0, 1.0) * width;
		overlay.fill_rectangle(
			Point::new(play_x - 1.0, 0.0),
			Size::new(2.0, height),
			Color::from_rgba(1.0, 1.0, 1.0, 0.95),
		);

		vec![bars, overlay.into_geometry()]
	}
}
