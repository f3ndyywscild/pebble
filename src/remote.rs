//! Controls Spotify on another device, such as a phone or a TV. Soloist only
//! knows about itself, so this asks Spotify's Web API what goes on there.

use crate::api::{Api, ApiError};
use crate::soloist::{now_ms, Command, State};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Spotify needs a moment until its answers show what a command did.
const SOON: Duration = Duration::from_millis(800);
/// Spotify limits how much Pebble may ask in a day, so not more often than this.
const WHILE_PLAYING: Duration = Duration::from_secs(5);
const WHILE_PAUSED: Duration = Duration::from_secs(20);
/// How long Spotify may still name the old device after a move.
const SETTLE: Duration = Duration::from_secs(8);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
}

pub enum Order {
    /// Follows this device. The state is shown until Spotify tells more.
    Follow(Device, Box<State>),
    Do(Command),
    /// Something changed there: look soon.
    Look,
    Stop,
}

/// Runs until the sender is gone. `on_moved` hears that the music went to yet
/// another device, and says whether to follow it.
pub fn run(
    orders: Receiver<Order>,
    api: Arc<Api>,
    on_state: impl Fn(State),
    on_moved: impl Fn(&Device) -> bool,
    on_problem: impl Fn(ApiError),
) {
    let mut followed: Option<(Device, State)> = None;
    let mut since = Instant::now();
    let mut look_at = since;
    loop {
        let order = match followed {
            Some(_) => orders.recv_timeout(look_at.saturating_duration_since(Instant::now())),
            None => orders.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match (order, &mut followed) {
            (Err(RecvTimeoutError::Disconnected), _) => return,
            (Ok(Order::Follow(device, state)), _) => {
                let state = *state;
                on_state(state.clone());
                followed = Some((device, state));
                since = Instant::now();
                look_at = since + SOON;
            }
            (Ok(Order::Stop), _) => followed = None,
            (Ok(Order::Look), _) => look_at = Instant::now() + SOON,
            (Ok(Order::Do(command)), Some((device, state))) => {
                match api.control(&command, &device.id) {
                    Ok(()) => {
                        expect(state, &command);
                        on_state(state.clone());
                    }
                    // It already plays or is already paused.
                    Err(ApiError::Forbidden(_)) if matches!(command, Command::Play | Command::Pause) => {}
                    Err(e) => on_problem(gone(e, &device.name)),
                }
                look_at = Instant::now() + SOON;
            }
            (Err(RecvTimeoutError::Timeout), Some((device, state))) => {
                match api.player() {
                    Ok(Some((there, _))) if there.id != device.id && since.elapsed() < SETTLE => {}
                    Ok(Some((there, new))) => {
                        if there.id != device.id {
                            if !on_moved(&there) {
                                followed = None;
                                continue;
                            }
                            *device = there;
                        }
                        *state = new;
                        on_state(state.clone());
                    }
                    Ok(None) if since.elapsed() < SETTLE => {}
                    // The device was switched off.
                    Ok(None) => {
                        expect(state, &Command::Pause);
                        on_state(state.clone());
                    }
                    Err(e @ ApiError::SignedOut) => {
                        on_problem(e);
                        followed = None;
                        continue;
                    }
                    // Most likely the connection; the next look may work.
                    Err(_) => {}
                }
                look_at = Instant::now() + pause(state);
            }
            (_, None) => {}
        }
    }
}

/// Looks again right after the end of the song.
fn pause(state: &State) -> Duration {
    if !state.playing {
        return WHILE_PAUSED;
    }
    let left = state.duration_ms.saturating_sub(state.position_now(now_ms()));
    WHILE_PLAYING.min(Duration::from_millis(left) + SOON)
}

/// What the state will be once the command is carried out.
fn expect(state: &mut State, command: &Command) {
    let now = now_ms();
    match *command {
        Command::Play | Command::Pause => {
            state.position_ms = state.position_now(now);
            state.position_at_ms = now;
            state.playing = *command == Command::Play;
            state.speed = if state.playing { 1.0 } else { 0.0 };
        }
        Command::Seek(ms) => {
            state.position_ms = ms;
            state.position_at_ms = now;
        }
        Command::Volume(volume) => state.volume = volume,
        Command::Shuffle(on) => state.shuffle = on,
        Command::Repeat(repeat) => state.repeat = repeat,
        Command::Activate | Command::Next | Command::Previous | Command::Enqueue(_) | Command::ListQueue => {}
    }
}

/// Says which device Spotify does not find.
pub fn gone(error: ApiError, name: &str) -> ApiError {
    match error {
        ApiError::NotFound => {
            ApiError::Other(format!("Spotify does not find \"{name}\" any more. Choose another device."))
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expects_what_a_command_does() {
        let mut state = State { duration_ms: 100_000, position_at_ms: now_ms(), ..State::default() };
        expect(&mut state, &Command::Seek(5000));
        expect(&mut state, &Command::Play);
        assert!(state.playing && state.position_now(now_ms() + 2000) >= 7000);
        assert_eq!(pause(&state), WHILE_PLAYING);
        expect(&mut state, &Command::Seek(97_000));
        assert!(pause(&state) < WHILE_PLAYING);
        expect(&mut state, &Command::Pause);
        assert!(!state.playing && state.position_now(now_ms() + 2000) < 99_500);
        assert_eq!(pause(&state), WHILE_PAUSED);
    }
}
