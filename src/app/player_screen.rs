//! Each player's own screen: a window on their monitor where they pick and
//! launch their game, with their controller or with keyboard and mouse.
//!
//! Players are set up on the host's player page (devices, profile, monitor,
//! GPU, audio). Once ready, their screen opens; while their game runs it
//! closes, and it comes back when the game exits.

use eframe::egui::{self, Key, Modifiers, RichText};

use super::app::PartyApp;
use crate::handler::Handler;
use crate::input::{DeviceType, PadButton};
use crate::paths::PATH_PARTY;
use crate::util::{kwin_dbus_load_named, kwin_dbus_unload_named};

const KWIN_PLAYERS: &str = "partydeck_players";

/// Puts each player's own screen (matched by title) and game window (matched
/// by gamescope's PID) in that player's fixed part of their monitor.
/// %LAYOUT% maps "title" or "pid:N" to {out, x, y, w, h, game}, with x/y/w/h
/// as fractions of the output.
const PLAYER_WINDOWS_SCRIPT: &str = r#"
const layout = %LAYOUT%;

function place(win) {
  var l = layout[win.caption] || layout["pid:" + win.pid];
  if (!l) return;
  var outs = workspace.screens;
  for (var k = 0; k < outs.length; k++) {
    if (outs[k].name != l.out) continue;
    var g = outs[k].geometry;
    if (l.game) win.noBorder = true;
    win.frameGeometry = {
      x: g.x + l.x * g.width,
      y: g.y + l.y * g.height,
      width: g.width * l.w,
      height: g.height * l.h,
    };
    return;
  }
}

function placeLater(win) {
  var t = new QTimer();
  t.interval = 150;
  t.singleShot = true;
  t.timeout.connect(function () { place(win); });
  t.start();
}

var all = workspace.windowList();
for (var k = 0; k < all.length; k++) place(all[k]);
workspace.windowAdded.connect(function (win) {
  placeLater(win);
  win.captionChanged.connect(function () { place(win); });
});
"#;

pub fn player_window_title(slot: usize) -> String {
    format!("PartyDeck - Player {slot}")
}

impl PartyApp {
    /// True if the device belongs to a player whose own screen is open or whose
    /// game runs; the host menus leave such devices alone.
    pub fn is_device_claimed(&self, dev: usize) -> bool {
        self.instances
            .iter()
            .any(|i| (i.screen || i.run.is_some()) && i.devices.contains(&dev))
    }

    /// True while any player has their own screen open or a game running
    pub fn any_player_active(&self) -> bool {
        self.instances.iter().any(|i| i.screen || i.run.is_some())
    }

    /// Reads claimed devices: a player's controller drives their own screen;
    /// input of running games is drained and ignored. Keyboards and mice reach
    /// a player screen through the window system instead.
    pub fn route_claimed_devices(&mut self) {
        for d in 0..self.input_devices.len() {
            if !self.input_devices[d].enabled() {
                continue;
            }
            let Some(inst) = self
                .instances
                .iter()
                .position(|i| (i.screen || i.run.is_some()) && i.devices.contains(&d))
            else {
                continue;
            };
            let btn = self.input_devices[d].poll();
            let instance = &self.instances[inst];
            if instance.run.is_some() || self.input_devices[d].device_type() != DeviceType::Gamepad {
                continue;
            }
            if let Some(b) = btn {
                self.player_nav.entry(instance.slot).or_default().push(b);
            }
        }
    }

    /// Games a player can choose from
    fn player_game_count(&self) -> usize {
        match self.handler_exclusive {
            Some(_) => 1,
            None => self.handlers.len(),
        }
    }

    pub fn player_game(&self, idx: usize) -> Option<&Handler> {
        match &self.handler_exclusive {
            Some(h) => (idx == 0).then_some(h),
            None => self.handlers.get(idx),
        }
    }

    /// Finishes a player's setup and opens their own screen
    pub fn open_player_screen(&mut self, inst: usize) {
        let default_game = if self.handler_exclusive.is_some() { 0 } else { self.selected_handler };
        let count = self.player_game_count();
        let instance = &mut self.instances[inst];
        if instance.run.is_some() {
            return;
        }
        if instance.game_idx.map(|g| g >= count).unwrap_or(true) {
            instance.game_idx = Some(default_game);
        }
        instance.screen = true;
        instance.notice = None;
        if self.instance_add_dev == Some(inst) {
            self.instance_add_dev = None;
        }
    }

    /// Shows the screens of players who are choosing a game
    pub fn show_player_windows(&mut self, ctx: &egui::Context) {
        self.update_player_window_layout();

        let slots: Vec<usize> = self
            .instances
            .iter()
            .filter(|i| i.screen && i.run.is_none())
            .map(|i| i.slot)
            .collect();

        for slot in slots {
            let title = player_window_title(slot);
            let builder = egui::ViewportBuilder::default()
                .with_title(&title)
                .with_app_id("partydeck-player")
                .with_inner_size([960.0, 600.0]);
            ctx.show_viewport_immediate(egui::ViewportId::from_hash_of(&title), builder, |ctx, class| {
                if class == egui::ViewportClass::Embedded {
                    // Backend without multiple windows: show it inside the main window
                    egui::Window::new(&title).show(ctx, |ui| self.player_screen_ui(ui, slot));
                    return;
                }
                egui::CentralPanel::default().show(ctx, |ui| self.player_screen_ui(ui, slot));
                if ctx.input(|i| i.viewport().close_requested()) {
                    // Closing the window takes the player back to setup
                    if let Some(i) = self.instances.iter_mut().find(|i| i.slot == slot) {
                        i.screen = false;
                    }
                }
            });
        }
    }

    fn player_screen_ui(&mut self, ui: &mut egui::Ui, slot: usize) {
        let Some(inst) = self.instances.iter().position(|i| i.slot == slot) else {
            return;
        };
        let count = self.player_game_count();
        let last = count.saturating_sub(1);
        let mut sel = self.instances[inst].game_idx.unwrap_or(0).min(last);
        let mut play = false;
        let mut back = false;
        let mut moved = false;

        // Their controller
        for b in self.player_nav.remove(&slot).unwrap_or_default() {
            match b {
                PadButton::Up => sel = sel.saturating_sub(1),
                PadButton::Down => sel = (sel + 1).min(last),
                PadButton::LBBtn | PadButton::Left => sel = sel.saturating_sub(5),
                PadButton::RBBtn | PadButton::Right => sel = (sel + 5).min(last),
                PadButton::ABtn | PadButton::StartBtn => play = true,
                PadButton::BBtn => back = true,
                _ => continue,
            }
            moved = true;
        }

        // Desktop keyboard/mouse input reaches whichever window has focus. When
        // another player owns a keyboard/mouse, only its owner may use it here.
        let owns = |t: DeviceType, inst: usize| {
            self.instances[inst]
                .devices
                .iter()
                .any(|d| self.input_devices.get(*d).map(|x| x.device_type() == t).unwrap_or(false))
        };
        let someone_owns = |t: DeviceType| (0..self.instances.len()).any(|k| owns(t, k));
        let allow_keyboard = owns(DeviceType::Keyboard, inst) || !someone_owns(DeviceType::Keyboard);
        let allow_mouse = owns(DeviceType::Mouse, inst) || !someone_owns(DeviceType::Mouse);

        // Keyboard input of this window
        if allow_keyboard { ui.ctx().input_mut(|i| {
            let before = sel;
            if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                sel = sel.saturating_sub(1);
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                sel = (sel + 1).min(last);
            }
            if i.consume_key(Modifiers::NONE, Key::PageUp) {
                sel = sel.saturating_sub(5);
            }
            if i.consume_key(Modifiers::NONE, Key::PageDown) {
                sel = (sel + 5).min(last);
            }
            if i.consume_key(Modifiers::NONE, Key::Home) {
                sel = 0;
            }
            if i.consume_key(Modifiers::NONE, Key::End) {
                sel = last;
            }
            if i.consume_key(Modifiers::NONE, Key::Enter) {
                play = true;
            }
            if i.consume_key(Modifiers::NONE, Key::Escape) {
                back = true;
            }
            moved |= sel != before;
        }); }

        // Who and how (set up on the host)
        let instance = &self.instances[inst];
        let who = instance.profile.clone().unwrap_or_else(|| "Guest".to_string());
        let monitor_idx = if self.options.gamescope_sdl_backend { instance.monitor } else { 0 };
        let monitor = self
            .monitors
            .get(monitor_idx)
            .map(|m| format!("{} ({}×{})", m.name(), m.width(), m.height()))
            .unwrap_or_default();
        let gpu = match instance.gpu_idx.and_then(|g| self.gpus.get(g)) {
            Some(g) => g.name.clone(),
            None => "Auto".to_string(),
        };
        let audio = match &instance.audio_sink {
            None => "Default".to_string(),
            Some(name) => self
                .audio_sinks
                .iter()
                .find(|s| &s.name == name)
                .map(|s| s.description.clone())
                .unwrap_or_else(|| name.clone()),
        };
        let devices: Vec<String> = instance
            .devices
            .iter()
            .filter_map(|d| self.input_devices.get(*d))
            .map(|d| format!("{} {}", d.emoji(), d.fancyname()))
            .collect();

        ui.horizontal(|ui| {
            ui.heading(RichText::new(format!("Player {slot}")).strong().size(28.0));
            ui.add_space(12.0);
            ui.label(RichText::new(format!("👤 {who}")).size(20.0));
        });
        let mut details = format!("🖵 {monitor}   🔊 {audio}   {}", devices.join("  "));
        if self.gpus.len() > 1 {
            details = format!("🖥 {gpu}   {details}");
        }
        ui.label(RichText::new(details).weak());
        if let Some(notice) = &instance.notice {
            ui.colored_label(ui.visuals().warn_fg_color, notice);
        }
        ui.separator();

        if count == 0 {
            ui.label("No games yet. Add one on the host screen.");
        } else {
            let list_height = (ui.available_height() - 90.0).max(120.0);
            egui::ScrollArea::vertical()
                .max_height(list_height)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for idx in 0..count {
                        let Some(h) = self.player_game(idx) else { continue };
                        let mut text = RichText::new(h.display()).size(22.0);
                        if !h.is_saved_handler() {
                            text = text.italics();
                        }
                        let resp = ui.add_sized(
                            [ui.available_width(), 44.0],
                            egui::Button::selectable(idx == sel, text),
                        );
                        if resp.clicked() && allow_mouse {
                            sel = idx;
                        }
                        if resp.double_clicked() && allow_mouse {
                            sel = idx;
                            play = true;
                        }
                        if moved && idx == sel {
                            resp.scroll_to_me(Some(egui::Align::Center));
                        }
                    }
                });
        }

        ui.separator();
        ui.horizontal(|ui| {
            let name = self.player_game(sel).map(|h| h.display_clamp()).unwrap_or_default();
            let play_btn = ui.add_enabled(
                count > 0,
                egui::Button::new(RichText::new(format!("▶  Play {name}")).size(22.0).strong())
                    .min_size(egui::vec2(260.0, 44.0)),
            );
            if play_btn.clicked() && allow_mouse {
                play = true;
            }
            if ui
                .add(egui::Button::new(RichText::new("↩  Back to setup").size(18.0)).min_size(egui::vec2(0.0, 44.0)))
                .clicked()
                && allow_mouse
            {
                back = true;
            }
        });
        ui.label(
            RichText::new(
                "Controller: D-pad choose · LB/RB jump · A play · B back to setup     Keyboard: ↑ ↓ · Enter play · Esc back     Mouse: double-click to play\n\
                 In game, hold Back+Start (controller) or Ctrl+Shift+Esc (keyboard) for 2 seconds to quit back here.",
            )
            .small()
            .weak(),
        );

        self.instances[inst].game_idx = Some(sel);
        if back {
            self.instances[inst].screen = false;
        } else if play && count > 0 {
            self.launch_instance(inst);
        }
    }

    /// Asks KWin to keep each player's screen and game in that player's part
    /// of their monitor. Every player assigned to a monitor keeps a part of
    /// it, whether they're setting up, choosing a game or playing.
    fn update_player_window_layout(&mut self) {
        if !self.running_in_plasma {
            return;
        }
        let sdl = self.options.gamescope_sdl_backend;
        let place_games = self.options.enable_kwin_script;
        let vertical = self.options.vertical_two_player;
        let monitor_of: Vec<usize> = self
            .instances
            .iter()
            .map(|i| if sdl { i.monitor } else { 0 })
            .collect();
        let positions = crate::instance::monitor_positions(&monitor_of);

        let mut layout = serde_json::Map::new();
        for ((instance, (i, n)), m) in self.instances.iter().zip(positions).zip(monitor_of) {
            let key = if instance.screen && instance.run.is_none() {
                player_window_title(instance.slot)
            } else if place_games && let Some(run) = &instance.run {
                match run.pid.load(std::sync::atomic::Ordering::Relaxed) {
                    0 => continue,
                    pid => format!("pid:{pid}"),
                }
            } else {
                continue;
            };
            let out = self.monitors.get(m).map(|m| m.name().to_string()).unwrap_or_default();
            let (x, y, w, h) = crate::instance::tile(n, i, vertical);
            layout.insert(
                key,
                serde_json::json!({ "out": out, "x": x, "y": y, "w": w, "h": h, "game": instance.run.is_some() }),
            );
        }
        let empty = layout.is_empty();
        let key = serde_json::Value::Object(layout).to_string();
        if key == self.player_layout {
            return;
        }
        self.player_layout = key.clone();

        if empty {
            let _ = kwin_dbus_unload_named(KWIN_PLAYERS);
            return;
        }
        let path = PATH_PARTY.join("player_windows_kwin.js");
        let script = PLAYER_WINDOWS_SCRIPT.replace("%LAYOUT%", &key);
        let result = std::fs::write(&path, script)
            .map_err(|e| e.into())
            .and_then(|_| kwin_dbus_load_named(&path, KWIN_PLAYERS));
        if let Err(e) = result {
            println!("[partydeck] Couldn't place player screens with KWin: {e}");
        }
    }
}
