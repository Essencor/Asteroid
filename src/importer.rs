use std::cell::RefCell;
use std::collections::HashSet;
use std::future::Future;
use std::sync::OnceLock;

use korimako::google::{self, Account};
use korimako::matching;
use korimako::model::Track;
use korimako::spotify::{self, Spotify, Wanted};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use tokio::task::AbortHandle;

use super::*;

const CSV_LIMIT: u64 = 16 << 20;

#[derive(Clone)]
enum Item {
    GoogleLiked,
    Google { id: String, name: String },
    SpotifyLiked,
    Spotify { id: String, name: String },
    Link(String),
    Csv(PathBuf),
}

impl Item {
    fn name(&self) -> String {
        match self {
            Item::GoogleLiked | Item::SpotifyLiked => "Liked songs".into(),
            Item::Google { name, .. } | Item::Spotify { name, .. } => name.clone(),
            Item::Link(_) => "Spotify playlist".into(),
            Item::Csv(p) => p
                .file_stem()
                .map(|s| s.to_string_lossy().replace('_', " "))
                .unwrap_or_else(|| "Imported playlist".into()),
        }
    }

    fn is_google(&self) -> bool {
        matches!(self, Item::GoogleLiked | Item::Google { .. })
    }
}

#[derive(Default)]
struct State {
    picks: Vec<Item>,
    sheet_task: Option<AbortHandle>,
    sheet_gen: u64,
    login_task: Option<AbortHandle>,
    login_gen: u64,
    job: Option<AbortHandle>,
    job_gen: u64,
    job_google: bool,
    missing: String,
}

thread_local! {
    static IMPORT: RefCell<State> = RefCell::new(State::default());
}

static SPOTIFY: OnceLock<Spotify> = OnceLock::new();

fn state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    IMPORT.with(|s| f(&mut s.borrow_mut()))
}

fn spotify_client() -> &'static Spotify {
    SPOTIFY.get_or_init(|| Spotify::new(&ctx().dir))
}

fn account() -> Account {
    Account::new(&ctx().dir)
}

fn open_sheet(ui: &AppWindow, sheet: i32) {
    stop_sheet_task();
    let a = ui.global::<Accounts>();
    a.set_sheet_busy(false);
    a.set_sheet_error("".into());
    a.set_sheet(sheet);
}

fn stop_sheet_task() {
    state(|s| {
        s.sheet_gen += 1;
        if let Some(t) = s.sheet_task.take() {
            t.abort();
        }
    });
}

fn close_sheet(ui: &AppWindow) {
    open_sheet(ui, 0);
    ui.global::<Accounts>()
        .set_google_state(if account().signed_in() { 2 } else { 0 });
}

fn sheet_task<T: Send + 'static>(
    ui: &AppWindow,
    work: impl Future<Output = anyhow::Result<T>> + Send + 'static,
    done: impl FnOnce(&AppWindow, anyhow::Result<T>) + Send + 'static,
) {
    stop_sheet_task();
    let generation = state(|s| s.sheet_gen);
    let a = ui.global::<Accounts>();
    a.set_sheet_busy(true);
    a.set_sheet_error("".into());
    let task = ctx().rt.spawn(async move {
        let r = work.await;
        later(move |ui| {
            if state(|s| s.sheet_gen) == generation {
                ui.global::<Accounts>().set_sheet_busy(false);
                done(ui, r);
            }
        });
    });
    state(|s| s.sheet_task = Some(task.abort_handle()));
}

fn sheet_failed(ui: &AppWindow, e: &anyhow::Error) {
    let msg = short_err(e);
    let mut chars = msg.chars();
    let msg: String = chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default();
    ui.global::<Accounts>().set_sheet_error(msg.into());
}

fn google_signed_in(ui: &AppWindow, r: anyhow::Result<()>) {
    match r {
        Ok(()) => {
            ui.global::<Accounts>().set_google_state(2);
            close_sheet(ui);
            toast("Signed in to YouTube Music");
            google_library(ui);
        }
        Err(e) => sheet_failed(ui, &e),
    }
}

fn google_browser(ui: &AppWindow, i: usize) {
    let Some(b) = google::browsers().into_iter().nth(i) else {
        return;
    };
    sheet_task(
        ui,
        async move {
            let header = google::from_browser(&ctx().dir, &b).await?;
            account().sign_in(&header, ctx().hub.net().socks).await
        },
        google_signed_in,
    );
}

fn google_text(ui: &AppWindow, input: &str) {
    let input = input.trim().to_string();
    if input.is_empty() {
        return;
    }
    sheet_task(
        ui,
        async move {
            let header = google::read_input(&input, &expand(&input))?;
            account().sign_in(&header, ctx().hub.net().socks).await
        },
        google_signed_in,
    );
}

fn google_webkit(ui: &AppWindow) {
    let Some(tool) = Account::login_tool() else {
        ui.global::<Accounts>().set_sheet_error(
            "The sign-in window (korimako-login) isn't installed next to korimako".into(),
        );
        return;
    };
    let dir = account().path().to_path_buf();
    let jar = account().cookie_file();
    let socks = ctx().hub.net().socks;
    sheet_task(
        ui,
        async move {
            let out = tokio::process::Command::new(tool)
                .arg(&dir)
                .stdin(std::process::Stdio::null())
                .kill_on_drop(true)
                .output()
                .await?;
            match out.status.code() {
                Some(0) => {}
                Some(1) => anyhow::bail!("The sign-in window was closed before you finished"),
                _ => {
                    let why = String::from_utf8_lossy(&out.stderr);
                    anyhow::bail!(
                        "The sign-in window couldn't open: {}",
                        why.lines().last().unwrap_or("unknown error")
                    )
                }
            }
            let text = tokio::fs::read_to_string(&jar).await?;
            let header = google::cookie_header(&text)?;
            account().sign_in(&header, socks).await
        },
        google_signed_in,
    );
}

fn google_sign_out(ui: &AppWindow) {
    if state(|s| s.job.is_some() && s.job_google) {
        cancel_import(ui);
    }
    account().sign_out();
    close_sheet(ui);
    toast("Signed out of YouTube Music");
}

fn show_picks(ui: &AppWindow, title: &str, picks: Vec<(Item, String)>) {
    let a = ui.global::<Accounts>();
    let rows: Vec<PickData> = picks
        .iter()
        .map(|(item, subtitle)| PickData {
            title: item.name().into(),
            subtitle: subtitle.as_str().into(),
            selected: true,
        })
        .collect();
    a.set_pick_count(rows.len() as i32);
    a.set_pick_title(title.into());
    a.set_pick_items(ModelRc::new(VecModel::from(rows)));
    state(|s| s.picks = picks.into_iter().map(|p| p.0).collect());
}

fn songs(count: u64) -> String {
    format!("{count} {}", if count == 1 { "song" } else { "songs" })
}

fn google_library(ui: &AppWindow) {
    open_sheet(ui, 4);
    show_picks(ui, "Your YouTube Music library", vec![]);
    sheet_task(
        ui,
        async { account().playlists(ctx().hub.net().socks).await },
        |ui, r| match r {
            Ok(v) => {
                let mut picks = vec![(Item::GoogleLiked, "Added to your liked songs".into())];
                picks.extend(v.into_iter().map(|p| {
                    let sub = p.count.map(songs).unwrap_or_else(|| "Playlist".into());
                    (
                        Item::Google {
                            id: p.id,
                            name: p.name,
                        },
                        sub,
                    )
                }));
                show_picks(ui, "Your YouTube Music library", picks);
            }
            Err(e) => sheet_failed(ui, &e),
        },
    );
}

fn spotify_library(ui: &AppWindow) {
    open_sheet(ui, 4);
    show_picks(ui, "Your Spotify library", vec![]);
    sheet_task(
        ui,
        async {
            let http = ctx().hub.net().http.clone();
            spotify_client().playlists(&http).await
        },
        |ui, r| match r {
            Ok(v) => {
                let mut picks = vec![(Item::SpotifyLiked, "Added to your liked songs".into())];
                picks.extend(v.into_iter().map(|p| {
                    let count = p.count.map(songs);
                    let sub = [Some(p.owner).filter(|o| !o.is_empty()), count]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join(" · ");
                    (
                        Item::Spotify {
                            id: p.id,
                            name: p.name,
                        },
                        sub,
                    )
                }));
                show_picks(ui, "Your Spotify library", picks);
            }
            Err(e) => {
                sheet_failed(ui, &e);
                check_spotify();
            }
        },
    );
}

fn check_spotify() {
    spawn(async {
        let on = spotify_client().logged_in().await;
        later(move |ui| {
            let a = ui.global::<Accounts>();
            if a.get_spotify_state() != 1 {
                a.set_spotify_state(if on { 2 } else { 0 });
            }
        });
    });
}

fn stop_login() {
    state(|s| {
        s.login_gen += 1;
        if let Some(t) = s.login_task.take() {
            t.abort();
        }
    });
}

fn spotify_login(ui: &AppWindow, id: &str) {
    let id = id.trim().to_string();
    if !spotify::valid_client_id(&id) {
        ui.global::<Accounts>()
            .set_sheet_error("A Spotify client ID is 32 letters and numbers".into());
        return;
    }
    ctx().lib.set_setting("spotify_id", &id);
    stop_login();
    close_sheet(ui);
    let generation = state(|s| s.login_gen);
    let a = ui.global::<Accounts>();
    a.set_spotify_client_id(id.as_str().into());
    a.set_spotify_url("".into());
    a.set_spotify_state(1);
    let task = ctx().rt.spawn(async move {
        let r = async {
            let login = spotify::Login::start(&id).await?;
            let url = login.url.clone();
            later(move |ui| {
                if state(|s| s.login_gen) == generation {
                    ui.global::<Accounts>().set_spotify_url(url.as_str().into());
                    open_url(&url);
                }
            });
            let http = ctx().hub.net().http.clone();
            spotify_client().finish(&http, login).await
        }
        .await;
        later(move |ui| {
            if state(|s| s.login_gen) != generation {
                return;
            }
            let a = ui.global::<Accounts>();
            match r {
                Ok(()) => {
                    a.set_spotify_state(2);
                    toast("Logged in to Spotify");
                    if a.get_sheet() == 0 {
                        spotify_library(ui);
                    }
                }
                Err(e) => {
                    a.set_spotify_state(0);
                    toast(format!("Spotify: {}", short_err(&e)));
                }
            }
        });
    });
    state(|s| s.login_task = Some(task.abort_handle()));
}

fn spotify_logout(ui: &AppWindow) {
    if state(|s| s.job.is_some() && !s.job_google) {
        cancel_import(ui);
    }
    stop_login();
    close_sheet(ui);
    ui.global::<Accounts>().set_spotify_state(0);
    spawn(async {
        spotify_client().logout().await;
    });
    toast("Logged out of Spotify");
}

fn link_import(ui: &AppWindow, input: &str) {
    let input = input.trim();
    if input.is_empty() {
        return;
    }
    let item = if let Some(id) = spotify::playlist_id(input) {
        Item::Link(id)
    } else {
        let path = expand(input);
        if !path.is_file() {
            ui.global::<Accounts>().set_sheet_error(
                "That isn't a Spotify playlist link or a file on this computer".into(),
            );
            return;
        }
        Item::Csv(path)
    };
    close_sheet(ui);
    start_import(ui, vec![item]);
}

fn pick_count(ui: &AppWindow) {
    let a = ui.global::<Accounts>();
    let m = a.get_pick_items();
    let n = (0..m.row_count())
        .filter(|i| m.row_data(*i).is_some_and(|r| r.selected))
        .count();
    a.set_pick_count(n as i32);
}

fn pick_set(ui: &AppWindow, which: Option<usize>, on: bool) {
    let m = ui.global::<Accounts>().get_pick_items();
    for i in 0..m.row_count() {
        if which.is_some_and(|w| w != i) {
            continue;
        }
        if let Some(mut r) = m.row_data(i) {
            r.selected = if which.is_some() { !r.selected } else { on };
            m.set_row_data(i, r);
        }
    }
    pick_count(ui);
}

fn pick_import(ui: &AppWindow) {
    let m = ui.global::<Accounts>().get_pick_items();
    let items: Vec<Item> = state(|s| {
        s.picks
            .iter()
            .enumerate()
            .filter(|(i, _)| m.row_data(*i).is_some_and(|r| r.selected))
            .map(|(_, p)| p.clone())
            .collect()
    });
    close_sheet(ui);
    start_import(ui, items);
}

fn progress(generation: u64, status: String, amount: f32) {
    later(move |ui| {
        if state(|s| s.job_gen) == generation {
            let a = ui.global::<Accounts>();
            a.set_import_status(status.into());
            a.set_import_progress(amount);
        }
    });
}

struct Outcome {
    line: String,
    missing: Vec<Wanted>,
}

async fn matched(
    generation: u64,
    name: &str,
    wanted: Vec<Wanted>,
    base: f32,
    share: f32,
) -> anyhow::Result<matching::Matched> {
    let total = wanted.len();
    let net = ctx().hub.net();
    matching::match_all(&net.yt, wanted, |done| {
        progress(
            generation,
            format!("Finding songs for “{name}”: {done} of {total}"),
            base + share * done as f32 / total.max(1) as f32,
        );
    })
    .await
}

async fn import_one(
    generation: u64,
    item: &Item,
    base: f32,
    share: f32,
) -> anyhow::Result<Outcome> {
    let mut name = item.name();
    progress(generation, format!("Reading “{name}”"), base);
    let net = ctx().hub.net();
    let mut partial = false;
    let mut missing = Vec::new();
    let tracks: Vec<Track> = match item {
        Item::GoogleLiked => account().liked(net.socks).await?,
        Item::Google { id, .. } => account().playlist(id, net.socks).await?,
        _ => {
            let wanted = match item {
                Item::SpotifyLiked => spotify_client().liked(&net.http).await?,
                Item::Spotify { id, name } => {
                    let s = spotify_client().playlist(&net.http, id, name).await?;
                    partial = s.partial;
                    s.tracks
                }
                Item::Link(id) => {
                    let s = if spotify_client().logged_in().await {
                        let listed = spotify_client()
                            .playlists(&net.http)
                            .await
                            .unwrap_or_default();
                        match listed.into_iter().find(|p| p.id == *id) {
                            Some(p) => spotify_client().playlist(&net.http, id, &p.name).await?,
                            None => spotify::public_playlist(&net.http, id).await?,
                        }
                    } else {
                        spotify::public_playlist(&net.http, id).await?
                    };
                    name = s.name;
                    partial = s.partial;
                    s.tracks
                }
                Item::Csv(path) => {
                    if tokio::fs::metadata(path).await?.len() > CSV_LIMIT {
                        anyhow::bail!("that file is too big to be a playlist");
                    }
                    spotify::parse_csv(&tokio::fs::read_to_string(path).await?)?
                }
                Item::GoogleLiked | Item::Google { .. } => Vec::new(),
            };
            let m = matched(generation, &name, wanted, base, share).await?;
            missing = m.missing;
            m.tracks
        }
    };
    let mut seen = HashSet::new();
    let tracks: Vec<Track> = tracks
        .into_iter()
        .filter(|t| !t.id.is_empty() && seen.insert(t.id.clone()))
        .collect();
    let source = match item {
        Item::GoogleLiked | Item::SpotifyLiked => None,
        Item::Google { id, .. } => Some(format!("youtube:{id}")),
        Item::Spotify { id, .. } | Item::Link(id) => Some(format!("spotify:{id}")),
        Item::Csv(p) => Some(format!("csv:{}", p.display())),
    };
    let found = tracks.len();
    let added = match &source {
        _ if tracks.is_empty() => 0,
        Some(s) => ctx().lib.import_playlist(s, &name, &tracks)?,
        None => ctx().lib.import_likes(&tracks)?,
    };
    let liked = source.is_none();
    later(move |ui| imported(ui, liked, tracks));
    let mut line = if found == 0 {
        format!("“{name}”: no songs found")
    } else {
        format!("“{name}”: {added} added")
    };
    if found > added {
        line.push_str(&format!(", {} already there", found - added));
    }
    if !missing.is_empty() {
        line.push_str(&format!(", {} not found", missing.len()));
    }
    if partial {
        line.push_str(&format!(
            " (only the first {} songs could be read, use a CSV for the rest)",
            spotify::EMBED_LIMIT
        ));
    }
    Ok(Outcome { line, missing })
}

fn imported(ui: &AppWindow, liked: bool, tracks: Vec<Track>) {
    if liked {
        st(|s| s.liked = ctx().lib.liked_set());
        refresh_liked_flags(ui);
        if st(|s| s.auto_dl) {
            ctx().dl.enqueue(tracks);
            refresh_liked_flags(ui);
        }
    }
    refresh_playlists(ui);
    let a = ui.global::<App>();
    if a.get_page() == 2 {
        refresh_library(ui);
    }
}

fn start_import(ui: &AppWindow, items: Vec<Item>) {
    if items.is_empty() {
        return;
    }
    if state(|s| s.job.is_some()) {
        toast("An import is already running");
        return;
    }
    let generation = state(|s| {
        s.job_gen += 1;
        s.job_google = items.iter().any(Item::is_google);
        s.missing.clear();
        s.job_gen
    });
    let a = ui.global::<Accounts>();
    a.set_import_busy(true);
    a.set_import_progress(0.0);
    a.set_import_status("Starting".into());
    a.set_import_report("".into());
    a.set_import_missing(0);
    ui.global::<App>().set_lib_tab(1);
    navigate(ui, 2);
    toast("Import started");
    let task = ctx().rt.spawn(async move {
        let share = 1.0 / items.len() as f32;
        let mut lines = Vec::new();
        let mut missing = Vec::new();
        for (i, item) in items.iter().enumerate() {
            match import_one(generation, item, i as f32 * share, share).await {
                Ok(o) => {
                    lines.push(o.line);
                    missing.extend(o.missing);
                }
                Err(e) => lines.push(format!("“{}” failed: {}", item.name(), short_err(&e))),
            }
        }
        later(move |ui| {
            if state(|s| s.job_gen) != generation {
                return;
            }
            state(|s| {
                s.job = None;
                s.missing = missing
                    .iter()
                    .map(|w| format!("{} - {}", w.artists.join(", "), w.title))
                    .collect::<Vec<_>>()
                    .join("\n");
            });
            let a = ui.global::<Accounts>();
            a.set_import_busy(false);
            a.set_import_missing(missing.len() as i32);
            a.set_import_report(lines.join("\n").into());
            toast("Import finished");
            check_spotify();
        });
    });
    state(|s| s.job = Some(task.abort_handle()));
}

fn cancel_import(ui: &AppWindow) {
    state(|s| {
        s.job_gen += 1;
        if let Some(t) = s.job.take() {
            t.abort();
        }
    });
    let a = ui.global::<Accounts>();
    a.set_import_busy(false);
    a.set_import_report("Import cancelled. Playlists already finished were kept.".into());
    refresh_playlists(ui);
}

pub fn setup(ui: &AppWindow) {
    google::clean_up(&ctx().dir);
    let a = ui.global::<Accounts>();
    a.set_google_state(if account().signed_in() { 2 } else { 0 });
    a.set_spotify_state(if ctx().rt.block_on(spotify_client().logged_in()) {
        2
    } else {
        0
    });
    a.set_spotify_redirect(spotify::REDIRECT.into());
    a.set_spotify_client_id(
        ctx()
            .lib
            .setting("spotify_id")
            .or_else(spotify::builtin_id)
            .unwrap_or_default()
            .into(),
    );
    let w = ui.as_weak();
    macro_rules! on {
        ($setter:ident, |$ui:ident $(, $arg:ident : $t:ty)*| $body:block) => {{
            let w = w.clone();
            a.$setter(move |$($arg: $t),*| {
                if let Some(u) = w.upgrade() {
                    let $ui = &u;
                    $body
                }
            });
        }};
    }
    on!(on_google_open, |ui| {
        let names: Vec<SharedString> = google::browsers()
            .into_iter()
            .map(|b| b.name.into())
            .collect();
        ui.global::<Accounts>()
            .set_browsers(ModelRc::new(VecModel::from(names)));
        open_sheet(ui, 1);
    });
    on!(on_google_web, |ui| { google_webkit(ui) });
    on!(on_google_browser, |ui, i: i32| {
        google_browser(ui, i as usize)
    });
    on!(on_google_text, |ui, t: SharedString| {
        google_text(ui, &t)
    });
    on!(on_google_sign_out, |ui| { google_sign_out(ui) });
    on!(on_google_library, |ui| { google_library(ui) });
    on!(on_spotify_open, |ui| { open_sheet(ui, 2) });
    on!(on_spotify_dashboard, |_ui| { open_url(spotify::DASHBOARD) });
    on!(on_spotify_copy_redirect, |_ui| {
        toast(if copy_text(spotify::REDIRECT) {
            "Redirect URI copied"
        } else {
            "Couldn't copy the redirect URI"
        });
    });
    on!(on_spotify_login, |ui, id: SharedString| {
        spotify_login(ui, &id)
    });
    on!(on_spotify_open_url, |ui| {
        open_url(&ui.global::<Accounts>().get_spotify_url())
    });
    on!(on_spotify_copy_url, |ui| {
        toast(if copy_text(&ui.global::<Accounts>().get_spotify_url()) {
            "Link copied, paste it in your browser"
        } else {
            "Couldn't copy the link"
        });
    });
    on!(on_spotify_cancel, |ui| {
        stop_login();
        ui.global::<Accounts>().set_spotify_state(0);
    });
    on!(on_spotify_logout, |ui| { spotify_logout(ui) });
    on!(on_spotify_library, |ui| { spotify_library(ui) });
    on!(on_link_open, |ui| { open_sheet(ui, 3) });
    on!(on_link_import, |ui, t: SharedString| {
        link_import(ui, &t)
    });
    on!(on_pick_toggle, |ui, i: i32| {
        pick_set(ui, Some(i as usize), false)
    });
    on!(on_pick_all, |ui, v: bool| { pick_set(ui, None, v) });
    on!(on_pick_import, |ui| { pick_import(ui) });
    on!(on_cancel_import, |ui| { cancel_import(ui) });
    on!(on_copy_missing, |_ui| {
        let text = state(|s| s.missing.clone());
        toast(if copy_text(&text) {
            "Missing songs copied"
        } else {
            "Couldn't copy the list"
        });
    });
    on!(on_close_sheet, |ui| { close_sheet(ui) });
}
