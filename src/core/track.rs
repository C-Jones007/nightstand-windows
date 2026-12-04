//! Songs, playlists and search results. Saved with the same JSON names as the C# app, so both
//! read the same files in %LOCALAPPDATA%\Nightstand.

use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

/// Where a song in the queue came from (saved as a number, like the C# app).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(from = "u8", into = "u8")]
pub enum Source {
    #[default]
    Youtube,
    Spotify,
    Similar,
    Playlist,
    Search,
}

impl From<u8> for Source {
    fn from(v: u8) -> Self {
        match v {
            1 => Source::Spotify,
            2 => Source::Similar,
            3 => Source::Playlist,
            4 => Source::Search,
            _ => Source::Youtube,
        }
    }
}

impl From<Source> for u8 {
    fn from(s: Source) -> u8 {
        s as u8
    }
}

/// One song. YouTube Music songs carry their video id; Spotify songs their Spotify uri and get
/// a video id found on YouTube Music the first time they play.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Track {
    pub title: String,
    pub artist: String,
    pub art: Option<String>,
    pub video_id: Option<String>,
    pub spotify_uri: Option<String>,
    #[serde(default)]
    pub source: Source,
    #[serde(default)]
    pub is_video: bool,
}

static NOISE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\(.*?\)|\[.*?]|[^a-z0-9|]").unwrap());

impl Track {
    pub fn new(title: &str, artist: &str, art: Option<String>, video_id: Option<String>, spotify_uri: Option<String>, source: Source) -> Self {
        Track { title: title.into(), artist: artist.into(), art, video_id, spotify_uri, source, is_video: false }
    }

    /// Stable id used as the queue id and for de-duplication.
    pub fn id(&self) -> String {
        if let Some(v) = &self.video_id {
            format!("yt:{v}")
        } else if let Some(s) = &self.spotify_uri {
            s.clone()
        } else {
            format!("q:{}", self.match_key())
        }
    }

    /// "title|artist" lower-cased with punctuation removed, used to merge the two libraries.
    pub fn match_key(&self) -> String {
        let a = self.artist.split(',').next().unwrap_or("").split('&').next().unwrap_or("");
        NOISE.replace_all(&format!("{}|{}", self.title, a).to_lowercase(), "").into_owned()
    }
}

/// One of your playlists. Id is "yt:VL…", "sp:spotify:playlist:…" or "genre:…".
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Playlist {
    pub id: String,
    pub name: String,
    pub art: Option<String>,
    pub info: String,
    pub from_spotify: bool,
}

impl Playlist {
    /// The id the service itself uses.
    pub fn source_id(&self) -> &str {
        self.id.split_once(':').map(|(_, r)| r).unwrap_or(&self.id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResultKind {
    Song,
    Artist,
    Album,
}

/// One search hit. Songs carry their track; artists and albums their browse id.
#[derive(Clone, Debug)]
pub struct SearchResult {
    pub kind: ResultKind,
    pub title: String,
    pub subtitle: String,
    pub art: Option<String>,
    pub track: Option<Track>,
    pub browse_id: Option<String>,
    /// Songs: the album, and the length and/or plays ("3:19 • 44M plays"), when known.
    pub album: String,
    pub meta: String,
}

#[derive(Clone, Debug)]
pub struct ArtistPage {
    pub name: String,
    pub art: Option<String>,
    /// The wide picture across the top of the artist's page.
    pub banner: Option<String>,
    /// About the artist (from YouTube Music, often from Wikipedia).
    pub about: String,
    /// "1.2M monthly audience" or the subscriber count.
    pub audience: String,
    pub songs: Vec<Track>,
    /// For each top song: (plays, album).
    pub song_info: Vec<(String, String)>,
    pub albums: Vec<SearchResult>,
}

#[derive(Clone, Debug)]
pub struct AlbumPage {
    pub title: String,
    pub artist: String,
    pub info: String,
    pub art: Option<String>,
    pub tracks: Vec<Track>,
}

/// A playable audio URL and the User-Agent it must be fetched with. gain_db is how much to turn
/// this song up (+) or down (-) to reach YouTube's standard loudness.
#[derive(Clone, Debug)]
pub struct AudioStream {
    pub url: String,
    pub user_agent: String,
    pub gain_db: f32,
    pub content_length: i64,
    pub duration_ms: i64,
    pub ext: String,
    pub mime: String,
}
