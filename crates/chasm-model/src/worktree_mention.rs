/// Keep the branch as it was when mentioned, even after a checkout
/// switches branches or disappears from the index. JSON quotes paths
/// and branch names without relying on shell or file mention escaping.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreeMention {
    pub project: String,
    pub branch: Option<String>,
    pub path: String,
}

const WORKTREE_PREFIX: &str = "@worktree:";

impl WorktreeMention {
    pub fn text(&self) -> String {
        format!("{WORKTREE_PREFIX}{}", serde_json::to_string(self).unwrap())
    }

    pub fn name(&self) -> String {
        self.branch.clone().unwrap_or_else(|| {
            let dir = self
                .path
                .rsplit(std::path::is_separator)
                .next()
                .unwrap_or_default();
            format!("{dir} (detached)")
        })
    }

    /// The worktree mention at the start of a word and its length in bytes.
    pub fn parse(rest: &str) -> Option<(Self, usize)> {
        let json = rest.strip_prefix(WORKTREE_PREFIX)?;
        if !json.starts_with('{') {
            return None;
        }
        let mut stream = serde_json::Deserializer::from_str(json).into_iter::<Self>();
        let mention = stream.next()?.ok()?;
        let end = WORKTREE_PREFIX.len() + stream.byte_offset();
        if !std::path::Path::new(&mention.path).is_absolute()
            || rest[end..]
                .chars()
                .next()
                .is_some_and(|c| !c.is_whitespace() && !crate::MENTION_TRAILING.contains(&c))
        {
            return None;
        }
        Some((mention, end))
    }
}
