//! Return addresses as functions and lines, by the system's `atos`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;

/// Addresses looked up by one `atos`, whose arguments they are.
const BATCH: usize = 2000;
/// Where `atos` is told that images lie. Any place will do.
const BASE: u64 = 0x1_0000_0000;

/// Where in the source a call was made.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Spot {
    pub function: String,
    /// `None` for what the compiler made up.
    pub file: Option<PathBuf>,
    pub line: u32,
}

/// Looks offsets up in the image at a path.
pub(crate) type Look = dyn Fn(&str, &[u64]) -> Vec<Spot> + Send + Sync;

/// What was looked up before, by an image's UUID and the offset.
#[derive(Default)]
pub(crate) struct Symbols {
    known: HashMap<(String, u64), Spot>,
}

/// Entries kept. A screen has some hundreds.
const KNOWN: usize = 100_000;

impl Symbols {
    /// Learns all of `offsets` in an image at once.
    pub fn learn(&mut self, look: &Look, path: &str, uuid: &str, offsets: &[u64]) {
        let mut new: Vec<u64> = (offsets.iter().copied())
            .filter(|o| !self.known.contains_key(&(uuid.to_owned(), *o)))
            .collect();
        new.sort_unstable();
        new.dedup();
        if self.known.len() + new.len() > KNOWN {
            self.known.clear();
            new = offsets.to_vec();
        }
        for batch in new.chunks(BATCH) {
            let spots = look(path, batch);
            for (offset, spot) in batch.iter().zip(spots) {
                self.known.insert((uuid.to_owned(), *offset), spot);
            }
        }
    }

    pub fn get(&self, uuid: &str, offset: u64) -> Option<&Spot> {
        self.known.get(&(uuid.to_owned(), offset))
    }
}

pub(crate) fn atos(path: &str, offsets: &[u64]) -> Vec<Spot> {
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x86_64"
    };
    let out = Command::new("/usr/bin/xcrun")
        .args(["atos", "-arch", arch, "-fullPath", "-l"])
        .arg(format!("{BASE:#x}"))
        .args(["-o", path])
        // A return address is after the call, so the byte before it is
        // looked up.
        .args(offsets.iter().map(|o| format!("{:#x}", BASE + o - 1)))
        .output();
    let Ok(out) = out else { return Vec::new() };
    let told = String::from_utf8_lossy(&out.stdout);
    told.lines().map(parse).collect()
}

/// `function (in Image) (/path/File.swift:12)`, where the end may be another
/// or missing.
fn parse(line: &str) -> Spot {
    let (function, rest) = line.split_once(" (in ").unwrap_or((line, ""));
    let place = (rest.rsplit_once(") (")).and_then(|(_, p)| p.strip_suffix(')'));
    let place = place.and_then(|p| p.rsplit_once(':'));
    let place = place.and_then(|(file, line)| Some((file, line.parse().ok()?)));
    let place = place.filter(|(file, line)| file.starts_with('/') && *line > 0);
    Spot {
        function: function.to_owned(),
        file: place.map(|(file, _)| file.into()),
        line: place.map_or(0, |(_, line)| line),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atos_is_understood() {
        let spot =
            parse("ListViewController.makeCaption(_:) (in App.debug.dylib) (/w/A (1)/L.swift:32)");
        assert_eq!(spot.function, "ListViewController.makeCaption(_:)");
        assert_eq!(
            (spot.file, spot.line),
            (Some("/w/A (1)/L.swift".into()), 32)
        );
        for made_up in [
            "UILabel.__allocating_init() (in App) (<compiler-generated>:0)",
            "main (in App) + 28",
            "0x100001234",
        ] {
            assert_eq!((parse(made_up).file, parse(made_up).line), (None, 0));
        }
    }

    #[test]
    fn an_address_is_looked_up_once() {
        let look: Box<Look> = Box::new(|_, offsets| {
            assert_eq!(offsets, [16]);
            vec![Spot::default()]
        });
        let mut symbols = Symbols::default();
        symbols.learn(&*look, "/a", "U", &[16, 16]);
        symbols.learn(&|_, _| panic!("known"), "/a", "U", &[16]);
        assert!(symbols.get("U", 16).is_some());
    }
}
