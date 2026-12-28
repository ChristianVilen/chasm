//! Links as people may see them.

/// `link` without what may be a secret: user, password, query and fragment.
/// It may have been cut, with `…` for the rest.
pub fn shown_link(link: &str) -> String {
    let end = link.find(['?', '#']).unwrap_or(link.len());
    let shown = &link[..end];
    let Some((scheme, rest)) = shown.split_once("://") else {
        return shown.to_owned();
    };
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let host = match host.rsplit_once('@') {
        // What is there may be a user and half a password.
        _ if path.is_empty() && host.ends_with('…') => "…",
        Some((_, host)) => host,
        None => host,
    };
    format!("{scheme}://{host}{path}")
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
