use std::time::Duration;

use slint::{ComponentHandle, Model};

use crate::{App, AppWindow};

pub fn run(ui: &AppWindow, script: String, out: std::path::PathBuf) {
    let steps: Vec<String> = script
        .split(';')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    step(ui.as_weak(), steps, 0, out);
}

fn step(w: slint::Weak<AppWindow>, steps: Vec<String>, i: usize, out: std::path::PathBuf) {
    let Some(ui) = w.upgrade() else { return };
    let Some(s) = steps.get(i).cloned() else {
        println!("DEMO done");
        return;
    };
    println!("DEMO {s}");
    let a = ui.global::<App>();
    let p: Vec<&str> = s.splitn(3, ' ').collect();
    let arg = |k: usize| p.get(k).copied().unwrap_or("").to_string();
    let num = |k: usize| arg(k).parse::<i32>().unwrap_or(0);
    let mut delay = 400u64;
    match p[0] {
        "wait" => delay = (arg(1).parse::<f64>().unwrap_or(1.0) * 1000.0) as u64,
        "nav" => a.invoke_navigate(num(1)),
        "back" => a.invoke_back(),
        "search" => {
            let q = s.get(7..).unwrap_or_default().to_string();
            a.set_search_text(q.clone().into());
            a.invoke_search(q.into());
        }
        "type" => {
            let q = s.get(5..).unwrap_or_default().to_string();
            a.set_search_text(q.clone().into());
            a.invoke_search_edited(q.into());
        }
        "filter" => a.set_search_filter(num(1)),
        "play" => a.invoke_play_from(arg(1).into(), num(2)),
        "card" => a.invoke_play_card(arg(1).into(), num(2)),
        "open" => a.invoke_open_card(arg(1).into(), num(2)),
        "genre" => {
            let m = if num(1) == 1 {
                a.get_moods()
            } else {
                a.get_genres()
            };
            if let Some(g) = m.row_data(num(2) as usize) {
                a.invoke_open_genre(g.id);
            }
        }
        "charts" => a.invoke_open_charts(arg(1).into()),
        "np" => a.invoke_open_now_playing(num(1) == 1),
        "nptab" => a.invoke_np_tab_changed(num(1)),
        "lib" => a.invoke_lib_tab_changed(num(1)),
        "menu" => {
            let a2 = arg(2);
            let v: Vec<&str> = a2.split(' ').collect();
            let x = v.first().and_then(|x| x.parse().ok()).unwrap_or(400.0);
            let y = v.get(1).and_then(|x| x.parse().ok()).unwrap_or(300.0);
            let src = arg(1);
            let (src, i) = src
                .rsplit_once('@')
                .map(|(a, b)| (a.to_string(), b.parse().unwrap_or(0)))
                .unwrap_or((src.clone(), 0));
            a.invoke_show_menu(src.into(), i, x, y);
        }
        "closemenu" => a.set_menu_open(false),
        "action" => a.invoke_menu_action(arg(1).into(), num(2)),
        "toggle" => a.invoke_toggle_play(),
        "dlcur" => a.invoke_download_current(),
        "dldetail" => a.invoke_download_detail(),
        "dlstat" => println!(
            "DEMO dl pending={} progress={} summary={} cur={}/{}",
            a.get_dl_pending(),
            a.get_dl_progress(),
            a.get_dl_summary(),
            a.get_cur_downloaded(),
            a.get_cur_dl()
        ),
        "viz" => a.invoke_set_viz(num(1) == 1),
        "glass" => a.invoke_set_glass(num(1) == 1),
        "next" => a.invoke_next(),
        "seek" => a.invoke_seek(arg(1).parse().unwrap_or(0.5)),
        "shuffle" => a.invoke_toggle_shuffle(),
        "repeat" => a.invoke_cycle_repeat(),
        "likecur" => a.invoke_like_current(),
        "newpl" => a.invoke_new_playlist(),
        "dialog" => a.invoke_dialog_done(s[7..].to_string().into()),
        "scan" => a.invoke_scan_local(s[5..].to_string().into()),
        "dynamic" => a.invoke_set_dynamic(num(1) == 1),
        "pos" => println!(
            "DEMO pos={} dur={} playing={} buffering={} title={}",
            a.get_position(),
            a.get_duration(),
            a.get_playing(),
            a.get_buffering(),
            a.get_cur_title()
        ),
        "shot" => {
            delay = 100;
            match ui.window().take_snapshot() {
                Ok(buf) => {
                    let path = out.join(format!("{}.png", arg(1)));
                    let _ = image::save_buffer(
                        &path,
                        buf.as_bytes(),
                        buf.width(),
                        buf.height(),
                        image::ExtendedColorType::Rgba8,
                    );
                    println!("DEMO saved {}", path.display());
                }
                Err(e) => println!("DEMO snapshot failed {e}"),
            }
        }
        "toast" => println!("DEMO toast={}", a.get_toast()),
        "discord" => a.invoke_set_discord(num(1) == 1),
        "lfm" => a.invoke_lastfm_connect(),
        "lfmoff" => a.invoke_lastfm_disconnect(),
        "conn" => println!(
            "DEMO discord ready={} on={} state={} lastfm ready={} state={} name={}",
            a.get_discord_ready(),
            a.get_discord_on(),
            a.get_discord_state(),
            a.get_lastfm_ready(),
            a.get_lastfm_state(),
            a.get_lastfm_name()
        ),
        "quit" => {
            let _ = slint::quit_event_loop();
            return;
        }
        _ => println!("DEMO unknown {s}"),
    }
    slint::Timer::single_shot(Duration::from_millis(delay), move || {
        step(w, steps, i + 1, out)
    });
}
