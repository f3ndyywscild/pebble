//! The speakers and headphones Windows can play on, and which one to use.

use crate::files::careful;
use rodio::cpal::traits::{DeviceTrait, HostTrait};
use rodio::cpal::{default_host, Device};
use std::path::PathBuf;
use std::sync::Mutex;

pub struct Output {
    /// What Windows calls it; Soloist wants the same name.
    pub id: String,
    pub name: String,
}

/// Everything that is connected right now.
pub fn list() -> Vec<Output> {
    devices()
        .into_iter()
        .filter_map(|(id, device)| {
            let name = careful(|| device.description().ok())?.name().to_owned();
            Some(Output { id, name })
        })
        .collect()
}

fn devices() -> Vec<(String, Device)> {
    let found = careful(|| default_host().output_devices().ok()).into_iter().flatten();
    found.filter_map(|device| Some((device.id().ok()?.id().to_owned(), device))).collect()
}

/// The output the user chose. Without one, sound goes where Windows sends it.
pub struct Choice {
    file: PathBuf,
    id: Mutex<Option<String>>,
}

impl Choice {
    pub fn load(file: PathBuf) -> Self {
        let id = std::fs::read_to_string(&file).ok().map(|id| id.trim().to_owned()).filter(|id| !id.is_empty());
        Choice { file, id: Mutex::new(id) }
    }

    pub fn get(&self) -> Option<String> {
        self.id.lock().unwrap().clone()
    }

    pub fn set(&self, id: Option<String>) -> std::io::Result<()> {
        let saved = std::fs::write(&self.file, id.as_deref().unwrap_or_default());
        *self.id.lock().unwrap() = id;
        saved
    }

    /// The chosen output, unless it is not connected.
    pub fn device(&self) -> Option<(String, Device)> {
        let chosen = self.get()?;
        devices().into_iter().find(|(id, _)| *id == chosen)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_the_choice_and_does_without_a_missing_output() {
        let file = std::env::temp_dir().join(format!("pebble-output-{}.txt", std::process::id()));
        let choice = Choice::load(file.clone());
        assert_eq!(choice.get(), None);
        choice.set(Some("unplugged".into())).unwrap();
        let again = Choice::load(file.clone());
        assert_eq!(again.get().as_deref(), Some("unplugged"));
        assert!(again.device().is_none());
        again.set(None).unwrap();
        assert_eq!(Choice::load(file.clone()).get(), None);
        std::fs::remove_file(file).unwrap();
    }
}
