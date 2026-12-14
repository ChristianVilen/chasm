//! Plays the configured notification sounds from the app itself, so they
//! don't depend on a banner being posted or on the notification center's
//! sound setting.
//!
//! A built-in name plays `/System/Library/Sounds/<Name>.aiff`; the bundle
//! holds no copies or links, so it is all regular files. A filename plays
//! from the user's `~/Library/Sounds`. Only macOS plays anything: the
//! sounds are macOS ones, so other platforms stay silent.

use std::path::{Path, PathBuf};

use chasm_config::NotificationSound;

/// Where a configured sound's file is, if it exists. `sounds_dir` is the
/// user's `Library/Sounds`.
pub fn resolve(sound: &NotificationSound, sounds_dir: Option<&Path>) -> Option<PathBuf> {
    let name = sound.name();
    let path = if NotificationSound::NAMES.contains(&name) {
        Path::new("/System/Library/Sounds").join(format!("{name}.aiff"))
    } else {
        sounds_dir?.join(name)
    };
    path.is_file().then_some(path)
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
    use objc2_foundation::NSString;

    use super::*;

    thread_local! {
        /// The sound playing. NSSound stops when released.
        static PLAYING: RefCell<Option<Retained<NSSound>>> = const { RefCell::new(None) };
    }

    pub(super) fn play(sound: &NotificationSound) {
        let sounds_dir = std::env::home_dir().map(|home| home.join("Library/Sounds"));
        let Some(path) = resolve(sound, sounds_dir.as_deref()) else {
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
            resolve(&sound("chime.wav"), Some(dir.path())),
            Some(dir.path().join("chime.wav"))
        );
        assert_eq!(resolve(&sound("missing.wav"), Some(dir.path())), None);
        assert_eq!(resolve(&sound("chime.wav"), None), None);
    }

    #[test]
    fn built_in_names_play_the_system_sound() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Glass.aiff"), b"").unwrap();
        let system = Path::new("/System/Library/Sounds/Glass.aiff");
        assert_eq!(
            resolve(&sound("Glass"), Some(dir.path())),
            system.is_file().then(|| system.to_owned())
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn every_built_in_name_resolves() {
        for name in NotificationSound::NAMES {
            assert!(resolve(&sound(name), None).is_some(), "{name}");
        }
    }
}
