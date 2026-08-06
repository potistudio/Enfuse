use iced::widget::{button, column, container, row, scrollable, text, text_input};
use iced::{Color, Element, Length, Theme};

use crate::app::Message;
use crate::library::Track;

pub const PANEL_HEIGHT: f32 = 200.0;

pub struct BrowserView<'a> {
	pub tracks: &'a [Track],
	pub search: &'a str,
	pub selected: Option<usize>,
	pub scanning: bool,
	pub scan_count: usize,
}

pub fn view(state: BrowserView<'_>) -> Element<'_, Message> {
	let query = state.search.trim().to_lowercase();
	let filtered: Vec<(usize, &Track)> = state
		.tracks
		.iter()
		.enumerate()
		.filter(|(_, t)| {
			if query.is_empty() {
				return true;
			}
			let file = t
				.path
				.file_name()
				.and_then(|n| n.to_str())
				.unwrap_or("")
				.to_lowercase();
			t.title.to_lowercase().contains(&query)
				|| t.artist.to_lowercase().contains(&query)
				|| file.contains(&query)
		})
		.map(|(_, t)| t)
		.enumerate()
		.collect();

	let display_count = if query.is_empty() {
		state.tracks.len()
	} else {
		filtered.len()
	};

	let status = if state.scanning {
		format!("Scanning… {} tracks", state.scan_count)
	} else {
		format!("{} tracks", display_count)
	};

	let toolbar = row![
		button("ADD FOLDER")
			.on_press(Message::BrowserAddFolder)
			.style(toolbar_button_style),
		button("RESCAN")
			.on_press(Message::BrowserRescan)
			.style(toolbar_button_style),
		text_input("Search title / artist / file…", state.search)
			.on_input(Message::BrowserSearch)
			.padding(6)
			.width(Length::FillPortion(3)),
		button("LOAD A")
			.on_press(Message::BrowserLoad(0))
			.style(toolbar_button_style),
		button("LOAD B")
			.on_press(Message::BrowserLoad(1))
			.style(toolbar_button_style),
		text(status).size(12).color(Color::from_rgb8(140, 140, 140)),
	]
	.spacing(8)
	.align_y(iced::Alignment::Center)
	.padding([6, 10]);

	let list: Element<'_, Message> = if filtered.is_empty() {
		container(
			text(if state.scanning {
				"Scanning folders…"
			} else {
				"No tracks — ADD FOLDER to scan a music directory"
			})
			.size(13)
			.color(Color::from_rgb8(120, 120, 120)),
		)
		.width(Length::Fill)
		.height(Length::Fill)
		.center_x(Length::Fill)
		.center_y(Length::Fill)
		.into()
	} else {
		let rows: Vec<Element<'_, Message>> = filtered
			.iter()
			.map(|(i, track)| track_row(*i, track, state.selected == Some(*i)))
			.collect();

		scrollable(column(rows).spacing(1).width(Length::Fill))
			.height(Length::Fill)
			.width(Length::Fill)
			.into()
	};

	container(column![toolbar, list].spacing(4))
		.width(Length::Fill)
		.height(Length::Fixed(PANEL_HEIGHT))
		.style(panel_style)
		.into()
}

fn track_row<'a>(index: usize, track: &'a Track, selected: bool) -> Element<'a, Message> {
	let artist = if track.artist.is_empty() {
		"—"
	} else {
		track.artist.as_str()
	};

	let content = row![
		text(&track.title)
			.size(13)
			.color(if selected {
				Color::WHITE
			} else {
				Color::from_rgb8(220, 220, 220)
			})
			.width(Length::FillPortion(3)),
		text(artist)
			.size(12)
			.color(if selected {
				Color::from_rgb8(200, 210, 240)
			} else {
				Color::from_rgb8(130, 130, 130)
			})
			.width(Length::FillPortion(2)),
	]
	.spacing(12)
	.padding([4, 10]);

	button(content)
		.on_press(Message::BrowserSelect(index))
		.style(move |theme, status| row_button_style(theme, status, selected))
		.width(Length::Fill)
		.into()
}

fn panel_style(_theme: &Theme) -> container::Style {
	container::Style {
		background: Some(iced::Background::Color(Color::from_rgb8(14, 14, 14))),
		border: iced::Border {
			color: Color::from_rgb8(40, 40, 40),
			width: 1.0,
			radius: 0.0.into(),
		},
		..container::Style::default()
	}
}

fn toolbar_button_style(_theme: &Theme, status: button::Status) -> button::Style {
	let border_color = match status {
		button::Status::Active => Color::from_rgb8(100, 100, 100),
		button::Status::Hovered => Color::from_rgb8(180, 180, 180),
		button::Status::Pressed => Color::from_rgb8(60, 60, 60),
		button::Status::Disabled => Color::from_rgb8(50, 50, 50),
	};

	button::Style {
		background: Some(iced::Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.4))),
		text_color: border_color,
		border: iced::Border {
			color: border_color,
			width: 1.0,
			radius: 4.0.into(),
		},
		shadow: iced::Shadow::default(),
		snap: false,
	}
}

fn row_button_style(_theme: &Theme, status: button::Status, selected: bool) -> button::Style {
	let bg = if selected {
		Color::from_rgb8(100, 149, 237)
	} else {
		match status {
			button::Status::Hovered => Color::from_rgb8(28, 28, 28),
			_ => Color::from_rgba(0.0, 0.0, 0.0, 0.0),
		}
	};

	button::Style {
		background: Some(iced::Background::Color(bg)),
		text_color: Color::WHITE,
		border: iced::Border {
			color: Color::TRANSPARENT,
			width: 0.0,
			radius: 2.0.into(),
		},
		shadow: iced::Shadow::default(),
		snap: false,
	}
}
