use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::sleep;

use super::config::*;
use crate::audio::*;
use crate::gpu::{scan_gpus, Gpu};
use crate::handler::*;
use crate::input::*;
use crate::instance::*;
use crate::launch::*;
use crate::monitor::{get_monitors_errorless, Monitor};
use crate::profiles::*;
use crate::util::*;

use eframe::egui::{self, Key};

#[derive(Eq, PartialEq)]
pub enum MenuPage {
    Home,
    Settings,
    Profiles,
    EditHandler,
    Game,
    Instances,
}

#[derive(Eq, PartialEq)]
pub enum SettingsPage {
    General,
    Gamescope,
    Handler,
}

pub struct PartyApp {
    pub installed_steamapps: Vec<Option<steamlocate::App>>,
    pub needs_update: Arc<AtomicBool>,
    pub running_in_plasma: bool,
    pub options: PartyConfig,
    pub cur_page: MenuPage,
    pub settings_page: SettingsPage,
    pub infotext: String,

    pub monitors: Vec<Monitor>,
    pub audio_sinks: Vec<AudioSink>,
    pub gpus: Vec<Gpu>,
    /// Controller presses waiting for each player's own screen, by player slot
    pub player_nav: std::collections::HashMap<usize, Vec<PadButton>>,
    /// Last layout sent to KWin for placing player screens
    pub player_layout: String,
    /// When each player (by slot) started holding the quit combo in their game
    pub quit_hold: std::collections::HashMap<usize, std::time::Instant>,
    /// Whether the host window was focused last frame
    pub host_focused: bool,
    pub input_devices: Vec<InputDevice>,
    pub instances: Vec<Instance>,
    pub instance_add_dev: Option<usize>,
    pub profiles: Vec<String>,

    pub handlers: Vec<Handler>,
    pub selected_handler: usize,
    pub handler_edit: Option<Handler>,
    /// Notes from the last auto-configuration run, shown in the handler editor
    pub autoconfig_notes: Vec<String>,
    /// Game list index the notes belong to (auto-detected games)
    pub autoconfig_for: Option<usize>,
    /// Single handler which gets exclusive focus, replacing menus
    pub handler_exclusive: Option<Handler>,

    pub loading_msg: Option<String>, // Base message + elapsed time appended if needed
    pub loading_base_msg: Option<String>, // The message a task started with
    pub loading_since: Option<std::time::Instant>,
    #[allow(dead_code)]
    pub task: Option<std::thread::JoinHandle<()>>,
}

#[allow(unused_macros)]
macro_rules! cur_handler {
    ($self:expr) => {
        &$self.handlers[$self.selected_handler]
    };
}

impl PartyApp {
    pub fn new(monitors: Vec<Monitor>, handler_exclusive: Option<Handler>) -> Self {
        let options = load_cfg();
        let input_devices = scan_input_devices(&options.pad_filter_type);
        let handlers = match handler_exclusive {
            Some(_) => Vec::new(),
            None => crate::autoconfig::scan_all_games(),
        };
        let cur_page = match handler_exclusive {
            Some(_) => MenuPage::Instances,
            None => MenuPage::Home,
        };

        let mut app = Self {
            installed_steamapps: get_installed_steamapps(),
            needs_update: Arc::new(AtomicBool::new(false)),
            running_in_plasma: std::env::var("XDG_CURRENT_DESKTOP")
                .map(|d| d == "KDE")
                .unwrap_or(false),
            options,
            cur_page,
            settings_page: SettingsPage::General,
            infotext: String::new(),
            monitors,
            audio_sinks: scan_audio_sinks(),
            gpus: scan_gpus(),
            player_nav: std::collections::HashMap::new(),
            player_layout: String::new(),
            quit_hold: std::collections::HashMap::new(),
            host_focused: false,
            input_devices,
            instances: Vec::new(),
            instance_add_dev: None,
            handlers,
            selected_handler: 0,
            handler_edit: None,
            autoconfig_notes: Vec::new(),
            autoconfig_for: None,
            handler_exclusive,
            profiles: scan_profiles(),
            loading_msg: None,
            loading_base_msg: None,
            loading_since: None,
            task: None,
        };

        // SteamOS gaming mode nested kwin will have XDG_CURRENT_DESKTOP=gamescope
        // but HOMETEST_DESKTOP_SESSION=plasma
        if std::env::var("HOMETEST_DESKTOP_SESSION")
            .map(|d| d == "plasma")
            .unwrap_or(false) {
            app.running_in_plasma = true;
        }

        if !app.running_in_plasma {
            app.options.enable_kwin_script = false;
        }

        if app.options.check_for_updates {
            let needs_update = app.needs_update.clone();
            app.spawn_task("Checking for updates", move || {
                needs_update.store(check_for_partydeck_update(), Ordering::Relaxed);
            });
        }

        app
    }
}

impl eframe::App for PartyApp {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        // Devices are read once per frame, from the main window
        if raw_input.viewport_id != egui::ViewportId::ROOT || self.task.is_some() {
            return;
        }
        // Players with their own screen or a running game use their devices
        // even while the host window isn't focused
        self.route_claimed_devices();
        self.check_quit_combos();

        // The host menus only react while the host window is focused. Input from
        // while it wasn't (buffered by the kernel) is thrown away, also on the
        // frame focus comes back, so nothing typed elsewhere triggers anything.
        let just_focused = raw_input.focused && !self.host_focused;
        self.host_focused = raw_input.focused;
        if !raw_input.focused || just_focused {
            self.drain_unclaimed_devices();
            return;
        }
        match self.cur_page {
            MenuPage::Instances => self.handle_devices_instance_menu(),
            _ => self.handle_gamepad_gui(raw_input),
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        egui::TopBottomPanel::top("menu_nav_panel").show(ctx, |ui| {
            if self.task.is_some() {
                ui.disable();
            }
            self.display_panel_top(ui);
        });

        if !self.is_lite() {
            egui::SidePanel::left("games_panel")
                .resizable(false)
                .exact_width(200.0)
                .show(ctx, |ui| {
                    if self.task.is_some() {
                        ui.disable();
                    }
                    self.display_panel_left(ui);
                });
        }

        if self.cur_page == MenuPage::Instances {
            egui::SidePanel::right("devices_panel")
                .resizable(false)
                .exact_width(180.0)
                .show(ctx, |ui| {
                    if self.task.is_some() {
                        ui.disable();
                    }
                    self.display_panel_right(ui, ctx);
                });
        }

        if (self.cur_page != MenuPage::Home) && (self.cur_page != MenuPage::Instances) {
            self.display_panel_bottom(ctx);
        }

        egui::CentralPanel::default().show(ctx, |ui| {
            if self.task.is_some() {
                ui.disable();
            }
            match self.cur_page {
                MenuPage::Home => self.display_page_main(ui),
                MenuPage::Settings => self.display_page_settings(ui),
                MenuPage::Profiles => self.display_page_profiles(ui),
                MenuPage::EditHandler => self.display_page_edit_handler(ui),
                MenuPage::Game => self.display_page_game(ui),
                MenuPage::Instances => self.display_page_instances(ui),
            }
        });

        if let Some(handle) = self.task.take() {
            if handle.is_finished() {
                let _ = handle.join();
                self.loading_since = None;
                self.loading_msg = None;
                self.loading_base_msg = None;
            } else {
                self.task = Some(handle);
            }
        }
        if let Some(start) = self.loading_since {
            // Display how long the task has been running for
            let secs = start.elapsed().as_secs();
            if secs > 20 {
                if let Some(base) = &self.loading_base_msg {
                    self.loading_msg = Some(format!("{base} ({secs}s)"));
                }
            }
        }
        if let Some(msg) = &self.loading_msg {
            egui::Area::new("loading".into())
                .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
                .interactable(false)
                .show(ctx, |ui| {
                    egui::Frame::NONE
                        .fill(egui::Color32::from_rgba_premultiplied(0, 0, 0, 192))
                        .corner_radius(6.0)
                        .inner_margin(egui::Margin::symmetric(16, 12))
                        .show(ui, |ui| {
                            ui.vertical_centered(|ui| {
                                ui.add(egui::widgets::Spinner::new().size(40.0));
                                ui.add_space(8.0);
                                ui.label(msg);
                            });
                        });
                });
        }
        self.reap_exited_instances();
        self.show_player_windows(ctx);

        if ctx.input(|input| input.focused) || self.any_player_active() {
            ctx.request_repaint_after(std::time::Duration::from_millis(33)); // 30 fps
        }
    }
}

impl PartyApp {
    pub fn spawn_task<F>(&mut self, msg: &str, f: F)
    where
        F: FnOnce() + Send + 'static,
    {
        self.loading_msg = Some(msg.to_string());
        self.loading_base_msg = Some(msg.to_string());
        self.loading_since = Some(std::time::Instant::now());
        self.task = Some(std::thread::spawn(f));
    }

    /// Is PartyDeck scoped to a single pre-defined handler?
    pub fn is_lite(&self) -> bool {
        self.handler_exclusive.is_some()
    }

    /// Steps an instance's profile through Guest and then each saved profile, wrapping around.
    fn cycle_profile(&mut self, inst: usize, forward: bool) {
        let choices: Vec<Option<String>> = std::iter::once(None)
            .chain(self.profiles.iter().cloned().map(Some))
            .collect();
        let n = choices.len();
        let profile = &mut self.instances[inst].profile;
        let pos = choices.iter().position(|c| c == profile).unwrap_or(0);
        let next = if forward { (pos + 1) % n } else { (pos + n - 1) % n };
        *profile = choices[next].clone();
    }

    fn handle_gamepad_gui(&mut self, raw_input: &mut egui::RawInput) {
        let mut key: Option<egui::Key> = None;
        let mut open_instances = false;
        let is_lite = self.is_lite();
        let claimed: Vec<bool> = (0..self.input_devices.len())
            .map(|d| self.is_device_claimed(d))
            .collect();
        for (d, pad) in self.input_devices.iter_mut().enumerate() {
            // Devices of players on their own screen or in a game are theirs
            if !pad.enabled() || claimed[d] {
                continue;
            }
            match pad.poll() {
                Some(PadButton::ABtn) => key = Some(Key::Enter),
                Some(PadButton::BBtn) => {
                    if is_lite {
                        self.cur_page = MenuPage::Instances;
                    } else {
                        self.cur_page = MenuPage::Home;
                    }
                }
                Some(PadButton::XBtn) => {
                    self.profiles = scan_profiles();
                    self.cur_page = MenuPage::Profiles;
                }
                Some(PadButton::YBtn) => self.cur_page = MenuPage::Settings,
                Some(PadButton::SelectBtn) => key = Some(Key::Tab),
                Some(PadButton::StartBtn) => {
                    if self.cur_page != MenuPage::Instances && self.cur_page != MenuPage::EditHandler {
                        open_instances = true;
                    }
                }
                Some(PadButton::Up) => key = Some(Key::ArrowUp),
                Some(PadButton::Down) => key = Some(Key::ArrowDown),
                Some(PadButton::Left) => key = Some(Key::ArrowLeft),
                Some(PadButton::Right) => key = Some(Key::ArrowRight),
                Some(_) => {}
                None => {}
            }
        }

        if open_instances {
            self.enter_instances_page();
        }

        if let Some(key) = key {
            raw_input.events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::default(),
            });
        }
    }

    fn handle_devices_instance_menu(&mut self) {
        let mut i = 0;
        while i < self.input_devices.len() {
            if !self.input_devices[i].enabled() {
                i += 1;
                continue;
            }
            // Devices of players on their own screen or in a game are theirs
            if self.is_device_claimed(i) {
                i += 1;
                continue;
            }
            let btn = self.input_devices[i].poll();
            match btn {
                Some(PadButton::ABtn) | Some(PadButton::ZKey) | Some(PadButton::RightClick) => {
                    if self.input_devices[i].device_type() != DeviceType::Gamepad
                        && !self.options.kbm_support
                    {
                        continue;
                    }
                    if !self.options.allow_multiple_instances_on_same_device
                        && self.is_device_in_any_instance(i)
                    {
                        continue;
                    }
                    // Prevent same keyboard/mouse device in multiple instances due to current custom gamescope limitations
                    // TODO: Remove this when custom gamescope supports the same keyboard/mouse device for multiple instances
                    if self.input_devices[i].device_type() != DeviceType::Gamepad
                        && self.is_device_in_any_instance(i)
                    {
                        continue;
                    }

                    match self.instance_add_dev {
                        Some(inst) => {
                            // Add the device in the instance only if it's not already there
                            // (and not to a game that's already running)
                            if !self.is_device_in_instance(inst, i) && !self.instances[inst].is_running() {
                                self.instance_add_dev = None;
                                self.instances[inst].devices.push(i);
                            } else {
                                continue;
                            }
                        }
                        None => {
                            let slot = next_free_slot(&self.instances);
                            self.instances.push(Instance::new(slot, i));
                        }
                    }
                }
                Some(PadButton::BBtn) | Some(PadButton::XKey) => {
                    if self.instance_add_dev != None {
                        self.instance_add_dev = None;
                    } else if self.is_device_in_any_instance(i) {
                        self.remove_device(i);
                    } else if self.instances.len() < 1 {
                        self.cur_page = MenuPage::Game;
                    }
                }
                Some(PadButton::YBtn) | Some(PadButton::AKey) => {
                    if self.instance_add_dev == None {
                        if let Some((instance, _)) = self.find_device_in_instance(i) {
                            self.instance_add_dev = Some(instance);
                        }
                    }
                }
                // Start: this player is set up and gets their own screen
                Some(PadButton::StartBtn) => {
                    if let Some((inst, _)) = self.find_device_in_instance(i) {
                        self.open_player_screen(inst);
                    }
                }
                Some(PadButton::XBtn) => {
                    if let Some((inst, _)) = self.find_device_in_instance(i) {
                        self.cycle_gpu(inst);
                    }
                }
                Some(PadButton::SelectBtn) => {
                    if let Some((inst, _)) = self.find_device_in_instance(i) {
                        self.cycle_audio(inst);
                    }
                }
                // A controller already added as a player cycles its own player row's
                // profile with Left/Right and its monitor with Up/Down (no mouse/kbd).
                Some(PadButton::Right) => {
                    if let Some((inst, _)) = self.find_device_in_instance(i) {
                        self.cycle_profile(inst, true);
                    }
                }
                Some(PadButton::Left) => {
                    if let Some((inst, _)) = self.find_device_in_instance(i) {
                        self.cycle_profile(inst, false);
                    }
                }
                Some(PadButton::Down) => {
                    if self.options.gamescope_sdl_backend {
                        if let Some((inst, _)) = self.find_device_in_instance(i) {
                            let n = self.monitors.len();
                            if n > 0 {
                                let m = &mut self.instances[inst].monitor;
                                *m = (*m + 1) % n;
                            }
                        }
                    }
                }
                Some(PadButton::Up) => {
                    if self.options.gamescope_sdl_backend {
                        if let Some((inst, _)) = self.find_device_in_instance(i) {
                            let n = self.monitors.len();
                            if n > 0 {
                                let m = &mut self.instances[inst].monitor;
                                *m = (*m + n - 1) % n;
                            }
                        }
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }

    fn is_device_in_any_instance(&self, dev: usize) -> bool {
        for instance in &self.instances {
            if instance.devices.contains(&dev) {
                return true;
            }
        }
        false
    }

    fn is_device_in_instance(&self, instance_index: usize, dev: usize) -> bool {
        if self.instances[instance_index].devices.contains(&dev) {
            return true;
        }
        false
    }

    fn find_device_in_instance(&mut self, dev: usize) -> Option<(usize, usize)> {
        for (i, instance) in self.instances.iter().enumerate() {
            for (d, device) in instance.devices.iter().enumerate() {
                if device == &dev {
                    return Some((i, d));
                }
            }
        }
        None
    }

    fn find_device_in_instance_from_end(&mut self, dev: usize) -> Option<(usize, usize)> {
        for (i, instance) in self.instances.iter().enumerate().rev() {
            for (d, device) in instance.devices.iter().enumerate() {
                if device == &dev {
                    return Some((i, d));
                }
            }
        }
        None
    }

    pub fn remove_device(&mut self, dev: usize) {
        if let Some((instance_index, device_index)) = self.find_device_in_instance_from_end(dev) {
            self.instances[instance_index].devices.remove(device_index);
            if self.instances[instance_index].devices.is_empty() {
                self.instances.remove(instance_index);
            }
        }
    }

    pub fn remove_device_instance(&mut self, instance_index: usize, dev: usize) {
        let device_index = self.instances[instance_index]
            .devices
            .iter()
            .position(|device| device == &dev);

        if let Some(d) = device_index {
            self.instances[instance_index].devices.remove(d);

            if self.instances[instance_index].devices.is_empty() {
                self.instances.remove(instance_index);
            }
        }
    }

    /// True while any player's game is starting or running
    pub fn any_running(&self) -> bool {
        self.instances.iter().any(|i| i.is_running())
    }

    /// Reads and discards pending input of devices not claimed by a player
    fn drain_unclaimed_devices(&mut self) {
        for d in 0..self.input_devices.len() {
            if self.input_devices[d].enabled() && !self.is_device_claimed(d) {
                let _ = self.input_devices[d].poll();
            }
        }
    }

    /// Holding the quit combo for 2 seconds on one of a player's devices stops
    /// that player's game (Back+Start, or Ctrl+Shift+Esc on their keyboard).
    fn check_quit_combos(&mut self) {
        for inst in 0..self.instances.len() {
            let slot = self.instances[inst].slot;
            let held = self.instances[inst].is_running()
                && self.instances[inst]
                    .devices
                    .iter()
                    .filter_map(|d| self.input_devices.get(*d))
                    .any(|d| d.quit_combo_held());
            if !held {
                self.quit_hold.remove(&slot);
                continue;
            }
            let since = *self.quit_hold.entry(slot).or_insert_with(std::time::Instant::now);
            if since.elapsed() >= std::time::Duration::from_secs(2) {
                println!("[partydeck] Player {slot} held the quit combo; stopping their game");
                self.stop_instance(inst);
                self.quit_hold.remove(&slot);
            }
        }
    }

    /// Opens the player setup page. Starts fresh unless someone is already on
    /// their own screen or playing; then everyone is kept.
    pub fn enter_instances_page(&mut self) {
        if !self.any_player_active() {
            self.instances.clear();
            // Device indices and monitor numbers are only safe to refresh
            // while no player is in a game
            self.input_devices = scan_input_devices(&self.options.pad_filter_type);
            self.monitors = get_monitors_errorless();
            self.audio_sinks = scan_audio_sinks();
        }
        self.profiles = scan_profiles();
        self.instance_add_dev = None;
        self.cur_page = MenuPage::Instances;
    }

    /// Steps a player's GPU through Auto and each GPU
    fn cycle_gpu(&mut self, inst: usize) {
        if self.gpus.len() < 2 || self.instances[inst].is_running() {
            return;
        }
        let g = &mut self.instances[inst].gpu_idx;
        *g = match *g {
            None => Some(0),
            Some(i) if i + 1 < self.gpus.len() => Some(i + 1),
            Some(_) => None,
        };
    }

    /// Steps a player's audio output through Default and each output
    fn cycle_audio(&mut self, inst: usize) {
        if self.audio_sinks.is_empty() || self.instances[inst].is_running() {
            return;
        }
        let names: Vec<String> = self.audio_sinks.iter().map(|s| s.name.clone()).collect();
        let a = &mut self.instances[inst].audio_sink;
        *a = match a.as_ref().and_then(|cur| names.iter().position(|n| n == cur)) {
            None => names.first().cloned(),
            Some(i) if i + 1 < names.len() => Some(names[i + 1].clone()),
            Some(_) => None,
        };
    }

    /// Launches one player's game in the background. Other players keep
    /// playing or setting up theirs.
    pub fn launch_instance(&mut self, inst: usize) {
        if inst >= self.instances.len() || self.instances[inst].run.is_some() {
            return;
        }

        // The game the player picked on their screen
        let idx = self.instances[inst].game_idx.unwrap_or(self.selected_handler);
        if self.handler_exclusive.is_none() && idx < self.handlers.len() {
            // Auto-detected games are configured from their files first
            let h = &mut self.handlers[idx];
            if !h.is_saved_handler() && h.exec.is_empty() {
                match crate::autoconfig::auto_configure(h) {
                    Ok(report) => {
                        let warnings: Vec<String> = report
                            .notes
                            .into_iter()
                            .filter(|n| n.starts_with("WARNING"))
                            .collect();
                        self.instances[inst].notice =
                            (!warnings.is_empty()).then(|| warnings.join("\n"));
                    }
                    Err(e) => {
                        self.instances[inst].notice = Some(format!("Couldn't set up this game: {e}"));
                        return;
                    }
                }
            }
        }
        let Some(handler) = self.player_game(idx).cloned() else {
            return;
        };
        // Games wrapped in Steam's DRM can't start outside Steam; say so
        // instead of letting the game fail with "Application load error"
        if handler.win()
            && let Ok(root) = handler.get_game_rootpath()
            && crate::autoconfig::has_steam_drm(&std::path::Path::new(&root).join(&handler.exec))
        {
            self.instances[inst].notice = Some(format!(
                "{} can't be started by PartyDeck. {}",
                handler.display(),
                crate::autoconfig::STEAM_DRM_WARNING.trim_start_matches("WARNING: ")
            ));
            return;
        }
        if handler.exec.is_empty() {
            self.instances[inst].notice = Some(format!(
                "{} has no executable set. Set it up on the host screen (right-click → Edit).",
                handler.display()
            ));
            return;
        }

        let _ = save_cfg(&self.options);
        // Config overrides come from the player's game
        let cfg = self.options.with_overrides(&handler.overrides);

        if cfg.gamescope_sdl_backend {
            set_instance_resolutions_multimonitor(&mut self.instances, &self.monitors, &cfg);
        } else {
            set_instance_resolutions(&mut self.instances, &self.monitors[0], &cfg);
        }
        set_instance_names(&mut self.instances);

        // This player's game and GPU, fixed for this run
        let gpu = self.instances[inst].gpu_idx.and_then(|g| self.gpus.get(g).cloned());
        let others_devices: Vec<usize> = self
            .instances
            .iter()
            .enumerate()
            .filter(|(k, _)| *k != inst)
            .flat_map(|(_, i)| i.devices.iter().copied())
            .collect();
        {
            let instance = &mut self.instances[inst];
            instance.others_devices = others_devices;
            instance.game = Some(handler.clone());
            instance.gpu = gpu;
        }

        // Game windows are placed by the player layout script
        // (player_screen.rs), which keeps each player's part of the monitor.
        let run = std::sync::Arc::new(RunState::default());
        run.alive.store(true, Ordering::Relaxed);
        self.instances[inst].run = Some(run.clone());
        if self.instance_add_dev == Some(inst) {
            self.instance_add_dev = None;
        }

        let instance = self.instances[inst].clone();
        let dev_infos: Vec<DeviceInfo> = self.input_devices.iter().map(|p| p.info()).collect();

        std::thread::spawn(move || {
            // Give the player a moment to let go of the Start button
            sleep(std::time::Duration::from_secs_f32(1.0));
            if let Err(err) = run_instance(&handler, &dev_infos, &instance, &cfg, &run) {
                println!("[partydeck] Player {}: {}", instance.slot, err);
                msg(
                    &format!("Player {} launch error", instance.slot),
                    &format!("{err}"),
                );
            }
            run.alive.store(false, Ordering::Relaxed);
        });
    }

    /// Stops a player's running game
    pub fn stop_instance(&mut self, inst: usize) {
        if let Some(run) = &self.instances[inst].run {
            stop_instance(run);
        }
    }

    /// Removes players whose game has exited (they can join again), and cleans
    /// up shared state once nobody is playing.
    fn reap_exited_instances(&mut self) {
        if !self.instances.iter().any(|i| i.has_exited()) {
            return;
        }
        // Players whose game exited go back to their own screen
        for instance in self.instances.iter_mut().filter(|i| i.has_exited()) {
            instance.run = None;
            instance.game = None;
            instance.screen = true;
        }

        if self.any_running() {
            return;
        }
        // Unlaunched players don't have profile folders yet, so this is safe
        if let Err(err) = remove_guest_profiles() {
            println!("[partydeck] Error removing guest profiles: {}", err);
        }
        if let Err(err) = clear_tmp() {
            println!("[partydeck] Error removing tmp directory: {}", err);
        }
        for instance in self.instances.iter_mut() {
            instance.profname.clear();
        }
    }
}
