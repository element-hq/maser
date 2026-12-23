//! Self-update (the macOS bundle): poll the releases repo's manifest, offer what is newer (with a
//! link to its notes, which like the build are in the private repository), and on yes have the
//! browser fetch the build (a release asset of the private repository: the user's GitHub session is
//! what may read it), check its signature and swap it for the bundle we run from.

use super::*;

/// What this build is: the tag it was released as (CI sets MASER_VERSION), or the crate's version.
pub(crate) const VERSION: &str = match option_env!("MASER_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};
/// The public repo the manifest is published to (.github/workflows/release.yml); the builds
/// themselves stay private.
const MANIFEST: &str = "https://raw.githubusercontent.com/ara4n/maser-releases/main/latest.json";
/// The ed25519 key releases are signed with (its private half is the release workflow's UPDATE_KEY
/// secret).
const KEY: &str = "7c5392e61a875f436d8e2e54280731a1ec0599063bc9b0b0575c8bb45d1eff83";
const POLL: Duration = Duration::from_secs(300);
/// Cancel, while the browser's download is awaited.
static CANCEL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A newer release, as the manifest has it, and where taking it has got to.
#[derive(Clone, Deserialize)]
pub(crate) struct Update {
    pub(crate) version: String,
    /// The zipped bundle (for a browser signed in to GitHub), and its ed25519 signature (hex).
    url: String,
    sig: String,
    /// The release on GitHub, with what changed: there for those who may see the (private)
    /// repository.
    pub(crate) notes_url: String,
    /// None: offered. Some(Ok): what is being done. Some(Err): how it failed.
    #[serde(skip)]
    pub(crate) state: Option<Result<String, String>>,
}

/// Dotted versions, compared number by number ("0.10.0" is newer than "0.9.1").
pub(crate) fn newer(a: &str, than: &str) -> bool {
    let parts = |v: &str| {
        v.trim_start_matches('v')
            .split('.')
            .map(|n| n.parse::<u64>().unwrap_or(0))
            .collect::<Vec<_>>()
    };
    parts(a) > parts(than)
}

#[test]
fn newer_compares_numbers() {
    assert!(newer("0.10.0", "0.9.1") && newer("v1.0", "0.99.99") && newer("0.2.1", "0.2"));
    assert!(!newer("0.2.0", "0.2.0") && !newer("0.1.9", "0.2.0"));
}

/// The .app we run from, if we do (…/maser.app/Contents/MacOS/maser).
fn bundle() -> Option<std::path::PathBuf> {
    let app = std::env::current_exe()
        .ok()?
        .canonicalize()
        .ok()?
        .ancestors()
        .nth(3)?
        .to_owned();
    (cfg!(target_os = "macos") && app.extension().is_some_and(|e| e == "app")).then_some(app)
}

/// The manifest of releases (MASER_UPDATE_URL points a test at another).
fn manifest() -> String {
    std::env::var("MASER_UPDATE_URL").unwrap_or_else(|_| MANIFEST.to_owned())
}

/// Whether this build updates itself: released builds (or a test's), run from a bundle. Others
/// only say that there is a newer one, and only when asked.
fn applies() -> bool {
    let known =
        option_env!("MASER_VERSION").is_some() || std::env::var_os("MASER_UPDATE_URL").is_some();
    bundle().is_some() && known
}

/// Settings' "Check for updates": the poll below, now.
static CHECK: tokio::sync::Notify = tokio::sync::Notify::const_new();
pub(crate) fn check() {
    CHECK.notify_one();
}

/// Look for a newer release when asked and, in a build that updates itself, now and every few
/// minutes, offering it there (once: not again after "Later", until asked), and saying what was
/// found for the settings to show.
pub(crate) fn watch(ui: UiSender) {
    // (Not in a browser: the page is the build.)
    if cfg!(target_arch = "wasm32") {
        return;
    }
    let (url, auto) = (manifest(), applies());
    tokio::spawn(async move {
        loop {
            if !auto {
                CHECK.notified().await;
            }
            let got = async {
                matrix_sdk::reqwest::get(&url)
                    .await
                    .ok()?
                    .error_for_status()
                    .ok()?
                    .bytes()
                    .await
                    .ok()
                    .and_then(|b| serde_json::from_slice::<Update>(&b).ok())
            }
            .await;
            ui.send(move |m| match got {
                None => m.update_status = tr("Could not check for updates").into(),
                Some(u) if !newer(&u.version, VERSION) => {
                    m.update_status = tr("This is the latest version").into()
                }
                Some(u) => {
                    m.update_status = tf!("maser {0} is available", 0 = u.version);
                    m.update_notes = Some(u.notes_url.clone());
                    if auto
                        && m.update_skipped.as_deref() != Some(&u.version)
                        && m.update
                            .as_ref()
                            .is_none_or(|x| x.state.is_none() && x.version != u.version)
                    {
                        m.update = Some(u);
                    }
                }
            });
            if auto {
                tokio::select! { _ = tokio::time::sleep(POLL) => {}, _ = CHECK.notified() => {} }
            }
        }
    });
}

/// Have the browser fetch the release, check it is ours and newer, put it where the bundle is, and
/// start it once we have gone.
pub(crate) async fn apply(u: Update, ui: UiSender) -> Result<(), String> {
    use ed25519_dalek::{Signature, VerifyingKey};
    let unhex = |s: &str| {
        (0..s.len() / 2)
            .map(|i| u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok())
            .collect::<Option<Vec<u8>>>()
    };
    let say = |s: &str| {
        let s = s.to_owned();
        ui.send(move |m| {
            if let Some(u) = &mut m.update {
                u.state = Some(Ok(s));
            }
        });
    };
    let app = bundle().ok_or(tr("maser is not running from an app bundle"))?;
    let e = |what: &'static str| move |e: std::io::Error| format!("{what}: {e}");
    let key = unhex(KEY)
        .and_then(|k| VerifyingKey::from_bytes(&k.try_into().ok()?).ok())
        .ok_or("bad key")?;
    let sig = unhex(&u.sig)
        .and_then(|s| Signature::from_slice(&s).ok())
        .ok_or(tr("The release has no valid signature"))?;
    // Where browsers put it. ponytail: this exact name in ~/Downloads only (not "name (1)", not a
    // browser set to save elsewhere); a file picker as the fallback if that bites.
    let name = u
        .url
        .rsplit('/')
        .next()
        .filter(|n| n.starts_with("maser-"))
        .ok_or(tr("The release has no download"))?;
    let file = std::path::PathBuf::from(std::env::var_os("HOME").ok_or(tr("No home folder"))?)
        .join("Downloads")
        .join(name);
    // Signed by the release workflow: anything else (a tampered or half-fetched file) is not it.
    let signed = || std::fs::read(&file).is_ok_and(|zip| key.verify_strict(&zip, &sig).is_ok());
    CANCEL.store(false, std::sync::atomic::Ordering::Relaxed);
    if !signed() {
        open_external(&u.url);
        say(tr(
            "Waiting for your browser to download it (signed in to GitHub, with access to maser)…",
        ));
        while !signed() {
            if CANCEL.load(std::sync::atomic::Ordering::Relaxed) {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
    say(tr("Installing…"));
    // Unpacked beside the bundle (the same volume: the swap is two renames).
    let (dir, old) = (app.with_extension("update"), app.with_extension("old"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(e(tr("Could not unpack beside the app")))?;
    let run = |cmd: &str, args: &[&std::ffi::OsStr]| {
        std::process::Command::new(cmd)
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
    };
    run(
        "/usr/bin/ditto",
        &[
            "-x".as_ref(),
            "-k".as_ref(),
            file.as_os_str(),
            dir.as_os_str(),
        ],
    )
    .ok_or(tr("Could not unpack the download"))?;
    // (The browser's quarantine mark: the signature above is the check that it is ours.)
    let _ = run(
        "/usr/bin/xattr",
        &[
            "-dr".as_ref(),
            "com.apple.quarantine".as_ref(),
            dir.as_os_str(),
        ],
    );
    let new = dir.join("maser.app");
    // (A signed build, but an old one, offered as new: no going back.)
    let version = run(
        "/usr/bin/plutil",
        &[
            "-extract".as_ref(),
            "CFBundleShortVersionString".as_ref(),
            "raw".as_ref(),
            new.join("Contents/Info.plist").as_os_str(),
        ],
    )
    .ok_or(tr("The download is not a maser app"))?;
    if !newer(&version, VERSION) {
        return Err(tf!(
            "The download is maser {version}, which is not newer than this one",
            version
        ));
    }
    let _ = std::fs::remove_dir_all(&old);
    std::fs::rename(&app, &old).map_err(e(tr(
        "Could not replace the app (is it somewhere read-only?)",
    )))?;
    if let Err(err) = std::fs::rename(&new, &app) {
        let _ = std::fs::rename(&old, &app);
        return Err(tf!("Could not replace the app: {err}", err));
    }
    let (_, _, _) = (
        std::fs::remove_dir_all(&dir),
        std::fs::remove_dir_all(&old),
        std::fs::remove_file(&file),
    );
    // The new one starts when this one has gone (they share the stores), with this one's
    // environment.
    let wait = format!(
        "while kill -0 {} 2>/dev/null; do sleep 0.2; done; exec \"$0\"",
        std::process::id()
    );
    std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(wait)
        .arg(app.join("Contents/MacOS/maser"))
        .spawn()
        .map_err(e(tr("Could not restart")))?;
    ui.send(|m| m.quit = true);
    Ok(())
}

impl Maser {
    /// A newer release: where its notes are, and whether to take it now.
    pub(crate) fn update_modal(&mut self, ctx: &egui::Context) {
        if std::mem::take(&mut self.quit) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        let Some(u) = self.update.clone() else { return };
        let (mut go, mut later, mut cancel) = (false, false, false);
        let resp = dialog(egui::Id::unique("update"), ctx).show(ctx, |ui| {
            ui.set_width(MEDIUM);
            ui.label(bold(tf!("maser {0} is available", 0 = u.version)).size(FONT_SIZE_HEADING_SM));
            ui.label(RichText::new(tf!("You have {VERSION}.", VERSION)).color(c(TEXT_SECONDARY)));
            ui.add_space(SPACE_2X);
            if ui
                .link(tr("Release notes on GitHub"))
                .on_hover_text(tr("What changed (for those with access to the repository)"))
                .clicked()
            {
                open_external(&u.notes_url);
            }
            ui.add_space(SPACE_3X);
            match &u.state {
                Some(Ok(doing)) => {
                    ui.horizontal_wrapped(|ui| {
                        ui.spinner();
                        ui.label(doing);
                    });
                    buttons(ui, |ui| {
                        cancel = ui.add(action(tr("Cancel"), Act::Secondary)).clicked()
                    });
                }
                state => {
                    if let Some(Err(why)) = state {
                        ui.label(RichText::new(why).color(c(CRITICAL)));
                    }
                    buttons(ui, |ui| {
                        let label = if state.is_some() {
                            tr("Try again")
                        } else {
                            tr("Update and restart")
                        };
                        if confirmed(ui.add(action(label, Act::Primary))) {
                            go = true;
                        }
                        if ui.add(action(tr("Later"), Act::Secondary)).clicked() {
                            later = true;
                        }
                    });
                }
            }
        });
        let busy = matches!(u.state, Some(Ok(_)));
        if cancel {
            CANCEL.store(true, std::sync::atomic::Ordering::Relaxed);
            if let Some(x) = &mut self.update {
                x.state = None;
            }
        } else if go {
            if let Some(x) = &mut self.update {
                x.state = Some(Ok(tr("Starting…").into()));
            }
            self.send(Cmd::Update(u));
        } else if !busy && (later || resp.should_close()) {
            // Not offered again until the next release (or the next launch).
            self.update_skipped = self.update.take().map(|u| u.version);
        }
    }
}
