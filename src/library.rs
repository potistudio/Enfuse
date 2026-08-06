use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use symphonia::core::formats::FormatOptions;
use symphonia::core::formats::probe::Hint;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::{MetadataOptions, StandardTag};
use walkdir::WalkDir;

const AUDIO_EXTENSIONS: &[&str] = &["mp3", "wav", "flac", "ogg", "m4a", "aiff", "aif"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Track {
	pub path: PathBuf,
	pub title: String,
	pub artist: String,
	pub album: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Library {
	pub roots: Vec<PathBuf>,
	pub tracks: Vec<Track>,
}

impl Library {
	/// `~/.config/enfuse/library.json` から読み込む。無ければ空ライブラリ。
	pub fn load() -> Self {
		let path = library_path();
		let Some(path) = path else {
			return Self::default();
		};
		match fs::read_to_string(&path) {
			Ok(data) => serde_json::from_str(&data).unwrap_or_default(),
			Err(_) => Self::default(),
		}
	}

	/// ルートとトラック一覧を永続化する。
	pub fn save(&self) {
		let Some(path) = library_path() else {
			log::warn!("Could not resolve library config path");
			return;
		};
		if let Some(parent) = path.parent() {
			if let Err(e) = fs::create_dir_all(parent) {
				log::warn!("Failed to create config dir: {e}");
				return;
			}
		}
		match serde_json::to_string_pretty(self) {
			Ok(data) => {
				if let Err(e) = fs::write(&path, data) {
					log::warn!("Failed to save library: {e}");
				}
			}
			Err(e) => log::warn!("Failed to serialize library: {e}"),
		}
	}

	pub fn add_root(&mut self, root: PathBuf) {
		if !self.roots.iter().any(|r| r == &root) {
			self.roots.push(root);
		}
	}
}

fn library_path() -> Option<PathBuf> {
	dirs::config_dir().map(|c| c.join("enfuse").join("library.json"))
}

fn is_audio_file(path: &Path) -> bool {
	path.extension()
		.and_then(|e| e.to_str())
		.map(|e| AUDIO_EXTENSIONS.iter().any(|ext| e.eq_ignore_ascii_case(ext)))
		.unwrap_or(false)
}

fn fallback_title(path: &Path) -> String {
	path.file_stem()
		.and_then(|s| s.to_str())
		.unwrap_or("Unknown")
		.to_string()
}

/// タグのみ読む（BPM / 波形解析はしない）。
pub fn read_tags(path: &Path) -> Track {
	let fallback = fallback_title(path);
	let mut title = String::new();
	let mut artist = String::new();
	let mut album = String::new();

	if let Ok(file) = File::open(path) {
		let mss = MediaSourceStream::new(Box::new(file), Default::default());
		let mut hint = Hint::new();
		if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
			hint.with_extension(ext);
		}

		if let Ok(mut format) =
			symphonia::default::get_probe().probe(&hint, mss, FormatOptions::default(), MetadataOptions::default())
		{
			if let Some(rev) = format.metadata().skip_to_latest() {
				for tag in &rev.media.tags {
					if let Some(std) = &tag.std {
						match std {
							StandardTag::TrackTitle(s) if title.is_empty() => title = s.as_ref().clone(),
							StandardTag::Artist(s) if artist.is_empty() => artist = s.as_ref().clone(),
							StandardTag::Album(s) if album.is_empty() => album = s.as_ref().clone(),
							_ => {}
						}
					}
				}
			}
		}
	}

	if title.is_empty() {
		title = fallback;
	}

	Track {
		path: path.to_path_buf(),
		title,
		artist,
		album,
	}
}

/// 全ルートを走査してトラック一覧を返す。進捗は `on_progress(件数)` で通知。
pub fn scan_roots<F>(roots: &[PathBuf], mut on_progress: F) -> Result<Vec<Track>, String>
where
	F: FnMut(usize),
{
	let mut tracks = Vec::new();
	let mut seen = std::collections::HashSet::new();

	for root in roots {
		if !root.exists() {
			continue;
		}
		for entry in WalkDir::new(root).follow_links(true).into_iter().filter_map(|e| e.ok()) {
			let path = entry.path();
			if !path.is_file() || !is_audio_file(path) {
				continue;
			}
			let path_buf = path.to_path_buf();
			if !seen.insert(path_buf.clone()) {
				continue;
			}
			tracks.push(read_tags(&path_buf));
			on_progress(tracks.len());
		}
	}

	tracks.sort_by(|a, b| {
		a.artist
			.to_lowercase()
			.cmp(&b.artist.to_lowercase())
			.then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
			.then_with(|| a.path.cmp(&b.path))
	});

	Ok(tracks)
}
