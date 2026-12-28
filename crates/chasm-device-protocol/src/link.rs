//! Links as people may see them.

/// `link` without what may be a secret: user, password, query and fragment.
/// It may have been cut, with `…` for the rest.
pub fn shown_link(link: &str) -> String {
    let link = link.trim();
    let end = link.find(['?', '#']).unwrap_or(link.len());
    let shown = &link[..end];
    let Some((scheme, rest)) = shown.split_once(':') else {
        return shown.to_owned();
    };
    // Browsers take a host after any number of slashes, turned either way.
    let of_web = ["http", "https", "ws", "wss"];
    let is_web = of_web.iter().any(|web| scheme.eq_ignore_ascii_case(web));
    let is_slash = |c: char| c == '/' || is_web && c == '\\';
    let after = match is_web {
        true => rest.trim_start_matches(is_slash),
        false => match rest.strip_prefix("//") {
            Some(after) => after,
            None => return shown.to_owned(),
        },
    };
    let slashes = &rest[..rest.len() - after.len()];
    let (host, path) = after.split_at(after.find(is_slash).unwrap_or(after.len()));
    let host = match host.rsplit_once('@') {
        // What is there may be a user and half a password.
        _ if path.is_empty() && host.ends_with('…') => "…",
        Some((_, host)) => host,
        None => host,
    };
    format!("{scheme}:{slashes}{host}{path}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_shows_without_its_secrets() {
        for (link, shown) in [
            ("https://a.b/x/y", "https://a.b/x/y"),
            ("https://ada:pw@a.b:80/x?to=1#at", "https://a.b:80/x"),
            ("https://a.b?to=1", "https://a.b"),
            ("https://a.b#to=1/2", "https://a.b"),
            ("https://a.b/@ada", "https://a.b/@ada"),
            ("quay://login?token=1", "quay://login"),
            ("quay:///login#1", "quay:///login"),
            ("myapp:x?token=1", "myapp:x"),
            ("https:/ada:pw@a.b/x", "https:/a.b/x"),
            (r"HTTPS:\\ada:p@w@a.b\x", r"HTTPS:\\a.b\x"),
            (" https:ada:pw@a.b", "https:a.b"),
            ("mailto:me@a.b?body=x", "mailto:me@a.b"),
            ("https://ada:hunt…", "https://…"),
            ("https://ada:h@nt…", "https://…"),
            ("https://ada:pw@a.b/lo…", "https://a.b/lo…"),
            ("https://a.b/x?to…", "https://a.b/x"),
            ("«hidden»", "«hidden»"),
        ] {
            assert_eq!(shown_link(link), shown, "{link}");
        }
    }
}
