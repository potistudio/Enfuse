//! Iceberg dark palette (cocopon/iceberg.vim).
use iced::Color;

pub const BG: Color = Color::from_rgb8(0x16, 0x18, 0x21);
pub const BG_ALT: Color = Color::from_rgb8(0x1e, 0x21, 0x32);
pub const BG_DARK: Color = Color::from_rgb8(0x0f, 0x11, 0x17);
pub const BG_FLOAT: Color = Color::from_rgb8(0x2a, 0x2f, 0x41);

pub const FG: Color = Color::from_rgb8(0xc6, 0xc8, 0xd1);
pub const FG_BRIGHT: Color = Color::from_rgb8(0xd2, 0xd4, 0xde);
pub const COMMENT: Color = Color::from_rgb8(0x6b, 0x70, 0x89);

pub const RED: Color = Color::from_rgb8(0xe2, 0x78, 0x78);
pub const GREEN: Color = Color::from_rgb8(0xb4, 0xbe, 0x82);
pub const ORANGE: Color = Color::from_rgb8(0xe2, 0xa4, 0x78);
pub const BLUE: Color = Color::from_rgb8(0x84, 0xa0, 0xc6);
pub const CYAN: Color = Color::from_rgb8(0x89, 0xb8, 0xc2);

pub const BORDER: Color = Color::from_rgb8(0x3d, 0x42, 0x5b);
pub const BORDER_DIM: Color = Color::from_rgb8(0x2e, 0x31, 0x3f);

pub fn iced_palette() -> iced::theme::Palette {
	iced::theme::Palette {
		background: BG,
		text: FG,
		primary: BLUE,
		success: GREEN,
		warning: ORANGE,
		danger: RED,
	}
}

/// Spectral color for waveforms (bass→highs) using Iceberg stops.
pub fn spectral_rgb(t: f32) -> [f32; 3] {
	const STOPS: [[f32; 3]; 5] = [
		[226.0 / 255.0, 120.0 / 255.0, 120.0 / 255.0], // red
		[226.0 / 255.0, 164.0 / 255.0, 120.0 / 255.0], // orange
		[180.0 / 255.0, 190.0 / 255.0, 130.0 / 255.0], // green
		[137.0 / 255.0, 184.0 / 255.0, 194.0 / 255.0], // cyan
		[132.0 / 255.0, 160.0 / 255.0, 198.0 / 255.0], // blue
	];
	let t = t.clamp(0.0, 1.0) * (STOPS.len() as f32 - 1.0);
	let i = t.floor() as usize;
	let f = t - i as f32;
	let a = STOPS[i.min(STOPS.len() - 1)];
	let b = STOPS[(i + 1).min(STOPS.len() - 1)];
	[
		a[0] + (b[0] - a[0]) * f,
		a[1] + (b[1] - a[1]) * f,
		a[2] + (b[2] - a[2]) * f,
	]
}
