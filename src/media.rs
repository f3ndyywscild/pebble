//! The current song in the media controls of Windows. They also bring the media
//! keys of keyboards and headphones.

use crate::soloist::State;
use image::{codecs::png::PngEncoder, ExtendedColorType, ImageEncoder};
use slint::{Rgb8Pixel, SharedPixelBuffer};
use windows::core::{factory, w, Result, HSTRING};
use windows::Foundation::TypedEventHandler;
use windows::Media::{
    MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls, SystemMediaTransportControlsButton as Button,
    SystemMediaTransportControlsButtonPressedEventArgs,
};
use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream, RandomAccessStreamReference};
use windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;
use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, WINDOW_EX_STYLE, WINDOW_STYLE};

/// What the user pressed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Key {
    Play,
    Pause,
    Next,
    Previous,
}

pub type Cover = RandomAccessStreamReference;

pub struct Controls {
    system: SystemMediaTransportControls,
    /// Title and artist that are shown.
    song: (String, String),
}

impl Controls {
    /// Has to be called on a thread that handles window messages. `on_key` is
    /// called on another one.
    pub fn new(on_key: impl Fn(Key) + Send + 'static) -> Result<Self> {
        // They belong to a window, and Pebble's own comes and goes. This one is
        // never shown.
        let system: SystemMediaTransportControls = unsafe {
            let (name, none) = (w!("STATIC"), WINDOW_EX_STYLE::default());
            let window =
                CreateWindowExW(none, name, w!("Pebble"), WINDOW_STYLE::default(), 0, 0, 0, 0, None, None, None, None)?;
            factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>()?.GetForWindow(window)?
        };
        system.SetIsPlayEnabled(true)?;
        system.SetIsPauseEnabled(true)?;
        system.SetIsNextEnabled(true)?;
        system.SetIsPreviousEnabled(true)?;
        type Pressed = SystemMediaTransportControlsButtonPressedEventArgs;
        system.ButtonPressed(&TypedEventHandler::<_, Pressed>::new(move |_, pressed| {
            match pressed.ok()?.Button()? {
                Button::Play => on_key(Key::Play),
                Button::Pause => on_key(Key::Pause),
                Button::Next => on_key(Key::Next),
                Button::Previous => on_key(Key::Previous),
                _ => {}
            }
            Ok(())
        }))?;
        Ok(Controls { system, song: Default::default() })
    }

    pub fn show(&mut self, state: &State) -> Result<()> {
        self.system.SetIsEnabled(!state.uri.is_empty())?;
        self.system.SetPlaybackStatus(match (state.playing, state.uri.is_empty()) {
            (_, true) => MediaPlaybackStatus::Closed,
            (true, _) => MediaPlaybackStatus::Playing,
            (false, _) => MediaPlaybackStatus::Paused,
        })?;
        let song = (state.title.clone(), state.artist.clone());
        if self.song == song {
            return Ok(());
        }
        let display = self.system.DisplayUpdater()?;
        display.SetType(MediaPlaybackType::Music)?;
        let music = display.MusicProperties()?;
        music.SetTitle(&HSTRING::from(&song.0))?;
        music.SetArtist(&HSTRING::from(&song.1))?;
        self.song = song;
        display.Update()
    }

    pub fn show_cover(&self, cover: Option<&Cover>) -> Result<()> {
        let display = self.system.DisplayUpdater()?;
        display.SetThumbnail(cover)?;
        display.Update()
    }
}

/// Packs a cover the way Windows wants it.
pub fn pack(cover: &SharedPixelBuffer<Rgb8Pixel>) -> Option<Cover> {
    let mut png = Vec::new();
    let encoder = PngEncoder::new(&mut png);
    encoder.write_image(cover.as_bytes(), cover.width(), cover.height(), ExtendedColorType::Rgb8).ok()?;
    let pack = || {
        let stream = InMemoryRandomAccessStream::new()?;
        let writer = DataWriter::CreateDataWriter(&stream)?;
        writer.WriteBytes(&png)?;
        writer.StoreAsync()?.join()?;
        writer.DetachStream()?;
        RandomAccessStreamReference::CreateFromStream(&stream)
    };
    pack().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_a_cover() {
        let mut cover = SharedPixelBuffer::<Rgb8Pixel>::new(3, 2);
        cover.make_mut_slice()[4] = Rgb8Pixel { r: 200, g: 100, b: 50 };
        let stream = pack(&cover).unwrap().OpenReadAsync().unwrap().join().unwrap();
        let reader = windows::Storage::Streams::DataReader::CreateDataReader(&stream).unwrap();
        let size = stream.Size().unwrap() as u32;
        reader.LoadAsync(size).unwrap().join().unwrap();
        let mut png = vec![0; size as usize];
        reader.ReadBytes(&mut png).unwrap();
        let picture = image::load_from_memory(&png).unwrap().into_rgb8();
        assert_eq!((picture.dimensions(), picture.get_pixel(1, 1).0), ((3, 2), [200, 100, 50]));
        assert!(pack(&SharedPixelBuffer::new(0, 0)).is_none());
    }
}
