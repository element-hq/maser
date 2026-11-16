//! The few small files of our own (the layout, the last room, each account's session): files
//! under `~/.maser` natively, and in a browser entries of localStorage under the same paths.
//! (The SDK's stores are apart: SQLite files beside these, IndexedDB databases there.)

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

    /// The user's choice of a file to send (of files, with `many`); none if they cancel.
    pub(crate) fn pick(many: bool) -> Vec<PathBuf> {
        chosen(rfd::FileDialog::new(), many)
    }

    /// As `pick`, of pictures.
    pub(crate) fn pick_images(many: bool) -> Vec<PathBuf> {
        let images = ["png", "jpg", "jpeg", "gif", "webp"];
        chosen(
            rfd::FileDialog::new().add_filter(crate::i18n::tr("Images"), &images),
            many,
        )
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

    fn storage() -> Option<web_sys::Storage> {
        web_sys::window()?.local_storage().ok()?
    }

    fn key(path: &Path) -> String {
        path.to_string_lossy().into_owned()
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

    pub(crate) fn read(path: &Path) -> Option<Vec<u8>> {
        Some(storage()?.get_item(&key(path)).ok()??.into_bytes())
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
        for rest in under(dir) {
            if !rest.contains('/') && rest != keep {
                if let Some(s) = storage() {
                    let _ = s.remove_item(&key(&dir.join(rest)));
                }
            }
        }
    }

    pub(crate) fn remove_all(dir: &Path) {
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

    // ponytail: no attachments, avatars or downloads in a browser yet. The app hands files
    // about as paths, which a page has none of: it needs the bytes of an <input type=file>
    // carried instead (uploads), and a blob URL clicked (downloads).
    pub(crate) fn pick(_: bool) -> Vec<PathBuf> {
        Vec::new()
    }

    pub(crate) fn pick_images(_: bool) -> Vec<PathBuf> {
        Vec::new()
    }

    pub(crate) fn save_as(_: &str) -> Option<PathBuf> {
        None
    }
}

pub(crate) use imp::*;
