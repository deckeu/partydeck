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
    pub width: u32,
    pub height: u32,
}

pub fn set_instance_resolutions(
    instances: &mut Vec<Instance>,
    primary_monitor: &Monitor,
    cfg: &PartyConfig,
) {
    let (basewidth, baseheight) = (primary_monitor.width(), primary_monitor.height());
    let playercount = instances.len();

    for instance in instances {
        let (mut w, mut h) = match playercount {
            1 => (basewidth, baseheight),
            2 => {
                if cfg.vertical_two_player {
                    (basewidth / 2, baseheight)
                } else {
                    (basewidth, baseheight / 2)
                }
            }
            _ => (basewidth / 2, baseheight / 2),
        };
        if h < 600 && cfg.gamescope_fix_lowres {
            let ratio = w as f32 / h as f32;
            h = 600;
            w = (h as f32 * ratio) as u32;
        }
        instance.width = w;
        instance.height = h;
    }
}

pub fn set_instance_resolutions_multimonitor(
    instances: &mut Vec<Instance>,
    monitors: &Vec<Monitor>,
    cfg: &PartyConfig,
) {
    let mut mon_playercounts: Vec<usize> = vec![0; monitors.len()];
    for instance in instances.iter() {
        let mon = instance.monitor;
        mon_playercounts[mon] += 1;
    }

    for instance in instances.iter_mut() {
        let playercount = mon_playercounts[instance.monitor];
        let (basewidth, baseheight) = (
            monitors[instance.monitor].width(),
            monitors[instance.monitor].height(),
        );

        let (mut w, mut h) = match playercount {
            1 => (basewidth, baseheight),
            2 => {
                if cfg.vertical_two_player {
                    (basewidth / 2, baseheight)
                } else {
                    (basewidth, baseheight / 2)
                }
            }
            _ => (basewidth / 2, baseheight / 2),
        };
        if h < 600 && cfg.gamescope_fix_lowres {
            let ratio = w as f32 / h as f32;
            h = 600;
            w = (h as f32 * ratio) as u32;
        }
        instance.width = w;
        instance.height = h;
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
