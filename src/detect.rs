use crate::engine::{self, Game, Res};
use serde::Deserialize;
use std::{collections::BTreeMap, fs, path::{Path, PathBuf}};

const URL: &str = "https://raw.githubusercontent.com/mtkennerly/ludusavi-manifest/master/data/manifest.yaml";

#[derive(Deserialize)]
struct Entry {
    files: Option<BTreeMap<String, Rule>>,
    #[serde(rename = "installDir")]
    dirs: Option<BTreeMap<String, serde_yaml_ng::Value>>,
    steam: Option<SteamRef>,
}
#[derive(Deserialize)]
struct SteamRef { id: Option<u64> }
#[derive(Deserialize)]
struct Rule {
    #[serde(default)] tags: Vec<String>,
    #[serde(default)] when: Vec<When>,
}
#[derive(Deserialize)]
struct When { os: Option<String> }

type Manifest = BTreeMap<String, Entry>;

/// Downloads the list only when it changed. A bad download never replaces a good copy.
fn manifest() -> Res<Manifest> {
    let data = engine::root().join("data");
    fs::create_dir_all(&data)?;
    let (file, tag) = (data.join("manifest.yaml"), data.join("manifest.etag"));
    let update = || -> Res<()> {
        let mut req = ureq::get(URL);
        if file.exists() {
            if let Ok(t) = fs::read_to_string(&tag) { req = req.set("If-None-Match", &t); }
        }
        let res = req.call()?;
        if res.status() == 304 { return Ok(()); }
        let etag = res.header("ETag").map(str::to_owned);
        let tmp = data.join("manifest.tmp");
        std::io::copy(&mut res.into_reader(), &mut fs::File::create(&tmp)?)?;
        serde_yaml_ng::from_str::<Manifest>(&fs::read_to_string(&tmp)?)?;
        fs::rename(tmp, &file)?;
        if let Some(t) = etag { fs::write(&tag, t)?; }
        Ok(())
    };
    let updated = update();
    if !file.exists() { updated?; }
    Ok(serde_yaml_ng::from_str(&fs::read_to_string(file)?)?)
}

fn text(p: Option<PathBuf>) -> String {
    p.map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_default()
}

fn steam_libraries() -> Vec<String> {
    let mut libs = vec![];
    for var in ["ProgramFiles(x86)", "ProgramFiles"] {
        let Ok(pf) = std::env::var(var) else { continue };
        let steam = format!("{}/Steam", pf.replace('\\', "/"));
        let vdf = fs::read_to_string(format!("{steam}/steamapps/libraryfolders.vdf")).unwrap_or_default();
        for line in vdf.lines() {
            if let Some(rest) = line.trim().strip_prefix("\"path\"") {
                libs.push(rest.trim().trim_matches('"').replace("\\\\", "/"));
            }
        }
        if Path::new(&steam).is_dir() { libs.push(steam); }
    }
    libs.sort();
    libs.dedup();
    libs
}

/// Folder part of a pattern, stopping at the first wildcard.
fn fixed_parent(pattern: &str) -> PathBuf {
    Path::new(pattern).parent().unwrap_or(Path::new(""))
        .components()
        .take_while(|c| !c.as_os_str().to_string_lossy().contains(['*', '?', '[']))
        .collect()
}

fn common(a: &Path, b: &Path) -> PathBuf {
    a.components().zip(b.components()).take_while(|(x, y)| x == y).map(|(x, _)| x).collect()
}

/// The Windows folders that save paths in the game list refer to.
fn path_vars() -> Vec<(&'static str, String)> {
    let home = text(dirs::home_dir());
    let env = |v: &str| std::env::var(v).unwrap_or_default().replace('\\', "/");
    vec![
        ("<home>", home.clone()),
        ("<winAppData>", text(dirs::data_dir())),
        ("<winLocalAppData>", text(dirs::data_local_dir())),
        ("<winLocalAppDataLow>", format!("{home}/AppData/LocalLow")),
        ("<winDocuments>", text(dirs::document_dir())),
        ("<winPublic>", text(dirs::public_dir().and_then(|p| p.parent().map(Path::to_path_buf)))),
        ("<winProgramData>", env("ProgramData")),
        ("<winDir>", env("WINDIR")),
        ("<osUserName>", env("USERNAME")),
    ]
}

/// One install of a game: (game folder, library root, folder name).
type Install = (String, String, String);

/// Turns one game's file rules into the save folders that really exist on this PC.
fn save_folders(name: &str, files: BTreeMap<String, Rule>, installs: &[Install], vars: &[(&'static str, String)]) -> Vec<Game> {
    let options = glob::MatchOptions { case_sensitive: false, ..Default::default() };
    let mut patterns = vec![];
    for (raw, rule) in files {
        let windows = rule.when.is_empty()
            || rule.when.iter().any(|w| w.os.as_deref().map_or(true, |os| os == "windows"));
        let save = rule.tags.is_empty() || rule.tags.iter().any(|t| t == "save");
        if !windows || !save { continue; }

        let mut filled = raw.replace("<storeUserId>", "*").replace("<storeGameId>", "*");
        for (key, value) in vars {
            filled = filled.replace(key, &glob::Pattern::escape(value));
        }
        let candidates: Vec<String> = if filled.contains("<base>") || filled.contains("<root>") {
            installs.iter().map(|(base, root, dir)| filled
                .replace("<base>", &glob::Pattern::escape(base))
                .replace("<root>", &glob::Pattern::escape(root))
                .replace("<game>", &glob::Pattern::escape(dir))).collect()
        } else {
            vec![filled]
        };
        for p in candidates {
            // Skip unknown placeholders and patterns that would grab a whole top-level folder.
            let too_broad = raw.trim_end_matches('/').ends_with('>') && !raw.contains("Id>");
            if p.contains('<') || too_broad { continue; }
            if glob::glob_with(&p, options).is_ok_and(|mut m| m.any(|r| r.is_ok())) {
                patterns.push(p);
            }
        }
    }

    // One entry per drive, rooted at the deepest shared folder.
    let mut groups: BTreeMap<String, (PathBuf, Vec<String>)> = BTreeMap::new();
    for p in patterns {
        let parent = fixed_parent(&p);
        let drive = p.chars().take(2).collect::<String>().to_uppercase();
        let group = groups.entry(drive).or_insert_with(|| (parent.clone(), vec![]));
        group.0 = common(&group.0, &parent);
        group.1.push(p);
    }
    let mut out = vec![];
    for (i, (path, items)) in groups.into_values().enumerate() {
        let name = if i == 0 { name.to_string() } else { format!("{name} ({})", i + 1) };
        out.push(Game { name, path: path.to_string_lossy().into_owned(), items, skip_auto: false, extra: vec![] });
    }
    out
}

pub fn scan() -> Res<Vec<Game>> {
    let vars = path_vars();
    let libs = steam_libraries();
    let mut found = vec![];
    for (name, entry) in manifest()? {
        // Where this game is installed, if it is.
        let installs: Vec<Install> = entry.dirs.iter().flat_map(|d| d.keys())
            .flat_map(|dir| libs.iter().map(move |lib| (lib.clone(), dir.clone())))
            .map(|(lib, dir)| (format!("{lib}/steamapps/common/{dir}"), lib, dir))
            .filter(|(base, _, _)| Path::new(base).is_dir())
            .collect();
        found.extend(save_folders(&name, entry.files.unwrap_or_default(), &installs, &vars));
    }
    Ok(found)
}

/// Save folders used by common game emulators. Each holds one subfolder per game.
/// The flag says whether subfolders are Steam app IDs (true) or plain game names (false).
fn emulator_roots() -> Vec<(String, bool)> {
    let env = |v: &str| std::env::var(v).unwrap_or_default().replace('\\', "/");
    let (appdata, public) = (env("APPDATA"), env("PUBLIC"));
    vec![
        (format!("{appdata}/.1911"), false),
        (format!("{appdata}/EMPRESS"), true),
        (format!("{appdata}/HOODLUM"), true),
        (format!("{appdata}/CODEX"), true),
        (format!("{appdata}/Steam/CODEX"), true),
        (format!("{appdata}/Steam/RUNE"), true),
        (format!("{appdata}/GSE Saves"), true),
        (format!("{appdata}/Goldberg SteamEmu Saves"), true),
        (format!("{appdata}/Goldberg Social Club Emu Saves"), false),
        (format!("{appdata}/Goldberg UplayEmu Saves"), false),
        (format!("{public}/Documents/Steam/CODEX"), true),
        (format!("{public}/Documents/Steam/RUNE"), true),
        (format!("{public}/Documents/OnlineFix"), true),
    ]
}

/// Finds save folders of emulator-based games. Names come from the Steam IDs in the game list.
pub fn scan_emulators() -> Res<Vec<Game>> {
    let mut names: BTreeMap<u64, String> = BTreeMap::new();
    if let Ok(list) = manifest() {
        for (name, entry) in list {
            if let Some(id) = entry.steam.and_then(|s| s.id) { names.insert(id, name); }
        }
    }
    // game label -> every folder that holds its saves
    let mut found: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (root, numeric) in emulator_roots() {
        let Ok(entries) = fs::read_dir(&root) else { continue };
        for entry in entries.flatten() {
            if !entry.path().is_dir() { continue; }
            let folder = entry.file_name().to_string_lossy().into_owned();
            let has_files = walkdir::WalkDir::new(entry.path()).into_iter().flatten().any(|e| e.file_type().is_file());
            if !has_files { continue; }
            let label = match (numeric, folder.parse::<u64>()) {
                (true, Ok(id)) => match names.get(&id) {
                    Some(name) => format!("{name} (Emulator)"),
                    None => format!("App {id} (Emulator)"),
                },
                (true, Err(_)) => continue,
                (false, _) => format!("{folder} (Emulator)"),
            };
            found.entry(label).or_default().push(entry.path().to_string_lossy().replace('/', "\\"));
        }
    }
    Ok(found.into_iter().map(|(name, mut paths)| {
        let path = paths.remove(0);
        Game { name, path, items: vec![], skip_auto: false, extra: paths }
    }).collect())
}

// ---------- Find a game from its .exe (dropped on the window or picked) ----------

pub struct Identified { pub name: String, pub games: Vec<Game> }

fn norm(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn clean_stem(stem: &str) -> String {
    let mut s = stem.to_lowercase();
    for junk in ["-win64-shipping", "-win32-shipping", "win64", "win32", "shipping", "_x64", "x64", "_x86", "launcher", "-cracked"] {
        s = s.replace(junk, "");
    }
    s
}

/// Climbs out of folders like Binaries\Win64 to the folder that looks like the install.
fn install_folder(path: &Path) -> PathBuf {
    let mut dir = if path.is_dir() { path.to_path_buf() } else { path.parent().map(Path::to_path_buf).unwrap_or_default() };
    let generic = ["bin", "bin32", "bin64", "binaries", "win64", "win32", "x64", "x86", "game", "release", "shipping", "retail", "win_x64"];
    for _ in 0..4 {
        let name = dir.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        match dir.parent() {
            Some(p) if generic.contains(&name.as_str()) => dir = p.to_path_buf(),
            _ => break,
        }
    }
    dir
}

/// Reads a Steam app id from the files cracks and launchers leave next to a game.
fn app_id_near(folders: &[&Path]) -> Option<u64> {
    for dir in folders {
        for rel in ["steam_appid.txt", "steam_settings/steam_appid.txt"] {
            if let Some(id) = fs::read_to_string(dir.join(rel)).ok().and_then(|t| t.trim().parse().ok()) { return Some(id); }
        }
        let Ok(entries) = fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.extension().is_some_and(|x| x.eq_ignore_ascii_case("ini")) { continue; }
            let Ok(text) = fs::read_to_string(&path) else { continue };
            for line in text.lines() {
                let line = line.trim().to_lowercase();
                if let Some(value) = line.strip_prefix("appid").and_then(|r| r.trim_start().strip_prefix('=')) {
                    if let Ok(id) = value.trim().parse() { return Some(id); }
                }
            }
        }
    }
    None
}

/// Emulator save folders that belong to this game, by Steam id or by folder name.
fn emulator_hits(id: Option<u64>, names: &[String], label: &str) -> Vec<Game> {
    let mut paths = vec![];
    for (root, numeric) in emulator_roots() {
        let Ok(entries) = fs::read_dir(&root) else { continue };
        for entry in entries.flatten() {
            if !entry.path().is_dir() { continue; }
            let folder = entry.file_name().to_string_lossy().into_owned();
            let matches = if numeric {
                id.is_some_and(|i| folder.parse::<u64>().ok() == Some(i))
            } else {
                !norm(&folder).is_empty() && names.contains(&norm(&folder))
            };
            let has_files = walkdir::WalkDir::new(entry.path()).into_iter().flatten().any(|e| e.file_type().is_file());
            if matches && has_files {
                paths.push(entry.path().to_string_lossy().replace('/', "\\"));
            }
        }
    }
    if paths.is_empty() { return vec![]; }
    let path = paths.remove(0);
    vec![Game { name: format!("{label} (Emulator)"), path, items: vec![], skip_auto: false, extra: paths }]
}

const GENERIC: &[&str] = &[
    "game", "bin", "bin32", "bin64", "binaries", "win64", "win32", "x64", "x86", "release", "shipping", "retail",
    "common", "steamapps", "steam", "programfiles", "programfilesx86", "epicgames", "goggames", "gog", "games",
    "windows", "users", "desktop", "downloads", "documents", "appdata", "local", "roaming", "programdata", "data",
    "windowsapps", "system32", "temp", "launcher", "engine", "content",
];

/// Folder names that say nothing about the game, and the PC user's own name.
fn is_generic(key: &str) -> bool {
    let user = norm(&std::env::var("USERNAME").unwrap_or_default());
    key.len() < 4 || GENERIC.contains(&key) || (!user.is_empty() && key == user)
}

/// Runs a short PowerShell script and returns its output lines.
fn powershell(script: &str) -> Vec<String> {
    use std::os::windows::process::CommandExt;
    let full = format!("[Console]::OutputEncoding=[System.Text.Encoding]::UTF8; {script}");
    std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &full])
        .creation_flags(0x0800_0000)
        .output().ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).lines().map(|l| l.trim().to_string()).collect())
        .unwrap_or_default()
}

fn quote(p: &Path) -> String { format!("'{}'", p.to_string_lossy().replace('\'', "''")) }

/// The number that follows a marker such as "applaunch" or "rungameid/".
fn id_after(text: &str, marker: &str) -> Option<u64> {
    let lower = text.to_lowercase();
    let start = lower.find(marker)? + marker.len();
    lower[start..]
        .trim_start_matches(|c: char| c == ' ' || c == '/' || c == '\\' || c == '=')
        .chars().take_while(|c| c.is_ascii_digit()).collect::<String>()
        .parse().ok()
}

struct Source { exe: PathBuf, located: bool, appid: Option<u64>, names: Vec<String> }

/// Follows a shortcut to the real game and reads the names stored in the .exe.
fn resolve(path: &Path) -> Source {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let mut src = Source { exe: path.to_path_buf(), located: ext != "lnk" && ext != "url", appid: None, names: vec![] };
    match ext.as_str() {
        "lnk" => {
            let out = powershell(&format!(
                "$s=(New-Object -ComObject WScript.Shell).CreateShortcut({}); $s.TargetPath; $s.Arguments; $s.WorkingDirectory",
                quote(path)));
            let (target, args, work) = (
                out.first().cloned().unwrap_or_default(),
                out.get(1).cloned().unwrap_or_default(),
                out.get(2).cloned().unwrap_or_default(),
            );
            src.names.push(stem); // shortcuts are usually named after the game
            src.appid = id_after(&args, "applaunch").or_else(|| id_after(&args, "rungameid"));
            let target_path = PathBuf::from(&target);
            let launcher = target_path.file_stem().map(|s| norm(&s.to_string_lossy())).unwrap_or_default();
            if !target.is_empty() && !["steam", "epicgameslauncher", "galaxyclient"].contains(&launcher.as_str()) && target_path.exists() {
                src.exe = target_path;
                src.located = true;
            } else if src.appid.is_none() && Path::new(&work).is_dir() {
                src.exe = PathBuf::from(work);
                src.located = true;
            }
        }
        "url" => {
            src.names.push(stem);
            src.appid = id_after(&fs::read_to_string(path).unwrap_or_default(), "rungameid");
        }
        _ => {}
    }
    if src.exe.is_file() && src.exe.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
        for line in powershell(&format!("$v=(Get-Item -LiteralPath {}).VersionInfo; $v.ProductName; $v.FileDescription", quote(&src.exe))) {
            if !line.is_empty() { src.names.push(line); }
        }
    }
    src
}

/// Works out which game an .exe, shortcut or game folder belongs to and where its saves are:
/// normal save locations and emulator ones, from any store.
pub fn from_exe(input: &Path) -> Res<Identified> {
    let src = resolve(input);
    let exe_dir = if src.exe.is_dir() { src.exe.clone() } else { src.exe.parent().map(Path::to_path_buf).unwrap_or_default() };
    let stem = if src.exe.is_dir() { String::new() } else { src.exe.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default() };
    let ancestors: Vec<PathBuf> = if src.located {
        exe_dir.ancestors().take(6).filter(|a| a.parent().is_some()).map(Path::to_path_buf).collect()
    } else { vec![] };
    let file_name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();

    // The folder a store put the game in, e.g. ...\steamapps\common\<Game> or ...\Epic Games\<Game>.
    let store_root = ancestors.iter().find(|a| {
        let parent = a.parent().map(|p| file_name(p).to_lowercase()).unwrap_or_default();
        ["common", "epic games", "gog games", "games", "program files", "program files (x86)"].contains(&parent.as_str())
    }).cloned();
    let base: Option<PathBuf> = store_root.clone().or_else(|| src.located.then(|| install_folder(&src.exe)));

    let nearby: Vec<&Path> = ancestors.iter().take(4).map(|p| p.as_path()).collect();
    let appid = src.appid.or_else(|| app_id_near(&nearby));

    let mut list = manifest()?;
    let mut by_steam: BTreeMap<u64, String> = BTreeMap::new();
    let mut by_dir: BTreeMap<String, String> = BTreeMap::new();
    let mut by_name: BTreeMap<String, String> = BTreeMap::new();
    for (name, entry) in &list {
        if let Some(id) = entry.steam.as_ref().and_then(|s| s.id) { by_steam.entry(id).or_insert_with(|| name.clone()); }
        for dir in entry.dirs.iter().flat_map(|d| d.keys()) {
            let key = norm(dir);
            if !is_generic(&key) { by_dir.entry(key).or_insert_with(|| name.clone()); }
        }
        by_name.entry(norm(name)).or_insert_with(|| name.clone());
    }

    // Names to try, best first: the store folder, names inside the .exe, the shortcut name, the .exe name, parent folders.
    let mut keys: Vec<String> = vec![];
    {
        let mut add = |s: &str| {
            let k = norm(s);
            if !is_generic(&k) && !keys.contains(&k) { keys.push(k); }
        };
        if let Some(r) = &store_root { add(&file_name(r)); }
        for n in &src.names { add(&clean_stem(n)); add(n); }
        add(&clean_stem(&stem));
        for a in &ancestors { add(&file_name(a)); }
    }

    // 1. the Steam id, 2. an install folder name from the list, 3. the game's name, 4. a close name
    let mut hit: Option<String> = appid.and_then(|id| by_steam.get(&id)).cloned();
    if hit.is_none() { hit = keys.iter().find_map(|k| by_dir.get(k)).cloned(); }
    if hit.is_none() { hit = keys.iter().find_map(|k| by_name.get(k)).cloned(); }
    if hit.is_none() {
        for key in keys.iter().filter(|k| k.len() >= 6) {
            let best = by_name.iter()
                .filter(|(n, _)| n.len() >= 6 && (n.starts_with(key.as_str()) || key.starts_with(n.as_str())))
                .min_by_key(|(n, _)| n.len().abs_diff(key.len()));
            if let Some((_, name)) = best { hit = Some(name.clone()); break; }
        }
    }

    // A readable name for the result, never the user's own name or a folder like "Game".
    let label = hit.clone()
        .or_else(|| src.names.iter().find(|n| !is_generic(&norm(n))).cloned())
        .or_else(|| store_root.as_ref().map(|r| file_name(r)))
        .or_else(|| Some(stem.clone()).filter(|s| !is_generic(&norm(s))))
        .unwrap_or_else(|| "this game".to_string());

    let vars = path_vars();
    let mut games = vec![];
    let mut steam_id = appid;
    if let Some(name) = &hit {
        if let Some(entry) = list.remove(name) {
            steam_id = steam_id.or(entry.steam.as_ref().and_then(|s| s.id));
            let installs: Vec<Install> = match &base {
                Some(b) => vec![(
                    b.to_string_lossy().replace('\\', "/"),
                    b.parent().map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_default(),
                    file_name(b),
                )],
                // No folder to go by (a Steam shortcut): look in the Steam libraries.
                None => {
                    let libs = steam_libraries();
                    entry.dirs.iter().flat_map(|d| d.keys())
                        .flat_map(|dir| libs.iter().map(move |lib| (lib.clone(), dir.clone())))
                        .map(|(lib, dir)| (format!("{lib}/steamapps/common/{dir}"), lib, dir))
                        .filter(|(b, _, _)| Path::new(b).is_dir())
                        .collect()
                }
            };
            games = save_folders(name, entry.files.unwrap_or_default(), &installs, &vars);
        }
    }
    games.extend(emulator_hits(steam_id, &keys, &label));
    Ok(Identified { name: label, games })
}
