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

pub fn scan() -> Res<Vec<Game>> {
    let home = text(dirs::home_dir());
    let env = |v: &str| std::env::var(v).unwrap_or_default().replace('\\', "/");
    let vars = [
        ("<home>", home.clone()),
        ("<winAppData>", text(dirs::data_dir())),
        ("<winLocalAppData>", text(dirs::data_local_dir())),
        ("<winLocalAppDataLow>", format!("{home}/AppData/LocalLow")),
        ("<winDocuments>", text(dirs::document_dir())),
        ("<winPublic>", text(dirs::public_dir().and_then(|p| p.parent().map(Path::to_path_buf)))),
        ("<winProgramData>", env("ProgramData")),
        ("<winDir>", env("WINDIR")),
        ("<osUserName>", env("USERNAME")),
    ];
    let libs = steam_libraries();
    let options = glob::MatchOptions { case_sensitive: false, ..Default::default() };
    let mut found = vec![];

    for (name, entry) in manifest()? {
        // Where this game is installed, if it is.
        let installs: Vec<(String, String)> = entry.dirs.iter().flat_map(|d| d.keys())
            .flat_map(|dir| libs.iter().map(move |lib| (lib.clone(), dir.clone())))
            .filter(|(lib, dir)| Path::new(&format!("{lib}/steamapps/common/{dir}")).is_dir())
            .collect();

        let mut patterns = vec![];
        for (raw, rule) in entry.files.unwrap_or_default() {
            let windows = rule.when.is_empty()
                || rule.when.iter().any(|w| w.os.as_deref().map_or(true, |os| os == "windows"));
            let save = rule.tags.is_empty() || rule.tags.iter().any(|t| t == "save");
            if !windows || !save { continue; }

            let mut filled = raw.replace("<storeUserId>", "*").replace("<storeGameId>", "*");
            for (key, value) in &vars {
                filled = filled.replace(key, &glob::Pattern::escape(value));
            }
            let candidates: Vec<String> = if filled.contains("<base>") || filled.contains("<root>") {
                installs.iter().map(|(lib, dir)| filled
                    .replace("<base>", &glob::Pattern::escape(&format!("{lib}/steamapps/common/{dir}")))
                    .replace("<root>", &glob::Pattern::escape(lib))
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
        for (i, (path, items)) in groups.into_values().enumerate() {
            let name = if i == 0 { name.clone() } else { format!("{name} ({})", i + 1) };
            found.push(Game { name, path: path.to_string_lossy().into_owned(), items, skip_auto: false, extra: vec![] });
        }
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
