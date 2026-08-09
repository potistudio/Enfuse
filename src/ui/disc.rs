use crate::audio::visual_playhead_frames;
use iced::mouse;
use iced::widget::canvas::{self, Cache, Geometry, Path};
use iced::{Color, Point, Rectangle, Theme};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64};

/// 回転ディスクの描画色
const DISC_COLOR: Color = Color::from_rgba(0.918, 0.918, 0.918, 1.0);
const LABEL_COLOR: Color = Color::from_rgba(0.3, 0.3, 0.3, 1.0);

pub struct RotatingDisc<'a> {
	anchor: Arc<AtomicU64>,
	anchor_ns: Arc<AtomicU64>,
	speed: Arc<AtomicU32>,
	duration_frames: f64,
	sample_rate: u32,
	bpm_prev: f32,
	bpm: f32,
	bpm_anim: f32,
	is_playing: bool,
	cache: &'a Cache,
}

impl<'a> RotatingDisc<'a> {
	pub fn new(
		anchor: Arc<AtomicU64>,
		anchor_ns: Arc<AtomicU64>,
		speed: Arc<AtomicU32>,
		duration_frames: f64,
		sample_rate: u32,
		bpm_prev: f32,
		bpm: f32,
		bpm_anim: f32,
		is_playing: bool,
		cache: &'a Cache,
	) -> Self {
		Self {
			anchor,
			anchor_ns,
			speed,
			duration_frames,
			sample_rate,
			bpm_prev,
			bpm,
			bpm_anim,
			is_playing,
			cache,
		}
	}

	fn rotation(&self) -> f32 {
		if self.duration_frames <= 0.0 {
			return 0.0;
		}
		let pos = visual_playhead_frames(
			&self.anchor,
			&self.anchor_ns,
			&self.speed,
			self.sample_rate,
			self.is_playing,
		) / self.duration_frames;
		(pos.clamp(0.0, 1.0) as f32) * std::f32::consts::PI * 20.0
	}
}

impl<'a> canvas::Program<()> for RotatingDisc<'a> {
	type State = ();

	fn update(
		&self,
		_state: &mut Self::State,
		event: &canvas::Event,
		_bounds: Rectangle,
		_cursor: mouse::Cursor,
	) -> Option<canvas::Action<()>> {
		if matches!(
			event,
			canvas::Event::Window(iced::window::Event::RedrawRequested(_))
		) && (self.is_playing || self.bpm_anim < 1.0)
		{
			return Some(canvas::Action::request_redraw());
		}
		None
	}

	fn draw(
		&self,
		_state: &Self::State,
		renderer: &iced::Renderer,
		_theme: &Theme,
		bounds: Rectangle,
		_cursor: mouse::Cursor,
	) -> Vec<Geometry> {
		if self.bpm_anim < 1.0 {
			self.cache.clear();
		}

		let body = self.cache.draw(renderer, bounds.size(), |frame| {
			let size = bounds.width.min(bounds.height);
			let center = Point::new(bounds.width / 2.0, bounds.height / 2.0);
			let radius = size / 2.0 - 2.0;

			let disc = Path::circle(center, radius);
			frame.stroke(
				&disc,
				canvas::Stroke {
					style: canvas::Style::Solid(DISC_COLOR),
					width: 2.0,
					..canvas::Stroke::default()
				},
			);

			let label_radius = radius * 0.35;
			let label = Path::circle(center, label_radius);
			frame.fill(&label, LABEL_COLOR);

			let hole_radius = radius * 0.05;
			let hole = Path::circle(center, hole_radius);
			frame.fill(&hole, Color::BLACK);

			if self.bpm > 0.0 || self.bpm_prev > 0.0 {
				let progress = self.bpm_anim.clamp(0.0, 1.0);
				let eased = 1.0 - (1.0 - progress) * (1.0 - progress);
				let travel = label_radius * 0.9;

				if self.bpm_prev > 0.0 && progress < 1.0 {
					frame.fill_text(canvas::Text {
						content: format!("{:.0}", self.bpm_prev),
						position: Point::new(
							center.x,
							center.y - label_radius * 0.25 - eased * travel,
						),
						color: Color::from_rgba(1.0, 1.0, 1.0, 1.0 - eased),
						size: iced::Pixels(label_radius * 0.75),
						align_x: iced::widget::text::Alignment::Center,
						align_y: iced::alignment::Vertical::Center,
						..canvas::Text::default()
					});
				}

				if self.bpm > 0.0 {
					frame.fill_text(canvas::Text {
						content: format!("{:.0}", self.bpm),
						position: Point::new(
							center.x,
							center.y - label_radius * 0.25 + (1.0 - eased) * travel,
						),
						color: Color::from_rgba(1.0, 1.0, 1.0, eased),
						size: iced::Pixels(label_radius * 0.75),
						align_x: iced::widget::text::Alignment::Center,
						align_y: iced::alignment::Vertical::Center,
						..canvas::Text::default()
					});
					frame.fill_text(canvas::Text {
						content: "BPM".to_string(),
						position: Point::new(center.x, center.y + label_radius * 0.55),
						color: Color::from_rgba(1.0, 1.0, 1.0, 0.7 * eased),
						size: iced::Pixels(label_radius * 0.3),
						align_x: iced::widget::text::Alignment::Center,
						align_y: iced::alignment::Vertical::Center,
						..canvas::Text::default()
					});
				}
			}
		});

		let rotation = self.rotation();
		let mut markers = canvas::Frame::new(renderer, bounds.size());
		let size = bounds.width.min(bounds.height);
		let center = Point::new(bounds.width / 2.0, bounds.height / 2.0);
		let radius = size / 2.0 - 2.0;
		let marker_angles = [
			rotation * 10.0,
			rotation * 10.0 + std::f32::consts::PI / 1.5,
			rotation * 10.0 - std::f32::consts::PI / 1.5,
		];
		let marker_start = radius * 0.25;
		let marker_end = radius * 0.75;

		for &marker_angle in &marker_angles {
			let start_x = center.x + marker_start * marker_angle.cos();
			let start_y = center.y + marker_start * marker_angle.sin();
			let end_x = center.x + marker_end * marker_angle.cos();
			let end_y = center.y + marker_end * marker_angle.sin();

			let marker = Path::new(|b| {
				b.move_to(Point::new(start_x, start_y));
				b.line_to(Point::new(end_x, end_y));
			});

			markers.stroke(
				&marker,
				canvas::Stroke {
					style: canvas::Style::Solid(DISC_COLOR),
					width: 3.0,
					line_cap: canvas::LineCap::Round,
					..canvas::Stroke::default()
				},
			);
		}

		vec![body, markers.into_geometry()]
	}
}
