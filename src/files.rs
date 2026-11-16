//! The few small files of our own (the layout, the last room, each account's session): files
//! under `~/.maser` natively, and in a browser entries of localStorage under the same paths.
//! (The SDK's stores are apart: SQLite files beside these, IndexedDB databases there.)
//! And the files the user sends and saves: chosen in the system's dialog and read by path
//! natively, and in a browser chosen in its own, held in memory, and saved as downloads.

use std::path::{Path, PathBuf};

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use super::*;

    pub(crate) fn read(path: &Path) -> Option<Vec<u8>> {
        std::fs::read(path).ok()
    }

    pub(crate) fn write(path: &Path, bytes: &[u8]) {
        let _ = std::fs::write(path, bytes);
    }

    pub(crate) fn exists(path: &Path) -> bool {
        path.exists()
    }

    /// The directories in `dir`.
    pub(crate) fn subdirs(dir: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .collect()
    }

    /// Remove the files in `dir` (not those of directories in it) but `keep`, and `dir` itself
    /// if that empties it.
    pub(crate) fn clear(dir: &Path, keep: &str) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if e.path().is_file() && e.file_name() != keep {
                let _ = std::fs::remove_file(e.path());
            }
        }
        let _ = std::fs::remove_dir(dir);
    }

    pub(crate) fn remove_all(dir: &Path) {
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The files (pictures, with `images`; several, with `many`) the user chooses when the
    /// control at `site` is `clicked`: none if they cancel. Called every frame the control shows,
    /// as a browser's choice arrives in a later one than the click (there, see below).
    pub(crate) fn pick(clicked: bool, _site: &str, many: bool, images: bool) -> Vec<PathBuf> {
        if !clicked {
            return Vec::new();
        }
        let dialog = rfd::FileDialog::new();
        chosen(
            match images {
                true => dialog.add_filter(
                    crate::i18n::tr("Images"),
                    &["png", "jpg", "jpeg", "gif", "webp"],
                ),
                false => dialog,
            },
            many,
        )
    }

    /// A file dropped on the window.
    pub(crate) fn dropped(f: &egui::DroppedFileHandle) -> Option<PathBuf> {
        Some(f.path().to_path_buf())
    }

    pub(crate) fn len(path: &Path) -> Option<u64> {
        std::fs::metadata(path).ok().map(|m| m.len())
    }

    /// Write a file where the user said (`save_as`).
    pub(crate) fn save(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        std::fs::write(path, bytes)
    }

    fn chosen(dialog: rfd::FileDialog, many: bool) -> Vec<PathBuf> {
        match many {
            true => dialog.pick_files().unwrap_or_default(),
            false => dialog.pick_file().into_iter().collect(),
        }
    }

    /// Where the user would save a file called `name`.
    pub(crate) fn save_as(name: &str) -> Option<PathBuf> {
        rfd::FileDialog::new().set_file_name(name).save_file()
    }
}

#[cfg(target_arch = "wasm32")]
mod imp {
    use super::*;
    use std::{cell::RefCell, collections::HashMap, rc::Rc};

    fn storage() -> Option<web_sys::Storage> {
        web_sys::window()?.local_storage().ok()?
    }

    fn key(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    // The SDK's stores are IndexedDB databases named for their slot, `<dir>` and `<dir>::<store>`:
    // that slot's are deleted, or with `under` every slot's beneath it too (each once its last
    // connection closes, the browser sees to that).
    #[wasm_bindgen::prelude::wasm_bindgen(
        inline_js = "export async function drop_dbs(dir, under) {
        for (const d of await indexedDB.databases())
            if (d.name === dir || d.name.startsWith(dir + '::') || (under && d.name.startsWith(dir + '/')))
                indexedDB.deleteDatabase(d.name)
    }"
    )]
    extern "C" {
        fn drop_dbs(dir: &str, under: bool) -> js_sys::Promise;
    }

    /// Every key under `dir`, as what follows `dir/`.
    fn under(dir: &Path) -> Vec<String> {
        let (Some(s), prefix) = (storage(), key(dir) + "/") else {
            return Vec::new();
        };
        (0..s.length().unwrap_or(0))
            .filter_map(|i| s.key(i).ok()?)
            .filter_map(|k| k.strip_prefix(&prefix).map(str::to_owned))
            .collect()
    }

    // The files the user gave the page (chosen or dropped): a page reads none by path, so their
    // bytes are held here under a made-up one, for the app to pass about as it does a real path.
    // ponytail: held until the page goes; forget each as it is sent if big files add up.
    thread_local! {
        static HELD: RefCell<HashMap<PathBuf, Rc<[u8]>>> = Default::default();
        /// The files chosen since a dialog was opened, and the control (`site`) it was for.
        static PICKED: RefCell<(String, Vec<PathBuf>)> = Default::default();
        static CTX: RefCell<Option<egui::Context>> = Default::default();
    }

    /// The context to repaint when a file arrives.
    pub(crate) fn init(ctx: &egui::Context) {
        CTX.set(Some(ctx.clone()));
    }

    fn hold(site: &str, name: &str, bytes: Vec<u8>) {
        let path = PathBuf::from(format!("/held/{}/{name}", HELD.with_borrow(|h| h.len())));
        HELD.with_borrow_mut(|h| h.insert(path.clone(), bytes.into()));
        PICKED.with_borrow_mut(|p| {
            if p.0 != site {
                *p = (site.to_owned(), Vec::new());
            }
            p.1.push(path)
        });
        CTX.with_borrow(|c| c.iter().for_each(|c| c.request_repaint()));
    }

    pub(crate) fn read(path: &Path) -> Option<Vec<u8>> {
        if let Some(b) = HELD.with_borrow(|h| h.get(path).cloned()) {
            return Some(b.to_vec());
        }
        Some(storage()?.get_item(&key(path)).ok()??.into_bytes())
    }

    pub(crate) fn len(path: &Path) -> Option<u64> {
        HELD.with_borrow(|h| h.get(path).map(|b| b.len() as u64))
    }

    /// (What we keep is JSON and ids: text.)
    pub(crate) fn write(path: &Path, bytes: &[u8]) {
        if let Some(s) = storage() {
            let _ = s.set_item(&key(path), &String::from_utf8_lossy(bytes));
        }
    }

    pub(crate) fn exists(path: &Path) -> bool {
        read(path).is_some()
    }

    pub(crate) fn subdirs(dir: &Path) -> Vec<PathBuf> {
        let mut dirs: Vec<_> = under(dir)
            .iter()
            .filter_map(|rest| Some(dir.join(rest.split_once('/')?.0)))
            .collect();
        dirs.sort();
        dirs.dedup();
        dirs
    }

    // ponytail: an account's IndexedDB databases stay behind when it is signed out (a new login
    // takes a name of its own, see `free_slot`); delete them by name if the space matters.
    pub(crate) fn clear(dir: &Path, keep: &str) {
        let _ = drop_dbs(&key(dir), false);
        for rest in under(dir) {
            if !rest.contains('/') && rest != keep {
                if let Some(s) = storage() {
                    let _ = s.remove_item(&key(&dir.join(rest)));
                }
            }
        }
    }

    pub(crate) fn remove_all(dir: &Path) {
        let _ = drop_dbs(&key(dir), true);
        for rest in under(dir) {
            if let Some(s) = storage() {
                let _ = s.remove_item(&key(&dir.join(rest)));
            }
        }
    }

    /// A blob: URL for the bytes, for an element (a video, a download link) to read them from.
    /// Its taker revokes it when done.
    pub(crate) fn blob_url(bytes: &[u8]) -> Option<String> {
        let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
        let blob = web_sys::Blob::new_with_u8_array_sequence(&parts).ok()?;
        web_sys::Url::create_object_url_with_blob(&blob).ok()
    }

    /// As natively, but the browser's dialog answers later: the click opens it and gets nothing,
    /// and the files chosen are what a later call for the same `site` gets.
    pub(crate) fn pick(clicked: bool, site: &str, many: bool, images: bool) -> Vec<PathBuf> {
        use wasm_bindgen::{JsCast, closure::Closure};
        if !clicked {
            return PICKED.with_borrow_mut(|p| match p.0 == site {
                true => std::mem::take(&mut p.1),
                false => Vec::new(),
            });
        }
        let Some(input) = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.create_element("input").ok())
            .and_then(|e| e.dyn_into::<web_sys::HtmlInputElement>().ok())
        else {
            return Vec::new();
        };
        input.set_type("file");
        input.set_multiple(many);
        if images {
            input.set_accept("image/*");
        }
        let (chosen, site) = (input.clone(), site.to_owned());
        // ponytail: one small closure is leaked per dialog opened.
        let change = Closure::<dyn FnMut()>::new(move || {
            let Some(list) = chosen.files() else { return };
            for f in (0..list.length()).filter_map(|i| list.get(i)) {
                let site = site.clone();
                wasm_bindgen_futures::spawn_local(async move {
                    if let Ok(buf) = wasm_bindgen_futures::JsFuture::from(f.array_buffer()).await {
                        hold(&site, &f.name(), js_sys::Uint8Array::new(&buf).to_vec());
                    }
                });
            }
        });
        input.set_onchange(Some(change.as_ref().unchecked_ref()));
        change.forget();
        input.click();
        Vec::new()
    }

    /// A file dropped on the page: read, then handed over as one chosen to send ("attach").
    // ponytail: where it was dropped is not kept (a room in the list, the thread panel): it is
    // for the open room.
    pub(crate) fn dropped(f: &egui::DroppedFileHandle) -> Option<PathBuf> {
        let f = f.clone();
        wasm_bindgen_futures::spawn_local(async move {
            if let Ok(bytes) = f.bytes_async().await {
                hold("attach", &f.path().to_string_lossy(), bytes);
            }
        });
        None
    }

    /// (The browser decides where downloads go: `save` only needs the name.)
    pub(crate) fn save_as(name: &str) -> Option<PathBuf> {
        Some(PathBuf::from(name))
    }

    /// Hand the bytes to the browser as a download called by the path's file name.
    // ponytail: the blob: URL is not revoked (the download reads it after this returns); the
    // bytes stay with the page until it goes.
    pub(crate) fn save(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
        use wasm_bindgen::JsCast;
        let a = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.create_element("a").ok())
            .and_then(|e| e.dyn_into::<web_sys::HtmlAnchorElement>().ok());
        let (Some(a), Some(url)) = (a, blob_url(bytes)) else {
            return Err(std::io::ErrorKind::Unsupported.into());
        };
        a.set_href(&url);
        a.set_download(&path.file_name().unwrap_or_default().to_string_lossy());
        a.click();
        Ok(())
    }
}

pub(crate) use imp::*;
