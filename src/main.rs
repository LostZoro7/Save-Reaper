#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod detect;
mod engine;
mod schedule;

use slint::{ComponentHandle, ModelRc, VecModel};
use std::{cell::{Cell, RefCell}, collections::HashSet, rc::Rc, sync::{Arc, Mutex}};

use tray_icon::{
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
    MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
};

slint::include_modules!();

fn show(ui: &App) {
    let _ = ui.show();
    ui.window().set_minimized(false);
}

fn tray_image() -> Option<tray_icon::Icon> {
    let img = image::load_from_memory(include_bytes!("../assets/icon.png")).ok()?
        .resize(32, 32, image::imageops::FilterType::Lanczos3)
        .to_rgba8();
    let (w, h) = img.dimensions();
    tray_icon::Icon::from_rgba(img.into_raw(), w, h).ok()
}

/// Shows or removes the tray icon.
fn set_tray(holder: &RefCell<Option<TrayIcon>>, menu: &Menu, on: bool) {
    let mut slot = holder.borrow_mut();
    if !on { *slot = None; return; }
    if slot.is_none() {
        let mut builder = TrayIconBuilder::new()
            .with_menu(Box::new(menu.clone()))
            .with_menu_on_left_click(false)
            .with_tooltip("Save Reaper");
        if let Some(icon) = tray_image() { builder = builder.with_icon(icon); }
        *slot = builder.build().ok();
    }
}

thread_local! {
    static SELECTED: RefCell<HashSet<String>> = RefCell::default();
    static FOUND_SEL: RefCell<HashSet<String>> = RefCell::default();
}

/// Each item is "title\tsubtitle".
fn list(items: impl IntoIterator<Item = String>) -> ModelRc<CardData> {
    let v: Vec<_> = items.into_iter()
        .map(|s| {
            let mut parts = s.splitn(5, '\t');
            let title = parts.next().unwrap_or("");
            let sub = parts.next().unwrap_or("");
            let badge = parts.next().filter(|b| !b.is_empty()).map(str::to_owned).unwrap_or_else(|| {
                title.trim_start_matches("[Added] ").chars().next()
                    .map(|c| c.to_uppercase().to_string()).unwrap_or_default()
            });
            let checked = parts.next() == Some("1");
            let index = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
            CardData { title: title.into(), sub: sub.into(), badge: badge.into(), checked, index }
        })
        .collect();
    ModelRc::new(VecModel::from(v))
}

fn version_label(c: &engine::Config, g: &engine::Game, file: &str, n: usize) -> String {
    let title = match (file.get(..10), file.get(11..19)) {
        (Some(date), Some(time)) => format!("{date} at {}", time.replace('-', ":")),
        _ => file.to_string(),
    };
    let bytes = std::fs::metadata(engine::folder(c, g).join(file)).map(|m| m.len()).unwrap_or(0);
    let note = if file.contains("_before-restore") { "  ·  Saved before a restore" } else { "" };
    let changed = engine::saves_changed(c, g, file).map(|d| format!("  ·  Saves changed {d}")).unwrap_or_default();
    format!("{title}\t{:.1} KB{changed}{note}\tv{n}", bytes as f64 / 1024.0)
}

/// Order the library is shown in. Items carry their real index, so clicks still find the right game.
fn sort_order(c: &engine::Config) -> Vec<usize> {
    let mut order: Vec<usize> = (0..c.games.len()).collect();
    match c.sort_key {
        0 => {
            order.sort_by_key(|&i| c.games[i].name.to_lowercase());
            if c.sort_desc { order.reverse(); }
        }
        1 => { if c.sort_desc { order.reverse(); } }
        _ => {
            // Sort by when the saves really last changed; fall back to the date stored in the latest backup.
            let (mut dated, mut undated) = (vec![], vec![]);
            for i in 0..c.games.len() {
                let g = &c.games[i];
                let key = engine::saves_now(g)
                    .or_else(|| engine::versions(c, g).first().and_then(|f| engine::saves_changed(c, g, f)));
                match key {
                    Some(k) => dated.push((k, g.name.to_lowercase(), i)),
                    None => undated.push(i),
                }
            }
            dated.sort();
            if c.sort_desc { dated.reverse(); }
            order = dated.into_iter().map(|(_, _, i)| i).chain(undated).collect();
        }
    }
    order
}

/// Draws the scan results. Highlighted rows are the ones picked for "Add selected".
fn render_found(ui: &App, c: &engine::Config, rows: &[(engine::Game, usize)]) {
    let picked = |g: &engine::Game| FOUND_SEL.with(|s| s.borrow().contains(&g.name));
    ui.set_found(list(rows.iter().enumerate().map(|(i, (g, n))| {
        let added = c.games.iter().any(|a| engine::safe(&a.name).eq_ignore_ascii_case(&engine::safe(&g.name)));
        let mark = if added { "[Added] " } else { "" };
        format!("{mark}{}\t{n} files  ·  {}\t\t{}\t{i}", g.name, g.path, if picked(g) { "1" } else { "0" })
    })));
    ui.set_found_selected(rows.iter().filter(|(g, _)| picked(g)).count() as i32);
}

/// Looks up the save locations of a dropped or picked game (.exe or folder) and shows them in Settings.
fn identify_dropped(ui: &App, found: Arc<Mutex<Vec<(engine::Game, usize)>>>, path: std::path::PathBuf) {
    ui.set_busy(true);
    ui.set_page(2);
    ui.set_status("Looking for this game's save locations…".into());
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let result = detect::from_exe(&path);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.set_busy(false);
            match result {
                Ok(id) => {
                    let rows: Vec<_> = id.games.into_iter()
                        .filter_map(|g| engine::collect(&g).ok().map(|f| (g, f.len())))
                        .filter(|(_, n)| *n > 0)
                        .collect();
                    FOUND_SEL.with(|s| *s.borrow_mut() = rows.iter().map(|(g, _)| g.name.clone()).collect());
                    let message = if rows.is_empty() {
                        ui.set_name(id.name.clone().into());
                        format!("No save files found for {} yet. Play and save once, or add its folder with Add.", id.name)
                    } else {
                        format!("Found {} save location(s) for {}. Press Add Selected.", rows.len(), id.name)
                    };
                    *found.lock().unwrap() = rows;
                    ui.set_status(message.into());
                }
                Err(e) => ui.set_status(format!("Could not identify the game: {e}").into()),
            }
            ui.invoke_reload();
        });
    });
}

/// Which games changed after their last backup, checked off the UI thread.
fn check_changes(weak: slint::Weak<App>, c: engine::Config, store: Arc<Mutex<Vec<String>>>) {
    std::thread::spawn(move || {
        let names: Vec<String> = c.games.iter().filter(|g| engine::changed_since_backup(&c, g)).map(|g| g.name.clone()).collect();
        let text = match names.len() {
            0 => String::new(),
            1 => format!("{} has changed since its last backup.", names[0]),
            2 => format!("{} and {} have changed since their last backup.", names[0], names[1]),
            n => format!("{}, {} and {} more have changed since their last backup.", names[0], names[1], n - 2),
        };
        let count = names.len() as i32;
        *store.lock().unwrap() = names;
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.set_alert_count(count);
            ui.set_alert_text(text.into());
        });
    });
}

fn set_games(ui: &App, c: &engine::Config) {
    let picked = |g: &engine::Game| SELECTED.with(|s| s.borrow().contains(&g.name));
    ui.set_games(list(sort_order(c).into_iter().map(|i| {
        let g = &c.games[i];
        format!("{}\t{}\t\t{}\t{i}", g.name, core_last(c, g), if picked(g) { "1" } else { "0" })
    })));
    ui.set_selected_count(c.games.iter().filter(|g| picked(g)).count() as i32);
    ui.set_confirm_remove(false);
}

fn refresh(ui: &App, c: &engine::Config) {
    let selected = ui.get_game();
    set_games(ui, c);
    ui.set_game(selected);
    let versions = c.games.get(selected as usize).map(|g| engine::versions(c, g)).unwrap_or_default();
    let game = c.games.get(selected as usize);
    ui.set_game_title(game.map(|g| g.name.as_str()).unwrap_or_default().into());
    let total = versions.len();
    ui.set_versions(list(versions.iter().enumerate()
        .filter_map(|(i, v)| game.map(|g| version_label(c, g, v, total - i)))));
    let (mut count, mut bytes) = (0usize, 0u64);
    for g in &c.games {
        for v in engine::versions(c, g) {
            count += 1;
            bytes += std::fs::metadata(engine::folder(c, g).join(v)).map(|m| m.len()).unwrap_or(0);
        }
    }
    let games = c.games.len();
    ui.set_stats(format!(
        "{games} {}  ·  {count} {}  ·  {:.1} MB",
        if games == 1 { "game" } else { "games" },
        if count == 1 { "backup" } else { "backups" },
        bytes as f64 / 1_048_576.0
    ).into());
    ui.set_auto_on(c.games.get(selected as usize).is_some_and(|g| !g.skip_auto));
    ui.set_version(-1);
    ui.set_confirm(false);
    ui.set_confirm_delete(false);
}

fn core_last(c: &engine::Config, g: &engine::Game) -> String {
    let now = engine::saves_now(g);
    match engine::versions(c, g).first() {
        Some(file) if file.len() >= 16 => {
            let changed = now.or_else(|| engine::saves_changed(c, g, file))
                .map(|d| format!("  ·  Saves changed {d}"))
                .unwrap_or_default();
            format!("Last backup {} {}{changed}", &file[..10], file[11..16].replace('-', ":"))
        }
        _ => format!("Never backed up{}", now.map(|d| format!("  ·  Saves changed {d}")).unwrap_or_default()),
    }
}

/// Where the save files actually are; detected games can point deeper than their root.
fn save_dir(g: &engine::Game) -> Option<std::path::PathBuf> {
    let options = glob::MatchOptions { case_sensitive: false, ..Default::default() };
    let first = g.items.iter()
        .filter_map(|p| glob::glob_with(p, options).ok())
        .find_map(|mut found| found.find_map(Result::ok));
    match first {
        Some(p) if p.is_file() => p.parent().map(Into::into),
        Some(p) => Some(p),
        None => Some(g.path.clone().into()),
    }
}

fn exe() -> String {
    std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default()
}

/// Runs slow work off the UI thread.
fn log_path() -> std::path::PathBuf { engine::root().join("data/log.txt") }

/// Adds one timestamped line per result line to data\log.txt.
fn log_add(prefix: &str, text: &str) {
    use std::io::Write;
    let _ = std::fs::create_dir_all(engine::root().join("data"));
    let stamp = chrono::Local::now().format("%Y-%m-%d %H:%M");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log_path()) {
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let _ = writeln!(f, "{stamp}  {prefix}{line}");
        }
    }
}

/// Newest entries first. Keeps the file from growing forever.
fn log_read() -> String {
    let text = std::fs::read_to_string(log_path()).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() > 2000 {
        let _ = std::fs::write(log_path(), lines[lines.len() - 1000..].join("\n") + "\n");
    }
    lines.iter().rev().take(500).copied().collect::<Vec<_>>().join("\n")
}

/// A long result (one line per game) becomes one short status line.
fn summarize(message: &str) -> String {
    if !message.contains('\n') { return message.to_string(); }
    let count = |f: &dyn Fn(&str) -> bool| message.lines().filter(|l| f(l)).count();
    let done = count(&|l| l.ends_with("backed up"));
    let same = count(&|l| l.ends_with("unchanged"));
    let failed = count(&|l| l.contains("FAILED"));
    format!("Done: {done} backed up, {same} unchanged, {failed} failed. See Logs for details.")
}

fn run(ui: &App, job: impl FnOnce() -> String + Send + 'static) {
    ui.set_busy(true);
    ui.set_status("Working…".into());
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let message = job();
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.set_busy(false);
            log_add("", &message);
            ui.set_status(summarize(&message).into());
            ui.set_log(log_read().into());
            ui.invoke_reload();
        });
    });
}

/// Makes the native menus (tray and right-click) dark instead of white.
fn dark_menus() {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryW(name: *const u16) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    }
    unsafe {
        let name: Vec<u16> = "uxtheme.dll\0".encode_utf16().collect();
        let lib = LoadLibraryW(name.as_ptr());
        if lib.is_null() { return; }
        // Undocumented uxtheme entries: 135 = SetPreferredAppMode, 136 = FlushMenuThemes.
        let set = GetProcAddress(lib, 135usize as *const u8);
        let flush = GetProcAddress(lib, 136usize as *const u8);
        if !set.is_null() {
            let f: extern "system" fn(i32) -> i32 = std::mem::transmute(set);
            f(2); // force dark
        }
        if !flush.is_null() {
            let f: extern "system" fn() = std::mem::transmute(flush);
            f();
        }
    }
}

fn main() -> engine::Res<()> {
    dark_menus();
    let mut config = engine::load()?;
    if std::env::args().any(|a| a == "--silent") {
        config.games.retain(|g| !g.skip_auto);
        std::fs::create_dir_all(engine::root().join("data"))?;
        let result = engine::backup_all(&config);
        std::fs::write(engine::root().join("data/last-run.log"), &result)?;
        log_add("[auto] ", &result);
        return Ok(());
    }

    let ui = App::new()?;
    {
        let weak = ui.as_weak();
        ui.on_load_log(move || { if let Some(ui) = weak.upgrade() { ui.set_log(log_read().into()); } });
        let weak = ui.as_weak();
        ui.on_clear_log(move || {
            let _ = std::fs::remove_file(log_path());
            if let Some(ui) = weak.upgrade() { ui.set_log("".into()); ui.set_status("Log cleared.".into()); }
        });
    }
    ui.set_app_version(concat!("v", env!("CARGO_PKG_VERSION")).into());
    let cfg = Rc::new(RefCell::new(config));
    {
        let mut c = cfg.borrow_mut();
        ui.set_dest(c.dest.clone().into());
        ui.set_sort_key(c.sort_key);
        ui.set_sort_desc(c.sort_desc);
        // Keep the startup entry pointing at the current exe if the app was moved.
        ui.set_autostart(schedule::autostart_enabled());
        if ui.get_autostart() { let _ = schedule::set_autostart(true); }
        ui.set_keep(c.keep as i32);
        ui.set_unit(if c.every == 0 { 0 } else if c.minutes { 3 } else if c.days { 2 } else { 1 });
        ui.set_every(c.every.max(1) as i32);
        // The exe was moved: point the scheduled task at the new location.
        if c.every > 0 && c.task_exe != exe() {
            match schedule::apply(c.every, if c.minutes { 3 } else if c.days { 2 } else { 1 }) {
                Ok(()) => { c.task_exe = exe(); if let Err(e) = engine::save(&c) { ui.set_status(e.to_string().into()); } }
                Err(e) => ui.set_status(format!("Auto backup: {e}").into()),
            }
        }
        refresh(&ui, &c);
    }

    let found: Arc<Mutex<Vec<(engine::Game, usize)>>> = Default::default();
    let changed: Arc<Mutex<Vec<String>>> = Default::default();

    // Tray: menu, icon, and hiding the window when it is minimized.
    let menu = Menu::new();
    let open_item = MenuItem::new("Open", true, None);
    let backup_item = MenuItem::new("Back Up All", true, None);
    let quit_item = MenuItem::new("Quit Save Reaper", true, None);
    let _ = menu.append_items(&[&open_item, &backup_item, &PredefinedMenuItem::separator(), &quit_item]);
    let (open_id, backup_id, quit_id) = (open_item.id().clone(), backup_item.id().clone(), quit_item.id().clone());
    {
        let weak = ui.as_weak();
        MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
            if e.id == open_id {
                let _ = weak.upgrade_in_event_loop(|ui| show(&ui));
            } else if e.id == backup_id {
                let _ = weak.upgrade_in_event_loop(|ui| { if !ui.get_busy() { ui.invoke_backup_all(); } });
            } else if e.id == quit_id {
                let _ = slint::invoke_from_event_loop(|| { let _ = slint::quit_event_loop(); });
            }
        }));
        let weak = ui.as_weak();
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                let _ = weak.upgrade_in_event_loop(|ui| show(&ui));
            }
        }));
    }
    let tray_holder: Rc<RefCell<Option<TrayIcon>>> = Default::default();
    // 0 = ask, 1 = keep running in the tray, 2 = quit. The tray icon shows unless it is 2.
    let close_mode = Rc::new(Cell::new(cfg.borrow().close_mode));
    ui.set_close_mode(cfg.borrow().close_mode);
    set_tray(&tray_holder, &menu, cfg.borrow().close_mode != 2);
    {
        let (weak, shared, holder, menu, mode) = (ui.as_weak(), cfg.clone(), tray_holder.clone(), menu.clone(), close_mode.clone());
        ui.on_apply_tray(move || {
            let ui = weak.unwrap();
            let choice = ui.get_close_mode();
            let mut c = shared.borrow_mut();
            c.close_mode = choice;
            mode.set(choice);
            set_tray(&holder, &menu, choice != 2);
            let message = engine::save(&c).map_or_else(|e| e.to_string(), |_| "Saved.".into());
            ui.set_status(message.into());
        });
    }

    macro_rules! on {
        ($handler:ident, |$u:ident, $c:ident| $body:block) => {{
            let weak = ui.as_weak();
            let shared = cfg.clone();
            ui.$handler(move || {
                let $u = weak.unwrap();
                let $c = &shared;
                $body
            });
        }};
    }

    let results = found.clone();
    let changed_r = changed.clone();
    on!(on_reload, |ui, cfg| {
        let c = cfg.borrow();
        refresh(&ui, &c);
        if ui.get_page() == 0 { check_changes(ui.as_weak(), c.clone(), changed_r.clone()); }
        let rows = results.lock().unwrap();
        render_found(&ui, &c, &rows);
    });
    {
        let (weak, shared, rows) = (ui.as_weak(), cfg.clone(), found.clone());
        ui.on_toggle_found(move |i| {
            let Some(ui) = weak.upgrade() else { return };
            let rows = rows.lock().unwrap();
            if let Some((g, _)) = rows.get(i as usize) {
                FOUND_SEL.with(|s| {
                    let mut s = s.borrow_mut();
                    if !s.remove(&g.name) { s.insert(g.name.clone()); }
                });
            }
            render_found(&ui, &shared.borrow(), &rows);
        });
    }
    let results = found.clone();
    on!(on_scan, |ui, _cfg| {
        FOUND_SEL.with(|s| s.borrow_mut().clear());
        let results = results.clone();
        run(&ui, move || match detect::scan() {
            Ok(games) => {
                let rows: Vec<_> = games.into_iter()
                    .filter_map(|g| engine::collect(&g).ok().map(|f| (g, f.len())))
                    .filter(|(_, n)| *n > 0)
                    .collect();
                let message = format!("Found {} games with save files.", rows.len());
                *results.lock().unwrap() = rows;
                message
            }
            Err(e) => format!("Scan failed: {e}"),
        });
    });
    let results = found.clone();
    on!(on_scan_emu, |ui, _cfg| {
        FOUND_SEL.with(|s| s.borrow_mut().clear());
        let results = results.clone();
        run(&ui, move || match detect::scan_emulators() {
            Ok(games) => {
                let rows: Vec<_> = games.into_iter()
                    .filter_map(|g| engine::collect(&g).ok().map(|f| (g, f.len())))
                    .filter(|(_, n)| *n > 0)
                    .collect();
                let message = format!("Found {} emulator games with save files.", rows.len());
                *results.lock().unwrap() = rows;
                message
            }
            Err(e) => format!("Emulator scan failed: {e}"),
        });
    });
    let results = found.clone();
    on!(on_add_found, |ui, cfg| {
        let rows = results.lock().unwrap();
        let all = ui.get_add_every();
        let mut c = cfg.borrow_mut();
        for (g, _) in rows.iter() {
            let key = engine::safe(&g.name);
            let wanted = all || FOUND_SEL.with(|s| s.borrow().contains(&g.name));
            if wanted && !c.games.iter().any(|a| engine::safe(&a.name).eq_ignore_ascii_case(&key)) {
                c.games.push(g.clone());
            }
        }
        FOUND_SEL.with(|s| s.borrow_mut().clear());
        let message = engine::save(&c).map_or_else(|e| e.to_string(), |_| "Added.".into());
        drop(c);
        drop(rows);
        ui.set_status(message.into());
        ui.invoke_reload();
    });
    on!(on_browse, |ui, _cfg| {
        if let Some(p) = rfd::FileDialog::new().pick_folder() {
            ui.set_path(p.display().to_string().into());
        }
    });
    on!(on_browse_dest, |ui, _cfg| {
        if let Some(p) = rfd::FileDialog::new().pick_folder() {
            ui.set_dest(p.display().to_string().into());
        }
    });
    on!(on_add, |ui, cfg| {
        let name = ui.get_name().trim().to_string();
        let path = ui.get_path().trim().to_string();
        let mut c = cfg.borrow_mut();
        let key = engine::safe(&name).to_lowercase();
        if key.is_empty() || !std::path::Path::new(&path).is_dir() {
            ui.set_status("Enter a name and an existing folder.".into());
            return;
        }
        if c.games.iter().any(|g| engine::safe(&g.name).to_lowercase() == key) {
            ui.set_status("That game name is already used.".into());
            return;
        }
        c.games.push(engine::Game { name, path, items: vec![], skip_auto: false, extra: vec![] });
        ui.set_status(engine::save(&c).map_or_else(|e| e.to_string(), |_| "Game added.".into()).into());
        ui.set_name("".into());
        ui.set_path("".into());
        refresh(&ui, &c);
    });
    on!(on_remove, |ui, cfg| {
        let mut c = cfg.borrow_mut();
        let i = ui.get_game() as usize;
        if i >= c.games.len() { return; }
        c.games.remove(i);
        ui.set_status(engine::save(&c).map_or_else(|e| e.to_string(), |_| "Removed. Its backups are kept.".into()).into());
        ui.set_game(-1);
        ui.set_page(0);
        refresh(&ui, &c);
    });
    let weak = ui.as_weak();
    let shared = cfg.clone();
    ui.on_open_folder(move |backups| {
        let ui = weak.unwrap();
        let c = shared.borrow();
        let Some(g) = c.games.get(ui.get_game() as usize) else { return };
        let dir = if backups { Some(engine::folder(&c, g)) } else { save_dir(g) };
        match dir.filter(|d| d.is_dir()) {
            // Explorer needs backslashes.
            Some(d) => {
                let d = d.to_string_lossy().replace('/', "\\");
                if let Err(e) = std::process::Command::new("explorer").arg(d).spawn() { ui.set_status(e.to_string().into()); }
            }
            None => ui.set_status(if backups { "No backups yet." } else { "Save folder not found." }.into()),
        }
    });
    let weak = ui.as_weak();
    let shared = cfg.clone();
    ui.on_set_auto(move |on| {
        let ui = weak.unwrap();
        let mut c = shared.borrow_mut();
        let i = ui.get_game() as usize;
        let Some(g) = c.games.get_mut(i) else { return };
        g.skip_auto = !on;
        let message = engine::save(&c).map_or_else(|e| e.to_string(), |_| "Saved.".into());
        ui.set_status(message.into());
    });
    let weak = ui.as_weak();
    let shared = cfg.clone();
    ui.on_toggle_game(move |i| {
        let ui = weak.unwrap();
        let c = shared.borrow();
        if let Some(g) = c.games.get(i as usize) {
            SELECTED.with(|s| {
                let mut s = s.borrow_mut();
                if !s.remove(&g.name) { s.insert(g.name.clone()); }
            });
        }
        set_games(&ui, &c);
    });
    let weak = ui.as_weak();
    let shared = cfg.clone();
    ui.on_select_all(move || {
        let c = shared.borrow();
        SELECTED.with(|s| *s.borrow_mut() = c.games.iter().map(|g| g.name.clone()).collect());
        set_games(&weak.unwrap(), &c);
    });
    let weak = ui.as_weak();
    let shared = cfg.clone();
    ui.on_clear_selection(move || {
        SELECTED.with(|s| s.borrow_mut().clear());
        set_games(&weak.unwrap(), &shared.borrow());
    });
    let weak = ui.as_weak();
    let shared = cfg.clone();
    ui.on_remove_selected(move || {
        let ui = weak.unwrap();
        if !ui.get_confirm_remove() {
            ui.set_confirm_remove(true);
            ui.set_status("Click again to remove the selected games. Their backups are kept.".into());
            return;
        }
        let mut c = shared.borrow_mut();
        let before = c.games.len();
        SELECTED.with(|s| c.games.retain(|g| !s.borrow().contains(&g.name)));
        SELECTED.with(|s| s.borrow_mut().clear());
        ui.set_select_mode(false);
        let removed = before - c.games.len();
        let message = engine::save(&c).map_or_else(|e| e.to_string(), |_| format!("Removed {removed} games. Their backups are kept."));
        ui.set_status(message.into());
        refresh(&ui, &c);
    });
    let weak = ui.as_weak();
    let shared = cfg.clone();
    ui.on_backup_selected(move || {
        let ui = weak.unwrap();
        let mut c = shared.borrow().clone();
        SELECTED.with(|s| c.games.retain(|g| s.borrow().contains(&g.name)));
        run(&ui, move || engine::backup_all(&c));
    });
    on!(on_delete_version, |ui, cfg| {
        let c = cfg.borrow().clone();
        let Some(g) = c.games.get(ui.get_game() as usize) else { return };
        let Some(v) = engine::versions(&c, g).get(ui.get_version() as usize).cloned() else { return };
        if !ui.get_confirm_delete() {
            ui.set_confirm_delete(true);
            ui.set_status("Click again to delete this backup. This can't be undone.".into());
            return;
        }
        let message = match std::fs::remove_file(engine::folder(&c, g).join(&v)) {
            Ok(()) => "Backup deleted.".to_string(),
            Err(e) => format!("Could not delete it: {e}"),
        };
        ui.set_status(message.into());
        ui.invoke_reload();
    });
    on!(on_set_sort, |ui, cfg| {
        let mut c = cfg.borrow_mut();
        c.sort_key = ui.get_sort_key();
        c.sort_desc = ui.get_sort_desc();
        let _ = engine::save(&c);
        set_games(&ui, &c);
    });
    on!(on_edit_open, |ui, cfg| {
        let c = cfg.borrow();
        let Some(g) = c.games.get(ui.get_game() as usize) else { return };
        let extra = |n: usize| g.extra.get(n).cloned().unwrap_or_default();
        refresh(&ui, &c);
        ui.set_edit_main(g.path.clone().into());
        ui.set_edit_x1(extra(0).into());
        ui.set_edit_x2(extra(1).into());
        ui.set_edit_x3(extra(2).into());
        ui.set_page(4);
    });
    {
        let weak = ui.as_weak();
        ui.on_browse_edit(move |which| {
            let Some(ui) = weak.upgrade() else { return };
            if let Some(p) = rfd::FileDialog::new().pick_folder() {
                let text: slint::SharedString = p.display().to_string().into();
                match which {
                    0 => ui.set_edit_main(text),
                    1 => ui.set_edit_x1(text),
                    2 => ui.set_edit_x2(text),
                    _ => ui.set_edit_x3(text),
                }
            }
        });
    }
    on!(on_save_edit, |ui, cfg| {
        let mut c = cfg.borrow_mut();
        let main = ui.get_edit_main().trim().to_string();
        let wanted: Vec<String> = [ui.get_edit_x1(), ui.get_edit_x2(), ui.get_edit_x3()]
            .iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        if !std::path::Path::new(&main).is_dir() {
            ui.set_status("The main location must be an existing folder.".into());
            return;
        }
        if let Some(bad) = wanted.iter().find(|x| !std::path::Path::new(x.as_str()).is_dir()) {
            ui.set_status(format!("Folder not found: {bad}").into());
            return;
        }
        let mut extra: Vec<String> = vec![];
        for x in wanted {
            if !x.eq_ignore_ascii_case(&main) && !extra.iter().any(|e| e.eq_ignore_ascii_case(&x)) { extra.push(x); }
        }
        let Some(g) = c.games.get_mut(ui.get_game() as usize) else { return };
        if !g.path.eq_ignore_ascii_case(&main) {
            // A new main folder is backed up whole, not just the files that were detected.
            g.items.clear();
            g.path = main;
        }
        g.extra = extra;
        let message = engine::save(&c).map_or_else(|e| e.to_string(), |_| "Locations saved. The next backup uses them.".into());
        ui.set_status(message.into());
        ui.set_page(1);
        refresh(&ui, &c);
    });
    on!(on_apply_autostart, |ui, _cfg| {
        let on = ui.get_autostart();
        let message = match schedule::set_autostart(on) {
            Ok(()) if on => "Save Reaper will start with Windows.".to_string(),
            Ok(()) => "Save Reaper will not start with Windows.".to_string(),
            Err(e) => {
                ui.set_autostart(!on);
                format!("Could not change Start With Windows: {e}")
            }
        };
        ui.set_status(message.into());
    });
    on!(on_backup_one, |ui, cfg| {
        let c = cfg.borrow().clone();
        let Some(g) = c.games.get(ui.get_game() as usize).cloned() else { return };
        run(&ui, move || match engine::backup(&c, &g) {
            Ok(true) => "Backed up.".into(),
            Ok(false) => "Nothing changed since the last backup.".into(),
            Err(e) => format!("Backup failed: {e}"),
        });
    });
    on!(on_save_settings, |ui, cfg| {
        let mut c = cfg.borrow_mut();
        let dest = ui.get_dest().trim().to_string();
        c.dest = if dest.is_empty() { "backups".into() } else { dest };
        c.keep = ui.get_keep().max(1) as usize;
        let unit = ui.get_unit();
        c.days = unit == 2;
        c.minutes = unit == 3;
        c.every = if unit == 0 { 0 } else { ui.get_every().clamp(if unit == 3 { 5 } else { 1 }, match unit { 3 => 720, 2 => 365, _ => 23 }) as u32 };
        let result = schedule::apply(c.every, unit);
        if result.is_ok() { c.task_exe = exe(); }
        let message = match (result, engine::save(&c)) {
            (Err(e), _) => format!("Auto backup could not be set: {e}"),
            (_, Err(e)) => e.to_string(),
            _ => "Settings saved.".into(),
        };
        ui.set_status(message.into());
        refresh(&ui, &c);
    });
    on!(on_backup_all, |ui, cfg| {
        let c = cfg.borrow().clone();
        run(&ui, move || engine::backup_all(&c));
    });
    on!(on_restore, |ui, cfg| {
        let c = cfg.borrow().clone();
        let Some(g) = c.games.get(ui.get_game() as usize).cloned() else { return };
        let Some(v) = engine::versions(&c, &g).get(ui.get_version() as usize).cloned() else { return };
        if !ui.get_confirm() {
            ui.set_confirm(true);
            ui.set_status("Close the game, then click again to restore.".into());
            return;
        }
        run(&ui, move || engine::restore(&c, &g, &v).map_or_else(
            |e| format!("Restore failed: {e}"),
            |skipped| if skipped == 0 { "Restored.".into() } else { format!("Restored. {skipped} files were skipped because their location is no longer set.") },
        ));
    });

    let mode = close_mode.clone();
    let weak = ui.as_weak();
    ui.window().on_close_requested(move || match mode.get() {
        // Keep running: the tray icon stays, the window just hides.
        1 => slint::CloseRequestResponse::HideWindow,
        // Ask me: show the in-app dialog instead of closing.
        0 => {
            if let Some(ui) = weak.upgrade() { ui.set_ask_open(true); }
            slint::CloseRequestResponse::KeepWindowShown
        }
        _ => {
            let _ = slint::quit_event_loop();
            slint::CloseRequestResponse::HideWindow
        }
    });
    let weak = ui.as_weak();
    ui.on_keep_running(move || {
        if let Some(ui) = weak.upgrade() {
            ui.set_ask_open(false);
            let _ = ui.hide();
        }
    });
    ui.on_quit_app(|| { let _ = slint::quit_event_loop(); });
    // Drop a game's .exe (or folder) on the window to find its save locations.
    {
        use slint::winit_030::{winit, EventResult, WinitWindowAccessor};
        let (weak, rows) = (ui.as_weak(), found.clone());
        ui.window().on_winit_window_event(move |_, event| {
            if let winit::event::WindowEvent::DroppedFile(path) = event {
                if let Some(ui) = weak.upgrade() { identify_dropped(&ui, rows.clone(), path.clone()); }
            }
            EventResult::Propagate
        });
    }
    {
        let (weak, rows) = (ui.as_weak(), found.clone());
        ui.on_find_game(move || {
            let Some(ui) = weak.upgrade() else { return };
            if let Some(p) = rfd::FileDialog::new().add_filter("Game or Shortcut", &["exe", "lnk", "url"]).pick_file() {
                identify_dropped(&ui, rows.clone(), p);
            }
        });
    }
    {
        let (weak, shared, store) = (ui.as_weak(), cfg.clone(), changed.clone());
        ui.on_backup_changed(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut c = shared.borrow().clone();
            let names = store.lock().unwrap().clone();
            c.games.retain(|g| names.contains(&g.name));
            run(&ui, move || engine::backup_all(&c));
        });
    }
    // Look for changed saves at start and then once a minute while the library is open.
    check_changes(ui.as_weak(), cfg.borrow().clone(), changed.clone());
    let _alert_timer = slint::Timer::default();
    {
        let (weak, shared, store) = (ui.as_weak(), cfg.clone(), changed.clone());
        _alert_timer.start(slint::TimerMode::Repeated, std::time::Duration::from_secs(60), move || {
            if let Some(ui) = weak.upgrade() {
                if ui.get_page() == 0 && !ui.get_busy() { check_changes(weak.clone(), shared.borrow().clone(), store.clone()); }
            }
        });
    }
    // Started by Windows: stay in the tray when there is a tray icon, otherwise start minimized.
    let startup = std::env::args().any(|a| a == "--startup");
    if !(startup && close_mode.get() != 2) {
        ui.show()?;
        if startup { ui.window().set_minimized(true); }
    }
    slint::run_event_loop_until_quit()?;
    Ok(())
}
