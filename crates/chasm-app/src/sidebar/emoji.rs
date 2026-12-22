//! The emoji offered as a project's icon, by the names they are found by.

use std::collections::HashSet;
use std::sync::LazyLock;

use gpui::SharedString;

/// The newest emoji offered. Systems' fonts take years to draw new ones,
/// and show an empty box until then.
const NEWEST: emojis::EmojiVersion = emojis::EmojiVersion::new(16, 0);

/// An emoji to choose.
pub struct Choice {
    pub emoji: &'static str,
    /// The emoji and its name.
    pub label: SharedString,
    /// The lowercase words it is found by.
    pub words: SharedString,
    /// Whether it is one of [`COMMON`].
    pub common: bool,
}

impl Choice {
    fn new(emoji: &'static str, name: &str, common: bool) -> Self {
        let known = emojis::get(emoji);
        let names = (known.into_iter()).flat_map(|e| [e.name()].into_iter().chain(e.shortcodes()));
        let mut words: Vec<String> = Vec::new();
        for name in [name].into_iter().chain(names) {
            for word in name.split(|c: char| !c.is_alphanumeric()) {
                let word = word.to_lowercase();
                if !word.is_empty() && !words.contains(&word) {
                    words.push(word);
                }
            }
        }
        Self {
            emoji,
            label: format!("{emoji}  {name}").into(),
            words: words.join(" ").into(),
            common,
        }
    }
}

/// Every emoji to choose from, the common ones first. One that comes in
/// skin tones is there once, without one.
pub static CHOICES: LazyLock<Vec<Choice>> = LazyLock::new(|| {
    let common: HashSet<&str> = COMMON.iter().map(|(emoji, _)| *emoji).collect();
    let rest = emojis::iter()
        .filter(|e| e.emoji_version() <= NEWEST && !common.contains(e.as_str()))
        .map(|e| Choice::new(e.as_str(), e.name(), false));
    (COMMON.iter())
        .map(|(emoji, name)| Choice::new(emoji, name, true))
        .chain(rest)
        .collect()
});

/// The emoji listed before anything is searched for, with names that say
/// what a project might want them for.
const COMMON: &[(&str, &str)] = &[
    ("🏠", "house home"),
    ("🏡", "garden house"),
    ("🏢", "office"),
    ("🏭", "factory"),
    ("🏗️", "construction"),
    ("🏦", "bank"),
    ("🏪", "shop"),
    ("🏥", "hospital"),
    ("🏫", "school"),
    ("🏰", "castle"),
    ("⛺", "tent"),
    ("🌆", "city"),
    ("🚀", "rocket launch"),
    ("🛸", "ufo"),
    ("🛰️", "satellite"),
    ("✈️", "plane travel"),
    ("🚗", "car"),
    ("🚲", "bicycle"),
    ("🚂", "train"),
    ("🚢", "ship"),
    ("⚓", "anchor"),
    ("⛵", "sailing boat"),
    ("💻", "laptop computer"),
    ("🖥️", "desktop computer"),
    ("⌨️", "keyboard"),
    ("🖨️", "printer"),
    ("📱", "phone mobile"),
    ("🎮", "game controller"),
    ("🕹️", "joystick"),
    ("💾", "floppy disk save"),
    ("💿", "disc"),
    ("📷", "camera photo"),
    ("🎥", "film video"),
    ("📺", "television"),
    ("📡", "antenna"),
    ("🔋", "battery"),
    ("🔌", "plug"),
    ("💡", "light bulb idea"),
    ("🔦", "torch"),
    ("🧰", "toolbox"),
    ("🔧", "wrench tool"),
    ("🔨", "hammer"),
    ("🛠️", "tools"),
    ("⚙️", "gear settings"),
    ("🔩", "bolt"),
    ("🧲", "magnet"),
    ("🧪", "test tube experiment"),
    ("🔬", "microscope science"),
    ("🔭", "telescope"),
    ("🧬", "dna"),
    ("⚗️", "alembic chemistry"),
    ("🤖", "robot agent bot"),
    ("👾", "alien monster"),
    ("👻", "ghost"),
    ("💀", "skull"),
    ("🧠", "brain ai"),
    ("👀", "eyes watch"),
    ("📦", "package box"),
    ("🗃️", "card file box archive"),
    ("🗄️", "cabinet"),
    ("📁", "folder"),
    ("📂", "open folder"),
    ("📄", "page document"),
    ("📝", "memo notes"),
    ("📚", "books docs"),
    ("📖", "open book"),
    ("📓", "notebook"),
    ("📰", "newspaper news"),
    ("📊", "bar chart"),
    ("📈", "rising chart"),
    ("📅", "calendar"),
    ("📌", "pin"),
    ("📎", "paperclip"),
    ("✂️", "scissors"),
    ("🖊️", "pen"),
    ("✏️", "pencil"),
    ("🖌️", "brush"),
    ("🎨", "palette design art"),
    ("🧩", "puzzle plugin"),
    ("🎲", "dice"),
    ("♟️", "chess"),
    ("🎯", "target goal"),
    ("🏆", "trophy"),
    ("🥇", "medal"),
    ("⚽", "football"),
    ("🏀", "basketball"),
    ("🏔️", "mountain"),
    ("🌋", "volcano"),
    ("🏝️", "island"),
    ("🌊", "wave"),
    ("🔥", "fire"),
    ("⚡", "lightning fast"),
    ("❄️", "snowflake"),
    ("☀️", "sun"),
    ("🌙", "moon"),
    ("⭐", "star"),
    ("✨", "sparkles"),
    ("☁️", "cloud"),
    ("🌈", "rainbow"),
    ("☂️", "umbrella"),
    ("🌍", "earth world"),
    ("🪐", "planet"),
    ("🌱", "seedling"),
    ("🌳", "tree"),
    ("🌵", "cactus"),
    ("🍀", "clover"),
    ("🌸", "blossom"),
    ("🌻", "sunflower"),
    ("🍄", "mushroom"),
    ("🐶", "dog"),
    ("🐱", "cat"),
    ("🦊", "fox"),
    ("🐻", "bear"),
    ("🐼", "panda"),
    ("🦁", "lion"),
    ("🐸", "frog"),
    ("🐵", "monkey"),
    ("🐧", "penguin linux"),
    ("🦉", "owl"),
    ("🦆", "duck"),
    ("🦅", "eagle"),
    ("🐝", "bee"),
    ("🐛", "bug"),
    ("🦋", "butterfly"),
    ("🐌", "snail"),
    ("🐢", "turtle"),
    ("🐍", "snake python"),
    ("🦀", "crab rust"),
    ("🐙", "octopus"),
    ("🐳", "whale docker"),
    ("🐬", "dolphin"),
    ("🐟", "fish"),
    ("🦖", "dinosaur"),
    ("🐉", "dragon"),
    ("🦄", "unicorn"),
    ("🐘", "elephant postgres"),
    ("🐎", "horse"),
    ("🍎", "apple"),
    ("🍌", "banana"),
    ("🍋", "lemon"),
    ("🍒", "cherries"),
    ("🍓", "strawberry"),
    ("🥑", "avocado"),
    ("🌶️", "chili"),
    ("🍕", "pizza"),
    ("🍔", "burger"),
    ("🍣", "sushi"),
    ("🍪", "cookie"),
    ("🎂", "cake"),
    ("🍩", "doughnut"),
    ("☕", "coffee java"),
    ("🍵", "tea"),
    ("🍺", "beer"),
    ("🍷", "wine"),
    ("🧊", "ice"),
    ("❤️", "red heart"),
    ("💜", "purple heart"),
    ("💚", "green heart"),
    ("💙", "blue heart"),
    ("💎", "gem ruby"),
    ("👑", "crown"),
    ("🎁", "gift"),
    ("🎈", "balloon"),
    ("🎉", "party"),
    ("🎵", "music note"),
    ("🎧", "headphones audio"),
    ("🎸", "guitar"),
    ("🎹", "piano"),
    ("🥁", "drum"),
    ("🎤", "microphone voice"),
    ("🔔", "bell"),
    ("📣", "megaphone marketing"),
    ("💬", "speech chat message"),
    ("✉️", "envelope mail"),
    ("📬", "mailbox"),
    ("🔑", "key"),
    ("🔒", "lock security"),
    ("🛡️", "shield"),
    ("🔍", "magnifier search"),
    ("🔗", "link"),
    ("🧭", "compass"),
    ("🗺️", "map"),
    ("⏰", "alarm clock"),
    ("⏳", "hourglass"),
    ("💰", "money bag"),
    ("💳", "credit card payment"),
    ("🛒", "shopping cart"),
    ("🧾", "receipt invoice"),
    ("⚖️", "scales legal"),
    ("🏷️", "tag label"),
    ("🚧", "roadwork"),
    ("🚦", "traffic light"),
    ("✅", "check done"),
    ("❌", "cross"),
    ("❓", "question"),
    ("♻️", "recycle"),
    ("☢️", "radioactive"),
    ("🏁", "finish flag"),
    ("🚩", "red flag"),
    ("🧙", "wizard"),
    ("🥷", "ninja"),
    ("🧑‍🚀", "astronaut"),
    ("👷", "builder"),
    ("🧑‍🍳", "cook recipe"),
    ("👶", "baby"),
    ("🏃", "runner"),
    ("🧘", "yoga"),
    ("💪", "muscle fitness"),
    ("👋", "wave hello"),
    ("👍", "thumbs up"),
    ("🙏", "thanks"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_emoji_is_there_once_and_without_skin_tones() {
        let bare = |emoji: &str| emoji.replace('\u{fe0f}', "");
        let mut seen = HashSet::new();
        for choice in CHOICES.iter() {
            assert!(seen.insert(bare(choice.emoji)), "{} twice", choice.label);
            assert!(
                !choice
                    .emoji
                    .contains(|c| ('\u{1f3fb}'..='\u{1f3ff}').contains(&c)),
                "{}",
                choice.label
            );
        }
        for emoji in ["🇫🇮", "🧑‍💻", "👋", "🏴‍☠️", "🫠", "#️⃣"] {
            assert!(seen.contains(&bare(emoji)), "{emoji}");
        }
        assert!(CHOICES.len() > 1800, "{}", CHOICES.len());
    }

    #[test]
    fn a_common_emoji_is_found_by_its_unicode_name_too() {
        for (emoji, _) in COMMON {
            assert!(
                emojis::get(emoji).is_some_and(|e| e.as_str() == *emoji),
                "{emoji}"
            );
        }
        let car = CHOICES.iter().find(|c| c.emoji == "🚗").unwrap();
        assert!(car.common);
        assert_eq!(car.words, "car automobile red");
    }
}
