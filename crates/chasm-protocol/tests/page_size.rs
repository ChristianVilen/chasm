use chasm_protocol::{BrowserCommand, PageSize, PageTheme};
use serde_json::json;

#[test]
fn page_sizes_are_bounded() {
    for (text, sides) in [
        ("390x844", (390, 844)),
        ("100X4000", (100, 4000)),
        ("2500x1600", (2500, 1600)),
    ] {
        let size: PageSize = text.parse().unwrap();
        assert_eq!((size.width(), size.height()), sides);
    }
    for (text, why) in [
        ("390", "expected WIDTHxHEIGHT"),
        ("390x", "expected WIDTHxHEIGHT"),
        ("-1x500", "expected WIDTHxHEIGHT"),
        ("99x500", "from 100 to 4000"),
        ("500x4001", "from 100 to 4000"),
        ("2501x1600", "at most 4000000"),
    ] {
        let error = text.parse::<PageSize>().unwrap_err();
        assert!(error.contains(why), "{text}: {error}");
    }
    assert!(serde_json::from_value::<PageSize>(json!([1, 1])).is_err());
}

#[test]
fn a_screenshot_says_only_what_it_is_given() {
    let plain = BrowserCommand::Screenshot {
        size: None,
        theme: None,
    };
    assert_eq!(
        serde_json::to_value(&plain).unwrap(),
        json!({ "Screenshot": {} })
    );
    let sized = BrowserCommand::Screenshot {
        size: Some("390x844".parse().unwrap()),
        theme: Some(PageTheme::Dark),
    };
    let wire = serde_json::to_value(&sized).unwrap();
    assert_eq!(
        wire,
        json!({ "Screenshot": { "size": [390, 844], "theme": "Dark" } })
    );
    assert_eq!(
        serde_json::from_value::<BrowserCommand>(wire).unwrap(),
        sized
    );
}
