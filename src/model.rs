use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Artist {
    pub id: Option<String>,
    pub name: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artists: Vec<Artist>,
    pub album: Option<(String, String)>,
    pub duration: u32,
    pub cover: String,
    pub path: Option<String>,
}

impl Track {
    pub fn artist_line(&self) -> String {
        let a: Vec<&str> = self.artists.iter().map(|a| a.name.as_str()).collect();
        if a.is_empty() {
            "Unknown artist".into()
        } else {
            a.join(", ")
        }
    }

    pub fn first_artist_id(&self) -> Option<String> {
        self.artists.iter().find_map(|a| a.id.clone())
    }

    pub fn is_local(&self) -> bool {
        self.path.is_some()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Album,
    Artist,
    Playlist,
    Track,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Album => "album",
            Kind::Artist => "artist",
            Kind::Playlist => "playlist",
            Kind::Track => "track",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        Some(match s {
            "album" => Kind::Album,
            "artist" => Kind::Artist,
            "playlist" => Kind::Playlist,
            "track" => Kind::Track,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Card {
    pub kind: Kind,
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub cover: String,
}

#[derive(Clone, Debug, Default)]
pub struct Shelf {
    pub title: String,
    pub cards: Vec<Card>,
    pub tracks: Vec<Track>,
}

#[derive(Clone, Debug, Default)]
pub struct Collection {
    pub kind: Option<Kind>,
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub description: String,
    pub cover: String,
    pub tracks: Vec<Track>,
    pub shelves: Vec<Shelf>,
    pub more: Option<String>,
}

pub fn fmt_time(secs: u32) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}
