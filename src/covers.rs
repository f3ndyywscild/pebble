//! Cover pictures: loaded in the background and kept in a small cache.

use crate::files;
use image::{imageops::FilterType, DynamicImage};
use slint::{Image, Rgb8Pixel, SharedPixelBuffer};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(8);
const WORKERS: usize = 3;
const CACHE_LIMIT: usize = 160;
/// Spotify has none larger, and covers in files can be huge.
const LARGEST: u32 = 640;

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

/// Gets a picture and changes it while its original is still at hand.
fn load<T>(agent: &ureq::Agent, url: &str, change: impl FnOnce(DynamicImage) -> T) -> Option<T> {
    let bytes = match files::path_of(url) {
        Some(path) => files::cover(path)?,
        None => agent.get(url).call().ok()?.body_mut().read_to_vec().ok()?,
    };
    files::careful(|| Some(change(image::load_from_memory(&bytes).ok()?)))
}

fn pixels(picture: DynamicImage) -> Pixels {
    let picture = picture.into_rgb8();
    SharedPixelBuffer::clone_from_slice(picture.as_raw(), picture.width(), picture.height())
}

pub fn fetch(agent: &ureq::Agent, cover: &Cover) -> Option<Pixels> {
    load(agent, &cover.url, |picture| pixels(picture.thumbnail(cover.size, cover.size)))
}

/// A cover for the large view, to be fitted to it.
pub fn fetch_large(agent: &ureq::Agent, url: &str) -> Option<DynamicImage> {
    load(agent, url, |picture| {
        let picture = if picture.width().max(picture.height()) > LARGEST {
            picture.resize(LARGEST, LARGEST, FilterType::Triangle)
        } else {
            picture
        };
        picture.into_rgb8().into()
    })
}

/// The picture as large as it fits into a square with sides of this length.
pub fn fit(picture: &DynamicImage, side: u32) -> Pixels {
    pixels(picture.resize(side.max(1), side.max(1), FilterType::Triangle))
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
        queue.waiting = covers.into_iter().filter(|c| !queue.loading.contains(c) && seen.insert(c.clone())).collect();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_covers_fill_the_square_and_keep_their_shape() {
        let picture = DynamicImage::new_rgb8(300, 150);
        for (side, size) in [(600, (600, 300)), (100, (100, 50)), (0, (1, 1))] {
            let pixels = fit(&picture, side);
            assert_eq!((pixels.width(), pixels.height()), size);
        }
    }

    fn cover(n: usize) -> Cover {
        Cover { url: n.to_string(), size: 40 }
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
