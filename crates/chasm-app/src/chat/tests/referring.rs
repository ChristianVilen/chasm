//! References to changes in git in the composer and in sent prompts.

use super::*;
use crate::chat::{NoComposer, Referred};
use chasm_model::GitReference;

const HASH: &str = "6c15e8d0a1b2c3d4e5f60718293a4b5c6d7e8f90";

fn typo() -> GitReference {
    GitReference::commit(HASH, "fix typo")
}

fn refer(
    chat: &Entity<ChatView>,
    references: &[GitReference],
    cx: &mut VisualTestContext,
) -> Result<Referred, NoComposer> {
    let done = chat.update_in(cx, |chat, window, cx| {
        chat.refer(references, true, window, cx)
    });
    cx.run_until_parked_with_frame();
    done
}

fn labels(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> Vec<String> {
    (editor_chips(chat, cx).iter())
        .map(|c| c.label.iter().map(|(t, _)| t.as_ref()).collect())
        .collect()
}

#[gpui::test]
fn selected_text_is_kept_and_several_references_are_one_edit(cx: &mut TestAppContext) {
    let (chat, mut cx) = asked(cx, commanding());
    let cx = &mut cx;
    cx.simulate_input("compare");
    cx.simulate_keystrokes(chasm_editor::secondary!("a"));
    let both = [typo(), typo(), GitReference::uncommitted()];
    assert_eq!(refer(&chat, &both, cx), Ok(Referred::Added));
    let draft = format!(
        "compare {} {} ",
        typo().text(),
        GitReference::uncommitted().text()
    );
    assert_eq!(text(&chat, cx), draft);
    assert_eq!(
        labels(&chat, cx),
        ["fix typo 6c15e8d", "Uncommitted changes"]
    );
    cx.simulate_keystrokes(chasm_editor::secondary!("z"));
    assert_eq!(text(&chat, cx), "compare");
}
