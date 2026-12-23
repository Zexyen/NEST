//! Image textures (covers, project icons, logo) decoded off the UI thread and cached by key.

use eframe::egui::{self, ColorImage, TextureFilter, TextureHandle, TextureOptions};
use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread;

enum Slot {
    Loading,
    Ready(TextureHandle),
    Failed,
}

pub struct Textures {
    slots: HashMap<String, Slot>,
    tx: Sender<(String, Option<ColorImage>)>,
    rx: Receiver<(String, Option<ColorImage>)>,
}

fn decode(bytes: &[u8]) -> Option<ColorImage> {
    let mut img = image::load_from_memory(bytes).ok()?;
    // A huge user cover would cost a large GPU texture for no visible gain.
    if img.width().max(img.height()) > 2048 {
        img = img.thumbnail(2048, 2048);
    }
    let img = img.to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, img.as_raw()))
}

impl Textures {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        Self { slots: HashMap::new(), tx, rx }
    }

    /// Texture for `key`, loading it in the background with `load` the first time it's asked
    /// for. Returns `None` until it's ready (a repaint is requested when it lands).
    pub fn get(
        &mut self,
        ctx: &egui::Context,
        key: &str,
        load: impl FnOnce() -> Option<Vec<u8>> + Send + 'static,
    ) -> Option<TextureHandle> {
        self.drain(ctx);
        match self.slots.get(key) {
            Some(Slot::Ready(t)) => return Some(t.clone()),
            Some(Slot::Loading) | Some(Slot::Failed) => return None,
            None => {}
        }
        self.slots.insert(key.to_string(), Slot::Loading);
        let tx = self.tx.clone();
        let k = key.to_string();
        let ctx2 = ctx.clone();
        thread::spawn(move || {
            let img = load().and_then(|b| decode(&b));
            let _ = tx.send((k, img));
            ctx2.request_repaint();
        });
        None
    }

    /// Texture for static embedded bytes (decoded synchronously; these are small).
    pub fn get_static(&mut self, ctx: &egui::Context, key: &str, bytes: &'static [u8]) -> Option<TextureHandle> {
        if let Some(Slot::Ready(t)) = self.slots.get(key) {
            return Some(t.clone());
        }
        let img = decode(bytes)?;
        // Mipmaps keep the logo clean when it is drawn far below its native size.
        let t = ctx.load_texture(key, img, TextureOptions::LINEAR.with_mipmap_mode(Some(TextureFilter::Linear)));
        self.slots.insert(key.to_string(), Slot::Ready(t.clone()));
        Some(t)
    }

    /// True while any texture is still decoding.
    pub fn busy(&self) -> bool {
        self.slots.values().any(|s| matches!(s, Slot::Loading))
    }

    fn drain(&mut self, ctx: &egui::Context) {
        while let Ok((k, img)) = self.rx.try_recv() {
            let slot = match img {
                Some(img) => Slot::Ready(ctx.load_texture(&k, img, TextureOptions::LINEAR)),
                None => Slot::Failed,
            };
            self.slots.insert(k, slot);
        }
    }
}
