#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod appearance;
mod auth;
mod downloads;
mod eq;
mod i18n;
mod installer;
mod local;
mod lyrics_win;
mod model;
mod player;
mod playlist;
mod resolver;
mod search;
mod smtc;
mod storage;
mod tray_hotkey;
mod ui;
mod update;
mod win_platform;
mod vault;

use eframe::egui::ViewportBuilder;

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--smoke-playlist") {
        let id = args
            .iter()
            .skip_while(|a| *a != "--smoke-playlist")
            .nth(1)
            .map(|s| s.as_str())
            .unwrap_or("3778678");
        match playlist::import_playlist(id, None, |done, total| {
            if done == total || done == 0 {
                println!("PROGRESS {done}/{total}");
            }
        }) {
            Ok(pl) => {
                println!(
                    "PLAYLIST OK '{}' (id={}, tracks={})",
                    pl.name,
                    pl.id,
                    pl.songs.len()
                );
                for s in pl.songs.iter().take(5) {
                    println!(
                        "  [{}] {} - {} ({})",
                        s.platform.short(),
                        s.title,
                        s.artist,
                        s.format_duration()
                    );
                }
            }
            Err(e) => println!("PLAYLIST ERR: {e}"),
        }
        return Ok(());
    }

    if args.iter().any(|a| a == "--smoke-test") {
        let q = args
            .iter()
            .skip_while(|a| *a != "--smoke-test")
            .nth(1)
            .map(|s| s.as_str())
            .unwrap_or("Lemon");
        let results = search::search_all(q, model::SearchFilter::All, 3);
        println!("SEARCH '{q}' -> {} results:", results.len());
        for s in &results {
            println!(
                "  [{}] {} - {} ({}) [{}]",
                s.platform.short(),
                s.title,
                s.artist,
                s.format_duration(),
                s.id
            );
        }
        return Ok(());
    }

    let Some((lock, files)) = local::launch() else {
        return Ok(());
    };
    let (icon_dim, icon_rgba) = tray_hotkey::build_r_icon_rgba(256);
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_transparent(true)
            .with_decorations(false)
            .with_title("Rust Music")
            .with_inner_size([1120.0, 720.0])
            .with_min_inner_size([840.0, 560.0])
            .with_icon(eframe::egui::IconData {
                rgba: icon_rgba,
                width: icon_dim,
                height: icon_dim,
            }),
        ..Default::default()
    };

    let result = eframe::run_native(
        "Rust Music",
        options,
        Box::new(move |cc| {
            let mut app = ui::MusicApp::new(cc);
            if !files.is_empty() {
                app.open_files(Some(files), &cc.egui_ctx);
            }
            Ok(Box::new(app))
        }),
    );
    drop(lock);
    installer::restart();
    result
}
