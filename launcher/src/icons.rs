//! Mod icons: fetched from Modrinth or read from a mod's own file, made small once, and kept for the next time.
use crate::{
    net::{get, sha1_hex},
    store::{Store, write_atomic},
};
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::{
    collections::HashMap,
    fs,
    io::Cursor,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
};

pub type Pixels = SharedPixelBuffer<Rgba8Pixel>;
const SIDE: u32 = 72;
/// About 20 KB each.
const KEEP: usize = 400;

static SEEN: Mutex<Option<HashMap<String, Pixels>>> = Mutex::new(None);

pub fn cached(key: &str) -> Option<Pixels> {
    SEEN.lock().unwrap().as_ref()?.get(key).cloned()
}
pub fn keep(key: &str, bytes: &[u8]) -> Option<Pixels> {
    let icon = decode(bytes)?;
    let mut seen = SEEN.lock().unwrap();
    let seen = seen.get_or_insert_default();
    if seen.len() >= KEEP {
        seen.clear();
    }
    seen.insert(key.into(), icon.clone());
    Some(icon)
}

/// Anyone can upload an icon, so its size is limited before anything is unpacked.
fn decode(bytes: &[u8]) -> Option<Pixels> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    (limits.max_image_width, limits.max_image_height, limits.max_alloc) = (Some(2048), Some(2048), Some(32 << 20));
    reader.limits(limits);
    let image = reader.decode().ok()?;
    let small = if image.width().max(image.height()) > SIDE { image.thumbnail(SIDE, SIDE) } else { image };
    let small = small.to_rgba8();
    Some(Pixels::clone_from_slice(small.as_raw(), small.width(), small.height()))
}

/// Gets the icons that aren't in memory yet, a few at a time, and reports each one as it arrives.
pub fn load(store: &Store, urls: &[String], arrived: impl Fn(&str, Pixels) + Sync) {
    let missing: Vec<_> = urls.iter().filter(|u| ours(u) && cached(u).is_none()).collect();
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..missing.len().min(8) {
            s.spawn(|| {
                while let Some(url) = missing.get(next.fetch_add(1, Relaxed)) {
                    let file = store.home.join("cache/icons").join(sha1_hex(url.as_bytes()));
                    let ask = || get(url).ok().filter(|b| b.len() < 2 << 20);
                    if crate::curse::is_icon(url) {
                        if let Some(icon) = ask().and_then(|b| keep(url, &b)) {
                            arrived(url, icon);
                        }
                        continue;
                    }
                    let bytes = fs::read(&file).ok().or_else(|| {
                        let new = ask()?;
                        let _ = write_atomic(&file, &new);
                        Some(new)
                    });
                    if let Some(icon) = bytes.and_then(|b| keep(url, &b)) {
                        arrived(url, icon);
                    }
                }
            });
        }
    });
}

fn ours(url: &str) -> bool {
    url.starts_with("https://cdn.modrinth.com/") || crate::curse::is_icon(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut out = vec![];
        image::RgbaImage::from_pixel(w, h, image::Rgba([1, 2, 3, 255]))
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn icons_are_made_small_and_bad_ones_are_ignored() {
        let icon = decode(&png(512, 256)).unwrap();
        assert_eq!((icon.width(), icon.height()), (72, 36));
        assert_eq!(decode(&png(16, 16)).unwrap().width(), 16);
        assert!(decode(b"not a picture").is_none() && decode(&png(3000, 1)).is_none());
        assert!(!ours("https://example.com/a.png") && !ours("http://cdn.modrinth.com/a.png"));
    }
}
