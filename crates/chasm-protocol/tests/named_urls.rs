use chasm_protocol::{BrowserAuth, BrowserUrl, Port};
use serde_json::json;

const ORIGIN: &str = "http://web.fix-1.my-app.localhost:1024";

#[test]
fn jobs_keep_raw_ports_and_only_offer_matching_web_origins() {
    let legacy = json!({"port": 3000, "web": true});
    let mut port: Port = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(port.named_origin(), None);
    assert_eq!(serde_json::to_value(&port).unwrap(), legacy);

    port.named_url = Some(ORIGIN.into());
    let mut decoded: Port = serde_json::from_value(serde_json::to_value(&port).unwrap()).unwrap();
    assert_eq!(decoded, port);
    assert_eq!(decoded.named_origin(), Some(ORIGIN));
    for web in [None, Some(false)] {
        decoded.web = web;
        assert_eq!(decoded.named_origin(), None);
    }
    port.port = 0;
    assert_eq!(port.named_origin(), None);
    for value in [json!(null), json!("http://example.org/?token=private")] {
        let port: Port = serde_json::from_value(json!({
            "port": 3000, "web": true, "named_url": value
        }))
        .unwrap();
        assert_eq!(port.port, 3000);
        assert_eq!(port.named_origin(), None);
        assert!(!format!("{port:?}").contains("private"));
    }
}

#[test]
fn only_canonical_named_origins_match() {
    let parse = BrowserUrl::is_named_origin;
    let longest = "a".repeat(63);
    assert!(parse(ORIGIN));
    assert!(parse(&ORIGIN.replace("web.", "")));
    assert!(parse(
        &ORIGIN
            .replace("web", "p5173")
            .replace("1024", "65535")
            .replace("my-app", &longest)
    ));
    for (part, invalid) in [
        ("http", "https"),
        ("web", "@web"),
        ("web", "user@web"),
        ("web.fix-1.", ""),
        ("fix-1", ""),
        ("fix-1", "-fix"),
        ("fix-1", "fix-"),
        ("fix-1", "xn--foo"),
        ("fix-1", "a.b"),
        ("fix-1", "A"),
        ("fix-1", "%61"),
        ("fix-1", "é"),
        ("my-app", "my_app"),
        ("my-app", &format!("{longest}a")),
        ("localhost", "localhost.evil"),
        ("localhost", "localhost."),
        (":1024", ""),
        ("1024", "80"),
        ("1024", "1023"),
        ("1024", "01024"),
        ("1024", "+1024"),
        ("1024", "65536"),
        ("1024", "1024/"),
        ("1024", "1024?x"),
        ("1024", "1024#x"),
        ("1024", "1024\\evil"),
        ("1024", "1024\n"),
    ] {
        let origin = ORIGIN.replace(part, invalid);
        assert!(!parse(&origin), "{origin:?}");
    }
}

#[test]
fn matching_the_shape_grants_no_navigation_or_callback_permissions() {
    assert!(BrowserUrl::try_from(ORIGIN.to_owned()).is_err());
    assert!(serde_json::from_value::<BrowserUrl>(json!(ORIGIN)).is_err());
    assert!(BrowserAuth::try_from(ORIGIN.to_owned()).is_err());
    let https = ORIGIN.replace("http:", "https:");
    assert!(
        !BrowserAuth::try_from(format!("{https}/?code=x"))
            .unwrap()
            .is_callback()
    );
}
