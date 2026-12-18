use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, error::Error, fs, io, path::{Path, PathBuf}};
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
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Config { pub dest: String, pub keep: usize, pub games: Vec<Game>, pub every: u32, pub days: bool, pub minutes: bool, pub task_exe: String, pub close_mode: i32 }

impl Default for Config {
    fn default() -> Self { Config { dest: "backups".into(), keep: 10, games: vec![], every: 0, days: false, minutes: false, task_exe: String::new(), close_mode: 2 } }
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
pub fn collect(g: &Game) -> Res<BTreeMap<String, PathBuf>> {
    let base = Path::new(&g.path);
    let skip = base.components().count();
    let options = glob::MatchOptions { case_sensitive: false, ..Default::default() };
    let mut starts = vec![];
    if g.items.is_empty() { starts.push(base.to_path_buf()); }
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
        zip.start_file(rel.as_str(), opts)?;
        io::copy(&mut fs::File::open(path)?, &mut zip)?;
    }
    zip.finish()?;
    fs::rename(tmp, out)?;
    Ok(true)
}

pub fn backup(c: &Config, g: &Game) -> Res<bool> {
    let made = make(c, g, "")?;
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
pub fn restore(c: &Config, g: &Game, version: &str) -> Res<()> {
    let mut zip = ZipArchive::new(fs::File::open(folder(c, g).join(version))?)?;
    let dest = Path::new(&g.path);
    if dest.exists() && !collect(g)?.is_empty() { make(c, g, "_before-restore")?; }
    for i in 0..zip.len() {
        let mut item = zip.by_index(i)?;
        let rel = item.enclosed_name().ok_or("unsafe path in zip")?;
        let out = dest.join(rel);
        if let Some(parent) = out.parent() { fs::create_dir_all(parent)?; }
        io::copy(&mut item, &mut fs::File::create(out)?)?;
    }
    Ok(())
}
