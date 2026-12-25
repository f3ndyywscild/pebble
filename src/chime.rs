//! The quiet sounds of the buttons: short, soft taps. They are computed when they
//! are needed, so there are no sound files.

use crate::jukebox::open_device;
use crate::outputs::Choice;
use rodio::buffer::SamplesBuffer;
use rodio::MixerDeviceSink;
use std::num::NonZero;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

const RATE: u32 = 48_000;
/// An open sound device costs power, and opening one costs time.
const KEEP_OPEN: Duration = Duration::from_secs(20);
/// Louder than this no sound gets, from 0 to 1.
const PEAK: f32 = 0.08;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sound {
    Play,
    Pause,
    Next,
    Back,
    On,
    Off,
    /// Something was added to a list.
    Added,
}

pub enum Order {
    /// A sound may follow soon.
    GetReady,
    /// The sound, and how loud the music is from 0 to 1.
    Play(Sound, f32),
    /// The user chose another output.
    Reopen,
}

/// When each tap comes in seconds, where its tone starts and ends in Hz, and how
/// strong it is.
fn taps(sound: Sound) -> &'static [(f32, f32, f32, f32)] {
    match sound {
        Sound::Play => &[(0.0, 470.0, 560.0, 1.0)],
        Sound::Pause => &[(0.0, 560.0, 450.0, 0.9)],
        Sound::Next => &[(0.0, 540.0, 610.0, 0.85)],
        Sound::Back => &[(0.0, 540.0, 470.0, 0.85)],
        Sound::On => &[(0.0, 600.0, 640.0, 0.6)],
        Sound::Off => &[(0.0, 520.0, 480.0, 0.55)],
        Sound::Added => &[(0.0, 520.0, 520.0, 0.65), (0.085, 780.0, 780.0, 0.6)],
    }
}

/// How long a tap takes to swell, and to fade to about a third, in seconds.
/// Longer ones ring, and higher tones on top would sound like glass or metal.
const SWELL: f32 = 0.004;
const FADE: f32 = 0.017;
/// Until nothing of a tap is left.
const TAP: f32 = 0.11;

/// The samples of a sound, one channel, not louder than `PEAK`.
pub fn samples(sound: Sound) -> Vec<f32> {
    let taps = taps(sound);
    let length = taps.last().map_or(0.0, |t| t.0) + TAP;
    let mut samples = vec![0f32; (length * RATE as f32) as usize];
    for (start, from, to, strength) in taps {
        let mut turn = 0.0;
        for (i, sample) in samples[(start * RATE as f32) as usize..].iter_mut().enumerate() {
            let t = i as f32 / RATE as f32;
            turn += (to + (from - to) * (-t / 0.012).exp()) / RATE as f32;
            let tone = (turn * std::f32::consts::TAU).sin();
            // A little of the octave below gives it a body.
            let body = (turn * std::f32::consts::PI).sin() * 0.35;
            let swell = (t / SWELL).min(1.0);
            let loud = swell * swell * (3.0 - 2.0 * swell) * (-t / FADE).exp();
            let end = ((TAP - t) / 0.02).clamp(0.0, 1.0);
            *sample += (tone + body) * loud * end * strength;
        }
    }
    let peak = samples.iter().fold(0f32, |peak, s| peak.max(s.abs())).max(1e-6);
    let strongest = taps.iter().fold(0f32, |most, t| most.max(t.3));
    samples.iter_mut().for_each(|s| *s *= PEAK * strongest / peak);
    samples
}

/// How loud a sound is beside music of this volume: quieter with it, but not
/// as much, and silent when the user wants silence.
fn beside(volume: f32) -> f32 {
    if volume <= 0.0 {
        0.0
    } else {
        0.35 + 0.65 * volume.min(1.0)
    }
}

/// Plays sounds until the sender is gone. Without a sound device it is silent.
pub fn run(orders: Receiver<Order>, choice: Arc<Choice>) {
    let mut open: Option<(MixerDeviceSink, Arc<AtomicBool>)> = None;
    let mut last = Instant::now();
    loop {
        let order = match open {
            Some(_) => orders.recv_timeout(KEEP_OPEN.saturating_sub(last.elapsed())),
            None => orders.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match order {
            Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) | Ok(Order::Reopen) => open = None,
            Ok(order) => {
                last = Instant::now();
                // Unplugged headphones do not come back by themselves.
                if open.as_ref().is_none_or(|(_, lost)| lost.load(SeqCst)) {
                    open = open_device(&choice);
                }
                if let (Order::Play(sound, volume), Some((device, _))) = (order, &open) {
                    let (one, rate) = (NonZero::<u16>::MIN, NonZero::new(RATE).unwrap());
                    let samples: Vec<f32> = samples(sound).into_iter().map(|s| s * beside(volume)).collect();
                    device.mixer().add(SamplesBuffer::new(one, rate, samples));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Sound; 7] = [Sound::Play, Sound::Pause, Sound::Next, Sound::Back, Sound::On, Sound::Off, Sound::Added];

    #[test]
    fn sounds_are_quiet_short_and_start_and_end_in_silence() {
        for sound in ALL {
            let samples = samples(sound);
            let peak = samples.iter().fold(0f32, |peak, s| peak.max(s.abs()));
            assert!(peak > 0.02 && peak <= PEAK + 1e-4, "{sound:?}: {peak}");
            assert!(samples.len() < RATE as usize, "{sound:?}");
            assert!(samples[0].abs() < 1e-3 && samples[samples.len() - 1].abs() < 1e-3, "{sound:?}");
            let jump = samples.windows(2).fold(0f32, |most, w| most.max((w[1] - w[0]).abs()));
            assert!(jump < PEAK * 0.9, "{sound:?} clicks: {jump}");
        }
    }

    /// Bright tones and long ones made the first sounds of Pebble feel like glass.
    #[test]
    fn nothing_rings() {
        for sound in ALL {
            let samples = samples(sound);
            let last = (taps(sound).last().unwrap().0 * RATE as f32) as usize;
            let loudest = |part: &[f32]| part.iter().fold(0f32, |peak, s| peak.max(s.abs()));
            assert!(loudest(&samples[last + RATE as usize / 14..]) < loudest(&samples) * 0.03, "{sound:?} rings");
            // The change from sample to sample tells how bright a sound is.
            let power = |values: &mut dyn Iterator<Item = f32>| values.map(|v| v * v).sum::<f32>();
            let change = power(&mut samples.windows(2).map(|w| w[1] - w[0]));
            let pitch = (change / power(&mut samples.iter().copied())).sqrt() * RATE as f32 / std::f32::consts::TAU;
            assert!(pitch < 900.0, "{sound:?} is bright: {pitch} Hz");
        }
    }

    #[test]
    fn a_muted_pebble_makes_no_sound() {
        assert_eq!(beside(0.0), 0.0);
        assert!(beside(0.1) < beside(1.0) && beside(1.0) == 1.0);
    }

    /// Writes the sounds to the folder in PEBBLE_SOUNDS, to listen to them:
    /// cargo test writes_sounds -- --ignored
    #[test]
    #[ignore]
    fn writes_sounds() {
        let folder = std::path::PathBuf::from(std::env::var_os("PEBBLE_SOUNDS").unwrap());
        for sound in ALL {
            let data: Vec<u8> = samples(sound).iter().flat_map(|s| ((s * 32767.0) as i16).to_le_bytes()).collect();
            let mut file = b"RIFF".to_vec();
            file.extend((36 + data.len() as u32).to_le_bytes());
            file.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
            file.extend(RATE.to_le_bytes());
            file.extend((RATE * 2).to_le_bytes());
            file.extend(b"\x02\0\x10\0data");
            file.extend((data.len() as u32).to_le_bytes());
            file.extend(data);
            std::fs::write(folder.join(format!("{sound:?}.wav")), file).unwrap();
        }
    }
}
