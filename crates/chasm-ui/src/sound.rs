//! Plays the configured notification sounds from the app itself, so they
//! don't depend on a banner being posted or on the notification center's
//! sound setting.
//!
//! A built-in name plays the app bundle's `chasm-<Name>.aiff`, falling back
//! to `/System/Library/Sounds/<Name>.aiff` outside a bundle. A filename
//! plays from the user's `~/Library/Sounds`. Only macOS plays anything:
//! the sounds are macOS ones, so other platforms stay silent.

use std::path::{Path, PathBuf};

use chasm_config::NotificationSound;

/// Where a configured sound's file is, if it exists. `resources` is the app
/// bundle's resource directory and `sounds_dir` the user's
/// `Library/Sounds`.
pub fn resolve(
    sound: &NotificationSound,
    resources: Option<&Path>,
    sounds_dir: Option<&Path>,
) -> Option<PathBuf> {
    let name = sound.name();
    let candidates: Vec<PathBuf> = if NotificationSound::NAMES.contains(&name) {
        let bundled = resources.map(|dir| dir.join(format!("chasm-{name}.aiff")));
        let system = Path::new("/System/Library/Sounds").join(format!("{name}.aiff"));
        bundled.into_iter().chain([system]).collect()
    } else {
        sounds_dir.map(|dir| dir.join(name)).into_iter().collect()
    };
    candidates.into_iter().find(|path| path.is_file())
}

/// Plays `sound` now, replacing a sound still playing. Logs and stays
/// silent when its file is missing or can't be played.
pub fn play(sound: &NotificationSound) {
    #[cfg(target_os = "macos")]
    mac::play(sound);
    #[cfg(not(target_os = "macos"))]
    let _ = sound;
}

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::RefCell;

    use objc2::AnyThread;
    use objc2::rc::Retained;
    use objc2_app_kit::NSSound;
    use objc2_foundation::{NSBundle, NSString};

    use super::*;

    thread_local! {
        /// The sound playing. NSSound stops when released.
        static PLAYING: RefCell<Option<Retained<NSSound>>> = const { RefCell::new(None) };
    }

    pub(super) fn play(sound: &NotificationSound) {
        let resources = NSBundle::mainBundle()
            .resourcePath()
            .map(|path| PathBuf::from(path.to_string()));
        let sounds_dir = std::env::home_dir().map(|home| home.join("Library/Sounds"));
        let Some(path) = resolve(sound, resources.as_deref(), sounds_dir.as_deref()) else {
            eprintln!("chasm: notification sound {} unavailable", sound.name());
            return;
        };
        let file = NSString::from_str(&path.to_string_lossy());
        let player = NSSound::initWithContentsOfFile_byReference(NSSound::alloc(), &file, true);
        let Some(player) = player.filter(|player| player.play()) else {
            eprintln!("chasm: can't play notification sound {}", path.display());
            return;
        };
        PLAYING.with(|playing| {
            if let Some(previous) = playing.replace(Some(player)) {
                previous.stop();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sound(name: &str) -> NotificationSound {
        name.parse().unwrap()
    }

    #[test]
    fn files_resolve_only_from_the_sounds_dir() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("chime.wav"), b"").unwrap();
        assert_eq!(
            resolve(&sound("chime.wav"), None, Some(dir.path())),
            Some(dir.path().join("chime.wav"))
        );
        assert_eq!(resolve(&sound("missing.wav"), None, Some(dir.path())), None);
        assert_eq!(resolve(&sound("chime.wav"), Some(dir.path()), None), None);
    }

    #[test]
    fn built_in_names_prefer_the_bundled_copy() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("chasm-Ping.aiff"), b"").unwrap();
        assert_eq!(
            resolve(&sound("Ping"), Some(dir.path()), None),
            Some(dir.path().join("chasm-Ping.aiff"))
        );
        // A name chasm didn't bundle: the system's own, where it has one.
        let system = Path::new("/System/Library/Sounds/Glass.aiff");
        assert_eq!(
            resolve(&sound("Glass"), Some(dir.path()), None),
            system.is_file().then(|| system.to_owned())
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn every_built_in_name_resolves_in_a_signed_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("Test.app");
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/assemble-bundle");
        let status = std::process::Command::new(script)
            .env("CHASM_SIGNING_IDENTITY", "-")
            .arg("--out")
            .arg(&app)
            .args([
                "--id",
                "fi.zendit.chasm.soundtest",
                "--name",
                "Test",
                "/usr/bin/true",
            ])
            .status()
            .unwrap();
        assert!(status.success());
        let resources = app.join("Contents/Resources");
        for name in NotificationSound::NAMES {
            let path = resolve(&sound(name), Some(&resources), None).unwrap();
            assert_eq!(path, resources.join(format!("chasm-{name}.aiff")));
            assert_eq!(
                std::fs::read_link(&path).unwrap(),
                Path::new("/System/Library/Sounds").join(format!("{name}.aiff"))
            );
        }
    }
}
