//! How a device is set up: what stays as an agent or the user left it, over
//! the agent's end and the device's.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// The sizes of text, smallest first, by the names `simctl` has for them.
pub const DEVICE_TEXT_SIZES: [&str; 12] = [
    "extra-small",
    "small",
    "medium",
    DEVICE_TEXT_SIZE,
    "extra-large",
    "extra-extra-large",
    "extra-extra-extra-large",
    "accessibility-medium",
    "accessibility-large",
    "accessibility-extra-large",
    "accessibility-extra-extra-large",
    "accessibility-extra-extra-extra-large",
];

/// The size a new device has.
pub const DEVICE_TEXT_SIZE: &str = "large";

/// What an app needs a permission for that can be given or taken without
/// the app: the name `simctl` has for it, and what it is.
pub const DEVICE_SERVICES: [(&str, &str); 13] = [
    ("camera", "the camera, which a simulator has none of"),
    ("microphone", "the microphone"),
    ("photos", "all photos"),
    ("photos-add", "adding photos only"),
    ("contacts", "contacts"),
    ("calendar", "calendars"),
    ("reminders", "reminders"),
    ("location", "the location while the app is used"),
    ("location-always", "the location at any time"),
    ("media-library", "Apple Music and the media library"),
    ("motion", "motion and fitness"),
    ("siri", "Siri"),
    ("all", "all of these"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceAppearance {
    Light,
    Dark,
}

impl DeviceAppearance {
    /// The name `simctl` has for it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

/// A place on the earth, in millionths of a degree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceLocation {
    pub latitude: i32,
    pub longitude: i32,
}

impl FromStr for DeviceLocation {
    type Err = String;

    /// From latitude and longitude in degrees, such as `60.17,24.94`.
    fn from_str(text: &str) -> Result<Self, String> {
        let degrees = |text: &str, most: f64| {
            let text = text.trim();
            let plain = |b: u8| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+');
            let value: f64 = text.parse().ok().filter(|_| text.bytes().all(plain))?;
            (value.abs() <= most).then(|| (value * 1e6).round() as i32)
        };
        let place = text.split_once(',').and_then(|(latitude, longitude)| {
            Some(Self {
                latitude: degrees(latitude, 90.0)?,
                longitude: degrees(longitude, 180.0)?,
            })
        });
        place.ok_or_else(|| {
            "a place is its latitude and longitude in degrees, such as 60.17,24.94".to_owned()
        })
    }
}

impl fmt::Display for DeviceLocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let degrees = |millionths: i32| f64::from(millionths) / 1e6;
        write!(f, "{},{}", degrees(self.latitude), degrees(self.longitude))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceMedia {
    Photo,
    Video,
}

impl DeviceMedia {
    /// What a device's library takes the file at `path` for, by its name.
    /// `None` for what isn't one it can show.
    pub fn of(path: &str) -> Option<Self> {
        let name = path.rsplit('/').next()?;
        let (_, extension) = name.rsplit_once('.')?;
        match extension.to_ascii_lowercase().as_str() {
            "png" | "jpg" | "jpeg" | "heic" | "heif" | "gif" | "webp" | "tif" | "tiff" | "bmp"
            | "dng" => Some(Self::Photo),
            "mov" | "mp4" | "m4v" => Some(Self::Video),
            _ => None,
        }
    }
}

/// How a device is set up. What isn't known is `None`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub appearance: Option<DeviceAppearance>,
    /// One of [`DEVICE_TEXT_SIZES`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_size: Option<String>,
    /// Where it says it is, if that was set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<DeviceLocation>,
}

impl DeviceSettings {
    pub fn is_unknown(&self) -> bool {
        *self == Self::default()
    }

    /// What isn't as on a new device, such as `dark, text small`. Empty if
    /// all is.
    pub fn unusual(&self) -> String {
        let dark = self.appearance.filter(|a| *a == DeviceAppearance::Dark);
        let size = (self.text_size.as_ref()).filter(|size| *size != DEVICE_TEXT_SIZE);
        let parts = [
            dark.map(|dark| dark.name().to_owned()),
            size.map(|size| format!("text {size}")),
            self.location.map(|place| format!("location {place}")),
        ];
        parts.into_iter().flatten().collect::<Vec<_>>().join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_is_two_numbers_on_the_earth() {
        for (text, told) in [
            ("60.17,24.94", "60.17,24.94"),
            ("-33.8688, 151.2093", "-33.8688,151.2093"),
            ("0,-0.0", "0,0"),
            ("90,-180", "90,-180"),
        ] {
            let place: DeviceLocation = text.parse().unwrap();
            assert_eq!(place.to_string(), told);
        }
        for text in [
            "", "60.17", "91,0", "0,180.1", "a,b", "nan,0", "1e1,2", "60,17,5", "inf,0", ",",
        ] {
            assert!(text.parse::<DeviceLocation>().is_err(), "{text}");
        }
    }

    #[test]
    fn only_what_is_unusual_is_told() {
        let mut set = DeviceSettings {
            appearance: Some(DeviceAppearance::Light),
            text_size: Some(DEVICE_TEXT_SIZE.into()),
            location: None,
        };
        assert_eq!(set.unusual(), "");
        assert_eq!(DeviceSettings::default().unusual(), "");
        set.appearance = Some(DeviceAppearance::Dark);
        set.text_size = Some("accessibility-large".into());
        set.location = "60.17,24.94".parse().ok();
        assert_eq!(
            set.unusual(),
            "dark, text accessibility-large, location 60.17,24.94"
        );
    }
}
