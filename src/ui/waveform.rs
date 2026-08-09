use crate::analysis;
use crate::audio::{self, VisualClock};
use iced::mouse;
use iced::widget::canvas::{self, Cache, Geometry};
use iced::widget::image::Handle;
use iced::{Color, Point, Rectangle, Size, Theme};
use std::cell::RefCell;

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

/// Cached RGBA strip of the waveform at 1px/column. Scrolling only translates the
/// image; rebuild when the playhead nears the strip edge or zoom/data changes.
#[derive(Default)]
struct WaveformTileStrip {
	handle: Option<Handle>,
	/// World X (pixels) of the strip's left edge: `index * pixels_per_point`.
	origin_px: f64,
	strip_w: u32,
	strip_h: u32,
	zoom_bits: u32,
	data_key: usize,
	sample_rate: u32,
	channels: u16,
}

impl WaveformTileStrip {
	fn sync(
		&mut self,
		data: &[analysis::WaveformPoint],
		ppp: f64,
		playhead_index: f64,
		viewport_w: f32,
		viewport_h: f32,
		zoom: f32,
		sample_rate: u32,
		channels: u16,
		wrap: bool,
	) {
		if data.is_empty() || ppp <= 0.0 || viewport_w <= 0.0 || viewport_h <= 0.0 {
			self.handle = None;
			return;
		}

		let vw = viewport_w.ceil().max(1.0);
		let vh = viewport_h.ceil().max(1.0) as u32;
		// 4× viewport → rebuild only every few seconds at normal scroll speed.
		let strip_w = ((vw * 4.0).ceil() as u32).max(64);
		let playhead_px = playhead_index * ppp;
		let left = playhead_px - vw as f64 * 0.5;
		let right = playhead_px + vw as f64 * 0.5;
		let margin = vw as f64 * 0.35;
		let data_key = data.as_ptr() as usize;

		let stale = self.handle.is_none()
			|| self.strip_h != vh
			|| self.strip_w != strip_w
			|| self.zoom_bits != zoom.to_bits()
			|| self.data_key != data_key
			|| self.sample_rate != sample_rate
			|| self.channels != channels
			|| left < self.origin_px + margin
			|| right > self.origin_px + self.strip_w as f64 - margin;

		if !stale {
			return;
		}

		self.origin_px = playhead_px - strip_w as f64 * 0.5;
		self.strip_w = strip_w;
		self.strip_h = vh;
		self.zoom_bits = zoom.to_bits();
		self.data_key = data_key;
		self.sample_rate = sample_rate;
		self.channels = channels;
		self.handle = Some(rasterize_waveform_strip(
			data,
			ppp,
			self.origin_px,
			strip_w,
			vh,
			wrap,
		));
	}

	fn draw_offset(&self, playhead_index: f64, ppp: f64, viewport_w: f32) -> f32 {
		let playhead_px = playhead_index * ppp;
		(self.origin_px - (playhead_px - viewport_w as f64 * 0.5)) as f32
	}
}

fn rasterize_waveform_strip(
	data: &[analysis::WaveformPoint],
	ppp: f64,
	origin_px: f64,
	strip_w: u32,
	strip_h: u32,
	wrap: bool,
) -> Handle {
	let mut pixels = vec![0u8; (strip_w * strip_h * 4) as usize];
	let mid_y = strip_h as f32 * 0.5;
	let y_scale = (mid_y - 1.0).max(1.0);
	let count = data.len();
	let data_step = 1.0 / ppp;

	for x in 0..strip_w {
		let index_center = (origin_px + x as f64 + 0.5) / ppp;
		let (lo, hi, color) = column_envelope(data, index_center, data_step, count, wrap);
		let y_top = (mid_y - hi.clamp(-1.0, 1.0) * y_scale).clamp(0.0, strip_h as f32 - 1.0);
		let y_bot = (mid_y - lo.clamp(-1.0, 1.0) * y_scale).clamp(0.0, strip_h as f32 - 1.0);
		let y0 = y_top.min(y_bot).floor() as u32;
		let y1 = y_top.max(y_bot).ceil().min(strip_h as f32 - 1.0) as u32;
		let r = (color[0].clamp(0.0, 1.0) * 255.0) as u8;
		let g = (color[1].clamp(0.0, 1.0) * 255.0) as u8;
		let b = (color[2].clamp(0.0, 1.0) * 255.0) as u8;
		for y in y0..=y1 {
			let i = ((y * strip_w + x) * 4) as usize;
			pixels[i] = r;
			pixels[i + 1] = g;
			pixels[i + 2] = b;
			pixels[i + 3] = 255;
		}
	}

	Handle::from_rgba(strip_w, strip_h, pixels)
}

fn column_envelope(
	data: &[analysis::WaveformPoint],
	index_center: f64,
	data_step: f64,
	count: usize,
	wrap: bool,
) -> (f32, f32, [f32; 3]) {
	if count == 0 {
		return (0.0, 0.0, [0.3, 0.3, 0.3]);
	}

	let (i0, i1) = if wrap {
		let i0 = index_center - data_step * 0.5;
		let i1 = index_center + data_step * 0.5;
		let start = i0.floor() as i64;
		let end = i1.ceil() as i64;
		(start, end.max(start + 1))
	} else {
		let i0 = (index_center - data_step * 0.5).floor().max(0.0) as i64;
		let i1 = (index_center + data_step * 0.5)
			.ceil()
			.min(count as f64)
			.max(i0 as f64 + 1.0) as i64;
		(i0, i1)
	};

	let mut lo = f32::INFINITY;
	let mut hi = f32::NEG_INFINITY;
	let mut best_color = [0.5f32, 0.5, 0.5];
	let mut best_amp = -1.0f32;
	let mut any = false;
	for i in i0..i1 {
		let idx = if wrap {
			i.rem_euclid(count as i64) as usize
		} else if i < 0 || i as usize >= count {
			continue;
		} else {
			i as usize
		};
		any = true;
		let p = &data[idx];
		lo = lo.min(p.min);
		hi = hi.max(p.max);
		let amp = p.min.abs().max(p.max.abs());
		if amp >= best_amp {
			best_amp = amp;
			best_color = p.color;
		}
	}
	if !any {
		return (0.0, 0.0, [0.3, 0.3, 0.3]);
	}
	(lo, hi, best_color)
}

pub struct WaveformState {
	drag: Option<Drag>,
	tiles: RefCell<WaveformTileStrip>,
}

impl Default for WaveformState {
	fn default() -> Self {
		Self {
			drag: None,
			tiles: RefCell::new(WaveformTileStrip::default()),
		}
	}
}

fn playhead_ratio(clock: &VisualClock, duration_frames: f64) -> f64 {
	if duration_frames <= 0.0 {
		return 0.0;
	}
	(clock.frames() / duration_frames).clamp(0.0, 1.0)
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
	clock: VisualClock,
	bpm: f32,
	beat_offset: f32,
	channels: u16,
	zoom: f32,
	is_playing: bool,
}

impl<'a> Waveform<'a> {
	pub fn new(
		data: &'a [analysis::WaveformPoint],
		clock: VisualClock,
		bpm: f32,
		beat_offset: f32,
		channels: u16,
		zoom: f32,
		is_playing: bool,
	) -> Self {
		Self {
			data,
			clock,
			bpm,
			beat_offset,
			channels,
			zoom,
			is_playing,
		}
	}

	fn playhead_index(&self) -> f64 {
		let fpp = frames_per_point(self.channels);
		let mut idx = self.clock.frames() / fpp;
		if audio::dummy_scroll_enabled() && !self.data.is_empty() {
			idx %= self.data.len() as f64;
		}
		idx
	}

	fn pixels_per_point(&self) -> f64 {
		pixels_per_point(self.channels, self.clock.sample_rate, self.zoom)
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
			canvas::Event::Mouse(mouse::Event::WheelScrolled { delta }) => match delta {
				mouse::ScrollDelta::Lines { y, .. } | mouse::ScrollDelta::Pixels { y, .. } => {
					let new_zoom = (self.zoom + *y * 0.02).clamp(0.2, 5.0);
					if (new_zoom - self.zoom).abs() > 0.001 {
						state.tiles.borrow_mut().handle = None;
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
		state: &Self::State,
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

		if !self.data.is_empty() && ppp > 0.0 && width > 0.0 && height > 0.0 {
			let current_index = self.playhead_index();
			let center_x = width / 2.0;
			let frames_per_point = frames_per_point(self.channels);
			let wrap = audio::dummy_scroll_enabled();

			{
				let mut tiles = state.tiles.borrow_mut();
				tiles.sync(
					self.data,
					ppp,
					current_index,
					width,
					height,
					self.zoom,
					self.clock.sample_rate,
					self.channels,
					wrap,
				);
				if let Some(handle) = tiles.handle.clone() {
					let offset = tiles.draw_offset(current_index, ppp, width);
					frame.with_clip(Rectangle::new(Point::ORIGIN, bounds.size()), |frame| {
						frame.draw_image(
							Rectangle::new(
								Point::new(offset, 0.0),
								Size::new(tiles.strip_w as f32, tiles.strip_h as f32),
							),
							&handle,
						);
					});
				}
			}

			frame.fill_rectangle(
				Point::new(center_x - 1.0, 0.0),
				Size::new(2.0, height),
				CENTER_LINE_COLOR,
			);

			if self.bpm > 0.0 {
				let frames_per_beat = (60.0 / self.bpm as f64) * self.clock.sample_rate as f64;
				let points_per_beat = frames_per_beat / frames_per_point;
				let beat_offset_in_points =
					self.beat_offset as f64 * self.clock.sample_rate as f64 / frames_per_point;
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
	clock: VisualClock,
	duration_frames: f64,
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
		clock: VisualClock,
		duration_frames: f64,
		channels: u16,
		zoom: f32,
		is_playing: bool,
		cache: &'a Cache,
	) -> Self {
		Self {
			data,
			full_len,
			clock,
			duration_frames,
			channels,
			zoom,
			is_playing,
			cache,
		}
	}

	fn pos(&self) -> f32 {
		playhead_ratio(&self.clock, self.duration_frames) as f32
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
			canvas::Event::Window(iced::window::Event::RedrawRequested(_)) if self.is_playing => {
				return Some(canvas::Action::request_redraw());
			}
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
			pixels_per_point(self.channels, self.clock.sample_rate, self.zoom) as f32;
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
