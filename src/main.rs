#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod soloist;

use slint::{ComponentHandle, Image, Rgb8Pixel, SharedPixelBuffer, Weak};
use soloist::{now_ms, Command, Repeat, State};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

slint::include_modules!();

/// Covers are drawn at 84 px; this leaves room for high-DPI screens.
const COVER_SIZE: u32 = 168;
const COVER_TIMEOUT: Duration = Duration::from_secs(5);

fn main() -> Result<(), slint::PlatformError> {
    let window = MainWindow::new()?;
    let state = Arc::new(Mutex::new(State::default()));
    let (commands, command_queue) = channel();
    let (covers, cover_queue) = channel();

    connect_buttons(&window, &state, &commands);
    show(&window, &State::default());

    let weak = window.as_weak();
    std::thread::spawn(move || load_covers(cover_queue, weak));

    let weak = window.as_weak();
    soloist::start(command_queue, move |new| {
        let old_cover = {
            let mut current = state.lock().unwrap();
            std::mem::replace(&mut *current, new.clone()).cover_url
        };
        if old_cover != new.cover_url {
            let _ = covers.send(new.cover_url.clone());
        }
        let _ = weak.upgrade_in_event_loop(move |window| show(&window, &new));
    });

    window.run()
}

fn connect_buttons(window: &MainWindow, state: &Arc<Mutex<State>>, commands: &Sender<Command>) {
    // Builds a handler that turns the current state into a command.
    let on = |make: fn(&State) -> Command| {
        let (state, commands) = (state.clone(), commands.clone());
        move || {
            let command = make(&state.lock().unwrap());
            let _ = commands.send(command);
        }
    };
    window.on_toggle_play(on(|s| if s.playing { Command::Pause } else { Command::Play }));
    window.on_next(on(|_| Command::Next));
    window.on_previous(on(|_| Command::Previous));
    window.on_toggle_shuffle(on(|s| Command::Shuffle(!s.shuffle)));
    window.on_cycle_repeat(on(|s| {
        Command::Repeat(match s.repeat {
            Repeat::Off => Repeat::Context,
            Repeat::Context => Repeat::Track,
            Repeat::Track => Repeat::Off,
        })
    }));

    let (weak, shared, sender) = (window.as_weak(), state.clone(), commands.clone());
    window.on_seek(move |fraction| {
        let duration = shared.lock().unwrap().duration_ms;
        if duration > 0 {
            let _ = sender.send(Command::Seek((duration as f64 * fraction as f64) as u64));
            // Move at once instead of jumping back until Soloist confirms.
            weak.unwrap().set_progress(fraction);
        }
    });

    let (weak, sender) = (window.as_weak(), commands.clone());
    window.on_change_volume(move |fraction| {
        let _ = sender.send(Command::Volume((fraction * 100.0).round() as u8));
        weak.unwrap().set_volume(fraction);
    });

    let (weak, shared) = (window.as_weak(), state.clone());
    window.on_tick(move || show_position(&weak.unwrap(), &shared.lock().unwrap()));
}

fn show(window: &MainWindow, state: &State) {
    window.set_ready(state.connected && state.logged_in);
    window.set_notice(
        match (state.connected, state.logged_in) {
            (false, _) => "Waiting for Soloist to start...",
            (true, false) => "Pick this player in the Spotify app once",
            _ => "",
        }
        .into(),
    );
    window.set_track_title(state.title.as_str().into());
    window.set_artist(state.artist.as_str().into());
    window.set_playing(state.playing);
    window.set_shuffle(state.shuffle);
    window.set_repeat(match state.repeat {
        Repeat::Off => 0,
        Repeat::Context => 1,
        Repeat::Track => 2,
    });
    window.set_volume(state.volume as f32 / 100.0);
    window.set_total(clock(state.duration_ms).into());
    show_position(window, state);
}

fn show_position(window: &MainWindow, state: &State) {
    let position = state.position_now(now_ms());
    window.set_elapsed(clock(position).into());
    window.set_progress(if state.duration_ms > 0 {
        position as f32 / state.duration_ms as f32
    } else {
        0.0
    });
}

fn clock(ms: u64) -> String {
    let seconds = ms / 1000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn load_covers(queue: Receiver<String>, window: Weak<MainWindow>) {
    let agent: ureq::Agent =
        ureq::Agent::config_builder().timeout_global(Some(COVER_TIMEOUT)).build().into();
    while let Ok(mut url) = queue.recv() {
        // Skipping quickly through songs: only the newest cover matters.
        while let Ok(newer) = queue.try_recv() {
            url = newer;
        }
        let pixels = if url.is_empty() { None } else { fetch_cover(&agent, &url) };
        let _ = window.upgrade_in_event_loop(move |window| {
            window.set_has_cover(pixels.is_some());
            window.set_cover(pixels.map(Image::from_rgb8).unwrap_or_default());
        });
    }
}

fn fetch_cover(agent: &ureq::Agent, url: &str) -> Option<SharedPixelBuffer<Rgb8Pixel>> {
    let bytes = agent.get(url).call().ok()?.body_mut().read_to_vec().ok()?;
    let cover = image::load_from_memory(&bytes).ok()?.thumbnail(COVER_SIZE, COVER_SIZE).to_rgb8();
    Some(SharedPixelBuffer::clone_from_slice(cover.as_raw(), cover.width(), cover.height()))
}

#[cfg(test)]
mod tests {
    use super::clock;

    #[test]
    fn formats_times() {
        assert_eq!(clock(0), "0:00");
        assert_eq!(clock(65_999), "1:05");
        assert_eq!(clock(3_600_000), "60:00");
    }
}
