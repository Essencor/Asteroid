use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::library::Library;
use crate::model::{Card, Kind};
use crate::net::Net;
use crate::reco::{Profile, today};

const WINDOW: i64 = 56;
const WIDE: i64 = 150;
const ARTISTS: usize = 14;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Release {
    pub title: String,
    pub artist: String,
    pub kind: String,
    pub day: i64,
    pub cover: String,
    pub yt: Option<Card>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Fresh {
    pub day: i64,
    pub ids: HashMap<String, u64>,
    pub matched: HashMap<String, Option<Card>>,
    pub releases: Vec<Release>,
}

fn path(dir: &Path) -> PathBuf {
    dir.join("fresh.json")
}

pub fn load(dir: &Path) -> Option<Fresh> {
    serde_json::from_slice(&std::fs::read(path(dir)).ok()?).ok()
}

fn key(s: &str) -> String {
    s.to_lowercase()
        .replace("the ", "")
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

fn base_title(s: &str) -> String {
    let mut t = s.to_lowercase();
    for (o, c) in [('(', ')'), ('[', ']')] {
        while let (Some(a), Some(b)) = (t.find(o), t.find(c)) {
            if b <= a {
                break;
            }
            t.replace_range(a..=b, "");
        }
    }
    t.chars().filter(|c| c.is_alphanumeric()).collect()
}

pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn parse_day(s: &str) -> Option<i64> {
    let mut it = s.split('-').map(|x| x.parse::<i64>().ok());
    Some(days_from_civil(it.next()??, it.next()??, it.next()??))
}

pub fn ago(day: i64) -> String {
    match today() - day {
        i64::MIN..=0 => "Today".into(),
        1 => "Yesterday".into(),
        n @ 2..=6 => format!("{n} days ago"),
        7..=13 => "Last week".into(),
        n => format!("{} weeks ago", n / 7),
    }
}

async fn get(net: &Net, url: &str, query: &[(&str, &str)]) -> Option<Value> {
    let r = net
        .http
        .get(url)
        .query(query)
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await
        .ok()?;
    if !r.status().is_success() {
        return None;
    }
    r.json::<Value>().await.ok()
}

async fn find_artist(net: &Net, name: &str) -> u64 {
    let Some(v) = get(
        net,
        "https://api.deezer.com/search/artist",
        &[("q", name), ("limit", "8")],
    )
    .await
    else {
        return u64::MAX;
    };
    let k = key(name);
    v["data"]
        .as_array()
        .and_then(|a| {
            a.iter()
                .filter(|x| key(x["name"].as_str().unwrap_or_default()) == k)
                .max_by_key(|x| x["nb_fan"].as_u64().unwrap_or(0))
        })
        .and_then(|x| x["id"].as_u64())
        .unwrap_or(0)
}

async fn releases_of(net: &Net, id: u64, name: &str, from: i64) -> Vec<Release> {
    let Some(v) = get(
        net,
        &format!("https://api.deezer.com/artist/{id}/albums"),
        &[("limit", "40")],
    )
    .await
    else {
        return vec![];
    };
    let now = today();
    v["data"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    let day = parse_day(x["release_date"].as_str()?)?;
                    if day < from || day > now + 1 {
                        return None;
                    }
                    let kind = match x["record_type"].as_str().unwrap_or("album") {
                        "single" => "Single",
                        "ep" => "EP",
                        "compile" => return None,
                        _ => "Album",
                    };
                    Some(Release {
                        title: x["title"].as_str()?.to_string(),
                        artist: name.to_string(),
                        kind: kind.into(),
                        day,
                        cover: x["cover_xl"]
                            .as_str()
                            .or(x["cover_big"].as_str())
                            .unwrap_or_default()
                            .to_string(),
                        yt: None,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn top_artists(lib: &Library) -> Vec<String> {
    let p = Profile::build(lib);
    let mut v: Vec<(&String, &f32)> = p.artist.iter().filter(|(_, s)| **s > 0.3).collect();
    v.sort_by(|a, b| b.1.total_cmp(a.1).then(a.0.cmp(b.0)));
    v.into_iter()
        .take(ARTISTS)
        .filter_map(|(k, _)| p.names.get(k).cloned())
        .collect()
}

pub fn stale(f: &Option<Fresh>) -> bool {
    f.as_ref().map(|f| f.day != today()).unwrap_or(true)
}

pub async fn build(net: &Net, lib: &Library, dir: &Path) -> Fresh {
    let mut f = load(dir).unwrap_or_default();
    let names = top_artists(lib);
    let missing: Vec<String> = names
        .iter()
        .filter(|n| !f.ids.contains_key(&key(n)))
        .cloned()
        .collect();
    let found = futures_util::future::join_all(missing.iter().map(|n| find_artist(net, n))).await;
    for (n, id) in missing.iter().zip(found) {
        if id != u64::MAX {
            f.ids.insert(key(n), id);
        }
    }
    let from = today() - WIDE;
    let lists = futures_util::future::join_all(names.iter().filter_map(|n| {
        let id = *f.ids.get(&key(n))?;
        (id > 0).then(|| releases_of(net, id, n, from))
    }))
    .await;
    let mut all: Vec<Release> = lists.into_iter().flatten().collect();
    all.sort_by(|a, b| b.day.cmp(&a.day).then(a.kind.cmp(&b.kind)));
    let mut seen = HashSet::new();
    all.retain(|r| seen.insert(base_title(&r.title)));
    let mut per: HashMap<String, usize> = HashMap::new();
    all.retain(|r| {
        let n = per.entry(key(&r.artist)).or_insert(0);
        *n += 1;
        *n <= 3
    });
    let recent = all.iter().filter(|r| r.day >= today() - WINDOW).count();
    all.truncate(if recent >= 6 { recent.min(24) } else { 10 });
    let todo: Vec<usize> = (0..all.len())
        .filter(|&i| !f.matched.contains_key(&match_key(&all[i])))
        .collect();
    let hits = futures_util::future::join_all(
        todo.iter()
            .map(|&i| net.yt.find_album(&all[i].artist, &all[i].title)),
    )
    .await;
    let mut failed = false;
    for (&i, h) in todo.iter().zip(hits) {
        match h {
            Ok(c) => {
                f.matched.insert(match_key(&all[i]), c);
            }
            Err(_) => failed = true,
        }
    }
    for r in all.iter_mut() {
        r.yt = f.matched.get(&match_key(r)).cloned().flatten();
    }
    all.retain(|r| r.yt.is_some());
    f.releases = all;
    if !failed {
        f.day = today();
    }
    let keep: HashSet<String> = f.releases.iter().map(match_key).collect();
    if f.matched.len() > 400 {
        f.matched.retain(|k, _| keep.contains(k));
    }
    let _ = std::fs::write(path(dir), serde_json::to_vec(&f).unwrap_or_default());
    f
}

fn match_key(r: &Release) -> String {
    format!("{}|{}|{}", key(&r.artist), base_title(&r.title), r.day)
}

pub fn cards(f: &Fresh, seen: &HashSet<String>) -> Vec<Card> {
    let mut ids = HashSet::new();
    let mut art = HashSet::new();
    f.releases
        .iter()
        .filter_map(|r| {
            let y = r.yt.as_ref()?;
            if !ids.insert(y.id.clone()) || (!r.cover.is_empty() && !art.insert(r.cover.clone())) {
                return None;
            }
            let when = ago(r.day);
            let sub = if seen.contains(&y.id) {
                format!("{} · {} · {when}", r.artist, r.kind)
            } else {
                format!("New · {} · {when}", r.artist)
            };
            Some(Card {
                kind: Kind::Album,
                id: y.id.clone(),
                title: r.title.clone(),
                subtitle: sub,
                cover: if y.cover.is_empty() {
                    r.cover.clone()
                } else {
                    y.cover.clone()
                },
            })
        })
        .collect()
}
