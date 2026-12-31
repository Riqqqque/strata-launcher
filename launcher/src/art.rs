//! The picture on an instance: one of Strata's scenes or the player's own.
use crate::{
    icons::Pixels,
    store::{Instance, PRESETS, Res, Store, write_atomic},
};
use image::{DynamicImage, ImageReader, Limits, codecs::jpeg::JpegEncoder};
use std::{collections::HashMap, fs, path::Path, sync::Mutex, time::SystemTime};

/// Strata's own scenes, numbered as in the window.
pub const SCENES: i32 = 10;

#[derive(Clone, Default)]
pub struct Shown {
    pub scene: i32,
    pub own: Option<Pixels>,
}

/// The scene something has until the player picks another.
pub fn usual(id: &str) -> i32 {
    match PRESETS.iter().position(|p| p.id == id) {
        Some(i) => i as i32,
        None => 4 + (id.bytes().map(u32::from).sum::<u32>() % 6) as i32,
    }
}
pub fn scene(id: &str, inst: &Instance) -> i32 {
    let picked = inst.art.strip_prefix("scene:").and_then(|n| n.parse().ok());
    picked.filter(|n| (0..SCENES).contains(n)).unwrap_or_else(|| usual(id))
}

/// The picture to draw, small for cards or big for the whole window.
pub fn shown(store: &Store, id: &str, inst: &Instance, big: bool) -> Shown {
    type Kept = HashMap<(String, bool), (SystemTime, Pixels)>;
    static KEPT: Mutex<Option<Kept>> = Mutex::new(None);
    let scene = scene(id, inst);
    if inst.art != "own" {
        return Shown { scene, own: None };
    }
    let file = store.dir(id).join(if big { "art.jpg" } else { "art-small.jpg" });
    let Ok(at) = fs::metadata(&file).and_then(|m| m.modified()) else { return Shown { scene, own: None } };
    let key = (id.to_string(), big);
    let mut kept = KEPT.lock().unwrap();
    let kept = kept.get_or_insert_default();
    if let Some((_, p)) = kept.get(&key).filter(|k| k.0 == at) {
        return Shown { scene, own: Some(p.clone()) };
    }
    let own =
        decode(&file).ok().map(|i| i.to_rgba8()).map(|i| Pixels::clone_from_slice(i.as_raw(), i.width(), i.height()));
    if let Some(p) = &own {
        // A big one takes 8 MB, so only the last one stays.
        kept.retain(|k, _| !big || !k.1);
        kept.insert(key, (at, p.clone()));
    }
    Shown { scene, own }
}

fn decode(path: &Path) -> Res<DynamicImage> {
    let bad = |e: &dyn std::fmt::Display| format!("Couldn't open that picture: {e}");
    let mut reader = ImageReader::open(path).map_err(|e| bad(&e))?.with_guessed_format().map_err(|e| bad(&e))?;
    let mut limits = Limits::default();
    (limits.max_image_width, limits.max_image_height, limits.max_alloc) = (Some(16384), Some(16384), Some(512 << 20));
    reader.limits(limits);
    reader.decode().map_err(|e| bad(&e))
}

/// Copies a picture into the instance, no bigger than a window needs.
pub fn set_own(store: &Store, id: &str, from: &Path) -> Res<()> {
    let image = decode(from)?;
    for (name, w, h) in [("art.jpg", 1920, 1920), ("art-small.jpg", 640, 640)] {
        let fits = image.width() <= w && image.height() <= h;
        let part = if fits { image.clone() } else { image.resize(w, h, image::imageops::FilterType::Triangle) };
        let mut out = vec![];
        let write = JpegEncoder::new_with_quality(&mut out, 88).encode_image(&part.to_rgb8());
        write.map_err(|e| format!("Couldn't save that picture: {e}"))?;
        write_atomic(&store.dir(id).join(name), &out)?;
    }
    store.update(id, |i| i.art = "own".into()).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Loader, tests::temp};

    #[test]
    fn own_pictures_are_copied_and_made_smaller() {
        let s = temp("art");
        let id = s.create("A", "1.21.11", Loader::Fabric, &[]).unwrap();
        let from = s.home.join("big.png");
        image::RgbImage::new(3000, 1500).save(&from).unwrap();
        set_own(&s, &id, &from).unwrap();
        let inst = s.get(&id).unwrap();
        let (big, small) = (shown(&s, &id, &inst, true).own.unwrap(), shown(&s, &id, &inst, false).own.unwrap());
        assert_eq!((big.width(), big.height(), small.width()), (1920, 960, 640));
        fs::write(&from, b"no picture").unwrap();
        assert!(set_own(&s, &id, &from).is_err());
        let mut inst = inst;
        inst.art = "scene:99".into();
        assert_eq!(shown(&s, &id, &inst, true).scene, usual(&id));
        inst.art = "scene:2".into();
        assert_eq!(scene(&id, &inst), 2);
        fs::remove_dir_all(&s.home).unwrap();
    }
}
