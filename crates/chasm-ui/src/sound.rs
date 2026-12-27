//! Plays the configured notification sounds from the app itself, so they
//! don't depend on a banner being posted or on the notification center's
//! sound setting.
//!
//! A built-in name is the platform's own sound: on macOS
//! `/System/Library/Sounds/<Name>.aiff`, on Linux the desktop's
//! freedesktop sound theme's sound of that name, on Windows the sound
//! scheme's event of that alias. A filename plays from the user's sounds
//! directory, [`user_dir`].

use std::path::{Path, PathBuf};

use chasm_config::{NotificationSound, SoundPlatform};

/// Where the user's own sound files are: `~/Library/Sounds` on macOS,
/// `$XDG_DATA_HOME/sounds` on Linux, `%LOCALAPPDATA%\chasm\sounds` on
/// Windows.
pub fn user_dir() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        std::env::home_dir().map(|home| home.join("Library/Sounds"))
    } else if cfg!(windows) {
        let base = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty())?;
        Some(PathBuf::from(base).join("chasm").join("sounds"))
    } else {
        xdg_data_home().map(|dir| dir.join("sounds"))
    }
}

fn xdg_data_home() -> Option<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| std::env::home_dir().map(|home| home.join(".local/share")))
}

/// This platform's built-in sounds this machine has, each its name and
/// label.
pub fn available() -> Vec<(&'static str, &'static str)> {
    (SoundPlatform::CURRENT.built_in().iter())
        .filter(|(name, _)| cfg!(windows) || resolve_built_in(name).is_some())
        .copied()
        .collect()
}

/// The sound files in the user's sounds directory this platform plays,
/// by filename.
pub fn user_files() -> Vec<String> {
    user_dir().map_or_else(Vec::new, |dir| files_in(&dir, SoundPlatform::CURRENT))
}

fn files_in(dir: &Path, platform: SoundPlatform) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<String> = entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().into_string().ok()?;
            let sound = NotificationSound::parse_for(&name, platform).ok()?;
            (!platform.built_in().iter().any(|(n, _)| *n == sound.name()) && entry.path().is_file())
                .then_some(name)
        })
        .collect();
    files.sort_by_key(|name| name.to_lowercase());
    files
}

/// Copies the sound file at `source` into the user's sounds directory,
/// answering the filename to configure. A different file of the same name
/// already there is kept, the copy numbered instead; the same file is
/// reused.
pub fn import(source: &Path) -> Result<String, String> {
    let dir = user_dir().ok_or("there is no home directory for sounds")?;
    import_into(source, &dir, SoundPlatform::CURRENT)
}

fn import_into(source: &Path, dir: &Path, platform: SoundPlatform) -> Result<String, String> {
    let name = (source.file_name())
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("{} has no usable filename", source.display()))?;
    NotificationSound::parse_for(name, platform)
        .ok()
        .filter(|sound| !sound.is_built_in())
        .ok_or_else(|| {
            let exts: Vec<_> = platform
                .extensions()
                .iter()
                .map(|e| format!(".{e}"))
                .collect();
            format!(
                "{name} isn't a sound this platform plays ({})",
                exts.join(", ")
            )
        })?;
    let contents =
        std::fs::read(source).map_err(|e| format!("can't read {}: {e}", source.display()))?;
    std::fs::create_dir_all(dir).map_err(|e| format!("can't create {}: {e}", dir.display()))?;
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    let mut n = 1;
    loop {
        let candidate = match n {
            1 => name.to_owned(),
            n => format!("{stem} {n}.{ext}"),
        };
        let path = dir.join(&candidate);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                use std::io::Write as _;
                return file.write_all(&contents).map(|()| candidate).map_err(|e| {
                    let _ = std::fs::remove_file(&path);
                    format!("can't write {}: {e}", path.display())
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if std::fs::read(&path).is_ok_and(|there| there == contents) {
                    return Ok(candidate);
                }
            }
            Err(e) => return Err(format!("can't write {}: {e}", path.display())),
        }
        n += 1;
    }
}

/// Where a configured sound's file is, if it exists. A Windows built-in
/// has none: it plays by alias.
pub fn resolve(sound: &NotificationSound) -> Option<PathBuf> {
    if sound.is_built_in() {
        resolve_built_in(sound.name())
    } else {
        let path = user_dir()?.join(sound.name());
        path.is_file().then_some(path)
    }
}

fn resolve_built_in(name: &str) -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        let path = Path::new("/System/Library/Sounds").join(format!("{name}.aiff"));
        path.is_file().then_some(path)
    } else if cfg!(windows) {
        None
    } else {
        theme::lookup(name, &theme::current(), &theme::data_dirs())
    }
}

/// Plays `sound` now, replacing a sound still playing. Logs and stays
/// silent when its file is missing or can't be played.
pub fn play(sound: &NotificationSound) {
    #[cfg(windows)]
    if sound.is_built_in() {
        return win::play(sound.name(), true);
    }
    let Some(path) = resolve(sound) else {
        eprintln!("chasm: notification sound {} unavailable", sound.name());
        return;
    };
    #[cfg(target_os = "macos")]
    mac::play(&path);
    #[cfg(windows)]
    win::play(&path.to_string_lossy(), false);
    #[cfg(all(unix, not(target_os = "macos")))]
    player::play(&path);
}

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::RefCell;
    use std::path::Path;

    use objc2::AnyThread;
    use objc2::rc::Retained;
    use objc2_app_kit::NSSound;
    use objc2_foundation::NSString;

    thread_local! {
        /// The sound playing. NSSound stops when released.
        static PLAYING: RefCell<Option<Retained<NSSound>>> = const { RefCell::new(None) };
    }

    pub(super) fn play(path: &Path) {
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

#[cfg(windows)]
mod win {
    use windows_sys::Win32::Media::Audio::{
        PlaySoundW, SND_ALIAS, SND_ASYNC, SND_FILENAME, SND_NODEFAULT,
    };

    /// Plays an event alias or a .wav file. PlaySound stops the sound it
    /// played before.
    pub(super) fn play(sound: &str, alias: bool) {
        let wide: Vec<u16> = sound.encode_utf16().chain([0]).collect();
        let kind = if alias { SND_ALIAS } else { SND_FILENAME };
        // SAFETY: `wide` is NUL-terminated and outlives the call, which
        // reads the name before returning.
        let played = unsafe {
            PlaySoundW(
                wide.as_ptr(),
                std::ptr::null_mut(),
                kind | SND_ASYNC | SND_NODEFAULT,
            )
        };
        if played == 0 {
            eprintln!("chasm: can't play notification sound {sound}");
        }
    }
}

/// Plays a file with the first of PipeWire's `pw-play`, PulseAudio's
/// `paplay` and libcanberra's `canberra-gtk-play` installed, as a
/// notification's stream.
#[cfg(all(unix, not(target_os = "macos")))]
mod player {
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    /// The player playing, numbered so its reaper knows it.
    static PLAYING: Mutex<Option<(u64, Child)>> = Mutex::new(None);
    static NEXT: AtomicU64 = AtomicU64::new(0);

    const PLAYERS: &[(&str, &[&str])] = &[
        ("pw-play", &["--media-role", "Notification"]),
        ("paplay", &["--property=media.role=event"]),
        ("canberra-gtk-play", &["-f"]),
    ];

    pub(super) fn play(path: &Path) {
        let mut playing = PLAYING.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, mut previous)) = playing.take() {
            let _ = previous.kill();
            let _ = previous.wait();
        }
        let Some(child) = spawn(path) else {
            eprintln!(
                "chasm: can't play notification sound {}: none of pw-play, paplay or \
                 canberra-gtk-play is installed",
                path.display()
            );
            return;
        };
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        *playing = Some((id, child));
        drop(playing);
        // Reaps the player once it ends, unless a newer sound replaced it,
        // which reaps it itself.
        let path = path.to_owned();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(100));
                let mut playing = PLAYING.lock().unwrap_or_else(|e| e.into_inner());
                let Some((current, child)) = playing.as_mut() else {
                    return;
                };
                if *current != id {
                    return;
                }
                match child.try_wait() {
                    Ok(None) => continue,
                    Ok(Some(status)) if !status.success() => {
                        eprintln!("chasm: playing {} failed: {status}", path.display());
                    }
                    Ok(Some(_)) => {}
                    Err(e) => eprintln!("chasm: playing {} failed: {e}", path.display()),
                }
                *playing = None;
                return;
            }
        });
    }

    fn spawn(path: &Path) -> Option<Child> {
        PLAYERS.iter().find_map(|(program, args)| {
            Command::new(program)
                .args(*args)
                .arg(path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .inspect_err(|e| {
                    if e.kind() != std::io::ErrorKind::NotFound {
                        eprintln!("chasm: can't start {program}: {e}");
                    }
                })
                .ok()
        })
    }
}

/// The freedesktop sound theme: which theme the desktop uses, and the
/// file it has for a sound name.
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
mod theme {
    use std::path::{Path, PathBuf};

    const EXTENSIONS: &[&str] = &["oga", "ogg", "wav"];
    const FALLBACK: &str = "freedesktop";

    /// `$XDG_DATA_HOME` and `$XDG_DATA_DIRS`, where `sounds/<theme>` are.
    pub(super) fn data_dirs() -> Vec<PathBuf> {
        let dirs = std::env::var("XDG_DATA_DIRS")
            .ok()
            .filter(|dirs| !dirs.is_empty())
            .unwrap_or_else(|| "/usr/local/share:/usr/share".to_owned());
        (super::xdg_data_home().into_iter())
            .chain(dirs.split(':').map(PathBuf::from))
            .filter(|dir| dir.is_absolute())
            .collect()
    }

    /// The desktop's sound theme: KDE's `[Sounds] Theme`, else GTK's
    /// `gtk-sound-theme-name`, else Plasma's default `ocean` on KDE and
    /// `freedesktop` elsewhere.
    pub(super) fn current() -> String {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
            .or_else(|| std::env::home_dir().map(|home| home.join(".config")));
        let kde = std::env::var("XDG_CURRENT_DESKTOP")
            .is_ok_and(|desktop| desktop.split(':').any(|d| d == "KDE"));
        named(config.as_deref(), kde)
    }

    pub(super) fn named(config: Option<&Path>, kde: bool) -> String {
        let read = |file: &str, section: &str, key: &str| {
            let text = std::fs::read_to_string(config?.join(file)).ok()?;
            ini_value(&text, section, key).filter(|v| !v.is_empty())
        };
        let kde_theme = kde.then(|| read("kdeglobals", "Sounds", "Theme")).flatten();
        kde_theme
            .or_else(|| read("gtk-4.0/settings.ini", "Settings", "gtk-sound-theme-name"))
            .or_else(|| read("gtk-3.0/settings.ini", "Settings", "gtk-sound-theme-name"))
            .unwrap_or_else(|| if kde { "ocean" } else { FALLBACK }.to_owned())
    }

    fn ini_value(text: &str, section: &str, key: &str) -> Option<String> {
        let mut inside = false;
        for line in text.lines().map(str::trim) {
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                inside = name == section;
            } else if inside
                && let Some((k, v)) = line.split_once('=')
                && k.trim() == key
            {
                return Some(v.trim().to_owned());
            }
        }
        None
    }

    /// The file for sound `name` in `theme`, the themes it inherits, then
    /// `freedesktop`, each found in the first of `data_dirs` that has it.
    pub(super) fn lookup(name: &str, theme: &str, data_dirs: &[PathBuf]) -> Option<PathBuf> {
        let mut queue = vec![theme.to_owned()];
        let mut seen = Vec::new();
        while let Some(theme) = queue.pop() {
            if seen.contains(&theme) || theme.contains(['/', '\\']) || theme.starts_with('.') {
                continue;
            }
            let roots: Vec<PathBuf> = (data_dirs.iter())
                .map(|dir| dir.join("sounds").join(&theme))
                .filter(|root| root.is_dir())
                .collect();
            let index = (roots.iter())
                .find_map(|root| std::fs::read_to_string(root.join("index.theme")).ok())
                .unwrap_or_default();
            let list = |key| {
                ini_value(&index, "Sound Theme", key).map_or_else(Vec::new, |v| {
                    (v.split(',').map(str::trim))
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                })
            };
            let mut subdirs = list("Directories");
            if subdirs.is_empty() {
                subdirs.push("stereo".to_owned());
            }
            for root in &roots {
                for subdir in &subdirs {
                    for ext in EXTENSIONS {
                        let path = root.join(subdir).join(format!("{name}.{ext}"));
                        if path.is_file() {
                            return Some(path);
                        }
                    }
                }
            }
            seen.push(theme);
            // The first parent is searched next; freedesktop last.
            let mut parents = list("Inherits");
            parents.reverse();
            if queue.is_empty() && !seen.iter().any(|t| t == FALLBACK) {
                queue.push(FALLBACK.to_owned());
            }
            queue.extend(parents);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn every_built_in_name_resolves() {
        for (name, _) in SoundPlatform::CURRENT.built_in() {
            let sound: NotificationSound = name.parse().unwrap();
            assert!(resolve(&sound).is_some(), "{name}");
        }
        assert_eq!(available().len(), SoundPlatform::CURRENT.built_in().len());
    }

    #[test]
    fn user_files_lists_playable_files_only() {
        let dir = tempfile::tempdir().unwrap();
        for file in ["b.wav", "A.wav", "notes.txt", ".hidden.wav"] {
            std::fs::write(dir.path().join(file), b"").unwrap();
        }
        std::fs::create_dir(dir.path().join("dir.wav")).unwrap();
        let platform = SoundPlatform::Linux;
        assert_eq!(files_in(dir.path(), platform), ["A.wav", "b.wav"]);
        assert!(files_in(&dir.path().join("missing"), platform).is_empty());
    }

    #[test]
    fn import_copies_and_numbers_a_different_file_of_the_same_name() {
        let src = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        let sounds = dest.path().join("sounds");
        let chime = src.path().join("chime.wav");
        std::fs::write(&chime, b"one").unwrap();
        let platform = SoundPlatform::Linux;
        assert_eq!(import_into(&chime, &sounds, platform).unwrap(), "chime.wav");
        // The same file again is the copy already there.
        assert_eq!(import_into(&chime, &sounds, platform).unwrap(), "chime.wav");
        std::fs::write(&chime, b"two").unwrap();
        assert_eq!(
            import_into(&chime, &sounds, platform).unwrap(),
            "chime 2.wav"
        );
        assert_eq!(std::fs::read(sounds.join("chime.wav")).unwrap(), b"one");
        assert_eq!(std::fs::read(sounds.join("chime 2.wav")).unwrap(), b"two");

        let mp3 = src.path().join("song.mp3");
        std::fs::write(&mp3, b"").unwrap();
        let err = import_into(&mp3, &sounds, platform).unwrap_err();
        assert!(err.starts_with("song.mp3 isn't a sound"), "{err}");
        assert!(import_into(&src.path().join("gone.wav"), &sounds, platform).is_err());
    }

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"").unwrap();
    }

    #[test]
    fn theme_lookup_follows_inherits_then_freedesktop() {
        let home = tempfile::tempdir().unwrap();
        let system = tempfile::tempdir().unwrap();
        let dirs = [home.path().to_owned(), system.path().to_owned()];
        let theme = |dir: &Path, name: &str| dir.join("sounds").join(name);
        std::fs::create_dir_all(theme(system.path(), "mine")).unwrap();
        std::fs::write(
            theme(system.path(), "mine").join("index.theme"),
            "[Sound Theme]\nName=Mine\nInherits=parent\nDirectories=stereo,mono\n\n[stereo]\nOutputProfile=stereo\n",
        )
        .unwrap();
        touch(&theme(system.path(), "mine").join("mono/bell.wav"));
        touch(&theme(system.path(), "parent").join("stereo/complete.ogg"));
        touch(&theme(system.path(), "freedesktop").join("stereo/message.oga"));
        touch(&theme(system.path(), "freedesktop").join("stereo/bell.oga"));
        // The user's copy of a theme comes first.
        touch(&theme(home.path(), "freedesktop").join("stereo/message.oga"));

        assert_eq!(
            theme::lookup("bell", "mine", &dirs),
            Some(theme(system.path(), "mine").join("mono/bell.wav"))
        );
        assert_eq!(
            theme::lookup("complete", "mine", &dirs),
            Some(theme(system.path(), "parent").join("stereo/complete.ogg"))
        );
        assert_eq!(
            theme::lookup("message", "mine", &dirs),
            Some(theme(home.path(), "freedesktop").join("stereo/message.oga"))
        );
        assert_eq!(theme::lookup("dialog-error", "mine", &dirs), None);
        assert_eq!(
            theme::lookup("message", "absent", &dirs),
            Some(theme(home.path(), "freedesktop").join("stereo/message.oga"))
        );
    }

    #[test]
    fn theme_name_comes_from_kde_then_gtk() {
        let config = tempfile::tempdir().unwrap();
        assert_eq!(theme::named(Some(config.path()), false), "freedesktop");
        assert_eq!(theme::named(Some(config.path()), true), "ocean");
        assert_eq!(theme::named(None, false), "freedesktop");
        std::fs::create_dir(config.path().join("gtk-3.0")).unwrap();
        std::fs::write(
            config.path().join("gtk-3.0/settings.ini"),
            "[Settings]\ngtk-theme-name=Breeze\ngtk-sound-theme-name = gtkone\n",
        )
        .unwrap();
        assert_eq!(theme::named(Some(config.path()), false), "gtkone");
        std::fs::write(
            config.path().join("kdeglobals"),
            "[General]\nTheme=wrong\n\n[Sounds]\nTheme=kdeone\n",
        )
        .unwrap();
        assert_eq!(theme::named(Some(config.path()), true), "kdeone");
        assert_eq!(theme::named(Some(config.path()), false), "gtkone");
    }
}
