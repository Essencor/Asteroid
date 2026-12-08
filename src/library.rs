use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};

use crate::model::{Artist, Card, Kind, Track};

pub struct CollisionStats {
    pub first_song: Option<Track>,
    pub top_tracks: Vec<Track>,
    pub minutes_year: u64,
    pub top_genre: String,
}

fn infer_genre(tracks: &[Track]) -> String {
    let rules: [(&str, &[&str]); 8] = [
        ("Phonk / Funk", &["funk", "phonk", "montagem", "automotivo"]),
        ("Lofi & Chill", &["lofi", "lo-fi", "chill", "beats", "study"]),
        ("Hip-Hop & Rap", &["rap", "hip hop", "hip-hop", "drill", "trap"]),
        ("Latin & Corridos", &["corrido", "banda", "reggaeton", "fuerza", "norte"]),
        ("Electronic & Dance", &["remix", "edm", "house", "techno", "synth"]),
        ("Rock & Alt", &["rock", "metal", "punk", "indie", "alt"]),
        ("R&B & Soul", &["r&b", "soul", "slowed"]),
        ("Pop", &["pop", "hits"]),
    ];
    let mut scores = [0usize; 8];
    for t in tracks {
        let hay = format!(
            "{} {} {}",
            t.title,
            t.artist_line(),
            t.album.as_ref().map(|a| a.0.as_str()).unwrap_or("")
        )
        .to_lowercase();
        for (idx, (_, kws)) in rules.iter().enumerate() {
            if kws.iter().any(|k| hay.contains(k)) {
                scores[idx] += 1;
            }
        }
    }
    scores
        .iter()
        .enumerate()
        .max_by_key(|(_, s)| *s)
        .filter(|(_, s)| **s > 0)
        .map(|(i, _)| rules[i].0.to_string())
        .unwrap_or_else(|| "Eclectic Mix".to_string())
}

pub struct Library {
    db: Mutex<Connection>,
    covers: PathBuf,
}

#[derive(Clone, Debug)]
pub struct Playlist {
    pub id: i64,
    pub name: String,
    pub count: i64,
    pub cover: String,
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl Library {
    pub fn open(dir: &Path) -> Result<Library> {
        std::fs::create_dir_all(dir)?;
        let db = Connection::open(dir.join("library.db"))?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS tracks (id TEXT PRIMARY KEY, json TEXT NOT NULL, local INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE IF NOT EXISTS likes (id TEXT PRIMARY KEY, ts INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS history (id TEXT NOT NULL, ts INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS history_ts ON history(ts);
             CREATE TABLE IF NOT EXISTS playlists (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL, ts INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS playlist_items (pid INTEGER NOT NULL, pos INTEGER NOT NULL, id TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS saved (kind TEXT NOT NULL, id TEXT NOT NULL, title TEXT, subtitle TEXT, cover TEXT, ts INTEGER NOT NULL, PRIMARY KEY(kind, id));
             CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS downloads (id TEXT PRIMARY KEY, path TEXT NOT NULL, size INTEGER NOT NULL, ts INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS skips (id TEXT NOT NULL, ts INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS imports (source TEXT PRIMARY KEY, pid INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS play_stats (id TEXT PRIMARY KEY, secs REAL NOT NULL DEFAULT 0, plays INTEGER NOT NULL DEFAULT 0);",
        )?;
        let covers = dir.join("covers");
        std::fs::create_dir_all(&covers)?;
        Ok(Library {
            db: Mutex::new(db),
            covers,
        })
    }

    pub fn put(&self, t: &Track) {
        let _ = put_in(&self.db.lock().unwrap(), t);
    }

    pub fn get(&self, id: &str) -> Option<Track> {
        let db = self.db.lock().unwrap();
        let j: Option<String> = db
            .query_row("SELECT json FROM tracks WHERE id = ?1", [id], |r| r.get(0))
            .optional()
            .ok()
            .flatten();
        j.and_then(|j| serde_json::from_str(&j).ok())
    }

    fn tracks_query(&self, sql: &str, p: impl rusqlite::Params) -> Vec<Track> {
        let db = self.db.lock().unwrap();
        let Ok(mut st) = db.prepare(sql) else {
            return vec![];
        };
        let rows = st.query_map(p, |r| r.get::<_, String>(0));
        match rows {
            Ok(rows) => rows
                .filter_map(|r| r.ok())
                .filter_map(|j| serde_json::from_str(&j).ok())
                .collect(),
            Err(_) => vec![],
        }
    }

    pub fn is_liked(&self, id: &str) -> bool {
        let db = self.db.lock().unwrap();
        db.query_row("SELECT 1 FROM likes WHERE id = ?1", [id], |_| Ok(()))
            .optional()
            .ok()
            .flatten()
            .is_some()
    }

    pub fn liked_set(&self) -> HashSet<String> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare("SELECT id FROM likes").unwrap();
        st.query_map([], |r| r.get::<_, String>(0))
            .map(|r| r.filter_map(|x| x.ok()).collect())
            .unwrap_or_default()
    }

    pub fn set_liked(&self, t: &Track, on: bool) {
        self.put(t);
        let db = self.db.lock().unwrap();
        if on {
            let _ = db.execute(
                "INSERT OR REPLACE INTO likes (id, ts) VALUES (?1, ?2)",
                params![t.id, now()],
            );
        } else {
            let _ = db.execute("DELETE FROM likes WHERE id = ?1", [&t.id]);
        }
    }

    pub fn liked(&self) -> Vec<Track> {
        self.tracks_query(
            "SELECT t.json FROM likes l JOIN tracks t ON t.id = l.id ORDER BY l.ts DESC",
            [],
        )
    }

    pub fn add_history(&self, t: &Track) {
        self.put(t);
        let db = self.db.lock().unwrap();
        let _ = db.execute(
            "DELETE FROM history WHERE id = ?1 AND ts > ?2",
            params![t.id, now() - 600],
        );
        let _ = db.execute(
            "INSERT INTO history (id, ts) VALUES (?1, ?2)",
            params![t.id, now()],
        );
    }

    pub fn history(&self, limit: i64) -> Vec<Track> {
        self.tracks_query(
            "SELECT t.json FROM (SELECT id, MAX(ts) m FROM history GROUP BY id ORDER BY m DESC LIMIT ?1) h JOIN tracks t ON t.id = h.id ORDER BY h.m DESC",
            [limit],
        )
    }

    pub fn most_played(&self, limit: i64) -> Vec<Track> {
        self.tracks_query(
            "SELECT t.json FROM (SELECT id, COUNT(*) c FROM history WHERE ts > ?2 GROUP BY id ORDER BY c DESC LIMIT ?1) h JOIN tracks t ON t.id = h.id ORDER BY h.c DESC",
            [limit, now() - 30 * 86400],
        )
    }

    pub fn record_listen(&self, id: &str, secs: f64) {
        if secs <= 0.5 || id.is_empty() {
            return;
        }
        let db = self.db.lock().unwrap();
        let _ = db.execute(
            "INSERT INTO play_stats (id, secs, plays) VALUES (?1, ?2, 1)
             ON CONFLICT(id) DO UPDATE SET secs = secs + ?2, plays = plays + 1",
            params![id, secs],
        );
    }

    pub fn collision_stats(&self) -> CollisionStats {
        let first = self
            .tracks_query(
                "SELECT t.json FROM history h JOIN tracks t ON t.id = h.id ORDER BY h.ts ASC LIMIT 1",
                [],
            )
            .into_iter()
            .next()
            .or_else(|| self.liked().into_iter().last());

        let mut top = self.tracks_query(
            "SELECT t.json FROM play_stats p JOIN tracks t ON t.id = p.id ORDER BY p.secs DESC, p.plays DESC LIMIT 16",
            [],
        );
        for t in self.tracks_query(
            "SELECT t.json FROM (SELECT id, COUNT(*) c, MAX(ts) m FROM history GROUP BY id ORDER BY c DESC, m DESC LIMIT 16) h JOIN tracks t ON t.id = h.id ORDER BY h.c DESC, h.m DESC",
            [],
        ) {
            if top.len() >= 16 {
                break;
            }
            if !top.iter().any(|x| x.id == t.id) {
                top.push(t);
            }
        }
        for t in self.liked() {
            if top.len() >= 16 {
                break;
            }
            if !top.iter().any(|x| x.id == t.id) {
                top.push(t);
            }
        }
        if let Some(ref f) = first
            && top.is_empty()
        {
            top.push(f.clone());
        }

        let tracked_secs: f64 = {
            let db = self.db.lock().unwrap();
            db.query_row("SELECT COALESCE(SUM(secs), 0.0) FROM play_stats", [], |r| {
                r.get::<_, f64>(0)
            })
            .unwrap_or(0.0)
        };
        let minutes = if tracked_secs >= 60.0 {
            (tracked_secs / 60.0).floor() as u64
        } else {
            0
        };

        let top_genre = infer_genre(&top);
        CollisionStats {
            first_song: first,
            top_tracks: top,
            minutes_year: minutes,
            top_genre,
        }
    }

    pub fn add_skip(&self, id: &str) {
        let _ = self.db.lock().unwrap().execute(
            "INSERT INTO skips (id, ts) VALUES (?1, ?2)",
            params![id, now()],
        );
    }

    fn pairs(&self, sql: &str, since: i64) -> Vec<(String, i64)> {
        let db = self.db.lock().unwrap();
        let Ok(mut st) = db.prepare(sql) else {
            return vec![];
        };
        st.query_map([since], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })
        .map(|rows| rows.filter_map(|r| r.ok()).collect())
        .unwrap_or_default()
    }

    pub fn history_events(&self, days: i64) -> Vec<(String, i64)> {
        self.pairs(
            "SELECT id, ts FROM history WHERE ts > ?1 ORDER BY ts",
            now() - days * 86400,
        )
    }

    pub fn skip_events(&self, days: i64) -> Vec<(String, i64)> {
        self.pairs(
            "SELECT id, ts FROM skips WHERE ts > ?1",
            now() - days * 86400,
        )
    }

    pub fn like_events(&self) -> Vec<(String, i64)> {
        self.pairs("SELECT id, ts FROM likes WHERE ts > ?1", 0)
    }

    pub fn tracks_by_ids(&self, ids: &[String]) -> Vec<Track> {
        ids.iter().filter_map(|id| self.get(id)).collect()
    }

    pub fn clear_history(&self) {
        let db = self.db.lock().unwrap();
        let _ = db.execute("DELETE FROM history", []);
        let _ = db.execute("DELETE FROM skips", []);
    }

    pub fn playlists(&self) -> Vec<Playlist> {
        let ids: Vec<(i64, String, i64)> = {
            let db = self.db.lock().unwrap();
            let mut st = db
                .prepare("SELECT p.id, p.name, (SELECT COUNT(*) FROM playlist_items i WHERE i.pid = p.id) FROM playlists p ORDER BY p.ts DESC")
                .unwrap();
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .map(|r| r.filter_map(|x| x.ok()).collect())
                .unwrap_or_default()
        };
        ids.into_iter()
            .map(|(id, name, count)| {
                let cover = self
                    .playlist_tracks(id)
                    .into_iter()
                    .next()
                    .map(|t| t.cover)
                    .unwrap_or_default();
                Playlist {
                    id,
                    name,
                    count,
                    cover,
                }
            })
            .collect()
    }

    pub fn create_playlist(&self, name: &str) -> i64 {
        let db = self.db.lock().unwrap();
        let _ = db.execute(
            "INSERT INTO playlists (name, ts) VALUES (?1, ?2)",
            params![name, now()],
        );
        db.last_insert_rowid()
    }

    pub fn rename_playlist(&self, id: i64, name: &str) {
        let _ = self.db.lock().unwrap().execute(
            "UPDATE playlists SET name = ?2 WHERE id = ?1",
            params![id, name],
        );
    }

    pub fn import_playlist(&self, source: &str, name: &str, tracks: &[Track]) -> Result<usize> {
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction()?;
        let known: Option<i64> = tx
            .query_row(
                "SELECT p.id FROM imports i JOIN playlists p ON p.id = i.pid WHERE i.source = ?1",
                [source],
                |r| r.get(0),
            )
            .optional()?;
        let pid = match known {
            Some(p) => p,
            None => {
                tx.execute(
                    "INSERT INTO playlists (name, ts) VALUES (?1, ?2)",
                    params![name, now()],
                )?;
                let p = tx.last_insert_rowid();
                tx.execute(
                    "INSERT OR REPLACE INTO imports (source, pid) VALUES (?1, ?2)",
                    params![source, p],
                )?;
                p
            }
        };
        let mut pos: i64 = tx.query_row(
            "SELECT COALESCE(MAX(pos), -1) + 1 FROM playlist_items WHERE pid = ?1",
            [pid],
            |r| r.get(0),
        )?;
        let mut added = 0;
        for t in tracks {
            put_in(&tx, t)?;
            let n = tx.execute(
                "INSERT INTO playlist_items (pid, pos, id) SELECT ?1, ?2, ?3
                 WHERE NOT EXISTS (SELECT 1 FROM playlist_items WHERE pid = ?1 AND id = ?3)",
                params![pid, pos, t.id],
            )?;
            pos += n as i64;
            added += n;
        }
        if added > 0 {
            tx.execute(
                "UPDATE playlists SET ts = ?2 WHERE id = ?1",
                params![pid, now()],
            )?;
        }
        tx.commit()?;
        Ok(added)
    }

    pub fn import_likes(&self, tracks: &[Track]) -> Result<usize> {
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction()?;
        let start = now();
        let mut added = 0;
        for (i, t) in tracks.iter().enumerate() {
            put_in(&tx, t)?;
            added += tx.execute(
                "INSERT OR IGNORE INTO likes (id, ts) VALUES (?1, ?2)",
                params![t.id, start - i as i64],
            )?;
        }
        tx.commit()?;
        Ok(added)
    }

    pub fn delete_playlist(&self, id: i64) {
        let db = self.db.lock().unwrap();
        let _ = db.execute("DELETE FROM imports WHERE pid = ?1", [id]);
        let _ = db.execute("DELETE FROM playlist_items WHERE pid = ?1", [id]);
        let _ = db.execute("DELETE FROM playlists WHERE id = ?1", [id]);
    }

    pub fn playlist_name(&self, id: i64) -> Option<String> {
        self.db
            .lock()
            .unwrap()
            .query_row("SELECT name FROM playlists WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .optional()
            .ok()
            .flatten()
    }

    pub fn add_to_playlist(&self, pid: i64, t: &Track) {
        self.put(t);
        let db = self.db.lock().unwrap();
        let exists = db
            .query_row(
                "SELECT 1 FROM playlist_items WHERE pid = ?1 AND id = ?2",
                params![pid, t.id],
                |_| Ok(()),
            )
            .optional()
            .ok()
            .flatten()
            .is_some();
        if exists {
            return;
        }
        let pos: i64 = db
            .query_row(
                "SELECT COALESCE(MAX(pos), -1) + 1 FROM playlist_items WHERE pid = ?1",
                [pid],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let _ = db.execute(
            "INSERT INTO playlist_items (pid, pos, id) VALUES (?1, ?2, ?3)",
            params![pid, pos, t.id],
        );
        let _ = db.execute(
            "UPDATE playlists SET ts = ?2 WHERE id = ?1",
            params![pid, now()],
        );
    }

    pub fn remove_from_playlist(&self, pid: i64, id: &str) {
        let _ = self.db.lock().unwrap().execute(
            "DELETE FROM playlist_items WHERE pid = ?1 AND id = ?2",
            params![pid, id],
        );
    }

    pub fn playlist_tracks(&self, pid: i64) -> Vec<Track> {
        self.tracks_query("SELECT t.json FROM playlist_items i JOIN tracks t ON t.id = i.id WHERE i.pid = ?1 ORDER BY i.pos", [pid])
    }

    pub fn is_saved(&self, kind: Kind, id: &str) -> bool {
        let db = self.db.lock().unwrap();
        db.query_row(
            "SELECT 1 FROM saved WHERE kind = ?1 AND id = ?2",
            params![kind.as_str(), id],
            |_| Ok(()),
        )
        .optional()
        .ok()
        .flatten()
        .is_some()
    }

    pub fn set_saved(&self, c: &Card, on: bool) {
        let db = self.db.lock().unwrap();
        if on {
            let _ = db.execute(
                "INSERT OR REPLACE INTO saved (kind, id, title, subtitle, cover, ts) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![c.kind.as_str(), c.id, c.title, c.subtitle, c.cover, now()],
            );
        } else {
            let _ = db.execute(
                "DELETE FROM saved WHERE kind = ?1 AND id = ?2",
                params![c.kind.as_str(), c.id],
            );
        }
    }

    pub fn saved(&self) -> Vec<Card> {
        let db = self.db.lock().unwrap();
        let mut st = db
            .prepare("SELECT kind, id, title, subtitle, cover FROM saved ORDER BY ts DESC")
            .unwrap();
        st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })
        .map(|rows| {
            rows.filter_map(|x| x.ok())
                .filter_map(|(k, id, title, subtitle, cover)| {
                    Some(Card {
                        kind: Kind::parse(&k)?,
                        id,
                        title,
                        subtitle,
                        cover,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
    }

    pub fn setting(&self, key: &str) -> Option<String> {
        self.db
            .lock()
            .unwrap()
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()
            .ok()
            .flatten()
    }

    pub fn set_setting(&self, key: &str, value: &str) {
        let _ = self.db.lock().unwrap().execute(
            "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
            params![key, value],
        );
    }

    pub fn add_download(&self, t: &Track, path: &str, size: u64) {
        self.put(t);
        let _ = self.db.lock().unwrap().execute(
            "INSERT OR REPLACE INTO downloads (id, path, size, ts) VALUES (?1, ?2, ?3, ?4)",
            params![t.id, path, size as i64, now()],
        );
    }

    pub fn download_path(&self, id: &str) -> Option<String> {
        let p: Option<String> = self
            .db
            .lock()
            .unwrap()
            .query_row("SELECT path FROM downloads WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .optional()
            .ok()
            .flatten();
        p.filter(|p| Path::new(p).is_file())
    }

    pub fn remove_download(&self, id: &str) -> Option<String> {
        let db = self.db.lock().unwrap();
        let p: Option<String> = db
            .query_row("SELECT path FROM downloads WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .optional()
            .ok()
            .flatten();
        let _ = db.execute("DELETE FROM downloads WHERE id = ?1", [id]);
        p
    }

    pub fn downloads(&self) -> Vec<Track> {
        self.tracks_query(
            "SELECT t.json FROM downloads d JOIN tracks t ON t.id = d.id ORDER BY d.ts DESC",
            [],
        )
    }

    pub fn downloaded_set(&self) -> HashSet<String> {
        let db = self.db.lock().unwrap();
        let mut st = db.prepare("SELECT id FROM downloads").unwrap();
        st.query_map([], |r| r.get::<_, String>(0))
            .map(|r| r.filter_map(|x| x.ok()).collect())
            .unwrap_or_default()
    }

    pub fn download_bytes(&self) -> u64 {
        self.db
            .lock()
            .unwrap()
            .query_row("SELECT COALESCE(SUM(size), 0) FROM downloads", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap_or(0) as u64
    }

    pub fn local_tracks(&self) -> Vec<Track> {
        let mut v = self.tracks_query("SELECT json FROM tracks WHERE local = 1", []);
        v.sort_by(|a, b| {
            a.artist_line()
                .to_lowercase()
                .cmp(&b.artist_line().to_lowercase())
                .then(a.album.cmp(&b.album))
                .then(a.title.cmp(&b.title))
        });
        v
    }

    pub fn scan(&self, root: &Path) -> usize {
        use lofty::file::{AudioFile, TaggedFileExt};
        use lofty::tag::Accessor;
        let mut found = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(d) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else {
                continue;
            };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if matches!(
                    p.extension()
                        .and_then(|x| x.to_str())
                        .map(|x| x.to_ascii_lowercase())
                        .as_deref(),
                    Some("mp3" | "flac" | "ogg" | "opus" | "m4a" | "wav" | "aac" | "wma" | "aiff")
                ) {
                    found.push(p);
                }
            }
        }
        let mut seen = HashSet::new();
        for p in &found {
            let ps = p.to_string_lossy().to_string();
            let id = format!("local:{:016x}", fnv(&ps));
            seen.insert(id.clone());
            let mut t = Track {
                id: id.clone(),
                path: Some(ps.clone()),
                ..Default::default()
            };
            t.title = p
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            if let Ok(f) = lofty::read_from_path(p) {
                t.duration = f.properties().duration().as_secs() as u32;
                if let Some(tag) = f.primary_tag().or_else(|| f.first_tag()) {
                    if let Some(x) = tag.title() {
                        t.title = x.to_string();
                    }
                    if let Some(x) = tag.artist() {
                        t.artists = x
                            .split(['/', ';'])
                            .map(|n| Artist {
                                id: None,
                                name: n.trim().to_string(),
                            })
                            .collect();
                    }
                    if let Some(x) = tag.album() {
                        t.album = Some((String::new(), x.to_string()));
                    }
                    if let Some(pic) = tag.pictures().first() {
                        let key =
                            format!("{:016x}", fnv(&format!("{:?}{}", t.album, t.artist_line())));
                        let cp = self.covers.join(format!("{key}.img"));
                        if !cp.exists() {
                            let _ = std::fs::write(&cp, pic.data());
                        }
                        t.cover = cp.to_string_lossy().to_string();
                    }
                }
            }
            self.put(&t);
        }
        let db = self.db.lock().unwrap();
        let ids: Vec<String> = {
            let mut st = db.prepare("SELECT id FROM tracks WHERE local = 1").unwrap();
            st.query_map([], |r| r.get(0))
                .map(|r| r.filter_map(|x| x.ok()).collect())
                .unwrap_or_default()
        };
        for id in ids {
            if !seen.contains(&id) && !id.is_empty() {
                let _ = db.execute("DELETE FROM tracks WHERE id = ?1 AND id NOT IN (SELECT id FROM likes) AND id NOT IN (SELECT id FROM playlist_items)", [&id]);
            }
        }
        found.len()
    }
}

fn put_in(db: &Connection, t: &Track) -> rusqlite::Result<usize> {
    db.execute(
        "INSERT INTO tracks (id, json, local) VALUES (?1, ?2, ?3) ON CONFLICT(id) DO UPDATE SET json = excluded.json",
        params![t.id, serde_json::to_string(t).unwrap_or_default(), t.is_local() as i64],
    )
}

fn fnv(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(id: &str) -> Track {
        Track {
            id: id.into(),
            title: id.into(),
            ..Default::default()
        }
    }

    fn ids(v: Vec<Track>) -> Vec<String> {
        v.into_iter().map(|t| t.id).collect()
    }

    fn open(name: &str) -> (Library, PathBuf) {
        let d = std::env::temp_dir().join(format!("korimako-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        (Library::open(&d).unwrap(), d)
    }

    #[test]
    fn importing_again_merges() {
        let (lib, d) = open("import");
        assert_eq!(
            lib.import_playlist("s:1", "Mix", &[t("b"), t("a"), t("b")])
                .unwrap(),
            2
        );
        let pid = lib.playlists()[0].id;
        lib.rename_playlist(pid, "Mine");
        lib.add_to_playlist(pid, &t("own"));
        assert_eq!(
            lib.import_playlist("s:1", "Mix", &[t("a"), t("c")])
                .unwrap(),
            1
        );
        assert_eq!(lib.playlists().len(), 1);
        assert_eq!(lib.playlists()[0].name, "Mine");
        assert_eq!(ids(lib.playlist_tracks(pid)), ["b", "a", "own", "c"]);
        lib.delete_playlist(pid);
        assert_eq!(lib.import_playlist("s:1", "Mix", &[t("a")]).unwrap(), 1);
        assert_eq!(lib.playlists()[0].name, "Mix");
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn imported_likes_keep_their_order() {
        let (lib, d) = open("likes");
        assert_eq!(
            lib.import_likes(&[t("new"), t("mid"), t("old")]).unwrap(),
            3
        );
        assert_eq!(ids(lib.liked()), ["new", "mid", "old"]);
        assert_eq!(lib.import_likes(&[t("old"), t("new")]).unwrap(), 0);
        assert_eq!(ids(lib.liked()), ["new", "mid", "old"]);
        std::fs::remove_dir_all(d).unwrap();
    }
}
