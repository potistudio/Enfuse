use crate::analysis;

use rodio::*;
use std::fs::File;
use std::io::BufReader;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const DECK_COUNT: usize = 2;

pub struct AudioEngine {
	//...
	_stream: Option<MixerDeviceSink>,
	/// Keeps an offline mixer alive when `_stream` is None (dummy scroll).
	_mixer_source: Option<mixer::MixerSource>,
	mixer: mixer::Mixer,
	pub decks: Vec<Arc<Mutex<Deck>>>,
}

impl Default for AudioEngine {
	fn default() -> Self {
		Self::new()
	}
}

impl AudioEngine {
	pub fn new() -> Self {
		if dummy_scroll_enabled() {
			// No cpal device — removes audio-thread / buffer-callback interference
			// from the UI frame loop while isolating scroll hitch.
			let channels = ChannelCount::new(2).expect("stereo");
			let sample_rate = SampleRate::new(44_100).expect("44100");
			let (mixer, mixer_source) = mixer::mixer(channels, sample_rate);
			let decks = (0..DECK_COUNT)
				.map(|_| Arc::new(Mutex::new(Deck::new(mixer.clone()))))
				.collect();
			set_output_latency_secs(0.0);
			eprintln!("[enfuse] ENFUSE_DUMMY_SCROLL: no audio device (UI-only)");
			return Self {
				_stream: None,
				_mixer_source: Some(mixer_source),
				mixer,
				decks,
			};
		}

		let stream = DeviceSinkBuilder::open_default_sink().unwrap();
		let mixer = stream.mixer().clone();

		// Visual playhead tracks sample *generation*; audible output lags by the
		// device buffer. Subtract that so zoomed waveform/grid match what you hear.
		let cfg = stream.config();
		let sr = cfg.sample_rate().get() as f64;
		let latency_secs = match cfg.buffer_size() {
			cpal::BufferSize::Fixed(frames) if sr > 0.0 => *frames as f64 / sr,
			_ => 0.05,
		};
		set_output_latency_secs(latency_secs);

		let decks = (0..DECK_COUNT)
			.map(|_| Arc::new(Mutex::new(Deck::new(mixer.clone()))))
			.collect();

		Self {
			_stream: Some(stream),
			_mixer_source: None,
			mixer,
			decks,
		}
	}
}

#[derive(Clone, Debug)]
pub struct DeckData {
	pub samples: Vec<f32>,
	pub waveform: Vec<analysis::WaveformPoint>,
	pub channels: u16,
	pub sample_rate: u32,
	pub duration: Duration,
	pub bpm: f32,
	pub beat_offset: f32, // 秒単位での最初の拍の位置
	pub path: PathBuf,
}

pub fn decode_file_with_progress<F>(path: PathBuf, mut on_progress: F) -> Result<DeckData, String>
where
	F: FnMut(f32),
{
	let file = File::open(&path).map_err(|e| e.to_string())?;
	// Estimate size for progress (very rough for mp3)
	let _total_bytes = file.metadata().map(|m| m.len()).unwrap_or(0);

	let source = rodio::Decoder::new(BufReader::new(file)).map_err(|e| e.to_string())?;

	let channels = source.channels().get();
	let sample_rate = source.sample_rate().get();
	let total_duration = source.total_duration(); // Option<Duration>

	// We'll collect samples here
	let mut samples: Vec<f32> = Vec::with_capacity(sample_rate as usize * 60 * 3); // Pre-alloc 3 mins approx

	// Decoder already yields f32 samples directly
	let mut sample_iter = source;

	let mut count = 0;
	// Notify every 0.1s (sample_rate / 10)
	let notify_interval = (sample_rate as usize / 10).max(100);

	loop {
		// Read a chunk of samples
		let mut chunk_finished = true;
		for _ in 0..notify_interval {
			if let Some(sample) = sample_iter.next() {
				samples.push(sample);
				count += 1;
			} else {
				chunk_finished = false;
				break;
			}
		}

		// Progress Calculation
		let progress = if let Some(dur) = total_duration {
			let total_samples_est = dur.as_secs_f64() * sample_rate as f64 * channels as f64;
			(count as f64 / total_samples_est) as f32
		} else {
			// Fallback: This is hard without duration.
			// Just return small incremental progress to show "alive"
			// Or maybe 0.5?
			0.0 // Indeterminate
		};

		on_progress(progress.min(1.0));

		if !chunk_finished {
			break;
		}
	}

	// Calculate Duration exact
	let total_samples = samples.len() as u64;
	let total_frames = if channels > 0 {
		total_samples / channels as u64
	} else {
		0
	};
	let seconds = if sample_rate > 0 {
		total_frames as f64 / sample_rate as f64
	} else {
		0.0
	};
	let duration = Duration::from_secs_f64(seconds);

	// Parallelize Analysis (Waveform & BPM)
	let (waveform, bpm_result) = rayon::join(
		|| analysis::analyze_waveform(&samples, sample_rate),
		|| analysis::detect_bpm(&samples, sample_rate, channels),
	);

	Ok(DeckData {
		samples,
		waveform,
		channels,
		sample_rate,
		duration,
		bpm: bpm_result.bpm,
		beat_offset: bpm_result.beat_offset,
		path,
	})
}

// Keep old one for compat or redirect
pub fn decode_file(path: PathBuf) -> Result<DeckData, String> {
	decode_file_with_progress(path, |_| {})
}

// ... imports ...
use std::f32::consts::PI;

pub struct Deck {
	mixer: mixer::Mixer,
	player: Option<Player>,

	// Audio Data
	pub samples: Arc<Vec<f32>>, // Arc for sharing
	pub waveform: Vec<analysis::WaveformPoint>,
	pub channels: u16,
	pub sample_rate: u32,
	pub duration: Duration,
	pub bpm: f32,
	pub beat_offset: f32, // 秒単位での最初の拍の位置

	pub file_path: Option<PathBuf>,
	pub is_playing: bool,
	pub volume: f32,
	pub user_speed: f32, // The speed slider setting

	// Scratch Control
	pub control_cursor: Arc<AtomicU64>,
	/// Playhead anchor at the start of the last audio callback (for smooth UI).
	pub visual_anchor: Arc<AtomicU64>,
	pub visual_anchor_ns: Arc<AtomicU64>,
	/// Rate-limited playhead for drawing — absorbs UI frame-time spikes.
	pub display_playhead: Arc<AtomicU64>,
	pub control_speed: Arc<AtomicU32>,

	// EQ Control (-1.0 - 1.0, 0.0 is flat)
	pub low: Arc<AtomicU32>,
	pub mid: Arc<AtomicU32>,
	pub high: Arc<AtomicU32>,

	// Metronome
	pub metronome_enabled: bool,
	last_beat_index: i32,
}

impl Deck {
	pub fn new(mixer: mixer::Mixer) -> Self {
		Self {
			mixer,
			player: None,
			samples: Arc::new(Vec::new()),
			waveform: Vec::new(),
			channels: 2,
			sample_rate: 44100,
			duration: Duration::from_secs(0),
			bpm: 0.0,
			beat_offset: 0.0,
			file_path: None,
			is_playing: false,
			volume: 1.0,
			user_speed: 1.0,
			control_cursor: Arc::new(AtomicU64::new(0)),
			visual_anchor: Arc::new(AtomicU64::new(0)),
			visual_anchor_ns: Arc::new(AtomicU64::new(0)),
			display_playhead: Arc::new(AtomicU64::new(0)),
			control_speed: Arc::new(AtomicU32::new(f32_to_u32(1.0))),
			low: Arc::new(AtomicU32::new(f32_to_u32(0.0))),
			mid: Arc::new(AtomicU32::new(f32_to_u32(0.0))),
			high: Arc::new(AtomicU32::new(f32_to_u32(0.0))),
			metronome_enabled: false,
			last_beat_index: -1,
		}
	}

	pub fn load_data(&mut self, data: DeckData) {
		self.file_path = Some(data.path);
		self.samples = Arc::new(data.samples); // Convert to Arc
		self.waveform = data.waveform;
		self.channels = data.channels;
		self.sample_rate = data.sample_rate;
		self.duration = data.duration;
		self.bpm = data.bpm;
		self.beat_offset = data.beat_offset;

		// Reset Cursor
		self.store_cursor(0.0);

		self.stop(); // Stop any previous playback
	}

	pub fn play(&mut self) {
		// メトロノームの拍カウントをリセット
		self.last_beat_index = -1;

		if self.player.is_none() {
			if !self.samples.is_empty() {
				// Use ScratchSource
				let scratch_source = ScratchSource::new(
					self.samples.clone(),
					self.control_cursor.clone(),
					self.visual_anchor.clone(),
					self.visual_anchor_ns.clone(),
					self.control_speed.clone(),
					self.channels,
					self.sample_rate,
				);

				// EQ Source
				let eq_source = EqSource::new(scratch_source, self.low.clone(), self.mid.clone(), self.high.clone());

				let player = Player::connect_new(&self.mixer);
				player.append(eq_source);
				player.set_volume(self.volume);
				// We do NOT use player.set_speed, we use our internal speed

				self.player = Some(player);
			}
		} else if let Some(player) = &self.player {
			player.play();
		}

		self.control_speed.store(f32_to_u32(self.user_speed), Ordering::Relaxed);
		self.reanchor_visual();
		self.hard_sync_display_playhead();
		self.is_playing = true;
	}

	pub fn pause(&mut self) {
		if self.is_playing {
			// Keep the sample cursor at the generation position (not latency-compensated).
			let visual = generation_playhead_frames(
				&self.visual_anchor,
				&self.visual_anchor_ns,
				&self.control_speed,
				self.sample_rate,
				true,
			);
			self.store_cursor(visual);
		}
		if let Some(player) = &self.player {
			player.pause();
		}
		self.is_playing = false;
		self.hard_sync_display_playhead();
	}

	pub fn stop(&mut self) {
		if let Some(player) = &self.player {
			player.stop();
		}
		self.player = None;
		self.is_playing = false;
		self.store_cursor(0.0);
	}

	pub fn set_volume(&mut self, volume: f32) {
		self.volume = volume;
		if let Some(player) = &self.player {
			player.set_volume(volume);
		}
	}

	// Standard speed slider
	pub fn set_speed(&mut self, speed: f32) {
		self.reanchor_visual_preserving_display();
		self.user_speed = speed;
		self.control_speed.store(f32_to_u32(speed), Ordering::Relaxed);
		self.hard_sync_display_playhead();
	}

	// Direct speed control for scratching
	pub fn set_scratch_speed(&mut self, speed: f32) {
		self.reanchor_visual_preserving_display();
		self.control_speed.store(f32_to_u32(speed), Ordering::Relaxed);
		self.hard_sync_display_playhead();
	}

	pub fn seek_to(&mut self, pos: Duration) {
		let pos = if pos > self.duration { self.duration } else { pos };
		let sample_pos = (pos.as_secs_f64() * self.sample_rate as f64).round();
		self.store_cursor(sample_pos);
	}

	fn store_cursor(&self, frame: f64) {
		self.control_cursor.store(f64_to_u64(frame), Ordering::Relaxed);
		self.reanchor_visual();
		self.hard_sync_display_playhead();
	}

	fn reanchor_visual(&self) {
		let frame = self.control_cursor.load(Ordering::Relaxed);
		self.visual_anchor.store(frame, Ordering::Relaxed);
		self.visual_anchor_ns.store(mono_ns(), Ordering::Relaxed);
	}

	pub fn hard_sync_display_playhead(&self) {
		let target = visual_playhead_frames(
			&self.visual_anchor,
			&self.visual_anchor_ns,
			&self.control_speed,
			self.sample_rate,
			self.is_playing || dummy_scroll_enabled(),
		);
		self.display_playhead.store(f64_to_u64(target), Ordering::Relaxed);
	}

	/// Advance the on-screen playhead with a per-frame speed cap so UI frame spikes
	/// (30–100ms+) do not become scroll jumps. Softly tracks the true visual target.
	pub fn tick_display_playhead(&self, dt: f32) {
		if dummy_scroll_enabled() {
			// Pure integrator: identical step every tick → constant scroll even if
			// wall-clock/VSync jitters. Dummy ticks are paced at 60Hz.
			let step = self.sample_rate.max(1) as f64 / 60.0;
			let cur = u64_to_f64(self.display_playhead.load(Ordering::Relaxed));
			self.display_playhead
				.store(f64_to_u64(cur + step), Ordering::Relaxed);
			return;
		}

		let playing = self.is_playing;
		let target = visual_playhead_frames(
			&self.visual_anchor,
			&self.visual_anchor_ns,
			&self.control_speed,
			self.sample_rate,
			playing,
		);
		if !playing || self.sample_rate == 0 {
			self.display_playhead.store(f64_to_u64(target), Ordering::Relaxed);
			return;
		}

		let cur = u64_to_f64(self.display_playhead.load(Ordering::Relaxed));
		let speed = u32_to_f32(self.control_speed.load(Ordering::Relaxed)) as f64;
		// Never advance more than ~1/45s of audio in a single UI frame.
		let dt_c = (dt as f64).clamp(0.0, 1.0 / 45.0);
		let coast = cur + speed * self.sample_rate as f64 * dt_c;
		const K: f64 = 0.18;
		let next = coast + K * (target - coast);
		self.display_playhead.store(f64_to_u64(next), Ordering::Relaxed);
	}

	/// Rebase the visual clock at the current displayed position before a speed change
	/// so extrapolation does not rewrite history with the new rate.
	fn reanchor_visual_preserving_display(&self) {
		if !self.is_playing || self.sample_rate == 0 {
			return;
		}
		let visual = generation_playhead_frames(
			&self.visual_anchor,
			&self.visual_anchor_ns,
			&self.control_speed,
			self.sample_rate,
			true,
		);
		self.visual_anchor.store(f64_to_u64(visual), Ordering::Relaxed);
		self.visual_anchor_ns.store(mono_ns(), Ordering::Relaxed);
	}

	pub fn get_position(&self) -> Duration {
		let pos_frame = u64_to_f64(self.control_cursor.load(Ordering::Relaxed));
		if self.sample_rate == 0 {
			return Duration::ZERO;
		}
		let secs = pos_frame / self.sample_rate as f64;
		Duration::from_secs_f64(secs)
	}

	pub fn set_low(&self, v: f32) {
		self.low.store(f32_to_u32(v), Ordering::Relaxed);
	}
	pub fn set_mid(&self, v: f32) {
		self.mid.store(f32_to_u32(v), Ordering::Relaxed);
	}
	pub fn set_high(&self, v: f32) {
		self.high.store(f32_to_u32(v), Ordering::Relaxed);
	}

	pub fn toggle_metronome(&mut self) {
		self.metronome_enabled = !self.metronome_enabled;
		self.last_beat_index = -1; // Reset
	}

	/// Match this deck's tempo and beat phase to a master deck's current state.
	/// Tempo: set speed so effective BPM matches. Phase: seek to the nearest
	/// aligned beat position (shortest phase offset within ±0.5 beat).
	pub fn beat_match_to(
		&mut self,
		master_bpm: f32,
		master_speed: f32,
		master_beat_offset: f32,
		master_pos: Duration,
	) -> bool {
		if self.bpm <= 0.0 || master_bpm <= 0.0 || self.samples.is_empty() {
			return false;
		}

		let master_eff_bpm = master_bpm * master_speed;
		let new_speed = (master_eff_bpm / self.bpm).clamp(0.5, 1.5);
		self.set_speed(new_speed);

		let master_beat = 60.0 / master_bpm as f64;
		let slave_beat = 60.0 / self.bpm as f64;
		let pos_m = master_pos.as_secs_f64();
		let pos_s = self.get_position().as_secs_f64();

		let phase_m = ((pos_m - master_beat_offset as f64) / master_beat).rem_euclid(1.0);
		let phase_s = ((pos_s - self.beat_offset as f64) / slave_beat).rem_euclid(1.0);

		let mut delta = phase_m - phase_s;
		if delta > 0.5 {
			delta -= 1.0;
		} else if delta < -0.5 {
			delta += 1.0;
		}

		let new_pos = (pos_s + delta * slave_beat).max(0.0);
		self.seek_to(Duration::from_secs_f64(new_pos));
		self.last_beat_index = -1;
		true
	}

	/// 現在位置から拍を検出し、新しい拍ならクリック音を再生
	pub fn tick_metronome(&mut self) {
		if !self.metronome_enabled || !self.is_playing || self.bpm <= 0.0 || self.sample_rate == 0 {
			return;
		}

		let pos_frames = visual_playhead_frames(
			&self.visual_anchor,
			&self.visual_anchor_ns,
			&self.control_speed,
			self.sample_rate,
			true,
		);
		let pos_secs = (pos_frames / self.sample_rate as f64) as f32;
		let beat_duration = 60.0 / self.bpm;

		// 現在の拍番号を計算（beat_offsetを考慮）
		let beats_since_offset = (pos_secs - self.beat_offset) / beat_duration;
		let current_beat = beats_since_offset.floor() as i32;

		// 新しい拍かつ有効な位置（beat_offset以降）なら音を鳴らす
		if current_beat > self.last_beat_index && beats_since_offset >= 0.0 {
			self.last_beat_index = current_beat;

			// クリック音を再生（高周波の短いビープ）
			// 4拍ごと（小節の頭）は高い音、それ以外は低い音
			let is_downbeat = (current_beat + 2).rem_euclid(4) == 0;
			let freq = if is_downbeat { 1200.0 } else { 880.0 };

			let click = rodio::source::SineWave::new(freq)
				.take_duration(Duration::from_millis(40))
				.amplify(0.5);

			// mixer.add is cheap; Player::connect_new every beat hitch the UI on the beat grid.
			self.mixer.add(click);
		}
	}
}

// Atomic Float Helpers
fn f32_to_u32(val: f32) -> u32 {
	val.to_bits()
}
fn u32_to_f32(val: u32) -> f32 {
	f32::from_bits(val)
}
fn f64_to_u64(val: f64) -> u64 {
	val.to_bits()
}
fn u64_to_f64(val: u64) -> f64 {
	f64::from_bits(val)
}

fn mono_ns() -> u64 {
	static START: OnceLock<Instant> = OnceLock::new();
	START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

/// `ENFUSE_DUMMY_SCROLL=1` — wall-clock playhead only, no audio callback sync.
/// Used to isolate waveform scroll smoothness from the audio engine.
pub fn dummy_scroll_enabled() -> bool {
	static ON: OnceLock<bool> = OnceLock::new();
	*ON.get_or_init(|| std::env::var_os("ENFUSE_DUMMY_SCROLL").is_some())
}

/// Synthetic stereo deck for dummy scroll (2 minutes, 120 BPM grid markers in the wave).
pub fn make_dummy_scroll_data() -> DeckData {
	let sample_rate = 44100u32;
	let channels = 2u16;
	let seconds = 120.0f64;
	let total_frames = (sample_rate as f64 * seconds) as usize;
	let stride = analysis::WAVEFORM_STRIDE;
	let frames_per_point = (stride / channels.max(1) as usize).max(1);
	let n_points = total_frames / frames_per_point;

	let mut waveform = Vec::with_capacity(n_points);
	for i in 0..n_points {
		let t = i as f64 * frames_per_point as f64 / sample_rate as f64;
		// Smooth only — no periodic spikes (those read as scroll 緩急).
		let amp = ((t * 2.0 * std::f64::consts::PI * 2.0).sin() * 0.45
			+ (t * 2.0 * std::f64::consts::PI * 0.37).sin() * 0.25)
			.abs() as f32;
		let amp = amp.clamp(0.05, 1.0);
		waveform.push(analysis::WaveformPoint {
			min: -amp,
			max: amp,
			color: [0.35, 0.75, 0.95],
		});
	}

	DeckData {
		samples: vec![0.0; total_frames * channels as usize],
		waveform,
		channels,
		sample_rate,
		duration: Duration::from_secs_f64(seconds),
		bpm: 0.0,
		beat_offset: 0.0,
		path: PathBuf::from("dummy-scroll"),
	}
}

/// Output-buffer latency in seconds (set once when the sink opens).
static OUTPUT_LATENCY_SECS_BITS: AtomicU64 = AtomicU64::new(0);

fn set_output_latency_secs(secs: f64) {
	OUTPUT_LATENCY_SECS_BITS.store(secs.to_bits(), Ordering::Relaxed);
}

fn output_latency_secs() -> f64 {
	f64::from_bits(OUTPUT_LATENCY_SECS_BITS.load(Ordering::Relaxed))
}

/// Generation cursor extrapolated from the latest audio-callback reseat.
fn generation_playhead_frames(
	anchor: &AtomicU64,
	anchor_ns: &AtomicU64,
	speed: &AtomicU32,
	sample_rate: u32,
	is_playing: bool,
) -> f64 {
	let pos = u64_to_f64(anchor.load(Ordering::Relaxed));
	if !is_playing || sample_rate == 0 {
		return pos;
	}
	let t0 = anchor_ns.load(Ordering::Relaxed);
	if t0 == 0 {
		return pos;
	}
	let dt = (mono_ns().saturating_sub(t0) as f64 * 1e-9).min(0.25);
	let speed = u32_to_f32(speed.load(Ordering::Relaxed)) as f64;
	pos + speed * sample_rate as f64 * dt
}

pub fn display_playhead_frames(display: &AtomicU64) -> f64 {
	u64_to_f64(display.load(Ordering::Relaxed))
}

/// Playhead for drawing / metronome: generation position minus device output latency
/// so the center line matches what is coming out of the speakers (zoom amplifies this).
pub fn visual_playhead_frames(
	anchor: &AtomicU64,
	anchor_ns: &AtomicU64,
	speed: &AtomicU32,
	sample_rate: u32,
	is_playing: bool,
) -> f64 {
	if dummy_scroll_enabled() {
		static START: OnceLock<Instant> = OnceLock::new();
		let t = START.get_or_init(Instant::now).elapsed().as_secs_f64();
		return t * sample_rate.max(1) as f64;
	}
	let pos = generation_playhead_frames(anchor, anchor_ns, speed, sample_rate, is_playing);
	if !is_playing || sample_rate == 0 {
		return pos;
	}
	let speed = u32_to_f32(speed.load(Ordering::Relaxed)) as f64;
	let latency_frames = speed * sample_rate as f64 * output_latency_secs();
	(pos - latency_frames).max(0.0)
}

/// Reseat visual playhead at a device-callback boundary without a sawtooth jump.
///
/// Hard-syncing to the sample cursor every buffer makes scroll speed pulse: the UI
/// extrapolates forward between callbacks, then snaps when the next buffer arrives
/// early/late — felt as a steady ~BPM-scale 緩急. Keep display continuity and only
/// partially correct toward the real cursor (PLL-style phase lock).
fn reanchor_visual_soft(
	visual_anchor: &AtomicU64,
	visual_anchor_ns: &AtomicU64,
	cursor_bits: u64,
	speed_bits: u32,
	sample_rate: u32,
	now_ns: u64,
) {
	let actual = u64_to_f64(cursor_bits);
	let prev_ns = visual_anchor_ns.load(Ordering::Relaxed);
	if prev_ns == 0 || sample_rate == 0 {
		visual_anchor.store(cursor_bits, Ordering::Relaxed);
		visual_anchor_ns.store(now_ns, Ordering::Relaxed);
		return;
	}

	let speed = u32_to_f32(speed_bits) as f64;
	let prev_pos = u64_to_f64(visual_anchor.load(Ordering::Relaxed));
	let dt = (now_ns.saturating_sub(prev_ns) as f64 * 1e-9).min(0.25);
	let predicted = prev_pos + speed * sample_rate as f64 * dt;
	let err = actual - predicted;

	// Seek / underrun / pause: snap. Otherwise nudge gently toward the real cursor.
	let hard = sample_rate as f64 * 0.1;
	if err.abs() > hard || speed.abs() < 1e-6 {
		visual_anchor.store(cursor_bits, Ordering::Relaxed);
		visual_anchor_ns.store(now_ns, Ordering::Relaxed);
		return;
	}

	// Low beta → corrections are inaudible as speed changes; error still decays.
	const BETA: f64 = 0.08;
	let target = predicted + BETA * err;
	visual_anchor.store(f64_to_u64(target), Ordering::Relaxed);
	visual_anchor_ns.store(now_ns, Ordering::Relaxed);
}

// --- Biquad Implementation ---
#[derive(Clone, Copy, Debug)]
enum FilterType {
	LowShelf,
	HighShelf,
	Peaking,
}

#[derive(Clone, Debug)]
struct Biquad {
	b0: f32,
	b1: f32,
	b2: f32,
	a1: f32,
	a2: f32,
	x1: f32,
	x2: f32,
	y1: f32,
	y2: f32,
}

impl Biquad {
	fn new() -> Self {
		Self {
			b0: 1.0,
			b1: 0.0,
			b2: 0.0,
			a1: 0.0,
			a2: 0.0,
			x1: 0.0,
			x2: 0.0,
			y1: 0.0,
			y2: 0.0,
		}
	}

	fn calculate(&mut self, filter_type: FilterType, freq: f32, q: f32, db_gain: f32, sample_rate: u32) {
		let a = 10.0f32.powf(db_gain / 40.0);
		let w0 = 2.0 * PI * freq / sample_rate as f32;
		let cos_w0 = w0.cos();
		let sin_w0 = w0.sin();
		let alpha = sin_w0 / (2.0 * q);

		let (b0, b1, b2, a0, a1, a2) = match filter_type {
			FilterType::LowShelf => {
				let a_plus = a + 1.0;
				let a_minus = a - 1.0;
				let sqrt_a = a.sqrt();
				(
					a * (a_plus - a_minus * cos_w0 + 2.0 * sqrt_a * alpha),
					2.0 * a * (a_minus - a_plus * cos_w0),
					a * (a_plus - a_minus * cos_w0 - 2.0 * sqrt_a * alpha),
					a_plus + a_minus * cos_w0 + 2.0 * sqrt_a * alpha,
					-2.0 * (a_minus + a_plus * cos_w0),
					a_plus + a_minus * cos_w0 - 2.0 * sqrt_a * alpha,
				)
			}
			FilterType::HighShelf => {
				let a_plus = a + 1.0;
				let a_minus = a - 1.0;
				let sqrt_a = a.sqrt();
				(
					a * (a_plus + a_minus * cos_w0 + 2.0 * sqrt_a * alpha),
					-2.0 * a * (a_minus + a_plus * cos_w0),
					a * (a_plus + a_minus * cos_w0 - 2.0 * sqrt_a * alpha),
					a_plus - a_minus * cos_w0 + 2.0 * sqrt_a * alpha,
					2.0 * (a_minus - a_plus * cos_w0),
					a_plus - a_minus * cos_w0 - 2.0 * sqrt_a * alpha,
				)
			}
			FilterType::Peaking => {
				let a = 10.0f32.powf(db_gain / 40.0);
				(
					1.0 + alpha * a,
					-2.0 * cos_w0,
					1.0 - alpha * a,
					1.0 + alpha / a,
					-2.0 * cos_w0,
					1.0 - alpha / a,
				)
			}
		};

		self.b0 = b0 / a0;
		self.b1 = b1 / a0;
		self.b2 = b2 / a0;
		self.a1 = a1 / a0;
		self.a2 = a2 / a0;
	}

	fn process(&mut self, x: f32) -> f32 {
		let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2 - self.a1 * self.y1 - self.a2 * self.y2;
		self.x2 = self.x1;
		self.x1 = x;
		self.y2 = self.y1;
		self.y1 = y;
		y
	}
}

pub struct EqSource<I> {
	input: I,
	low_filter: Vec<Biquad>,
	mid_filter: Vec<Biquad>,
	high_filter: Vec<Biquad>,
	target_low: Arc<AtomicU32>,
	target_mid: Arc<AtomicU32>,
	target_high: Arc<AtomicU32>,
	current_low: f32,
	current_mid: f32,
	current_high: f32,
	sample_rate: u32,
	channels: usize,
	channel_cursor: usize,
	counter: usize,
}

impl<I> EqSource<I>
where
	I: Source<Item = f32>,
{
	pub fn new(input: I, low: Arc<AtomicU32>, mid: Arc<AtomicU32>, high: Arc<AtomicU32>) -> Self {
		let channels = input.channels().get() as usize;
		let sample_rate = input.sample_rate().get();
		let mut source = Self {
			input,
			low_filter: vec![Biquad::new(); channels],
			mid_filter: vec![Biquad::new(); channels],
			high_filter: vec![Biquad::new(); channels],
			target_low: low,
			target_mid: mid,
			target_high: high,
			current_low: 0.0,
			current_mid: 0.0,
			current_high: 0.0,
			sample_rate,
			channels,
			channel_cursor: 0,
			counter: 0,
		};
		source.update_coefficients(true);
		source
	}

	fn update_coefficients(&mut self, force: bool) {
		let t_low = u32_to_f32(self.target_low.load(Ordering::Relaxed));
		let t_mid = u32_to_f32(self.target_mid.load(Ordering::Relaxed));
		let t_high = u32_to_f32(self.target_high.load(Ordering::Relaxed));

		// 0.0 center -> 0dB
		// Range: -1.0..1.0
		// Map -1.0 -> -24dB, 0.0 -> 0dB, 1.0 -> 6dB
		let map_gain = |v: f32| {
			if v < 0.0 {
				v * 24.0 // -1.0 * 24 = -24
			} else {
				v * 6.0 // 1.0 * 6 = 6
			}
		};

		let low_db = map_gain(t_low);
		let mid_db = map_gain(t_mid);
		let high_db = map_gain(t_high);

		if force {
			self.current_low = low_db;
			self.current_mid = mid_db;
			self.current_high = high_db;
		} else {
			let smooth = 0.1;
			self.current_low += (low_db - self.current_low) * smooth;
			self.current_mid += (mid_db - self.current_mid) * smooth;
			self.current_high += (high_db - self.current_high) * smooth;
		}

		for bq in self.low_filter.iter_mut() {
			bq.calculate(FilterType::LowShelf, 200.0, 0.707, self.current_low, self.sample_rate);
		}
		for bq in self.mid_filter.iter_mut() {
			bq.calculate(FilterType::Peaking, 1000.0, 1.0, self.current_mid, self.sample_rate);
		}
		for bq in self.high_filter.iter_mut() {
			bq.calculate(
				FilterType::HighShelf,
				4000.0,
				0.707,
				self.current_high,
				self.sample_rate,
			);
		}
	}
}

impl<I> Iterator for EqSource<I>
where
	I: Source<Item = f32>,
{
	type Item = f32;

	fn next(&mut self) -> Option<Self::Item> {
		if self.counter == 0 {
			self.update_coefficients(false);
			self.counter = 64 * self.channels;
		}
		self.counter -= 1;

		let mut sample = self.input.next()?;

		let ch = self.channel_cursor;
		// Apply filters
		sample = self.low_filter[ch].process(sample);
		sample = self.mid_filter[ch].process(sample);
		sample = self.high_filter[ch].process(sample);

		self.channel_cursor = (self.channel_cursor + 1) % self.channels;

		Some(sample)
	}
}

impl<I> Source for EqSource<I>
where
	I: Source<Item = f32>,
{
	fn current_span_len(&self) -> Option<usize> {
		self.input.current_span_len()
	}
	fn channels(&self) -> ChannelCount {
		self.input.channels()
	}
	fn sample_rate(&self) -> SampleRate {
		self.input.sample_rate()
	}
	fn total_duration(&self) -> Option<Duration> {
		self.input.total_duration()
	}
}

#[derive(Clone)]
pub struct ScratchSource {
	samples: Arc<Vec<f32>>,
	cursor: Arc<AtomicU64>, // f64 index
	visual_anchor: Arc<AtomicU64>,
	visual_anchor_ns: Arc<AtomicU64>,
	speed: Arc<AtomicU32>, // f32 speed
	channels: u16,
	sample_rate: u32,
	// Internal iteration state
	channel_cursor: usize,
	/// Detects a new device callback (gap between next() bursts).
	last_next_ns: u64,
}

impl ScratchSource {
	pub fn new(
		samples: Arc<Vec<f32>>,
		cursor: Arc<AtomicU64>,
		visual_anchor: Arc<AtomicU64>,
		visual_anchor_ns: Arc<AtomicU64>,
		speed: Arc<AtomicU32>,
		channels: u16,
		sample_rate: u32,
	) -> Self {
		Self {
			samples,
			cursor,
			visual_anchor,
			visual_anchor_ns,
			speed,
			channels,
			sample_rate,
			channel_cursor: 0,
			last_next_ns: 0,
		}
	}
}

impl Iterator for ScratchSource {
	type Item = f32;

	fn next(&mut self) -> Option<Self::Item> {
		// Check callback gaps once per audio frame (not per interleaved sample) so
		// we don't call the clock ~channels× more often than needed, and so a brief
		// mid-buffer preemption can't false-trigger a reanchor.
		if self.channel_cursor == 0 {
			let now = mono_ns();
			// Real device callbacks are typically ≥10ms apart; 2ms was catching
			// scheduling hiccups inside a buffer and pulsing scroll speed.
			if self.last_next_ns == 0 || now.saturating_sub(self.last_next_ns) > 8_000_000 {
				reanchor_visual_soft(
					&self.visual_anchor,
					&self.visual_anchor_ns,
					self.cursor.load(Ordering::Relaxed),
					self.speed.load(Ordering::Relaxed),
					self.sample_rate,
					now,
				);
			}
			self.last_next_ns = now;
		}

		let pos_bits = self.cursor.load(Ordering::Relaxed);
		let pos = u64_to_f64(pos_bits);
		let max_frame = (self.samples.len() / self.channels as usize) as f64 - 1.0;

		// Safety clamp
		if pos < 0.0 || pos > max_frame + 1.0 {
			return Some(0.0);
		}

		let index = (pos as usize) * (self.channels as usize) + self.channel_cursor;
		let sample = if index < self.samples.len() {
			self.samples[index]
		} else {
			0.0
		};

		self.channel_cursor += 1;
		if self.channel_cursor >= self.channels as usize {
			self.channel_cursor = 0;
			// Advance cursor
			let speed = u32_to_f32(self.speed.load(Ordering::Relaxed));
			let mut new_pos = pos + speed as f64;

			// Loop or clamp? Clamp.
			if new_pos < 0.0 {
				new_pos = 0.0;
			}
			if new_pos > max_frame {
				new_pos = max_frame;
			}

			self.cursor.store(f64_to_u64(new_pos), Ordering::Relaxed);
		}

		Some(sample)
	}
}

impl Source for ScratchSource {
	fn current_span_len(&self) -> Option<usize> {
		None
	}
	fn channels(&self) -> ChannelCount {
		ChannelCount::new(self.channels).expect("channels must be non-zero")
	}
	fn sample_rate(&self) -> SampleRate {
		SampleRate::new(self.sample_rate).expect("sample_rate must be non-zero")
	}
	fn total_duration(&self) -> Option<Duration> {
		None
	}
}
