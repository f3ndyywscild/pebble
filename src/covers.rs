//! Cover pictures: loaded in the background and kept in a small cache.

use slint::{Image, Rgb8Pixel, SharedPixelBuffer};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(8);
const WORKERS: usize = 3;
const CACHE_LIMIT: usize = 160;
/// Brightest channel of the window tint; keeps the text on it readable.
const TINT_LEVEL: f32 = 56.0;
pub const NO_TINT: [u8; 3] = [28, 30, 36];

pub type Pixels = SharedPixelBuffer<Rgb8Pixel>;

/// A picture at the size it is drawn, in physical pixels.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Cover {
    pub url: String,
    pub size: u32,
}

pub fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(TIMEOUT)).build().into()
}

pub fn fetch(agent: &ureq::Agent, cover: &Cover) -> Option<Pixels> {
    let bytes = agent.get(&cover.url).call().ok()?.body_mut().read_to_vec().ok()?;
    let picture = image::load_from_memory(&bytes).ok()?.thumbnail(cover.size, cover.size).to_rgb8();
    Some(SharedPixelBuffer::clone_from_slice(picture.as_raw(), picture.width(), picture.height()))
}

#[derive(Default)]
struct Queue {
    waiting: VecDeque<Cover>,
    loading: HashSet<Cover>,
}

#[derive(Clone)]
pub struct Loader {
    shared: Arc<(Mutex<Queue>, Condvar)>,
}

impl Loader {
    /// `on_loaded` runs on a worker thread and gets `None` for failures.
    pub fn new(on_loaded: impl Fn(Cover, Option<Pixels>) + Send + Sync + 'static) -> Self {
        let shared: Arc<(Mutex<Queue>, Condvar)> = Arc::default();
        let on_loaded = Arc::new(on_loaded);
        let agent = agent();
        for _ in 0..WORKERS {
            let (shared, on_loaded, agent) = (shared.clone(), on_loaded.clone(), agent.clone());
            std::thread::spawn(move || loop {
                let cover = {
                    let (queue, changed) = &*shared;
                    let mut queue = changed.wait_while(queue.lock().unwrap(), |q| q.waiting.is_empty()).unwrap();
                    let Some(cover) = queue.waiting.pop_front() else { continue };
                    queue.loading.insert(cover.clone());
                    cover
                };
                let pixels = fetch(&agent, &cover);
                shared.0.lock().unwrap().loading.remove(&cover);
                on_loaded(cover, pixels);
            });
        }
        Loader { shared }
    }

    /// Replaces everything that has not started loading yet, so covers that
    /// were scrolled past are never fetched.
    pub fn want(&self, covers: Vec<Cover>) {
        let (queue, changed) = &*self.shared;
        let mut queue = queue.lock().unwrap();
        let mut seen = HashSet::new();
        queue.waiting = covers
            .into_iter()
            .filter(|c| !queue.loading.contains(c) && seen.insert(c.clone()))
            .collect();
        changed.notify_all();
    }
}

/// Finished covers. A stored `None` is a failure that is not tried again
/// until `forget_failures`.
#[derive(Default)]
pub struct Cache {
    covers: HashMap<Cover, (Option<Image>, u64)>,
    clock: u64,
}

impl Cache {
    pub fn get(&mut self, cover: &Cover) -> Option<Option<Image>> {
        self.clock += 1;
        let (image, used) = self.covers.get_mut(cover)?;
        *used = self.clock;
        Some(image.clone())
    }

    pub fn insert(&mut self, cover: Cover, image: Option<Image>) {
        self.clock += 1;
        self.covers.insert(cover, (image, self.clock));
        if self.covers.len() > CACHE_LIMIT {
            let oldest = self.covers.iter().min_by_key(|(_, (_, used))| *used).map(|(cover, _)| cover.clone());
            if let Some(oldest) = oldest {
                self.covers.remove(&oldest);
            }
        }
    }

    pub fn forget_failures(&mut self) {
        self.covers.retain(|_, (image, _)| image.is_some());
    }

    pub fn clear(&mut self) {
        self.covers = HashMap::new();
    }
}

/// A dark color that matches the cover. Colorful pixels count more than gray ones.
pub fn tint(pixels: &Pixels) -> [u8; 3] {
    let mut sum = [0f32; 3];
    for p in pixels.as_slice() {
        let channels = [p.r as f32, p.g as f32, p.b as f32];
        let high = channels.iter().copied().fold(0.0, f32::max);
        let low = channels.iter().copied().fold(255.0, f32::min);
        let weight = 1.0 + (high - low);
        for (total, channel) in sum.iter_mut().zip(channels) {
            *total += channel * weight;
        }
    }
    let high = sum.iter().copied().fold(0.0, f32::max);
    if high <= 0.0 {
        return NO_TINT;
    }
    sum.map(|total| (total / high * TINT_LEVEL).round() as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(color: [u8; 3]) -> Pixels {
        SharedPixelBuffer::clone_from_slice(&color.repeat(16), 4, 4)
    }

    fn cover(n: usize) -> Cover {
        Cover { url: n.to_string(), size: 40 }
    }

    fn luminance(color: [u8; 3]) -> f32 {
        let [r, g, b] = color.map(|c| {
            let c = c as f32 / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    #[test]
    fn small_text_stays_readable_on_every_tint() {
        // Theme.muted in widgets.slint
        let text = luminance([0xa6, 0xad, 0xbb]);
        for color in [[255, 255, 255], [255, 255, 0], [0, 255, 0], [255, 0, 0], [0, 0, 255], [3, 3, 3], [0, 0, 0]] {
            let contrast = (text + 0.05) / (luminance(tint(&plain(color))) + 0.05);
            assert!(contrast >= 4.5, "{color:?} gives {contrast}");
        }
    }

    #[test]
    fn tint_keeps_the_hue() {
        let [r, g, b] = tint(&plain([200, 40, 40]));
        assert!(r > 2 * g && g == b);
    }

    #[test]
    fn cache_drops_the_least_recently_used_cover() {
        let mut cache = Cache::default();
        for n in 0..CACHE_LIMIT {
            cache.insert(cover(n), Some(Image::default()));
        }
        assert!(cache.get(&cover(0)).is_some());
        cache.insert(cover(CACHE_LIMIT), None);
        assert_eq!(cache.covers.len(), CACHE_LIMIT);
        assert!(cache.get(&cover(0)).is_some());
        assert!(cache.get(&cover(1)).is_none());
        assert!(matches!(cache.get(&cover(CACHE_LIMIT)), Some(None)));
        cache.forget_failures();
        assert!(cache.get(&cover(CACHE_LIMIT)).is_none());
    }
}
