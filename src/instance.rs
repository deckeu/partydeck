use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::gpu::Gpu;
use crate::handler::Handler;
use crate::monitor::Monitor;
use crate::app::PartyConfig;
use crate::profiles::GUEST_NAMES;

/// Shared between the UI and the thread that runs an instance's game.
#[derive(Default)]
pub struct RunState {
    /// True while the game is starting or running
    pub alive: AtomicBool,
    /// PID of the instance's gamescope process once spawned (0 before)
    pub pid: AtomicU32,
}

#[derive(Clone)]
pub struct Instance {
    /// Stable player number (1-based), used for the Proton prefix and mount
    /// folders so players can join and leave without colliding
    pub slot: usize,
    pub devices: Vec<usize>,
    pub profname: String,
    /// Selected saved profile, or None for a guest
    pub profile: Option<String>,
    pub monitor: usize,
    /// Audio output (PulseAudio sink name), or None for the system default
    pub audio_sink: Option<String>,
    /// Index into the app's game list when this player plays a different game
    /// than the session's; None = the session game
    pub game_idx: Option<usize>,
    /// That game's handler, resolved when launching
    pub game: Option<Handler>,
    /// Index into the app's GPU list; None = automatic
    pub gpu_idx: Option<usize>,
    /// That GPU, resolved when launching
    pub gpu: Option<Gpu>,
    /// Set while this instance's game runs
    pub run: Option<Arc<RunState>>,
    /// The player has finished setup and has their own screen to pick a game
    pub screen: bool,
    /// Message shown on the player's screen (warnings, launch problems)
    pub notice: Option<String>,
    /// Devices of the other players, set at launch: they're hidden from this
    /// player's game, and if they include a keyboard/mouse this game ignores
    /// the desktop's keyboard/mouse
    pub others_devices: Vec<usize>,
    pub width: u32,
    pub height: u32,
}

/// Where player `i` of `n` players sharing a monitor goes, as fractions of
/// the monitor: (x, y, width, height). Used for both the game's resolution and
/// where its window (and the player's own screen) is placed, so a player keeps
/// their part of the monitor whatever the others are doing.
pub fn tile(n: usize, i: usize, vertical_two_player: bool) -> (f32, f32, f32, f32) {
    match (n, i) {
        (0 | 1, _) => (0.0, 0.0, 1.0, 1.0),
        (2, i) if vertical_two_player => (0.5 * i as f32, 0.0, 0.5, 1.0),
        (2, i) => (0.0, 0.5 * i as f32, 1.0, 0.5),
        (3, 0) => (0.0, 0.0, 1.0, 0.5),
        (3, i) => (0.5 * (i - 1) as f32, 0.5, 0.5, 0.5),
        (_, i) => (0.5 * (i % 2) as f32, 0.5 * ((i / 2) % 2) as f32, 0.5, 0.5),
    }
}

/// (index, count) of each instance among the instances on its monitor
pub fn monitor_positions(monitor_of: &[usize]) -> Vec<(usize, usize)> {
    monitor_of
        .iter()
        .enumerate()
        .map(|(k, m)| {
            let n = monitor_of.iter().filter(|x| *x == m).count();
            let i = monitor_of[..k].iter().filter(|x| *x == m).count();
            (i, n)
        })
        .collect()
}

fn apply_resolution(instance: &mut Instance, i: usize, n: usize, monitor: &Monitor, cfg: &PartyConfig) {
    let (_, _, fw, fh) = tile(n, i, cfg.vertical_two_player);
    let mut w = (monitor.width() as f32 * fw) as u32;
    let mut h = (monitor.height() as f32 * fh) as u32;
    if h < 600 && cfg.gamescope_fix_lowres {
        let ratio = w as f32 / h as f32;
        h = 600;
        w = (h as f32 * ratio) as u32;
    }
    instance.width = w;
    instance.height = h;
}

pub fn set_instance_resolutions(
    instances: &mut Vec<Instance>,
    primary_monitor: &Monitor,
    cfg: &PartyConfig,
) {
    let n = instances.len();
    for (i, instance) in instances.iter_mut().enumerate() {
        apply_resolution(instance, i, n, primary_monitor, cfg);
    }
}

pub fn set_instance_resolutions_multimonitor(
    instances: &mut Vec<Instance>,
    monitors: &Vec<Monitor>,
    cfg: &PartyConfig,
) {
    let monitor_of: Vec<usize> = instances.iter().map(|i| i.monitor).collect();
    let positions = monitor_positions(&monitor_of);
    for (instance, (i, n)) in instances.iter_mut().zip(positions) {
        apply_resolution(instance, i, n, &monitors[instance.monitor], cfg);
    }
}

impl Instance {
    pub fn new(slot: usize, device: usize) -> Self {
        Instance {
            slot,
            devices: vec![device],
            profname: String::new(),
            profile: None,
            monitor: 0,
            audio_sink: None,
            game_idx: None,
            game: None,
            gpu_idx: None,
            gpu: None,
            run: None,
            screen: false,
            notice: None,
            others_devices: Vec::new(),
            width: 0,
            height: 0,
        }
    }

    /// True while this instance's game is starting or running
    pub fn is_running(&self) -> bool {
        self.run
            .as_ref()
            .map(|r| r.alive.load(Ordering::Relaxed))
            .unwrap_or(false)
    }

    /// True once this instance was launched and its game has exited
    pub fn has_exited(&self) -> bool {
        self.run
            .as_ref()
            .map(|r| !r.alive.load(Ordering::Relaxed))
            .unwrap_or(false)
    }
}

/// Lowest player number not used by any current instance.
pub fn next_free_slot(instances: &[Instance]) -> usize {
    (1..).find(|s| !instances.iter().any(|i| i.slot == *s)).unwrap()
}

/// Gives instances that haven't been launched yet a profile name. Running
/// instances keep theirs, and guest names already in use aren't reused.
pub fn set_instance_names(instances: &mut Vec<Instance>) {
    let in_use: Vec<String> = instances
        .iter()
        .filter(|i| i.run.is_some())
        .map(|i| i.profname.clone())
        .collect();
    let mut guests: Vec<&str> = GUEST_NAMES
        .iter()
        .copied()
        .filter(|g| !in_use.contains(&format!(".{g}")))
        .collect();

    for instance in instances.iter_mut().filter(|i| i.run.is_none()) {
        instance.profname = match &instance.profile {
            Some(name) => name.clone(),
            None => {
                let i = fastrand::usize(..guests.len());
                format!(".{}", guests.swap_remove(i))
            }
        };
    }
}
