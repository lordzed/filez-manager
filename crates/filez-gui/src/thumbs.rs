//! Background raster thumbnail decoding with an egui texture cache.

use eframe::egui::{self, ColorImage, Context, TextureHandle, TextureOptions};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};

pub const BUCKET_SMALL: u32 = 96;
pub const BUCKET_TILE: u32 = 160;
pub const BUCKET_GALLERY: u32 = 256;
pub const BUCKET_LARGE: u32 = 512;

/// Pick a decode size bucket that comfortably covers `width` logical pixels.
pub fn bucket_for(width: f32) -> u32 {
    if width <= 120.0 {
        BUCKET_SMALL
    } else if width <= 220.0 {
        BUCKET_TILE
    } else if width <= 420.0 {
        BUCKET_GALLERY
    } else {
        BUCKET_LARGE
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ThumbKey {
    pub path: PathBuf,
    pub bucket: u32,
}

pub struct ThumbResult {
    pub key: ThumbKey,
    /// RGBA pixels, width, height.
    pub rgba: Option<(Vec<u8>, u32, u32)>,
}

pub enum Thumb {
    Ready { texture: TextureHandle, w: u32, h: u32 },
    Failed,
}

pub struct ThumbCache {
    entries: HashMap<ThumbKey, Thumb>,
    pending: HashSet<ThumbKey>,
    req_tx: Sender<ThumbKey>,
    res_rx: Receiver<ThumbResult>,
}

fn decode_thumb(key: &ThumbKey) -> Option<(Vec<u8>, u32, u32)> {
    // Skip absurdly large source files before touching the decoder.
    let meta = std::fs::metadata(&key.path).ok()?;
    if !meta.is_file() || meta.len() > 256 * 1024 * 1024 {
        return None;
    }
    let mut reader = image::ImageReader::open(&key.path).ok()?.with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(192 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader.decode().ok()?;
    let (w, h) = (decoded.width(), decoded.height());
    if w == 0 || h == 0 {
        return None;
    }
    let bucket = key.bucket.max(16);
    let thumb = if w <= bucket && h <= bucket { decoded } else { decoded.thumbnail(bucket, bucket) };
    let rgba = thumb.to_rgba8();
    let (tw, th) = rgba.dimensions();
    Some((rgba.into_raw(), tw, th))
}

impl ThumbCache {
    pub fn new() -> Self {
        let (req_tx, req_rx) = mpsc::channel::<ThumbKey>();
        let (res_tx, res_rx) = mpsc::channel::<ThumbResult>();
        let _ = std::thread::Builder::new().name("filez-thumbs".into()).spawn(move || {
            while let Ok(key) = req_rx.recv() {
                let rgba = decode_thumb(&key);
                if res_tx.send(ThumbResult { key, rgba }).is_err() {
                    break;
                }
            }
        });
        Self { entries: HashMap::new(), pending: HashSet::new(), req_tx, res_rx }
    }

    /// Collect finished decodes and turn them into GPU textures.
    pub fn poll(&mut self, ctx: &Context) -> bool {
        let mut created = false;
        while let Ok(res) = self.res_rx.try_recv() {
            self.pending.remove(&res.key);
            match res.rgba {
                Some((rgba, w, h)) => {
                    if rgba.len() != (w as usize) * (h as usize) * 4 || w == 0 || h == 0 {
                        self.entries.insert(res.key, Thumb::Failed);
                        continue;
                    }
                    let image = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
                    let name = format!("thumb:{}:{}", res.key.bucket, res.key.path.display());
                    let texture = ctx.load_texture(name, image, TextureOptions::LINEAR);
                    self.entries.insert(res.key, Thumb::Ready { texture, w, h });
                }
                None => {
                    self.entries.insert(res.key, Thumb::Failed);
                }
            }
            created = true;
        }
        // Keep memory bounded: drop everything if the cache grows very large.
        if self.entries.len() > 2400 {
            self.entries.clear();
        }
        created
    }

    pub fn get(&self, path: &Path, bucket: u32) -> Option<&Thumb> {
        self.entries.get(&ThumbKey { path: path.to_path_buf(), bucket })
    }

    /// Texture id and aspect ratio for painting, if the thumbnail is ready.
    pub fn ready(&self, path: &Path, bucket: u32) -> Option<(egui::TextureId, f32)> {
        match self.entries.get(&ThumbKey { path: path.to_path_buf(), bucket }) {
            Some(Thumb::Ready { texture, w, h }) => Some((texture.id(), *w as f32 / (*h).max(1) as f32)),
            _ => None,
        }
    }

    pub fn request(&mut self, path: &Path, bucket: u32) {
        let key = ThumbKey { path: path.to_path_buf(), bucket };
        if self.entries.contains_key(&key) || self.pending.contains(&key) {
            return;
        }
        if self.pending.len() >= 600 {
            return;
        }
        if self.req_tx.send(key.clone()).is_ok() {
            self.pending.insert(key);
        }
    }

    pub fn invalidate_dir(&mut self, dir: &Path) {
        self.entries.retain(|k, _| k.path.parent() != Some(dir));
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.pending.clear();
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }
}

impl Default for ThumbCache {
    fn default() -> Self {
        Self::new()
    }
}
