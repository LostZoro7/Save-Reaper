use serde::{Deserialize, Serialize};
use std::{collections::{BTreeMap, HashMap}, error::Error, fs, io, path::{Path, PathBuf}, sync::{Mutex, OnceLock}, time::SystemTime};
use walkdir::WalkDir;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipArchive, ZipWriter};

pub type Res<T> = Result<T, Box<dyn Error + Send + Sync>>;

#[derive(Serialize, Deserialize, Clone)]
pub struct Game {
    pub name: String,
    pub path: String,
    /// Patterns to include. Empty means the whole folder.
    #[serde(default)]
    pub items: Vec<String>,
    #[serde(default)]
    pub skip_auto: bool,
    /// Extra folders backed up and restored together with the main one.
    #[serde(default)]
    pub extra: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Config { pub dest: String, pub keep: usize, pub games: Vec<Game>, pub every: u32, pub days: bool, pub minutes: bool, pub task_exe: String, pub close_mode: i32, pub sort_key: i32, pub sort_desc: bool }

impl Default for Config {
    fn default() -> Self { Config { dest: "Backups".into(), keep: 10, games: vec![], every: 0, days: false, minutes: false, task_exe: String::new(), close_mode: 2, sort_key: 0, sort_desc: false } }
}

/// Folder of the exe, so everything travels with the app.
pub fn root() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default()
}

fn config_file() -> PathBuf { root().join("data/games.json") }

pub fn load() -> Res<Config> {
    match fs::read_to_string(config_file()) {
        Ok(s) => Ok(serde_json::from_str(&s)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(e.into()),
    }
}

pub fn save(c: &Config) -> Res<()> {
    fs::create_dir_all(root().join("data"))?;
    let tmp = config_file().with_extension("tmp");
    fs::write(&tmp, serde_json::to_string_pretty(c)?)?;
    fs::rename(tmp, config_file())?;
    Ok(())
}

pub fn safe(name: &str) -> String {
    let s: String = name.chars()
        .map(|c| if r#"<>:"/\|?*"#.contains(c) || c.is_control() { '_' } else { c })
        .collect();
    s.trim_matches(|c| c == ' ' || c == '.').to_string()
}

pub fn folder(c: &Config, g: &Game) -> PathBuf { root().join(&c.dest).join(safe(&g.name)) }

/// Version file names, newest first.
pub fn versions(c: &Config, g: &Game) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(folder(c, g)).into_iter().flatten().flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".zip"))
        .collect();
    v.sort_by(|a, b| b.cmp(a));
    v
}

/// Current save files, keyed by their path inside the game's folder.
/// Stable folder name used inside the zip for an extra location.
fn loc_id(path: &str) -> String {
    let norm = path.to_lowercase().replace('\\', "/");
    format!("__loc_{}", &blake3::hash(norm.trim_end_matches('/').as_bytes()).to_hex()[..8])
}

pub fn collect(g: &Game) -> Res<BTreeMap<String, PathBuf>> {
    let base = Path::new(&g.path);
    let skip = base.components().count();
    let options = glob::MatchOptions { case_sensitive: false, ..Default::default() };
    let mut starts = vec![];
    if g.items.is_empty() && base.is_dir() { starts.push(base.to_path_buf()); }
    for pattern in &g.items {
        for found in glob::glob_with(pattern, options)? { starts.push(found?); }
    }
    let mut files = BTreeMap::new();
    for start in starts {
        for entry in WalkDir::new(start) {
            let entry = entry?;
            if entry.file_type().is_file() {
                let rel: PathBuf = entry.path().components().skip(skip).collect();
                files.insert(rel.to_string_lossy().replace('\\', "/"), entry.into_path());
            }
        }
    }
    for extra in &g.extra {
        let root = Path::new(extra);
        if extra.trim().is_empty() || !root.is_dir() { continue; }
        let (id, skip) = (loc_id(extra), root.components().count());
        for entry in WalkDir::new(root) {
            let entry = entry?;
            if entry.file_type().is_file() {
                let rel: PathBuf = entry.path().components().skip(skip).collect();
                files.insert(format!("{id}/{}", rel.to_string_lossy().replace('\\', "/")), entry.into_path());
            }
        }
    }
    Ok(files)
}

/// Writes a new version. Returns false if nothing changed since the latest one.
fn make(c: &Config, g: &Game, tag: &str) -> Res<bool> {
    let files: Vec<_> = collect(g)?.into_iter().collect();
    if files.is_empty() { return Err("no files in save folder".into()); }

    let mut hasher = blake3::Hasher::new();
    for (rel, path) in &files {
        let mut f = fs::File::open(path)?;
        hasher.update(rel.as_bytes());
        hasher.update(&f.metadata()?.len().to_le_bytes());
        io::copy(&mut f, &mut hasher)?;
    }
    let hash = hasher.finalize().to_hex()[..12].to_string();
    let unchanged = versions(c, g).first().is_some_and(|n| n.contains(&hash));
    if unchanged && tag.is_empty() { return Ok(false); }

    let dir = folder(c, g);
    fs::create_dir_all(&dir)?;
    let stamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S-%3f");
    let out = dir.join(format!("{stamp}_{hash}{tag}.zip"));
    let tmp = out.with_extension("tmp");
    let mut zip = ZipWriter::new(fs::File::create(&tmp)?);
    let opts = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .large_file(true);
    for (rel, path) in &files {
        let mut o = opts.clone();
        if let Some(t) = zip_time(path) { o = o.last_modified_time(t); }
        zip.start_file(rel.as_str(), o)?;
        io::copy(&mut fs::File::open(path)?, &mut zip)?;
    }
    zip.finish()?;
    fs::rename(tmp, out)?;
    Ok(true)
}

pub fn backup(c: &Config, g: &Game) -> Res<bool> {
    let made = make(c, g, "")?;
    mark_seen(c, g);
    let _ = write_info(c, g);
    for old in versions(c, g).into_iter().skip(c.keep.max(1)) {
        fs::remove_file(folder(c, g).join(old))?;
    }
    Ok(made)
}

pub fn backup_all(c: &Config) -> String {
    c.games.iter().map(|g| match backup(c, g) {
        Ok(true) => format!("{}: backed up", g.name),
        Ok(false) => format!("{}: unchanged", g.name),
        Err(e) => format!("{}: FAILED ({e})", g.name),
    }).collect::<Vec<_>>().join("\n")
}

/// Saves the current files first, then extracts the chosen version over them.
pub fn restore(c: &Config, g: &Game, version: &str) -> Res<usize> {
    let mut zip = ZipArchive::new(fs::File::open(folder(c, g).join(version))?)?;
    let dest = Path::new(&g.path);
    if !collect(g)?.is_empty() { make(c, g, "_before-restore")?; }
    let mut skipped = 0;
    for i in 0..zip.len() {
        let mut item = zip.by_index(i)?;
        let rel = item.enclosed_name().ok_or("unsafe path in zip")?;
        // Extra locations are stored under "__loc_<id>/".
        let mut parts = rel.components();
        let first = parts.next().map(|p| p.as_os_str().to_string_lossy().into_owned()).unwrap_or_default();
        let out = if first.starts_with("__loc_") {
            match g.extra.iter().find(|x| loc_id(x) == first) {
                Some(root) => Path::new(root).join(parts.as_path()),
                None => { skipped += 1; continue; }
            }
        } else {
            dest.join(&rel)
        };
        if let Some(parent) = out.parent() { fs::create_dir_all(parent)?; }
        let stamp: Option<zip::DateTime> = item.last_modified().into();
        let mut file = fs::File::create(out)?;
        io::copy(&mut item, &mut file)?;
        if let Some(t) = stamp.and_then(system_time) { let _ = file.set_modified(t); }
    }
    Ok(skipped)
}

/// A file's modified time in the form zip stores it (local time).
fn zip_time(path: &Path) -> Option<zip::DateTime> {
    use chrono::{Datelike, Timelike};
    let t: chrono::DateTime<chrono::Local> = fs::metadata(path).ok()?.modified().ok()?.into();
    zip::DateTime::from_date_and_time(
        t.year().try_into().ok()?, t.month() as u8, t.day() as u8,
        t.hour() as u8, t.minute() as u8, t.second() as u8,
    ).ok()
}

fn system_time(d: zip::DateTime) -> Option<SystemTime> {
    use chrono::TimeZone;
    // Older backups stored 1980 as a placeholder; do not apply that.
    if d.year() < 1990 { return None; }
    chrono::Local
        .with_ymd_and_hms(d.year() as i32, d.month() as u32, d.day() as u32, d.hour() as u32, d.minute() as u32, d.second() as u32)
        .single()
        .map(Into::into)
}

/// Newest save-file date stored in one backup, as "YYYY-MM-DD HH:MM". None for old backups without real dates.
pub fn saves_changed(c: &Config, g: &Game, version: &str) -> Option<String> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Option<String>>>> = OnceLock::new();
    let key = folder(c, g).join(version);
    let cache = CACHE.get_or_init(Default::default);
    if let Some(hit) = cache.lock().ok()?.get(&key) { return hit.clone(); }
    let found = (|| {
        let mut zip = ZipArchive::new(fs::File::open(&key).ok()?).ok()?;
        let mut newest: Option<(u16, u8, u8, u8, u8, u8)> = None;
        for i in 0..zip.len() {
            let entry = zip.by_index_raw(i).ok()?;
            let d: Option<zip::DateTime> = entry.last_modified().into();
            let Some(d) = d else { continue };
            if d.year() < 1990 { continue; }
            let stamp = (d.year(), d.month(), d.day(), d.hour(), d.minute(), d.second());
            if newest.map_or(true, |n| stamp > n) { newest = Some(stamp); }
        }
        newest.map(|(y, mo, d, h, mi, _)| format!("{y}-{mo:02}-{d:02} {h:02}:{mi:02}"))
    })();
    cache.lock().ok()?.insert(key, found.clone());
    found
}

/// Writes "<game>_Info.txt" next to the zips so the save location is never a mystery.
fn write_info(c: &Config, g: &Game) -> Res<()> {
    use chrono::{DateTime, Local};
    let show = |s: &str| s.replace("[[]", "[").replace("[]]", "]").replace("[*]", "*").replace("[?]", "?").replace('/', "\\");
    let files = collect(g).unwrap_or_default();
    let newest = files.values().filter_map(|p| fs::metadata(p).ok()?.modified().ok()).max()
        .map(|t| DateTime::<Local>::from(t).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "unknown".into());
    let list = versions(c, g);
    let latest = list.first().and_then(|v| v.get(..16))
        .map(|v| format!("{} {}", &v[..10], v[11..].replace('-', ":")))
        .unwrap_or_else(|| "none yet".into());
    let mut text = format!("Game: {}\r\n\r\nSave location:\r\n  {}\r\n", g.name, show(&g.path));
    if !g.items.is_empty() {
        text.push_str("\r\nBacked up from:\r\n");
        for item in &g.items { text.push_str(&format!("  {}\r\n", show(item))); }
    }
    if !g.extra.is_empty() {
        text.push_str("\r\nExtra locations (also backed up):\r\n");
        for x in &g.extra { text.push_str(&format!("  {}\r\n", show(x))); }
    }
    text.push_str(&format!(
        "\r\nFiles in the save: {}\r\nSaves last changed (last played): {newest}\r\nLatest backup: {latest}\r\nBackups kept: {}\r\n\r\n\
         To restore: open Save Reaper, click this game, pick a version and choose Restore selected.\r\n\
         Or unzip a backup into the save location above.\r\n",
        files.len(), list.len()
    ));
    fs::write(folder(c, g).join(format!("{}_Info.txt", safe(&g.name))), text)?;
    Ok(())
}

fn secs(t: SystemTime) -> u64 {
    t.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn local_secs(t: chrono::NaiveDateTime) -> Option<u64> {
    t.and_local_timezone(chrono::Local).single().map(|d| d.timestamp().max(0) as u64)
}

type LiveCache = Mutex<HashMap<String, (std::time::Instant, Option<SystemTime>)>>;

fn live_cache() -> &'static LiveCache {
    static LIVE: OnceLock<LiveCache> = OnceLock::new();
    LIVE.get_or_init(Default::default)
}

fn live_key(g: &Game) -> String { format!("{}|{}|{}", g.name, g.path, g.extra.join(";")) }

/// Newest modified time among a game's save files right now.
pub fn live_newest(g: &Game) -> Option<SystemTime> {
    let fresh = collect(g).ok()?.values().filter_map(|p| fs::metadata(p).ok()?.modified().ok()).max();
    if let Ok(mut map) = live_cache().lock() { map.insert(live_key(g), (std::time::Instant::now(), fresh)); }
    fresh
}

/// The same, reused for two minutes so sorting and drawing the list stay fast.
pub fn live_newest_cached(g: &Game) -> Option<SystemTime> {
    if let Ok(map) = live_cache().lock() {
        if let Some((at, value)) = map.get(&live_key(g)) {
            if at.elapsed().as_secs() < 120 { return *value; }
        }
    }
    live_newest(g)
}

/// When the game's saves last changed, as "YYYY-MM-DD HH:MM".
pub fn saves_now(g: &Game) -> Option<String> {
    live_newest_cached(g).map(|t| chrono::DateTime::<chrono::Local>::from(t).format("%Y-%m-%d %H:%M").to_string())
}

/// Remembers how new the saves were when they were last backed up (or found unchanged).
fn mark_seen(c: &Config, g: &Game) {
    if let Some(t) = live_newest(g) {
        let _ = fs::write(folder(c, g).join(".last_seen"), secs(t).to_string());
    }
}

/// True when the saves were changed after the latest backup.
pub fn changed_since_backup(c: &Config, g: &Game) -> bool {
    let Some(latest) = versions(c, g).into_iter().next() else { return false };
    let Some(live) = live_newest(g) else { return false };
    let from_minute = |s: String| chrono::NaiveDateTime::parse_from_str(&s, "%Y-%m-%d %H:%M").ok().and_then(local_secs).map(|v| v + 60);
    let seen = fs::read_to_string(folder(c, g).join(".last_seen")).ok().and_then(|t| t.trim().parse::<u64>().ok())
        .or_else(|| saves_changed(c, g, &latest).and_then(from_minute))
        .or_else(|| latest.get(..19).and_then(|n| chrono::NaiveDateTime::parse_from_str(n, "%Y-%m-%d_%H-%M-%S").ok()).and_then(local_secs));
    seen.is_some_and(|s| secs(live) > s)
}
