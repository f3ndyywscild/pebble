//! The quiet sounds of the buttons: a pebble that touches glass. They are
//! computed when Pebble starts to need them, so there are no sound files.

use crate::jukebox::open_device;
use crate::outputs::Choice;
use crate::pond::TOUCHES;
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
const PEAK: f32 = 0.11;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sound {
    Play,
    Pause,
    /// A pebble that skips over water.
    Skip,
    Back,
    On,
    Off,
    /// Something was added to a list.
    Added,
    Open,
    Close,
}

pub enum Order {
    /// A sound may follow soon.
    GetReady,
    /// The sound, and how loud the music is from 0 to 1.
    Play(Sound, f32),
    /// The user chose another output.
    Reopen,
}

/// When each touch comes in seconds, how high it is in Hz and how strong.
fn touches(sound: Sound) -> &'static [(f32, f32, f32)] {
    match sound {
        Sound::Play => &[(0.0, 1180.0, 1.0)],
        Sound::Pause => &[(0.0, 880.0, 1.0)],
        Sound::Skip => {
            const SKIPS: [(f32, f32, f32); 5] = [
                (TOUCHES[0], 940.0, 0.9),
                (TOUCHES[1], 1080.0, 0.62),
                (TOUCHES[2], 1210.0, 0.42),
                (TOUCHES[3], 1330.0, 0.27),
                (TOUCHES[4], 1420.0, 0.16),
            ];
            &SKIPS
        }
        Sound::Back => &[(0.0, 1080.0, 0.8), (0.09, 860.0, 0.7)],
        Sound::On => &[(0.0, 1480.0, 0.55)],
        Sound::Off => &[(0.0, 1180.0, 0.5)],
        Sound::Added => &[(0.0, 1040.0, 0.7), (0.10, 1560.0, 0.6)],
        Sound::Open => &[(0.0, 620.0, 0.7), (0.07, 930.0, 0.4)],
        Sound::Close => &[(0.0, 930.0, 0.4), (0.07, 620.0, 0.6)],
    }
}

/// The tones a small stone and a glass give off together: how high compared to
/// the main one, how strong, and how long in seconds until they are a third.
const TONES: [(f32, f32, f32); 5] =
    [(1.0, 0.50, 0.075), (2.32, 0.26, 0.040), (4.1, 0.09, 0.018), (0.42, 0.42, 0.028), (6.7, 0.05, 0.007)];

/// The samples of a sound, one channel, not louder than `PEAK`.
pub fn samples(sound: Sound) -> Vec<f32> {
    let touches = touches(sound);
    let length = touches.last().map_or(0.0, |t| t.0) + 0.42;
    let mut samples = vec![0f32; (length * RATE as f32) as usize];
    for (start, pitch, strength) in touches {
        let first = (start * RATE as f32) as usize;
        for (i, sample) in samples[first..].iter_mut().enumerate() {
            let t = i as f32 / RATE as f32;
            // Struck harder, a tone starts a little higher and comes down.
            let bend = 0.03 * (-t / 0.012).exp();
            let tones = TONES.iter().map(|(height, share, fade)| {
                let phase = std::f32::consts::TAU * pitch * height * (t + bend * 0.012);
                phase.sin() * share * (-t / fade).exp()
            });
            // Not from silence to full strength at once, which clicks.
            *sample += tones.sum::<f32>() * strength * (t / 0.0012).min(1.0);
        }
    }
    let end = samples.len();
    let fade = (0.02 * RATE as f32) as usize;
    for (i, sample) in samples[end - fade..].iter_mut().enumerate() {
        *sample *= 1.0 - (i + 1) as f32 / fade as f32;
    }
    let peak = samples.iter().fold(0f32, |peak, s| peak.max(s.abs())).max(1e-6);
    let strongest = touches.iter().fold(0f32, |most, t| most.max(t.2));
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

    const ALL: [Sound; 9] = [
        Sound::Play,
        Sound::Pause,
        Sound::Skip,
        Sound::Back,
        Sound::On,
        Sound::Off,
        Sound::Added,
        Sound::Open,
        Sound::Close,
    ];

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
