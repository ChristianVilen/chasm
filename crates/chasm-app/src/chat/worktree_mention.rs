//! A worktree chip opens the checkout by path, even if its branch changed.

use chasm_model::WorktreeMention;
use chasm_ui::inline_text::Segment;

use super::file_mention::{self, Look, shorten_middle};
use crate::icons::Icon;

#[derive(Clone, Debug, PartialEq, Eq, gpui::Action)]
#[action(namespace = chat, no_json)]
pub struct ShowMentionedWorktree(pub String);

pub fn look(mention: &WorktreeMention) -> Look {
    let name = mention.name();
    Look {
        icon: Icon::Branch,
        name: shorten_middle(&name, 40),
        parent: Some(shorten_middle(&mention.project, 24)),
        tip: format!("{} · {name} — {}", mention.project, mention.path),
        missing: false,
    }
}

pub fn segments(mention: &WorktreeMention, zoom: f32) -> Vec<Segment> {
    let path = mention.path.clone();
    file_mention::segments(
        &look(mention),
        zoom,
        Box::new(move |window, cx| {
            window.dispatch_action(Box::new(ShowMentionedWorktree(path.clone())), cx);
        }),
        None,
    )
}
