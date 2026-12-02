//! Automatic handler configuration: inspects a game's installed files and
//! fills in a Handler with sensible defaults (executable, Steam app ID,
//! Goldberg, runtime, controller workarounds).

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::handler::{scan_handlers, Handler};
use crate::paths::PATH_STEAM;

/// Directories that never contain the game's main executable.
const SKIP_DIRS: &[&str] = &[
    "_commonredist",
    "commonredist",
    "redist",
    "redistributables",
    "__installer",
    "installer",
    "directx",
    "dotnet",
    "vcredist",
    "support",
    "monobleedingedge",
    "engine", // Unreal engine dir: crash reporter, prerequisites
    "easyanticheat",
    "battleye",
    "steamworks shared",
    "_redist",
];

/// Substrings of executable names that are never the game itself.
const SKIP_EXE: &[&str] = &[
    "unins",
    "crash",
    "setup",
    "redist",
    "vcredist",
    "dxsetup",
    "dxwebsetup",
    "directx",
    "dotnet",
    "report",
    "updater",
    "install",
    "easyanticheat",
    "battleye",
    "uploader",
    "cefprocess",
    "subprocess",
    "prereq",
    "touchup",
    "cleanup",
    "unitycrashhandler",
    "dowser",
];

const MAX_DEPTH: usize = 4;
const MAX_FILES: usize = 20000;

const STEAM_API_FILES: &[&str] = &["steam_api.dll", "steam_api64.dll", "libsteam_api.so"];

/// File or folder name fragments of kernel/online anti-cheat systems. Games
/// using them refuse to run more than once, or under emulated Steam.
const ANTICHEAT_MARKERS: &[(&str, &str)] = &[
    ("easyanticheat", "Easy Anti-Cheat"),
    ("battleye", "BattlEye"),
    ("gameguard", "nProtect GameGuard"),
    ("npgg", "nProtect GameGuard"),
    ("anticheatexpert", "Anti-Cheat Expert"),
    ("eaanticheat", "EA Javelin Anti-Cheat"),
    ("mhyprot", "HoYoverse anti-cheat"),
    ("xigncode", "XIGNCODE3"),
    ("vanguard", "Riot Vanguard"),
];

#[derive(Debug, Clone, Copy, PartialEq)]
enum Platform {
    Windows,
    Linux,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Engine {
    Unity,
    Unreal,
    Source,
    Godot,
    GameMaker,
    Unknown,
}

impl Engine {
    fn name(&self) -> &'static str {
        match self {
            Engine::Unity => "Unity",
            Engine::Unreal => "Unreal Engine",
            Engine::Source => "Source",
            Engine::Godot => "Godot",
            Engine::GameMaker => "GameMaker",
            Engine::Unknown => "unknown",
        }
    }
}

struct Candidate {
    rel: PathBuf,
    platform: Platform,
    score: i64,
    engine: Engine,
}

/// Result of an auto-configuration run: human-readable notes on what was set and why.
pub struct AutoConfigReport {
    pub notes: Vec<String>,
}

/// Fills in `h` from the game's files. The game folder comes from the handler's
/// Steam app ID or its non-Steam game root. Fields the user already set to a
/// non-default value (exec, name) are kept.
pub fn auto_configure(h: &mut Handler) -> Result<AutoConfigReport, String> {
    let mut notes: Vec<String> = Vec::new();

    let root = PathBuf::from(
        h.get_game_rootpath()
            .map_err(|_| "Choose a Steam app or a game folder first.".to_string())?,
    );

    // Steam app ID: from the Steam library or steam_appid.txt
    if h.steam_appid.is_none() {
        if let Some((appid, name)) = find_steam_app_by_dir(&root) {
            h.steam_appid = Some(appid);
            notes.push(format!("Steam app ID {appid} found in your Steam library."));
            if h.name.is_empty() {
                if let Some(name) = name {
                    h.name = name;
                }
            }
        } else if let Some(appid) = read_steam_appid_txt(&root) {
            h.steam_appid = Some(appid);
            notes.push(format!("Steam app ID {appid} read from steam_appid.txt."));
        }
    } else if h.name.is_empty() {
        if let Some(appid) = h.steam_appid {
            if let Some(name) = steam_app_name(appid) {
                h.name = name;
            }
        }
    }

    if h.name.is_empty() {
        if let Some(dirname) = root.file_name() {
            h.name = dirname.to_string_lossy().to_string();
        }
    }

    // Executable
    let candidates = scan_executables(&root, &h.name);
    let chosen = if h.exec.is_empty() || !root.join(&h.exec).exists() {
        let best = pick_best(&candidates).ok_or_else(|| {
            "No game executable found in the game folder. Pick it manually.".to_string()
        })?;
        h.exec = best.rel.to_string_lossy().to_string();
        notes.push(format!(
            "Executable: {} ({} build{}).",
            h.exec,
            match best.platform {
                Platform::Windows => "Windows",
                Platform::Linux => "native Linux",
            },
            if best.engine != Engine::Unknown {
                format!(", {} engine", best.engine.name())
            } else {
                String::new()
            }
        ));
        Some(best)
    } else {
        notes.push(format!("Kept the executable you chose: {}.", h.exec));
        candidates.iter().find(|c| c.rel == Path::new(&h.exec))
    };

    let engine = chosen.map(|c| c.engine).unwrap_or(Engine::Unknown);

    if let Some(ac) = find_marker(&root, ANTICHEAT_MARKERS, MAX_DEPTH) {
        notes.insert(
            0,
            format!(
                "WARNING: this game uses {ac}. Anti-cheat almost always blocks running several copies at once, so it probably won't work in PartyDeck."
            ),
        );
    }
    if !h.exec.is_empty() && has_steam_drm(&root.join(&h.exec)) {
        notes.insert(0, STEAM_DRM_WARNING.to_string());
    }
    let win = h.win();

    // Steam emulation
    if let Some(api) = find_any_file(&root, STEAM_API_FILES, MAX_DEPTH + 2) {
        if h.steam_appid.is_some() {
            h.use_goldberg = true;
            notes.push(format!(
                "Steam client emulation (Goldberg) on: the game uses Steam's API ({}), so each player gets their own emulated Steam user and the copies can see each other over LAN.",
                api
            ));
        } else {
            notes.push(format!(
                "The game uses Steam's API ({api}), but no Steam app ID was found, so Steam emulation was left off. Pick the Steam app to enable it."
            ));
        }
    } else {
        h.use_goldberg = false;
        notes.push("Steam client emulation off: the game doesn't use Steam's API.".to_string());
    }

    // Runtime / Proton specifics
    if win {
        h.runtime = String::new();
        if let Some(dev) = fake_joystick_device() {
            if !env_has(&h.env, "PROTON_ENABLE_HIDRAW") {
                env_add(&mut h.env, "PROTON_ENABLE_HIDRAW=0");
            }
            notes.push(format!(
                "Proton raw-HID off: \"{dev}\" exposes a joystick device but isn't a gamepad, and with raw-HID on Wine can mistake it for a controller. Untested workaround; remove PROTON_ENABLE_HIDRAW=0 from the environment variables if controllers misbehave."
            ));
        }
    } else {
        let scout = PATH_STEAM.join("steam/steamapps/common/SteamLinuxRuntime/steam-runtime/run.sh");
        if h.runtime.is_empty() && scout.exists() {
            h.runtime = "scout".to_string();
            notes.push(
                "Linux runtime: 1.0 (scout), Steam's default for native games.".to_string(),
            );
        } else if h.runtime.is_empty() {
            notes.push(
                "Linux runtime: none (Steam Linux Runtime 1.0 isn't installed); the game uses your system libraries."
                    .to_string(),
            );
        }
    }

    if engine == Engine::Unreal {
        notes.push(
            "Unreal Engine: using the -Shipping executable directly instead of the launcher stub."
                .to_string(),
        );
    }

    Ok(AutoConfigReport { notes })
}

fn env_has(env: &str, key: &str) -> bool {
    env.split_whitespace()
        .any(|kv| kv.split_once('=').map(|(k, _)| k == key).unwrap_or(false))
}

fn env_add(env: &mut String, kv: &str) {
    if !env.trim().is_empty() {
        env.push(' ');
    }
    env.push_str(kv);
}

fn normalize(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn is_elf(path: &Path) -> bool {
    let mut magic = [0u8; 4];
    fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut magic))
        .map(|_| magic == [0x7f, b'E', b'L', b'F'])
        .unwrap_or(false)
}

fn is_executable(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

/// `app_name` (e.g. the Steam name) steers the choice between executables of
/// Steam apps that share a folder, like "<Game> - Multiplayer" / "- Zombies".
fn scan_executables(root: &Path, app_name: &str) -> Vec<Candidate> {
    let app_lower = app_name.to_ascii_lowercase();
    let wants_mp = app_lower.contains("multiplayer");
    let wants_zm = app_lower.contains("zombie");
    let root_norm = root
        .file_name()
        .map(|n| normalize(&n.to_string_lossy()))
        .unwrap_or_default();

    let mut out = Vec::new();
    let mut visited = 0usize;
    // Breadth-first: the main executable is usually near the root.
    let mut queue: std::collections::VecDeque<(PathBuf, usize)> =
        std::collections::VecDeque::from([(root.to_path_buf(), 0)]);

    while let Some((dir, depth)) = queue.pop_front() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > MAX_FILES {
                return out;
            }
            let path = entry.path();
            let Ok(meta) = entry.metadata() else { continue };
            let fname = entry.file_name().to_string_lossy().to_string();
            let lower = fname.to_ascii_lowercase();

            if meta.is_dir() {
                if depth < MAX_DEPTH
                    && !SKIP_DIRS.contains(&lower.as_str())
                    && !lower.ends_with("_data")
                    && !lower.starts_with('.')
                {
                    queue.push_back((path, depth + 1));
                }
                continue;
            }
            if !meta.is_file() || SKIP_EXE.iter().any(|s| lower.contains(s)) {
                continue;
            }

            let platform = if lower.ends_with(".exe") {
                Platform::Windows
            } else if !lower.contains(".so")
                && !lower.ends_with(".sh")
                && is_executable(&meta)
                && is_elf(&path)
            {
                Platform::Linux
            } else {
                continue;
            };

            let stem = match platform {
                Platform::Windows => fname[..fname.len() - 4].to_string(),
                Platform::Linux => Path::new(&fname)
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or(fname.clone()),
            };
            let parent = path.parent().unwrap_or(root);

            let mut score: i64 = 0;
            let mut engine = Engine::Unknown;

            // Unity: <Name>_Data next to <Name>.exe / <Name>.x86_64
            if parent.join(format!("{stem}_Data")).is_dir() {
                score += 100;
                engine = Engine::Unity;
            }
            // Unreal: Binaries/Win64/<Name>-Win64-Shipping.exe
            let lower_stem = stem.to_ascii_lowercase();
            if lower_stem.ends_with("-shipping") {
                score += 90;
                engine = Engine::Unreal;
            }
            // Godot: <Name>.pck next to the exe
            if parent.join(format!("{stem}.pck")).is_file() {
                score += 80;
                engine = Engine::Godot;
            }
            // GameMaker: data.win next to the exe
            if platform == Platform::Windows && parent.join("data.win").is_file() {
                score += 60;
                engine = Engine::GameMaker;
            }
            // Source: hl2.exe/<game>.exe with bin/engine.dll
            if parent.join("bin/engine.dll").is_file() || parent.join("bin/engine.so").is_file() {
                score += 60;
                engine = Engine::Source;
            }

            let stem_norm = normalize(stem.split('-').next().unwrap_or(&stem));
            if !stem_norm.is_empty() && !root_norm.is_empty() {
                if stem_norm == root_norm {
                    score += 50;
                } else if root_norm.contains(&stem_norm) || stem_norm.contains(&root_norm) {
                    score += 35;
                }
            }

            let is_mp = lower_stem.ends_with("mp") || lower_stem.contains("multiplayer");
            let is_zm = lower_stem.ends_with("zm") || lower_stem.contains("zombie");
            if wants_mp {
                if is_mp {
                    score += 60;
                }
            } else if wants_zm {
                if is_zm {
                    score += 60;
                }
            } else if is_mp || is_zm {
                score -= 25;
            }

            if lower.contains("launcher") {
                score -= 50;
            }
            if lower.contains("server") || lower.contains("editor") || lower.contains("benchmark") {
                score -= 40;
            }
            if lower.contains("32") && platform == Platform::Windows {
                score -= 5; // prefer 64-bit when both exist
            }

            // Bigger binaries are more likely the game (cap so markers dominate)
            let mb = (meta.len() / (1024 * 1024)) as i64;
            score += mb.min(30);
            score -= depth as i64 * 10;

            let Ok(rel) = path.strip_prefix(root) else { continue };
            out.push(Candidate {
                rel: rel.to_path_buf(),
                platform,
                score,
                engine,
            });
        }
    }
    out
}

/// Prefers a native Linux build when one is clearly present (Steam installs
/// the Linux build for native games), otherwise the best Windows executable.
fn pick_best(candidates: &[Candidate]) -> Option<&Candidate> {
    let best_of = |p: Platform| {
        candidates
            .iter()
            .filter(|c| c.platform == p)
            .max_by_key(|c| c.score)
    };
    let linux = best_of(Platform::Linux);
    let windows = best_of(Platform::Windows);
    match (linux, windows) {
        (Some(l), Some(w)) => {
            if l.score >= 40 && l.score + 20 >= w.score {
                Some(l)
            } else {
                Some(w)
            }
        }
        (Some(l), None) => Some(l),
        (None, w) => w,
    }
}

/// Breadth-first, so files near the game root are found before the scan
/// budget is spent inside large content folders.
fn find_any_file(root: &Path, names: &[&str], max_depth: usize) -> Option<String> {
    let mut visited = 0usize;
    let mut queue: std::collections::VecDeque<(PathBuf, usize)> =
        std::collections::VecDeque::from([(root.to_path_buf(), 0)]);
    while let Some((dir, depth)) = queue.pop_front() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > MAX_FILES * 2 {
                return None;
            }
            let lower = entry.file_name().to_string_lossy().to_ascii_lowercase();
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_dir() {
                if depth < max_depth {
                    queue.push_back((entry.path(), depth + 1));
                }
            } else if names.contains(&lower.as_str()) {
                return Some(entry.file_name().to_string_lossy().to_string());
            }
        }
    }
    None
}

/// Breadth-first search for a file or folder whose name contains one of the
/// given fragments; returns the matching label.
pub const STEAM_DRM_WARNING: &str = "WARNING: this game's executable is wrapped in Steam's DRM (SteamStub), so it only starts when Steam itself launches it. PartyDeck can't run it: with Steam emulation it fails with \"Application load error\", and inside PartyDeck's sandbox it can't reach the real Steam client.";

/// True if a Windows executable is wrapped in Steam's DRM (SteamStub), which
/// adds a PE section named ".bind".
pub fn has_steam_drm(exe: &Path) -> bool {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(exe) else { return false };
    let mut d = vec![0u8; 4096];
    let Ok(n) = f.read(&mut d) else { return false };
    d.truncate(n);
    let u16_at = |o: usize| d.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize);
    let u32_at = |o: usize| d.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    if d.get(0..2) != Some(b"MZ") {
        return false;
    }
    let Some(pe) = u32_at(0x3c) else { return false };
    if d.get(pe..pe + 4) != Some(b"PE\0\0") {
        return false;
    }
    let (Some(count), Some(opt)) = (u16_at(pe + 6), u16_at(pe + 20)) else { return false };
    let table = pe + 24 + opt;
    (0..count).any(|i| d.get(table + 40 * i..table + 40 * i + 8) == Some(b".bind\0\0\0"))
}

fn find_marker(root: &Path, markers: &[(&str, &'static str)], max_depth: usize) -> Option<&'static str> {
    let mut visited = 0usize;
    let mut queue: std::collections::VecDeque<(PathBuf, usize)> =
        std::collections::VecDeque::from([(root.to_path_buf(), 0)]);
    while let Some((dir, depth)) = queue.pop_front() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > MAX_FILES * 2 {
                return None;
            }
            let lower = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if let Some((_, label)) = markers.iter().find(|(m, _)| lower.contains(m)) {
                return Some(label);
            }
            if depth < max_depth && entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                queue.push_back((entry.path(), depth + 1));
            }
        }
    }
    None
}

fn read_steam_appid_txt(root: &Path) -> Option<u32> {
    fs::read_to_string(root.join("steam_appid.txt"))
        .ok()?
        .trim()
        .parse()
        .ok()
}

fn find_steam_app_by_dir(root: &Path) -> Option<(u32, Option<String>)> {
    let root = fs::canonicalize(root).ok()?;
    let steam = steamlocate::SteamDir::locate().ok()?;
    for library in steam.libraries().ok()?.flatten() {
        for app in library.apps().flatten() {
            let dir = library.resolve_app_dir(&app);
            if fs::canonicalize(&dir).ok().as_deref() == Some(root.as_path()) {
                return Some((app.app_id, app.name.clone()));
            }
        }
    }
    None
}

fn steam_app_name(appid: u32) -> Option<String> {
    let steam = steamlocate::SteamDir::locate().ok()?;
    let (app, _) = steam.find_app(appid).ok().flatten()?;
    app.name
}

/// Returns the name of a connected input device that has a legacy joystick
/// node (/dev/input/jsN) but no gamepad face buttons, e.g. a keyboard or mouse
/// dongle with extra HID interfaces.
pub(crate) fn fake_joystick_device() -> Option<String> {
    const BTN_SOUTH: usize = 0x130;
    const BTN_TRIGGER: usize = 0x120;
    let entries = fs::read_dir("/sys/class/input").ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("js") {
            continue;
        }
        let dev = entry.path().join("device");
        let keys = fs::read_to_string(dev.join("capabilities/key")).unwrap_or_default();
        let abs = fs::read_to_string(dev.join("capabilities/abs")).unwrap_or_default();
        let has_bit = |bit: usize| has_cap_bit(&keys, bit);
        // Real gamepads/joysticks have face buttons or a trigger plus axes.
        let has_axes = abs.trim() != "0" && !abs.trim().is_empty();
        if has_bit(BTN_SOUTH) || (has_bit(BTN_TRIGGER) && has_axes) {
            continue;
        }
        let devname = fs::read_to_string(dev.join("name"))
            .map(|s| s.trim().to_string())
            .unwrap_or(name);
        return Some(devname);
    }
    None
}

/// Tests a bit in a sysfs capability bitmap ("hexword hexword ...", most
/// significant word first, each word one `unsigned long`).
fn has_cap_bit(bitmap: &str, bit: usize) -> bool {
    let words: Vec<&str> = bitmap.split_whitespace().collect();
    let bits_per_word = usize::BITS as usize;
    let idx = bit / bits_per_word;
    if idx >= words.len() {
        return false;
    }
    let word = words[words.len() - 1 - idx];
    u64::from_str_radix(word, 16)
        .map(|w| w & (1u64 << (bit % bits_per_word)) != 0)
        .unwrap_or(false)
}

/// Steam library entries that are tools, not games.
fn is_steam_tool(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("proton")
        || lower.contains("steam linux runtime")
        || lower.contains("steamworks")
        || lower.contains("steam controller configs")
        || lower.contains("steamvr")
        || lower.contains("redistributable")
        || lower.contains("dedicated server")
}

/// Unsaved handlers for installed Steam games that don't have a handler yet.
/// They only carry a name and app ID; auto_configure fills in the rest when
/// the game is selected.
pub fn installed_steam_games(existing: &[Handler]) -> Vec<Handler> {
    let mut out = Vec::new();
    let Ok(steam) = steamlocate::SteamDir::locate() else {
        return out;
    };
    let Ok(libraries) = steam.libraries() else {
        return out;
    };
    let existing_dirs: Vec<PathBuf> = existing
        .iter()
        .filter_map(|h| fs::canonicalize(&h.path_gameroot).ok())
        .collect();

    for library in libraries.flatten() {
        for app in library.apps().flatten() {
            let name = app.name.clone().unwrap_or_else(|| app.install_dir.clone());
            if is_steam_tool(&name) {
                continue;
            }
            let dir = library.resolve_app_dir(&app);
            let Ok(dir) = fs::canonicalize(&dir) else { continue };
            if existing.iter().any(|h| h.steam_appid == Some(app.app_id))
                || existing_dirs.contains(&dir)
                || out.iter().any(|h: &Handler| h.steam_appid == Some(app.app_id))
            {
                continue;
            }
            let mut h = Handler::default();
            h.name = name;
            h.steam_appid = Some(app.app_id);
            h.info = "Found in your Steam library and configured automatically from its files. Right-click → Edit to adjust and save it.".to_string();
            out.push(h);
        }
    }
    out
}

/// Saved handlers plus auto-detected installed Steam games, sorted by name.
pub fn scan_all_games() -> Vec<Handler> {
    let mut games = scan_handlers();
    let auto = installed_steam_games(&games);
    games.extend(auto);
    let plutonium = crate::plutonium::plutonium_games(&games);
    games.extend(plutonium);
    games.sort_by(|a, b| a.display().to_lowercase().cmp(&b.display().to_lowercase()));
    games
}

