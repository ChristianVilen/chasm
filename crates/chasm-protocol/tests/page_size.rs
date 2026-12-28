use chasm_protocol::{BrowserCommand, PageTheme};
use serde_json::json;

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
