//! Which of iOS's background services a device goes without.
//!
//! A simulator runs some 250 processes, most of which serve no app that is
//! being developed. launchd starts none of those named in a device's
//! override file, which must be there before it boots: `launchd_sim` reads
//! it once, and rewrites it. The file is the host's, kept by the device's
//! ID apart from its files, so it neither comes along with a clone nor goes
//! with a deleted device.
//!
//! What an app could notice is a [`Feature`], which a project can keep by
//! name. [`UNNOTICED`] is off whatever a project keeps.
//!
//! The approach and most labels come from SimSlim
//! (<https://github.com/MobAI-App/simslim>), under the licence in
//! `LICENSE-simslim` beside this file.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Something apps can do that needs services of its own.
pub(super) struct Feature {
    /// As in `devices.keep` in a project's `.chasm.yaml`.
    pub name: &'static str,
    /// What fails without it.
    pub what: &'static str,
    /// Without the `com.apple.` they all start with. One may serve several.
    services: &'static [&'static str],
}

pub(super) const FEATURES: &[Feature] = &[
    Feature {
        name: "push",
        what: "remote push notifications",
        services: &["apsd"],
    },
    Feature {
        name: "storekit",
        what: "StoreKit and in-app purchase",
        services: &[
            "storekitd",
            "itunesstored",
            "appstored",
            "appstorecomponentsd",
            // The payment sheet, and Wallet and Finance, which show it.
            "amsaccountsd",
            "amsengagementd",
            "amsondevicestoraged",
            "passd",
            "financed",
        ],
    },
    Feature {
        name: "universal-links",
        what: "universal links and other associated domains",
        services: &["swcd"],
    },
    Feature {
        name: "healthkit",
        what: "HealthKit",
        services: &[
            "healthd",
            "healthappd",
            "healthcontentd",
            "healtheventsd",
            "healthrecordsd",
            "finhealthd",
            "fitcore",
            "fitcore.session",
            "fitnesscoachingd",
            "fitnessintelligenced",
            "activityawardsd",
            "activitysharingd",
        ],
    },
    Feature {
        name: "widgets",
        what: "widgets, Live Activities and App Intents",
        services: &["chronod", "liveactivitiesd", "linkd", "navd", "replicatord"],
    },
    Feature {
        name: "icloud",
        what: "iCloud, CloudKit and Apple Account sign-in",
        services: &[
            "cloudd",
            "bird",
            "syncdefaultsd",
            "akd",
            "appleaccountd",
            "appleaccounttransparencyd",
            "appleidsetupd",
            "amsaccountsd",
            "cdpd",
            "sosd",
            "ckdiscretionaryd",
            "cloudphotod",
            "cloudsettingssyncagent",
            "protectedcloudstorage.protectedcloudkeysyncing",
            "SecureBackupDaemon",
            "identityservicesd",
            "ids_simd",
            "apsd",
        ],
    },
    Feature {
        name: "wallet",
        what: "Wallet passes and Apple Pay",
        services: &["passd", "financed", "merchantd", "coreidvd"],
    },
    Feature {
        name: "homekit",
        what: "HomeKit",
        services: &["homed", "homeeventsd"],
    },
    Feature {
        name: "siri",
        what: "Siri, Shortcuts, speech and Apple Intelligence",
        services: &[
            "assistant_cdmd",
            "assistant_service",
            "siriactionsd",
            "siriinferenced",
            "siriknowledged",
            "sirittsd",
            "corespeechd",
            "voiced",
            "voicebankingd",
            "speechmodeltrainingd",
            "intelligenceplatformd",
            "intelligencecontextd",
            "intelligenceflowd",
            "intelligencetasksd",
            "generativeexperiencesd",
            "knowledgeconstructiond",
            "modelcatalogd",
            "modelmanagerd",
            "naturallanguaged",
            "textunderstandingd",
            "linkd",
        ],
    },
    Feature {
        name: "spotlight",
        what: "Spotlight, Core Spotlight and Recents in the document picker",
        services: &[
            "searchd",
            "searchtoold",
            "spotlightknowledged",
            "spotlightknowledged.updater",
            "corespotlightservice",
        ],
    },
    Feature {
        name: "screen-time",
        what: "Screen Time and Family Controls",
        services: &[
            "ScreenTimeAgent",
            "ScreenTimeSettingsAgent",
            "UsageTrackingAgent",
            "FamilyControlsAgent",
            "familycircled",
            "familynotification",
            "askpermissiond",
            "asktod",
        ],
    },
    Feature {
        name: "watch",
        what: "WatchConnectivity",
        services: &["wcd"],
    },
    Feature {
        name: "app-clips",
        what: "App Clips",
        services: &["ClipServices.clipserviced"],
    },
];

/// Services no app depends on: Apple's own apps, syncing, and reports to
/// Apple.
const UNNOTICED: &[&str] = &[
    "Maps.geocorrectiond",
    "Maps.mapspushd",
    "Maps.mapssyncd",
    "RemoteManagementAgent",
    "Safari.History",
    "Safari.SafeBrowsing.Service",
    "Safari.passwordbreachd",
    "SafariBookmarksSyncAgent",
    "StatusKitAgent",
    "WebBookmarks.webbookmarksd",
    "accessibility.axassetsd",
    "announced",
    "ap.adprivacyd",
    "ap.promotedcontentd",
    "assetsubscriptiond",
    "avatarsd",
    "businessservicesd",
    "carkitd",
    "communicationtrustd",
    "companiond",
    "contacts.postersyncd",
    "countryd",
    "dataaccess.dataaccessd",
    "diagnosticextensionsd",
    "email.maild",
    "exchangesyncd",
    "facetimemessagestored",
    "feedbackd",
    "findmy.findmylocated",
    "followupd",
    "gamesaved",
    "geoanalyticsd",
    "icloudmailagent",
    "icloudsubscriptionoptimizerd",
    "imautomatichistorydeletionagent",
    "imcore.imtransferagent",
    "ind",
    "itunescloudd",
    "jetpackassetd",
    "managedassetsd",
    "managedconfiguration.passcodenagd",
    "maps.destinationd",
    "mediaanalysisd",
    "mediaanalysisd.service",
    "mediastream.mstreamd",
    "mlhostd",
    "mlruntimed",
    "mobileassetd",
    "musicd",
    "newsd",
    "parsec-fbf",
    "parsecd",
    "peopled",
    "photoanalysisd",
    "photosface",
    "proactiveeventtrackerd",
    "purplebuddy.budd",
    "rapportd",
    "remotemanagementd",
    "rtcreportingd",
    "safarifetcherd",
    "securityuploadd",
    "sociallayerd",
    "stickersd",
    "storagedatad",
    "suggestd",
    "tipsd",
    "triald",
    "tvremoted",
    "videosubscriptionsd",
    "weatherd",
    "webkit.adattributiond",
    "webkit.webpushd",
    "webprivacyd",
];

/// The services a device runs with. Its text is a name to record, show and
/// compare by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Profile {
    /// All of them.
    Stock,
    /// Without those of any feature but these.
    Slim(BTreeSet<String>),
}

impl fmt::Display for Profile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Profile::Stock => f.write_str("stock"),
            Profile::Slim(keep) => {
                f.write_str("slim")?;
                keep.iter().try_for_each(|name| write!(f, "+{name}"))
            }
        }
    }
}

impl Profile {
    /// What `devices`, a project's settings, ask for.
    pub fn of(devices: &chasm_config::worktree::Devices) -> Self {
        if devices.slim {
            Profile::Slim(devices.keep.clone())
        } else {
            Profile::Stock
        }
    }

    /// The one whose name is `text`. What isn't known is taken for stock,
    /// which every app works on.
    pub fn named(text: &str) -> Self {
        let mut names = text.split('+');
        if names.next() == Some("slim") {
            Profile::Slim(names.map(str::to_owned).collect())
        } else {
            Profile::Stock
        }
    }

    /// This one, or stock if `system`, such as `iOS 27.3`, can't do without
    /// services: before iOS 18.5 launchd forgot its overrides.
    pub fn on(self, system: &str) -> Self {
        let version = system.rsplit(' ').next().unwrap_or_default();
        let mut numbers = version.split('.').map(|n| n.parse::<u32>().unwrap_or(0));
        let version = (numbers.next().unwrap_or(0), numbers.next().unwrap_or(0));
        if version < (18, 5) {
            Profile::Stock
        } else {
            self
        }
    }

    /// The features that don't work.
    pub fn off(&self) -> impl Iterator<Item = &'static Feature> {
        FEATURES.iter().filter(move |f| match self {
            Profile::Stock => false,
            Profile::Slim(keep) => !keep.contains(f.name),
        })
    }

    /// Whether each service this module knows of runs, by its label.
    fn services(&self) -> BTreeMap<String, bool> {
        let mut runs = BTreeMap::new();
        let slim = matches!(self, Profile::Slim(_));
        let label = |service: &&str| format!("com.apple.{service}");
        runs.extend(UNNOTICED.iter().map(|s| (label(s), !slim)));
        let all = FEATURES.iter().flat_map(|f| f.services);
        runs.extend(all.map(|s| (label(s), !slim)));
        // One that a kept feature shares with others runs.
        let off: BTreeSet<_> = self.off().map(|f| f.name).collect();
        let kept = FEATURES.iter().filter(|f| !off.contains(f.name));
        runs.extend(kept.flat_map(|f| f.services).map(|s| (label(s), true)));
        runs
    }
}

/// Where the host keeps what launchd needs of the simulator `udid`.
pub(super) fn launchd_dir(udid: &str) -> PathBuf {
    Path::new("/private/var/tmp").join(format!("com.apple.CoreSimulator.SimDevice.{udid}"))
}

/// Has the simulator whose [`launchd_dir`] is `dir` boot with `profile`'s
/// services the next time. `old` is what its override file says, by label.
pub(super) fn write(dir: &Path, old: BTreeMap<String, bool>, profile: &Profile) -> io::Result<()> {
    let services = profile.services();
    let mut disabled = old.clone();
    disabled.extend(services.iter().map(|(label, runs)| (label.clone(), !runs)));
    // One never slimmed needs no file.
    let news = disabled
        .iter()
        .any(|(label, off)| old.get(label).unwrap_or(&false) != off);
    if !news {
        return Ok(());
    }
    let mut text = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n",
    );
    for (label, off) in &disabled {
        let label = label.replace('&', "&amp;").replace('<', "&lt;");
        text += &format!("\t<key>{label}</key>\n\t<{off}/>\n");
    }
    text += "</dict>\n</plist>\n";
    fs::create_dir_all(dir)?;
    // launchd takes a file it can't read for none.
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(text.as_bytes())?;
    file.persist(dir.join(OVERRIDES))
        .map(drop)
        .map_err(|e| e.error)
}

/// The file in a [`launchd_dir`] that names the services launchd is not to
/// start.
pub(super) const OVERRIDES: &str = "disabled.plist";

#[cfg(test)]
mod tests {
    use super::*;

    fn slim(keep: &[&str]) -> Profile {
        Profile::Slim(keep.iter().map(|k| k.to_string()).collect())
    }

    #[test]
    fn features_are_those_a_project_can_keep() {
        let mut names: Vec<_> = FEATURES.iter().map(|f| f.name).collect();
        names.sort();
        assert_eq!(names, chasm_config::worktree::DEVICE_FEATURES);
    }

    #[test]
    fn a_profile_is_told_by_its_name() {
        for (profile, name) in [
            (Profile::Stock, "stock"),
            (slim(&[]), "slim"),
            (slim(&["storekit", "push"]), "slim+push+storekit"),
        ] {
            assert_eq!(profile.to_string(), name);
            assert_eq!(Profile::named(name), profile);
        }
        assert_eq!(Profile::named("newer"), Profile::Stock);
    }

    #[test]
    fn a_kept_feature_has_all_its_services() {
        let services = slim(&["push"]).services();
        // Shared with iCloud, which is off.
        assert!(services["com.apple.apsd"]);
        assert!(!services["com.apple.cloudd"]);
        assert!(!services["com.apple.tipsd"]);
        assert!(slim(&["push"]).off().all(|f| f.name != "push"));
        assert!(Profile::Stock.services().values().all(|runs| *runs));
        assert_eq!(Profile::Stock.off().count(), 0);
    }

    #[test]
    fn systems_that_forget_overrides_stay_stock() {
        for (system, slims) in [
            ("iOS 17.5", false),
            ("iOS 18.4", false),
            ("iOS 18.5", true),
            ("iOS 26.0", true),
            ("iOS 27.3.1", true),
            ("iOS", false),
        ] {
            assert_eq!(slim(&[]).on(system) == slim(&[]), slims, "{system}");
        }
    }

    #[test]
    fn overrides_change_only_known_services() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().join("made");
        let read = || fs::read_to_string(dir.join(OVERRIDES)).unwrap();
        write(&dir, BTreeMap::new(), &Profile::Stock).unwrap();
        assert!(!dir.exists(), "a stock device needs none");
        let old = BTreeMap::from([
            ("com.apple.apsd".to_owned(), true),
            ("com.example.other".to_owned(), true),
        ]);
        write(&dir, old, &slim(&["push"])).unwrap();
        let has =
            |label: &str, off: bool| read().contains(&format!("<key>{label}</key>\n\t<{off}/>"));
        assert!(has("com.apple.apsd", false));
        assert!(has("com.apple.tipsd", true));
        assert!(has("com.example.other", true));
    }
}
