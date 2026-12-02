//! Plutonium (plutonium.pw): community clients for Call of Duty World at War,
//! Black Ops, Black Ops II and Modern Warfare 3 that run the games without
//! Steam's DRM. PartyDeck runs Plutonium's bootstrapper in offline LAN mode,
//! one copy per player, so the players' games find each other over LAN.

use std::path::Path;

pub fn is_bootstrapper(exe: &Path) -> bool {
    exe.file_name()
        .map(|n| n.to_string_lossy().to_lowercase().starts_with("plutonium-bootstrapper"))
        .unwrap_or(false)
}

use std::path::PathBuf;

use crate::handler::{HANDLER_SPEC_CURRENT_VERSION, Handler};
use crate::paths::PATH_PARTY;

const BOOTSTRAPPER: &str = "plutonium-bootstrapper-win32.exe";

/// (file that identifies the game folder, Plutonium game code, mode label)
const MODES: &[(&str, &str, &str)] = &[
    ("CoDWaW.exe", "t4sp", "Campaign & Zombies"),
    ("CoDWaWmp.exe", "t4mp", "Multiplayer"),
    ("BlackOps.exe", "t5sp", "Campaign & Zombies"),
    ("BlackOpsMP.exe", "t5mp", "Multiplayer"),
    ("t6zm.exe", "t6zm", "Zombies"),
    ("t6mp.exe", "t6mp", "Multiplayer"),
    ("iw5sp.exe", "iw5sp", "Campaign"),
    ("iw5mp.exe", "iw5mp", "Multiplayer"),
];

/// Plutonium folders inside a Wine prefix: drive_c/users/*/AppData/Local/Plutonium
fn plutonium_dirs_in_prefix(prefix: &Path) -> Vec<PathBuf> {
    let Ok(users) = std::fs::read_dir(prefix.join("drive_c/users")) else {
        return Vec::new();
    };
    users
        .flatten()
        .map(|u| u.path().join("AppData/Local/Plutonium"))
        .filter(|p| p.join("bin").join(BOOTSTRAPPER).exists())
        .collect()
}

/// Finds an installed Plutonium bootstrapper: in Lutris prefixes, ~/Games/*,
/// or PartyDeck's own folder. Prefers a folder that has Plutonium's game
/// binaries (games/), which the bootstrapper needs.
pub fn find_bootstrapper() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
    let mut prefixes: Vec<PathBuf> = vec![PATH_PARTY.join("plutonium-prefix")];
    let mut dirs: Vec<PathBuf> = vec![PATH_PARTY.join("plutonium")];

    // Lutris game configs name their Wine prefix ("prefix: /path")
    for cfg_dir in [
        home.join(".local/share/lutris/games"),
        home.join(".config/lutris/games"),
        home.join(".var/app/net.lutris.Lutris/data/lutris/games"),
        home.join(".var/app/net.lutris.Lutris/config/lutris/games"),
    ] {
        let Ok(entries) = std::fs::read_dir(cfg_dir) else { continue };
        for e in entries.flatten() {
            let Ok(text) = std::fs::read_to_string(e.path()) else { continue };
            for line in text.lines() {
                if let Some(p) = line.trim().strip_prefix("prefix:") {
                    prefixes.push(PathBuf::from(p.trim().trim_matches(['"', '\''])));
                }
            }
        }
    }
    if let Ok(entries) = std::fs::read_dir(home.join("Games")) {
        prefixes.extend(entries.flatten().map(|e| e.path()));
    }
    for prefix in &prefixes {
        dirs.extend(plutonium_dirs_in_prefix(prefix));
    }

    let usable: Vec<&PathBuf> = dirs.iter().filter(|d| d.join("bin").join(BOOTSTRAPPER).exists()).collect();
    usable
        .iter()
        .find(|d| d.join("games").is_dir())
        .or(usable.first())
        .map(|d| d.join("bin").join(BOOTSTRAPPER))
}

/// Game list entries that run installed Call of Duty games through Plutonium
/// in offline LAN mode: one per mode (e.g. Black Ops II Zombies / Multiplayer).
pub fn plutonium_games(existing: &[Handler]) -> Vec<Handler> {
    let Some(bootstrapper) = find_bootstrapper() else {
        return Vec::new();
    };
    let env = match crate::autoconfig::fake_joystick_device() {
        Some(_) => "PROTON_ENABLE_HIDRAW=0".to_string(),
        None => String::new(),
    };

    let mut roots: Vec<PathBuf> = Vec::new();
    for h in existing {
        if let Ok(root) = h.get_game_rootpath() {
            let root = PathBuf::from(root);
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
    }

    let mut games = Vec::new();
    for root in roots {
        let folder = root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        for (marker, code, label) in MODES {
            if !root.join(marker).exists() {
                continue;
            }
            let name = format!("{folder} – {label} (Plutonium)");
            if existing.iter().any(|h| h.name == name) {
                continue;
            }
            let mut h = Handler::default();
            h.name = name;
            h.spec_ver = HANDLER_SPEC_CURRENT_VERSION;
            h.path_gameroot = root.to_string_lossy().to_string();
            h.exec = bootstrapper.to_string_lossy().to_string();
            h.args = format!("{code} $GAMEDIR -lan +name $PLAYERNAME");
            h.env = env.clone();
            h.info = format!(
                "Runs {folder} through Plutonium ({code}) in offline LAN mode: no Steam or Plutonium login, and the players' games find each other over LAN. Uses Plutonium from {}.",
                bootstrapper.parent().and_then(|p| p.parent()).map(|p| p.display().to_string()).unwrap_or_default()
            );
            games.push(h);
        }
    }
    games
}
