use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LikeStatus {
    Like,
    Dislike,
    Indifferent,
}

impl Default for LikeStatus {
    fn default() -> Self {
        Self::Indifferent
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtistRef {
    pub name: String,
    pub browse_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlbumRef {
    pub title: String,
    pub browse_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Track {
    pub video_id: String,
    pub title: String,
    pub artists: Vec<ArtistRef>,
    pub album: Option<AlbumRef>,
    pub duration_secs: Option<u64>,
    pub duration_text: Option<String>,
    pub thumbnail_url: Option<String>,
    pub playlist_id: Option<String>,
    pub set_video_id: Option<String>,
    pub like_status: LikeStatus,
    pub is_explicit: bool,
}

impl Track {
    pub fn artists_display(&self) -> String {
        if self.artists.is_empty() {
            "Unknown Artist".to_string()
        } else {
            self.artists
                .iter()
                .map(|a| a.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistSummary {
    pub playlist_id: String,
    pub browse_id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub thumbnail_url: Option<String>,
    pub track_count_text: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlbumSummary {
    pub browse_id: String,
    pub title: String,
    pub artist: Option<String>,
    pub year: Option<String>,
    pub thumbnail_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtistSummary {
    pub browse_id: String,
    pub name: String,
    pub subtitle: Option<String>,
    pub thumbnail_url: Option<String>,
}

#[derive(Debug, Clone)]
pub enum BrowseItem {
    Track(Track),
    Album(AlbumSummary),
    Playlist(PlaylistSummary),
    Artist(ArtistSummary),
}

#[derive(Debug, Clone)]
pub struct BrowseShelf {
    pub title: String,
    pub items: Vec<BrowseItem>,
}

#[derive(Debug, Clone, Default)]
pub struct BrowsePage {
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub description: Option<String>,
    pub thumbnail_url: Option<String>,
    pub playlist_id: Option<String>,
    pub shelves: Vec<BrowseShelf>,
    pub tracks: Vec<Track>,
    pub continuation: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchFilter {
    All,
    Songs,
    Videos,
    Albums,
    Artists,
    Playlists,
}

impl SearchFilter {
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Songs => "Songs",
            Self::Videos => "Videos",
            Self::Albums => "Albums",
            Self::Artists => "Artists",
            Self::Playlists => "Playlists",
        }
    }

    pub fn ytm_params(self) -> Option<&'static str> {
        match self {
            Self::All => None,
            Self::Songs => Some("EgWKAQIIAWoMEAMQBBAJEAoQBRAV"),
            Self::Videos => Some("EgWKAQIQAWoMEAMQBBAJEAoQBRAV"),
            Self::Albums => Some("EgWKAQIYAWoMEAMQBBAJEAoQBRAV"),
            Self::Artists => Some("EgWKAQIgAWoMEAMQBBAJEAoQBRAV"),
            Self::Playlists => Some("EgWKAQIoAWoMEAMQBBAJEAoQBRAV"),
        }
    }

    pub const ALL: [Self; 6] = [
        Self::All,
        Self::Songs,
        Self::Videos,
        Self::Albums,
        Self::Artists,
        Self::Playlists,
    ];
}

#[derive(Debug, Clone)]
pub struct PlaybackStream {
    pub video_id: String,
    pub url: String,
    pub mime_type: String,
    pub bitrate: u64,
    pub content_length: Option<u64>,
    pub duration_secs: Option<u64>,
    pub loudness_db: Option<f32>,
    pub resolver_name: String,
}

#[derive(Debug, Clone)]
pub struct NextUpResult {
    pub tracks: Vec<Track>,
    pub lyrics_browse_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LyricsData {
    pub lines: Vec<String>,
    pub source: Option<String>,
    /// Start time (ms) of each line, when the lyrics are time-synced.
    pub times_ms: Option<Vec<u64>>,
}

/// What the watch page says about the song being played.
#[derive(Debug, Clone, Default)]
pub struct TrackInfo {
    /// The account's rating (signed in only).
    pub like: Option<LikeStatus>,
    /// Linked artists and album, for songs whose list didn't carry them.
    pub artists: Vec<ArtistRef>,
    pub album: Option<AlbumRef>,
    /// The song's music video, if it has one.
    pub video: Option<VideoSource>,
}

/// A video to show alongside a song.
#[derive(Debug, Clone, PartialEq)]
pub struct VideoSource {
    pub video_id: String,
    /// How song time maps onto video time (a music video often has an
    /// intro); empty when the video *is* the recording being played.
    pub segments: Vec<VideoSegment>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VideoSegment {
    pub audio_ms: u64,
    pub video_ms: u64,
    pub dur_ms: u64,
}

#[derive(Debug, Clone)]
pub struct AccountProfile {
    pub name: String,
    pub handle: Option<String>,
    /// Largest profile picture thumbnail.
    pub photo_url: Option<String>,
}
