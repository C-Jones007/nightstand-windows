//! The saved library on this PC: liked songs, playlists and their songs, genre lists and small
//! covers, as files in %LOCALAPPDATA%\Nightstand (the same files the C# app uses).

use super::track::{Playlist, Track};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha1::Digest;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub struct Store {
    dir: PathBuf,
    covers: PathBuf,
    lists: PathBuf,
}

/// Genre → colour and artist → count, read from YouTube Music's genre pages.
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "PascalCase")]
pub struct GenreArtists {
    pub color: i64,
    pub artists: HashMap<String, i32>,
}

impl Default for Store {
    fn default() -> Self {
        Self::new()
    }
}

impl Store {
    pub fn new() -> Self {
        let dir = super::prefs::dir();
        let covers = dir.join("covers");
        let lists = dir.join("playlists");
        let _ = std::fs::create_dir_all(&covers);
        let _ = std::fs::create_dir_all(&lists);
        Store { dir, covers, lists }
    }

    fn load<T: DeserializeOwned + Default>(path: &Path) -> T {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).ok())
            .unwrap_or_default()
    }

    fn save<T: Serialize>(path: &Path, v: &T) {
        let tmp = path.with_extension("tmp");
        if let Ok(text) = serde_json::to_string(v) {
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, path);
            }
        }
    }

    /// The same short file name the C# app makes (first 20 hex digits of SHA-1, upper case).
    fn safe_name(id: &str) -> String {
        hex::encode_upper(sha1::Sha1::digest(id.as_bytes()))[..20].to_string()
    }

    pub fn library(&self) -> Vec<Track> { Self::load(&self.dir.join("library.json")) }
    pub fn save_library(&self, l: &[Track]) { Self::save(&self.dir.join("library.json"), &l) }

    pub fn playlists(&self) -> Vec<Playlist> { Self::load(&self.dir.join("playlists.json")) }
    pub fn save_playlists(&self, l: &[Playlist]) { Self::save(&self.dir.join("playlists.json"), &l) }

    pub fn playlist_tracks(&self, id: &str) -> Vec<Track> {
        Self::load(&self.lists.join(Self::safe_name(id) + ".json"))
    }
    pub fn save_playlist_tracks(&self, id: &str, l: &[Track]) {
        Self::save(&self.lists.join(Self::safe_name(id) + ".json"), &l)
    }

    pub fn genre_artists_map(&self) -> HashMap<String, GenreArtists> { Self::load(&self.dir.join("genre_artists.json")) }
    pub fn save_genre_artists(&self, m: &HashMap<String, GenreArtists>) { Self::save(&self.dir.join("genre_artists.json"), m) }

    /// Genre → the ids of your liked songs sorted into it.
    pub fn genres(&self) -> HashMap<String, Vec<String>> { Self::load(&self.dir.join("genres.json")) }
    pub fn save_genres(&self, m: &HashMap<String, Vec<String>>) { Self::save(&self.dir.join("genres.json"), m) }

    pub fn cover_path(&self, url: &str) -> PathBuf {
        // Offline songs keep their cover next to the song.
        if let Some(p) = url.strip_prefix("file:///") {
            return PathBuf::from(p.replace('/', "\\"));
        }
        self.covers.join(Self::safe_name(url) + ".jpg")
    }

    /// The saved cover for url, or downloads and saves it. None without internet.
    pub fn cover(&self, http: &reqwest::blocking::Client, url: Option<&str>) -> Option<PathBuf> {
        let url = url.filter(|u| !u.is_empty())?;
        let path = self.cover_path(url);
        if path.exists() {
            return Some(path);
        }
        let bytes = http.get(url).send().ok()?.error_for_status().ok()?.bytes().ok()?;
        std::fs::write(&path, &bytes).ok()?;
        Some(path)
    }
}
