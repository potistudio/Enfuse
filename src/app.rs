use iced::futures::SinkExt;
use iced::widget::canvas::{Cache, Canvas};
use iced::widget::{
	button, column, container, mouse_area, progress_bar, row, slider, stack, text, vertical_slider,
};
use iced::{Element, Length, Subscription, Task, Theme};
use std::path::PathBuf;

use crate::analysis;
use crate::audio::{self, AudioEngine, DECK_COUNT, DeckData};
use crate::library::{self, Library, Track};
use crate::ui::browser::{self, BrowserView};
use crate::ui::disc::RotatingDisc;
use crate::ui::knob::Knob;
use crate::theme;
use crate::ui::waveform::{
	OverviewWaveform, Waveform, WaveformOutput, build_overview,
};
use crate::ui::wipe::WipeOverlay;

const WIPE_DURATION_SECS: f32 = 0.5;
const BPM_ANIM_DURATION_SECS: f32 = 0.35;

struct DeckState {
	volume: f32,
	loading: Option<PathBuf>,
	progress: f32,
	overview_cache: Cache,
	waveform: Vec<analysis::WaveformPoint>,
	overview_waveform: Vec<analysis::WaveformPoint>,
	zoom_level: f32,

	// EQ
	eq_high: f32,
	eq_mid: f32,
	eq_low: f32,

	disc_cache: Cache,
	wipe_progress: f32,
	wipe_animating: bool,

	// BPM Counter Animation
	bpm_display: f32,
	bpm_display_prev: f32,
	bpm_anim: f32,
}

impl Default for DeckState {
	fn default() -> Self {
		Self {
			volume: 1.0,
			loading: None,
			progress: 0.0,
			overview_cache: Cache::default(),
			waveform: Vec::new(),
			overview_waveform: Vec::new(),
			zoom_level: 1.0,

			eq_high: 0.0,
			eq_mid: 0.0,
			eq_low: 0.0,

			disc_cache: Cache::default(),
			wipe_progress: 0.0,
			wipe_animating: false,

			bpm_display: 0.0,
			bpm_display_prev: 0.0,
			bpm_anim: 1.0,
		}
	}
}

pub(super) struct App {
	decks: Vec<DeckState>,
	audio_engine: AudioEngine,
	crossfader: f32,

	// Library browser
	library: Library,
	browser_search: String,
	browser_selected: Option<usize>,
	/// Indices into `library.tracks` for the current search (rebuilt only on search/library change).
	browser_filtered: Vec<usize>,
	browser_scroll_y: f32,
	/// スキャン中は走査対象ルートを保持（Subscription のキーにも使う）
	scanning_roots: Option<Vec<PathBuf>>,
	scan_count: usize,

	last_tick: Option<std::time::Instant>,
	/// Dummy-scroll frame-time diagnostics (ms).
	frame_dt_sum: f32,
	frame_dt_n: u32,
	frame_dt_max: f32,
	frame_log_at: Option<std::time::Instant>,
}

impl Default for App {
	fn default() -> Self {
		let library = Library::load();
		let browser_filtered: Vec<usize> = (0..library.tracks.len()).collect();
		let mut app = Self {
			audio_engine: AudioEngine::new(),
			crossfader: 0.0,
			decks: (0..DECK_COUNT).map(|_| DeckState::default()).collect(),
			library,
			browser_search: String::new(),
			browser_selected: None,
			browser_filtered,
			browser_scroll_y: 0.0,
			scanning_roots: None,
			scan_count: 0,
			last_tick: None,
			frame_dt_sum: 0.0,
			frame_dt_n: 0,
			frame_dt_max: 0.0,
			frame_log_at: None,
		};

		if audio::dummy_scroll_enabled() {
			eprintln!(
				"[enfuse] ENFUSE_DUMMY_SCROLL: canvas redraw + wall-clock (no Tick view rebuild)."
			);
			let data = audio::make_dummy_scroll_data();
			app.decks[0].overview_waveform = build_overview(&data.waveform);
			app.decks[0].waveform = data.waveform.clone();
			app.decks[0].zoom_level = 1.0;
			app.decks[0].bpm_display = data.bpm;
			{
				let mut deck = app.audio_engine.decks[0].lock().unwrap();
				deck.load_data(data);
				deck.hard_sync_display_playhead();
			}
		}

		app
	}
}

#[derive(Debug, Clone)]
pub(super) enum Message {
	Tick(std::time::Instant),
	Noop,
	DeckPlay(usize),
	DeckPause(usize),
	DeckCuePress(usize),
	/// End cue audition on any deck (mouse released, possibly outside the CUE control).
	DeckCueReleaseAll,
	DeckLoad(usize),
	DeckLoadPicked(usize, Option<PathBuf>),
	DeckProgress(usize, f32),
	DeckLoaded(usize, Result<DeckData, String>),
	DeckSpeed(usize, f32),
	DeckZoom(usize, f32),

	// EQ
	DeckHigh(usize, f32),
	DeckMid(usize, f32),
	DeckLow(usize, f32),

	// Mixer
	VolumeChanged(usize, f32),
	CrossfaderChanged(f32),

	// Seek & Scratch
	DeckSeek(usize, f32),
	DeckScratch(usize, f32),

	// Metronome
	DeckMetronome(usize),

	// Beat match: sync this deck's tempo + phase to the other deck
	DeckBeatMatch(usize),

	// MIDI (FLX4)
	Midi(Vec<u8>),

	// Library browser
	BrowserAddFolder,
	BrowserFolderPicked(Option<PathBuf>),
	BrowserRescan,
	BrowserSearch(String),
	BrowserSelect(usize),
	BrowserScroll(f32),
	BrowserLoad(usize),
	LibraryScanProgress(usize),
	LibraryScanned(Result<Vec<Track>, String>),
}

impl App {
	pub(super) fn theme(&self) -> Theme {
		Theme::custom("Iceberg".to_string(), theme::iced_palette())
	}

	// Deck 0 is the "A" side, Deck 1 is the "B" side of the crossfader.
	fn apply_volumes(&self) {
		let mut deck_a = self.audio_engine.decks[0].lock().unwrap();
		let mut deck_b = self.audio_engine.decks[1].lock().unwrap();

		let vol_a = self.decks[0].volume
			* if self.crossfader > 0.0 {
				1.0 - self.crossfader
			} else {
				1.0
			};
		let vol_b = self.decks[1].volume
			* if self.crossfader < 0.0 {
				1.0 + self.crossfader
			} else {
				1.0
			};

		deck_a.set_volume(vol_a);
		deck_b.set_volume(vol_b);
	}

	pub(super) fn subscription(&self) -> Subscription<Message> {
		let mut subs: Vec<Subscription<Message>> = self
			.decks
			.iter()
			.enumerate()
			.map(|(id, state)| {
				if let Some(path) = &state.loading {
					track_loader(id, path.clone())
				} else {
					Subscription::none()
				}
			})
			.collect();

		let wipe_active = self.decks.iter().any(|state| state.wipe_animating);
		let bpm_anim_active = self.decks.iter().any(|state| state.bpm_anim < 1.0);
		let metronome_active = self.audio_engine.decks.iter().any(|deck| {
			let d = deck.lock().unwrap();
			d.metronome_enabled && d.is_playing
		});

		// While only the playhead moves, canvases self-animate via request_redraw
		// (wall-clock read in draw). window::frames() Tick rebuilds the whole
		// view tree every refresh and was the real-playback scroll hitch.
		let time_sub = if wipe_active || bpm_anim_active {
			iced::window::frames().map(Message::Tick)
		} else if metronome_active {
			iced::time::every(std::time::Duration::from_millis(50)).map(|_| {
				Message::Tick(std::time::Instant::now())
			})
		} else {
			Subscription::none()
		};

		subs.push(time_sub);
		if !audio::dummy_scroll_enabled() {
			subs.push(crate::midi::listener(Message::Midi));
		}

		if let Some(roots) = &self.scanning_roots {
			subs.push(library_scanner(roots.clone()));
		}

		let cue_held = self.audio_engine.decks.iter().any(|deck| {
			deck.lock().unwrap().is_cue_auditioning()
		});
		if cue_held {
			subs.push(iced::event::listen_with(|event, _status, _id| {
				match event {
					iced::Event::Mouse(iced::mouse::Event::ButtonReleased(
						iced::mouse::Button::Left,
					))
					| iced::Event::Touch(iced::touch::Event::FingerLifted { .. })
					| iced::Event::Touch(iced::touch::Event::FingerLost { .. }) => {
						Some(Message::DeckCueReleaseAll)
					}
					_ => None,
				}
			}));
		}

		Subscription::batch(subs)
	}

	pub(super) fn update(&mut self, message: Message) -> Task<Message> {
		match message {
			Message::Tick(now) => {
				let raw_dt = if let Some(prev) = self.last_tick {
					now.duration_since(prev).as_secs_f32()
				} else {
					1.0 / 60.0
				};
				let dt = raw_dt.clamp(0.0, 0.1);
				self.last_tick = Some(now);
				if std::env::var_os("ENFUSE_FRAME_LOG").is_some() {
					let dt_ms = raw_dt * 1000.0;
					self.frame_dt_sum += dt_ms.min(200.0);
					self.frame_dt_n += 1;
					self.frame_dt_max = self.frame_dt_max.max(dt_ms);
					if dt_ms > 28.0 {
						eprintln!("[enfuse] FRAME SPIKE {dt_ms:.1}ms");
					}
					let should_log = self
						.frame_log_at
						.map(|t| now.duration_since(t).as_secs_f32() >= 1.0)
						.unwrap_or(true);
					if should_log && self.frame_dt_n > 0 {
						let avg = self.frame_dt_sum / self.frame_dt_n as f32;
						eprintln!(
							"[enfuse] frame dt: avg={avg:.2}ms max={:.2}ms n={}",
							self.frame_dt_max, self.frame_dt_n
						);
						self.frame_dt_sum = 0.0;
						self.frame_dt_n = 0;
						self.frame_dt_max = 0.0;
						self.frame_log_at = Some(now);
					}
				}
				self.tick_wipe(dt);
				self.tick_bpm_anim(dt);
				for deck in &self.audio_engine.decks {
					let mut deck = deck.lock().unwrap();
					deck.tick_display_playhead(dt);
					deck.tick_metronome();
				}
			}
			Message::Noop => {}
			Message::VolumeChanged(id, v) => {
				self.decks[id].volume = v;
				self.apply_volumes();
			}
			Message::CrossfaderChanged(v) => {
				self.crossfader = v;
				self.apply_volumes();
			}
			Message::DeckPlay(id) => {
				let mut deck = self.audio_engine.decks[id].lock().unwrap();
				// PLAY during cue hold continues playback after CUE release.
				deck.clear_cue_audition();
				deck.play();
			}
			Message::DeckPause(id) => {
				self.audio_engine.decks[id].lock().unwrap().pause();
			}
			Message::DeckCuePress(id) => {
				self.audio_engine.decks[id].lock().unwrap().cue_press();
			}
			Message::DeckCueReleaseAll => {
				for deck in &self.audio_engine.decks {
					deck.lock().unwrap().cue_release();
				}
			}
			Message::DeckLoad(id) => {
				if self.decks[id].loading.is_some() {
					return Task::none();
				}
				return Task::perform(
					async move {
						rfd::AsyncFileDialog::new()
							.add_filter(
								"Audio",
								&["mp3", "wav", "flac", "ogg", "m4a", "aiff", "aif"],
							)
							.pick_file()
							.await
							.map(|f| f.path().to_path_buf())
					},
					move |path| Message::DeckLoadPicked(id, path),
				);
			}
			Message::DeckLoadPicked(id, path) => {
				if let Some(path) = path {
					if self.decks[id].loading.is_none() {
						self.decks[id].loading = Some(path);
						self.decks[id].progress = 0.0;
					}
				}
			}
			Message::DeckProgress(id, p) => {
				self.decks[id].progress = p;
			}
			Message::DeckLoaded(id, result) => {
				self.decks[id].loading = None;
				match result {
					Ok(data) => {
						self.decks[id].overview_waveform = build_overview(&data.waveform);
						self.decks[id].waveform = data.waveform.clone();
						self.decks[id].overview_cache.clear();
						let mut deck = self.audio_engine.decks[id].lock().unwrap();
						deck.load_data(data);
						deck.play();
					}
					Err(e) => {
						self.decks[id].waveform.clear();
						self.decks[id].overview_waveform.clear();
						self.decks[id].overview_cache.clear();
						log::error!("Error loading track {}: {}", id, e);
					}
				}
				self.apply_volumes();
				self.start_wipe(id);
				let deck = self.audio_engine.decks[id].lock().unwrap();
				let effective_bpm = deck.bpm * deck.user_speed;
				drop(deck);
				self.set_bpm_display(id, effective_bpm);
			}
			Message::DeckSpeed(id, speed) => {
				let mut deck = self.audio_engine.decks[id].lock().unwrap();
				deck.set_speed(speed);
				let effective_bpm = deck.bpm * deck.user_speed;
				drop(deck);
				self.set_bpm_display(id, effective_bpm);
			}
			Message::DeckSeek(id, p) => {
				let mut deck = self.audio_engine.decks[id].lock().unwrap();
				let dur = deck.duration.as_secs_f64() * p as f64;
				deck.seek_to(std::time::Duration::from_secs_f64(dur));
			}
			Message::DeckScratch(id, v) => {
				self.audio_engine.decks[id].lock().unwrap().set_scratch_speed(v);
			}
			Message::DeckZoom(id, z) => {
				self.decks[id].zoom_level = z;
			}
			Message::DeckHigh(id, v) => {
				self.decks[id].eq_high = v;
				self.audio_engine.decks[id].lock().unwrap().set_high(v);
			}
			Message::DeckMid(id, v) => {
				self.decks[id].eq_mid = v;
				self.audio_engine.decks[id].lock().unwrap().set_mid(v);
			}
			Message::DeckLow(id, v) => {
				self.decks[id].eq_low = v;
				self.audio_engine.decks[id].lock().unwrap().set_low(v);
			}
			Message::DeckMetronome(id) => {
				self.audio_engine.decks[id].lock().unwrap().toggle_metronome();
			}
			Message::DeckBeatMatch(id) => {
				let other = 1 - id;
				let (m_bpm, m_speed, m_offset, m_pos, m_empty) = {
					let master = self.audio_engine.decks[other].lock().unwrap();
					(
						master.bpm,
						master.user_speed,
						master.beat_offset,
						master.get_position(),
						master.samples.is_empty(),
					)
				};
				if m_bpm <= 0.0 || m_empty {
					return Task::none();
				}

				let mut slave = self.audio_engine.decks[id].lock().unwrap();
				if !slave.beat_match_to(m_bpm, m_speed, m_offset, m_pos) {
					return Task::none();
				}
				let effective_bpm = slave.bpm * slave.user_speed;
				drop(slave);
				self.set_bpm_display(id, effective_bpm);
			}
			Message::Midi(bytes) => {
				let hex = bytes.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ");
				log::info!("MIDI in: {hex}");
			}
			Message::BrowserAddFolder => {
				if self.scanning_roots.is_some() {
					return Task::none();
				}
				return Task::perform(
					async {
						rfd::AsyncFileDialog::new()
							.pick_folder()
							.await
							.map(|f| f.path().to_path_buf())
					},
					Message::BrowserFolderPicked,
				);
			}
			Message::BrowserFolderPicked(folder) => {
				if let Some(folder) = folder {
					self.library.add_root(folder);
					self.library.save();
					self.start_library_scan();
				}
			}
			Message::BrowserRescan => {
				if self.scanning_roots.is_none() && !self.library.roots.is_empty() {
					self.start_library_scan();
				}
			}
			Message::BrowserSearch(q) => {
				self.browser_search = q;
				self.browser_selected = None;
				self.browser_scroll_y = 0.0;
				self.recompute_browser_filter();
			}
			Message::BrowserSelect(index) => {
				self.browser_selected = Some(index);
			}
			Message::BrowserScroll(y) => {
				let y = y.max(0.0);
				if (self.browser_scroll_y - y).abs() < 0.5 {
					return Task::none();
				}
				self.browser_scroll_y = y;
			}
			Message::BrowserLoad(deck_id) => {
				if deck_id >= DECK_COUNT || self.decks[deck_id].loading.is_some() {
					return Task::none();
				}
				if let Some(idx) = self.browser_selected {
					if let Some(&track_idx) = self.browser_filtered.get(idx) {
						if let Some(track) = self.library.tracks.get(track_idx) {
							self.decks[deck_id].loading = Some(track.path.clone());
							self.decks[deck_id].progress = 0.0;
						}
					}
				}
			}
			Message::LibraryScanProgress(count) => {
				self.scan_count = count;
			}
			Message::LibraryScanned(result) => {
				self.scanning_roots = None;
				match result {
					Ok(tracks) => {
						self.library.tracks = tracks;
						self.library.save();
						self.browser_selected = None;
						self.browser_scroll_y = 0.0;
						self.scan_count = self.library.tracks.len();
						self.recompute_browser_filter();
					}
					Err(e) => {
						log::error!("Library scan failed: {e}");
					}
				}
			}
		}
		Task::none()
	}

	fn start_library_scan(&mut self) {
		self.scan_count = 0;
		self.scanning_roots = Some(self.library.roots.clone());
	}

	fn recompute_browser_filter(&mut self) {
		let q = self.browser_search.trim().to_lowercase();
		if q.is_empty() {
			self.browser_filtered = (0..self.library.tracks.len()).collect();
			return;
		}
		self.browser_filtered = self
			.library
			.tracks
			.iter()
			.enumerate()
			.filter(|(_, t)| {
				let file = t
					.path
					.file_name()
					.and_then(|n| n.to_str())
					.unwrap_or("")
					.to_lowercase();
				t.title.to_lowercase().contains(&q)
					|| t.artist.to_lowercase().contains(&q)
					|| file.contains(&q)
			})
			.map(|(i, _)| i)
			.collect();
	}

	fn start_wipe(&mut self, id: usize) {
		self.decks[id].wipe_progress = 0.0;
		self.decks[id].wipe_animating = true;
	}

	fn set_bpm_display(&mut self, id: usize, value: f32) {
		let state = &mut self.decks[id];
		if (state.bpm_display - value).abs() > 0.05 {
			state.bpm_display_prev = state.bpm_display;
			state.bpm_display = value;
			state.bpm_anim = 0.0;
			state.disc_cache.clear();
		}
	}

	fn tick_bpm_anim(&mut self, dt: f32) {
		let step = dt / BPM_ANIM_DURATION_SECS;
		for state in &mut self.decks {
			if state.bpm_anim < 1.0 {
				state.bpm_anim = (state.bpm_anim + step).min(1.0);
			}
		}
	}

	fn tick_wipe(&mut self, dt: f32) {
		for state in &mut self.decks {
			if state.wipe_animating {
				state.wipe_progress += dt / WIPE_DURATION_SECS;
				if state.wipe_progress >= 1.0 {
					state.wipe_progress = 1.0;
					state.wipe_animating = false;
				}
			}
		}
	}

	pub(super) fn view(&self) -> Element<'_, Message> {
		// Snapshot deck playback params quickly so we don't hold audio locks during layout.
		let snaps: Vec<DeckSnap> = self
			.audio_engine
			.decks
			.iter()
			.map(|d| {
				let deck = d.lock().unwrap();
				let duration_frames = deck.duration.as_secs_f64() * deck.sample_rate as f64;
				let playing = deck.is_playing || audio::dummy_scroll_enabled();
				DeckSnap {
					clock: audio::VisualClock {
						anchor: deck.visual_anchor.clone(),
						anchor_ns: deck.visual_anchor_ns.clone(),
						speed: deck.control_speed.clone(),
						sample_rate: deck.sample_rate,
						playing,
					},
					duration_frames,
					bpm: deck.bpm,
					beat_offset: deck.beat_offset,
					channels: deck.channels,
					is_playing: playing,
					user_speed: deck.user_speed,
					metronome_enabled: deck.metronome_enabled,
				}
			})
			.collect();

		let build_deck = |id: usize| -> (Element<'_, Message>, Element<'_, Message>, Element<'_, Message>) {
			let snap = &snaps[id];
			let state = &self.decks[id];

			let waveform: Element<WaveformOutput> = Element::from(
				Canvas::new(Waveform::new(
					&state.waveform,
					snap.clock.clone(),
					snap.bpm,
					snap.beat_offset,
					snap.channels,
					state.zoom_level,
					snap.is_playing,
				))
				.width(Length::Fill)
				.height(Length::Fixed(100.0)),
			);
			let waveform: Element<Message> = waveform.map(move |out| match out {
				WaveformOutput::Seek(p) => Message::DeckSeek(id, p),
				WaveformOutput::Scratch(v) => Message::DeckScratch(id, v),
				WaveformOutput::Zoom(z) => Message::DeckZoom(id, z),
				WaveformOutput::Released => Message::DeckScratch(id, 1.0),
			});

			const OVERVIEW_H: f32 = 28.0;
			let overview: Element<WaveformOutput> = Element::from(
				Canvas::new(OverviewWaveform::new(
					&state.overview_waveform,
					state.waveform.len(),
					snap.clock.clone(),
					snap.duration_frames,
					snap.channels,
					state.zoom_level,
					snap.is_playing,
					&state.overview_cache,
				))
				.width(Length::Fill)
				.height(Length::Fixed(OVERVIEW_H)),
			);
			let overview: Element<Message> = overview.map(move |out| match out {
				WaveformOutput::Seek(p) => Message::DeckSeek(id, p),
				WaveformOutput::Scratch(v) => Message::DeckScratch(id, v),
				WaveformOutput::Zoom(z) => Message::DeckZoom(id, z),
				WaveformOutput::Released => Message::DeckScratch(id, 1.0),
			});

			let waveform: Element<Message> = column![waveform, overview].spacing(2).into();

			let deck_content = view_deck(id, snap, state);

			let deck_final: Element<Message> = if state.wipe_animating {
				let wipe: Element<()> = Element::from(
					Canvas::new(WipeOverlay {
						progress: state.wipe_progress,
					})
					.width(Length::Fill)
					.height(Length::Fill),
				);
				let wipe = wipe.map(|()| Message::Noop);
				let deck_container = container(deck_content).width(Length::Fill).height(Length::Fill);
				stack![deck_container, wipe].into()
			} else {
				deck_content
			};

			let disc: Element<Message> = Element::from(
				Canvas::new(RotatingDisc::new(
					snap.clock.clone(),
					snap.duration_frames,
					state.bpm_display_prev,
					state.bpm_display,
					state.bpm_anim,
					snap.is_playing,
					&state.disc_cache,
				))
				.width(Length::Fixed(160.0))
				.height(Length::Fixed(160.0)),
			)
			.map(|()| Message::Noop);

			(waveform, deck_final, disc)
		};

		let (waveform_a, deck_a_final, disc_a) = build_deck(0);
		let (waveform_b, deck_b_final, disc_b) = build_deck(1);

		// --- Mixer ---
		let fader = |id: usize| {
			container(
				vertical_slider(0.0..=1.0, self.decks[id].volume, move |v| Message::VolumeChanged(id, v))
					.step(0.01)
					.width(26.0)
					.height(150)
					.style(fader_style),
			)
			.padding([12, 16])
			.style(fader_track_style)
		};

		let vol_col = |id: usize, label: &'static str| {
			column![
				text(label).size(10).color(theme::COMMENT),
				fader(id),
				text(format!("{:.0}%", self.decks[id].volume * 100.0))
					.size(11)
					.color(theme::COMMENT)
			]
			.spacing(8)
			.align_x(iced::Alignment::Center)
		};

		let crossfader = slider(-1.0..=1.0, self.crossfader, Message::CrossfaderChanged)
			.step(0.01)
			.style(slider_style);

		let mixer_view = column![
			row![
				row![disc_a, vol_col(0, "VOL A")]
					.spacing(8)
					.align_y(iced::Alignment::Center),
				row![vol_col(1, "VOL B"), disc_b]
					.spacing(8)
					.align_y(iced::Alignment::Center)
			]
			.spacing(30),
			text("CROSSFADER").size(10),
			crossfader
		]
		.spacing(16)
		.align_x(iced::Alignment::Center)
		.width(Length::Shrink);

		// --- Layout ---
		let controls_row = row![deck_a_final, mixer_view, deck_b_final].padding(20).spacing(20);

		let main_ui = column![waveform_a, waveform_b, controls_row]
			.spacing(10)
			.height(Length::Fill);

		let browser = browser::view(BrowserView {
			tracks: &self.library.tracks,
			filtered: &self.browser_filtered,
			search: &self.browser_search,
			selected: self.browser_selected,
			scroll_y: self.browser_scroll_y,
			scanning: self.scanning_roots.is_some(),
			scan_count: self.scan_count,
		});

		column![main_ui, browser].height(Length::Fill).into()
	}
}

// --- Track Loader Subscription ---

fn track_loader(deck_id: usize, path: PathBuf) -> Subscription<Message> {
	Subscription::run_with((deck_id, path), track_loader_stream)
}

fn track_loader_stream((deck_id, path): &(usize, PathBuf)) -> impl iced::futures::Stream<Item = Message> + use<> {
	let deck_id = *deck_id;
	let path = path.clone();

	iced::stream::channel(
		100,
		move |mut output: iced::futures::channel::mpsc::Sender<Message>| async move {
			let (tx_internal, mut rx_internal) = tokio::sync::mpsc::unbounded_channel();

			tokio::task::spawn_blocking(move || {
				let res = audio::decode_file_with_progress(path, |p| {
					let _ = tx_internal.send(InternalState::Progress(p));
				});
				let _ = tx_internal.send(InternalState::Finished(res));
			});

			loop {
				if let Some(msg) = rx_internal.recv().await {
					match msg {
						InternalState::Progress(p) => {
							let _ = output.send(Message::DeckProgress(deck_id, p)).await;
						}
						InternalState::Finished(res) => {
							let _ = output.send(Message::DeckLoaded(deck_id, res)).await;
							break;
						}
					}
				} else {
					break;
				}
			}
		},
	)
}

enum InternalState {
	Progress(f32),
	Finished(Result<DeckData, String>),
}

// --- Library Scanner Subscription ---

fn library_scanner(roots: Vec<PathBuf>) -> Subscription<Message> {
	Subscription::run_with(roots, library_scanner_stream)
}

fn library_scanner_stream(roots: &Vec<PathBuf>) -> impl iced::futures::Stream<Item = Message> + use<> {
	let roots = roots.clone();

	iced::stream::channel(
		100,
		move |mut output: iced::futures::channel::mpsc::Sender<Message>| async move {
			let (tx_internal, mut rx_internal) = tokio::sync::mpsc::unbounded_channel();

			tokio::task::spawn_blocking(move || {
				let res = library::scan_roots(&roots, |count| {
					let _ = tx_internal.send(ScanInternal::Progress(count));
				});
				let _ = tx_internal.send(ScanInternal::Finished(res));
			});

			loop {
				if let Some(msg) = rx_internal.recv().await {
					match msg {
						ScanInternal::Progress(count) => {
							let _ = output.send(Message::LibraryScanProgress(count)).await;
						}
						ScanInternal::Finished(res) => {
							let _ = output.send(Message::LibraryScanned(res)).await;
							break;
						}
					}
				} else {
					break;
				}
			}
		},
	)
}

enum ScanInternal {
	Progress(usize),
	Finished(Result<Vec<Track>, String>),
}

// --- Deck View ---

struct DeckSnap {
	clock: audio::VisualClock,
	duration_frames: f64,
	channels: u16,
	bpm: f32,
	beat_offset: f32,
	is_playing: bool,
	user_speed: f32,
	metronome_enabled: bool,
}

fn view_deck<'a>(id: usize, snap: &DeckSnap, state: &'a DeckState) -> Element<'a, Message> {
	let title = if id == 0 { "DECK A" } else { "DECK B" };

	let play_pause_btn = if snap.is_playing {
		button("PAUSE")
			.on_press(Message::DeckPause(id))
			.style(deck_button_style)
	} else {
		button("PLAY").on_press(Message::DeckPlay(id)).style(deck_button_style)
	};

	// CDJ-style: press = set/audition or cue-return; release ends audition.
	// Use mouse_area (not button) so press/release both fire.
	let cue_btn = mouse_area(
		container(text("CUE").size(16).color(theme::COMMENT))
			.padding(iced::Padding::from([8, 12]))
			.style(|_theme: &Theme| container::Style {
				background: Some(iced::Background::Color(theme::BG_DARK.scale_alpha(0.4))),
				border: iced::Border {
					color: theme::COMMENT,
					width: 1.0,
					radius: 4.0.into(),
				},
				..container::Style::default()
			}),
	)
	.on_press(Message::DeckCuePress(id))
	.interaction(iced::mouse::Interaction::Pointer);

	let speed_slider = slider::<f32, Message, Theme>(0.5..=1.5, snap.user_speed, move |v| Message::DeckSpeed(id, v))
		.step(0.01)
		.style(slider_style);

	let load_content: Element<'a, Message> = if state.loading.is_some() {
		Element::from(
			column![
				text("ANALYZING...").size(12),
				progress_bar::<Theme>(0.0..=1.0, state.progress).girth(8)
			]
			.spacing(4)
			.align_x(iced::Alignment::Center),
		)
	} else {
		button("LOAD TRACK")
			.on_press(Message::DeckLoad(id))
			.style(deck_button_style)
			.into()
	};

	let eq_col = move |label: &'static str, val: f32, ctor: fn(usize, f32) -> Message| {
		const KNOB_SIZE: f32 = 32.0;

		let knob: Element<'a, f32> = Element::from(
			Canvas::new(Knob::new(val))
				.width(Length::Fixed(KNOB_SIZE))
				.height(Length::Fixed(KNOB_SIZE)),
		);

		column![
			text(label).size(10).color(theme::COMMENT),
			knob.map(move |v| ctor(id, v)),
		]
		.spacing(4)
		.align_x(iced::Alignment::Center)
	};

	let eq_row = row![
		eq_col("HI", state.eq_high, Message::DeckHigh),
		eq_col("MID", state.eq_mid, Message::DeckMid),
		eq_col("LO", state.eq_low, Message::DeckLow)
	]
	.spacing(16);

	let status_text = if state.loading.is_some() {
		"Loading..."
	} else if snap.is_playing {
		"Playing"
	} else {
		"Stopped"
	};

	let bpm_text = if snap.bpm > 0.0 {
		format!("{:.1} BPM", snap.bpm * snap.user_speed)
	} else {
		"--- BPM".to_string()
	};

	container(
		column![
			text(title).size(24).color(theme::FG),
			row![
				text(status_text).size(12).color(theme::COMMENT),
				text("  ").size(12),
				text(bpm_text).size(14).color(theme::BLUE),
			]
			.spacing(4),
			load_content,
			row![
				cue_btn,
				play_pause_btn,
				button(if snap.metronome_enabled {
					"METRO ON"
				} else {
					"METRO OFF"
				})
				.on_press(Message::DeckMetronome(id))
				.style(deck_button_style),
				button("SYNC")
					.on_press(Message::DeckBeatMatch(id))
					.style(deck_button_style)
			]
			.spacing(8),
			eq_row,
			text(format!("Speed: {:.2}x", snap.user_speed))
				.size(11)
				.color(theme::COMMENT),
			speed_slider
		]
		.spacing(8)
		.align_x(iced::Alignment::Center),
	)
	.width(Length::FillPortion(2))
	.into()
}

// --- Styles ---

fn deck_button_style(_theme: &Theme, status: button::Status) -> button::Style {
	let border_color = match status {
		button::Status::Active => theme::COMMENT,
		button::Status::Hovered => theme::FG,
		button::Status::Pressed => theme::BORDER,
		button::Status::Disabled => theme::BORDER_DIM,
	};

	button::Style {
		background: Some(iced::Background::Color(theme::BG_DARK.scale_alpha(0.4))),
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

fn slider_style(_theme: &Theme, status: slider::Status) -> slider::Style {
	let handle_color = match status {
		slider::Status::Active => theme::FG,
		slider::Status::Hovered => theme::FG_BRIGHT,
		slider::Status::Dragged => theme::BLUE,
	};

	slider::Style {
		rail: slider::Rail {
			backgrounds: (
				iced::Background::Color(theme::BORDER),
				iced::Background::Color(theme::BG_ALT),
			),
			border: iced::Border {
				radius: 2.0.into(),
				..iced::Border::default()
			},
			width: 4.0,
		},
		handle: slider::Handle {
			shape: slider::HandleShape::Rectangle {
				width: 8,
				border_radius: 2.0.into(),
			},
			background: iced::Background::Color(handle_color),
			border_color: theme::BORDER,
			border_width: 1.0,
		},
	}
}

fn fader_style(_theme: &Theme, status: slider::Status) -> slider::Style {
	let (handle_color, border_color) = match status {
		slider::Status::Active => (theme::FG_BRIGHT, theme::BORDER),
		slider::Status::Hovered => (theme::FG_BRIGHT, theme::BLUE),
		slider::Status::Dragged => (theme::BLUE, theme::CYAN),
	};

	slider::Style {
		rail: slider::Rail {
			backgrounds: (
				iced::Background::Color(theme::BLUE),
				iced::Background::Color(theme::BG_ALT),
			),
			border: iced::Border {
				radius: 3.0.into(),
				width: 1.0,
				color: theme::BORDER_DIM,
			},
			width: 6.0,
		},
		handle: slider::Handle {
			shape: slider::HandleShape::Rectangle {
				width: 16,
				border_radius: 4.0.into(),
			},
			background: iced::Background::Color(handle_color),
			border_color,
			border_width: 1.5,
		},
	}
}

fn fader_track_style(_theme: &Theme) -> container::Style {
	container::Style {
		background: Some(iced::Background::Color(theme::BG_DARK)),
		border: iced::Border {
			color: theme::BORDER_DIM,
			width: 1.0,
			radius: 6.0.into(),
		},
		..container::Style::default()
	}
}
