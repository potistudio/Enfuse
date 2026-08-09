use iced::mouse;
use iced::widget::canvas::{self, Geometry};
use iced::{Color, Point, Rectangle, Size, Theme};

pub struct Spectrum<'a> {
	pub data: &'a [f32],
}

impl<'a, Message> canvas::Program<Message> for Spectrum<'a> {
	type State = ();

	fn draw(
		&self,
		_state: &Self::State,
		renderer: &iced::Renderer,
		_theme: &Theme,
		bounds: Rectangle,
		_cursor: mouse::Cursor,
	) -> Vec<Geometry> {
		let mut frame = canvas::Frame::new(renderer, bounds.size());
		frame.fill_rectangle(Point::ORIGIN, bounds.size(), Color::from_rgba(0.0, 0.0, 0.0, 0.9));

		let width = bounds.width;
		let height = bounds.height;
		let data_len = self.data.len();

		if data_len > 0 {
			// Bars instead of 128 stroked path segments (much cheaper tessellation).
			const NUM_BARS: usize = 64;
			let nyquist = 22050.0f32;
			let min_freq = 20.0f32;
			let max_freq = 20000.0f32;
			let min_log = min_freq.ln();
			let max_log = max_freq.ln();
			let log_width = max_log - min_log;
			let norm_factor = 1.0 / (data_len as f32);
			let bar_w = width / NUM_BARS as f32;

			for i in 0..NUM_BARS {
				let t = i as f32 / NUM_BARS as f32;
				let t_next = (i as f32 + 1.0) / NUM_BARS as f32;
				let f_start = (min_log + t * log_width).exp();
				let f_end = (min_log + t_next * log_width).exp();

				let start_idx = (f_start / nyquist * data_len as f32).floor() as usize;
				let end_idx = (f_end / nyquist * data_len as f32).ceil() as usize;
				let start_idx = start_idx.clamp(0, data_len - 1);
				let end_idx = end_idx.clamp(start_idx + 1, data_len);

				let mut sum = 0.0;
				for j in start_idx..end_idx {
					sum += self.data[j];
				}
				let count = (end_idx - start_idx) as f32;
				let avg = if count > 0.0 { sum / count } else { 0.0 };

				let amp = avg * norm_factor;
				let db = 20.0 * amp.max(1e-6).log10();
				let normalized = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
				let bar_h = normalized * height;

				let (r, g, b) = if t < 0.5 {
					(1.0 - t * 2.0, t * 2.0, 0.0)
				} else {
					(0.0, 1.0 - (t - 0.5) * 2.0, (t - 0.5) * 2.0)
				};

				frame.fill_rectangle(
					Point::new(i as f32 * bar_w, height - bar_h),
					Size::new(bar_w.max(1.0), bar_h.max(1.0)),
					Color::from_rgb(r, g, b),
				);
			}
		}

		vec![frame.into_geometry()]
	}
}
