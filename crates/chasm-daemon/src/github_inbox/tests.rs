use chasm_catalog::github::Repo;

use super::*;
use crate::publish::inbox::Known;

use GithubLevel::{Everything, ForMe, Off};

fn opened(number: u64, involves: Option<Involves>) -> Item {
    Item {
        kind: Kind::Issue,
        number,
        title: format!("item {number}"),
        author: "kim".into(),
        // Higher numbers are opened later.
        created_ms: number as i64 * 1000,
        draft: false,
        checks: None,
        involves,
    }
}

/// A project of a real database, and what is read of its repository.
struct Fixture {
    db: Connection,
    state: GithubState,
    config: Config,
    project: ProjectId,
    _tmp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let db = crate::db::open(&tmp.path().join(crate::db::DB_FILE)).unwrap();
        db.execute(
            "INSERT INTO projects (project_id, common_git_dir, root, name, created_at) \
             VALUES ('p', '/src/p/.git', '/src/p', 'p', 1)",
            [],
        )
        .unwrap();
        Self {
            db,
            state: GithubState::default(),
            config: Config::default(),
            project: ProjectId("p".into()),
            _tmp: tmp,
        }
    }

    /// Reads `items`, given in any order, as the worker does.
    fn read(&mut self, items: Vec<Item>) {
        self.read_of("widget", "me", items);
    }

    fn read_of(&mut self, name: &str, viewer: &str, mut items: Vec<Item>) {
        let repo = Repo::github("acme", name);
        let choice = choice(&self.db, &self.project).unwrap();
        let level = level(choice, self.config.github.show_new, "acme", viewer);
        if level == Off {
            forget(&self.db, &self.project).unwrap();
            return;
        }
        items.sort_by_key(|i| std::cmp::Reverse(i.created_ms));
        let found = Inbox {
            viewer: viewer.into(),
            open_issues: items.len() as u64,
            open_pulls: 0,
            items,
        };
        record(&mut self.db, &self.project, &repo.url(), &found, level).unwrap();
        self.state.lock().unwrap().insert(
            self.project.clone(),
            Known {
                repo,
                found: Some(found),
                unavailable: false,
            },
        );
    }

    fn set(&self, level: GithubLevel) {
        assert!(set_level(&self.db, &self.project, Some(level)).unwrap());
    }

    fn view(&self) -> (ProjectGithub, Vec<GithubItem>) {
        view(&self.db, &self.state, &self.config, &self.project)
            .unwrap()
            .unwrap()
    }

    fn new_numbers(&self) -> Vec<u64> {
        let mut new: Vec<u64> = (self.view().1.iter())
            .filter(|i| i.new)
            .map(|i| i.number)
            .collect();
        new.sort();
        new
    }

    fn see(&self, number: u64, involved: bool) {
        see(&self.db, &self.project, number, involved).unwrap();
    }
}

/// A fixture first looked at with items 10 and 11 at `level`.
fn looked(level: GithubLevel) -> Fixture {
    let mut f = Fixture::new();
    f.set(level);
    f.read(first());
    f
}

fn first() -> Vec<Item> {
    vec![opened(10, None), opened(11, Some(Involves::Mentioned))]
}

fn with(more: impl IntoIterator<Item = Item>) -> Vec<Item> {
    first().into_iter().chain(more).collect()
}

#[test]
fn is_new_by_authorship_starting_point_and_what_was_seen() {
    let plain = opened(5, None);
    let involving = opened(5, Some(Involves::Review));
    let own = Item {
        author: "Me".into(),
        ..involving.clone()
    };
    let cases: [(&Item, Option<i64>, Option<bool>, bool); 12] = [
        (&plain, None, None, false),
        (&plain, Some(4000), None, true),
        (&plain, Some(5000), None, false),
        (&plain, Some(4000), Some(false), false),
        (&plain, Some(4000), Some(true), false),
        (&involving, None, None, true),
        (&involving, Some(9000), None, true),
        (&involving, None, Some(false), true),
        (&involving, None, Some(true), false),
        (&involving, Some(4000), Some(true), false),
        (&own, Some(4000), None, false),
        (&own, None, Some(false), false),
    ];
    for (i, (item, since, seen, new)) in cases.into_iter().enumerate() {
        assert_eq!(is_new(item, "me", since, seen), new, "case {i}");
    }
}

#[test]
fn the_level_is_the_projects_else_the_configs_else_by_owner() {
    assert_eq!(level(None, None, "Me", "me"), Everything);
    assert_eq!(level(None, None, "acme", "me"), ForMe);
    assert_eq!(level(None, Some(Off), "me", "me"), Off);
    assert_eq!(level(Some(Everything), Some(Off), "acme", "me"), Everything);
}

#[test]
fn the_first_look_is_silent_at_any_level() {
    for choice in [Everything, ForMe] {
        let f = looked(choice);
        assert_eq!(f.new_numbers(), [] as [u64; 0], "{choice:?}");
        assert_eq!(f.view().0.open_issues, 2);
    }
}

#[test]
fn opened_later_is_new_under_everything_only() {
    let mut everything = looked(Everything);
    everything.read(with([opened(12, None)]));
    assert_eq!(everything.new_numbers(), [12]);
    assert_eq!(everything.view().0.new_issues, 1);
    // New ones come first, whatever their age.
    assert_eq!(everything.view().1[0].number, 12);

    let mut for_me = looked(ForMe);
    for_me.read(with([opened(12, None)]));
    assert_eq!(for_me.new_numbers(), [] as [u64; 0]);
    // For me lists only what involves the user; the totals stay whole.
    assert_eq!(for_me.view().1.len(), 1);
    assert_eq!(for_me.view().0.open_issues, 3);
}

#[test]
fn an_old_item_that_comes_to_involve_you_is_new() {
    for choice in [Everything, ForMe] {
        let mut f = looked(choice);
        f.read(vec![
            opened(10, Some(Involves::Mentioned)),
            opened(11, Some(Involves::Mentioned)),
        ]);
        assert_eq!(f.new_numbers(), [10], "{choice:?}");
    }
}

#[test]
fn seen_items_stay_seen_until_they_first_involve_you() {
    let mut f = looked(Everything);
    f.read(with([opened(12, None)]));
    f.see(12, false);
    assert_eq!(f.new_numbers(), [] as [u64; 0]);
    f.read(with([opened(12, Some(Involves::Assigned))]));
    assert_eq!(f.new_numbers(), [12]);
    f.see(12, true);
    f.read(with([opened(12, Some(Involves::Review))]));
    assert_eq!(f.new_numbers(), [] as [u64; 0]);
    // Seeing it again as it was before doesn't make it new.
    f.see(12, false);
    assert_eq!(f.new_numbers(), [] as [u64; 0]);
}

#[test]
fn what_you_opened_is_never_new() {
    let mut f = looked(Everything);
    let own = Item {
        author: "me".into(),
        ..opened(12, Some(Involves::Assigned))
    };
    f.read(with([own]));
    assert_eq!(f.new_numbers(), [] as [u64; 0]);
}

#[test]
fn an_older_item_moving_into_the_listed_ones_is_not_new() {
    let mut f = looked(Everything);
    f.read(with([opened(3, None)]));
    assert_eq!(f.new_numbers(), [] as [u64; 0]);
}

#[test]
fn a_reopened_item_seen_before_is_not_new() {
    let mut f = looked(Everything);
    f.read(with([opened(12, None)]));
    f.see(12, false);
    f.read(first());
    f.read(with([opened(12, None)]));
    assert_eq!(f.new_numbers(), [] as [u64; 0]);
}

#[test]
fn everything_after_for_me_shows_only_what_was_already_new() {
    let mut f = looked(ForMe);
    let later = || with([opened(12, None), opened(13, Some(Involves::Review))]);
    f.read(later());
    assert_eq!(f.new_numbers(), [13]);
    f.set(Everything);
    assert_eq!(f.new_numbers(), [13]);
    f.read(later());
    assert_eq!(f.new_numbers(), [13]);
    f.read(with([opened(14, None)]));
    assert_eq!(f.new_numbers(), [14]);
}

#[test]
fn for_me_after_everything_counts_only_what_involves_you_at_once() {
    let mut f = looked(Everything);
    f.read(with([opened(12, None), opened(13, Some(Involves::Review))]));
    f.set(ForMe);
    assert_eq!(f.new_numbers(), [13]);
}

#[test]
fn turning_on_after_off_starts_silently() {
    for again in [Everything, ForMe] {
        let mut f = looked(Everything);
        f.set(Off);
        assert_eq!(f.view().0.open_issues, 0);
        assert!(f.view().1.is_empty());
        f.set(again);
        // Nothing is new against the answer from before it was off.
        assert_eq!(f.new_numbers(), [] as [u64; 0]);
        f.read(with([opened(12, Some(Involves::Review))]));
        assert_eq!(f.new_numbers(), [] as [u64; 0], "{again:?}");
    }
}

#[test]
fn another_repository_or_account_starts_silently() {
    let mut f = looked(Everything);
    f.read_of("gadget", "me", with([opened(12, Some(Involves::Review))]));
    assert_eq!(f.new_numbers(), [] as [u64; 0]);
    f.read_of("gadget", "other", with([opened(13, None)]));
    assert_eq!(f.new_numbers(), [] as [u64; 0]);
    f.read_of(
        "gadget",
        "other",
        with([opened(13, None), opened(14, None)]),
    );
    assert_eq!(f.new_numbers(), [14]);
}

#[test]
fn without_a_choice_the_config_then_the_owner_decides() {
    let mut f = Fixture::new();
    f.read(first());
    // acme isn't the viewer's: For me.
    assert_eq!(f.view().0.level, Some(ForMe));
    f.config.github.show_new = Some(Everything);
    assert_eq!(f.view().0.level, Some(Everything));
    assert_eq!(f.view().0.choice, None);
}

#[test]
fn pruning_by_an_older_listing_keeps_a_link_made_since() {
    let f = Fixture::new();
    let issue = IssueRef {
        repo: "https://github.com/acme/widget".into(),
        number: 7,
    };
    let listed_ms = system_ms();
    // The worktree is added and linked after git listed them.
    link_issue(&f.db, &f.project, "/src/p-7", Some(&issue)).unwrap();
    prune_issue_links(&f.db, &f.project, &[], listed_ms).unwrap();
    assert_eq!(issue_links(&f.db, &f.project).unwrap().len(), 1);
    // A later listing without it means it is gone.
    std::thread::sleep(std::time::Duration::from_millis(5));
    prune_issue_links(&f.db, &f.project, &[], system_ms()).unwrap();
    assert!(issue_links(&f.db, &f.project).unwrap().is_empty());
}
