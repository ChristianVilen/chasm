//! References to changes in git in the composer and in sent prompts.

use super::*;
use crate::chat::{NoComposer, Referred};
use chasm_model::{CommitReference, GitReference};

const HASH: &str = "6c15e8d0a1b2c3d4e5f60718293a4b5c6d7e8f90";
const NASTY: &str =
    "use `x` & **y** \"q\" \\ [a](https://b.c) <b> @src/main.rs $deploy _z_\n\n# hi";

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
    cx.run_until_parked();
    done
}

fn labels(chat: &Entity<ChatView>, cx: &mut VisualTestContext) -> Vec<String> {
    (editor_chips(chat, cx).iter())
        .map(|c| c.label.iter().map(|(t, _)| t.as_ref()).collect())
        .collect()
}

#[gpui::test]
fn a_commit_goes_in_at_the_caret_and_keeps_the_draft(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
    cx.simulate_input("squash!");
    cx.simulate_keystrokes("left");
    let commit = typo().text();
    assert_eq!(refer(&chat, &[typo()], cx), Ok(Referred::Added));
    assert_eq!(text(&chat, cx), format!("squash {commit} !"));
    assert_eq!(labels(&chat, cx), ["fix typo 6c15e8d"]);
    // Again, right after itself, it is there already.
    assert_eq!(refer(&chat, &[typo()], cx), Ok(Referred::AlreadyThere));
    assert_eq!(text(&chat, cx), format!("squash {commit} !"));
    // Elsewhere in the message it can be named again.
    cx.simulate_input("and ");
    assert_eq!(refer(&chat, &[typo()], cx), Ok(Referred::Added));
    assert_eq!(labels(&chat, cx).len(), 2);
}

#[gpui::test]
fn selected_text_is_kept_and_several_references_are_one_edit(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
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

#[gpui::test]
fn a_reference_is_one_chip_to_delete_undo_copy_and_paste(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
    let nasty = GitReference::commit(HASH, NASTY);
    refer(&chat, std::slice::from_ref(&nasty), cx).unwrap();
    let whole = nasty.text();
    assert_eq!(editor_chips(&chat, cx)[0].range, 0..whole.len());
    // The space after it, then all of it.
    cx.simulate_keystrokes("backspace");
    assert_eq!(text(&chat, cx), whole);
    assert!(!chat.read_with(cx, |c, _| c.completing.showing()));
    cx.simulate_keystrokes("backspace");
    assert_eq!(text(&chat, cx), "");
    cx.simulate_keystrokes(chasm_editor::secondary!("z"));
    cx.run_until_parked();
    assert_eq!(labels(&chat, cx).len(), 1);
    cx.simulate_keystrokes(chasm_editor::secondary!("a"));
    cx.simulate_keystrokes(chasm_editor::secondary!("x"));
    assert_eq!(labels(&chat, cx).len(), 0);
    cx.simulate_keystrokes(chasm_editor::secondary!("v"));
    cx.run_until_parked();
    assert_eq!(text(&chat, cx).trim(), whole);
    assert_eq!(labels(&chat, cx).len(), 1);
}

#[gpui::test]
fn a_saved_draft_opens_with_its_chips(cx: &mut TestAppContext) {
    let session = crate::sidebar::model::tests::id(9);
    let references = [
        GitReference::commits(
            3,
            CommitReference::new("b4d78f10a1", "first"),
            CommitReference::new(HASH, "last"),
            false,
        ),
        GitReference::since_base("main"),
        GitReference::turn(session, Some(4), "Write the docs"),
    ];
    let words: Vec<_> = references.iter().map(GitReference::text).collect();
    let (chat, cx) = asked(cx, live(1, &words.join(" ")));
    assert_eq!(
        labels(&chat, cx),
        [
            "3 commits b4d78f1–6c15e8d",
            "Everything since main",
            "“Write the docs” turn 4"
        ]
    );
}

/// What a sent prompt's Markdown leaves of `reference` is one run that
/// still holds it whole, so its chip shows.
#[gpui::test]
fn a_sent_prompt_shows_the_chip_whatever_the_subject_holds(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, commanding());
    let nasty = GitReference::commit(HASH, NASTY);
    for prompt in [
        format!("move {} please", nasty.text()),
        format!("- **do** this:\n- {}", nasty.text()),
        format!("> {}\n\nwhy?", nasty.text()),
    ] {
        let doc = ::markup::github::parse_prompt(&prompt);
        let shown = chat.update(cx, |chat, cx| chat.prompt_decorations(&doc, cx));
        let chips: Vec<_> = (shown.values().flatten())
            .filter(|s| s.chip.is_some())
            .map(|s| s.text.to_string())
            .collect();
        assert_eq!(
            chips,
            [
                super::super::git_mention::look(&nasty).name,
                " 6c15e8d".into()
            ]
        );
        // History draws it too.
        let past =
            cx.update(|_, cx| super::super::file_mention::prompt_chips(&doc, None, None, 1., cx));
        assert_eq!(
            past.values().flatten().filter(|s| s.chip.is_some()).count(),
            2
        );
    }
    // A form this version doesn't know shows as it was written.
    let later = r#"@commit:{"hash":"6c15e8d0","subject":"x","signed":true}"#;
    let doc = ::markup::github::parse_prompt(later);
    assert!(
        chat.update(cx, |chat, cx| chat.prompt_decorations(&doc, cx))
            .is_empty()
    );
}

#[gpui::test]
fn without_a_composer_it_says_why_and_leaves_the_draft(cx: &mut TestAppContext) {
    let (chat, cx) = asked(cx, live(1, "draft"));
    chat.update(cx, |c, cx| c.set_mode(Mode::Suspended, cx));
    assert_eq!(refer(&chat, &[typo()], cx), Err(NoComposer::Covered));
    chat.update(cx, |c, cx| c.set_mode(Mode::Active, cx));
    chat.update(cx, |c, cx| c.set_checkout_missing(true, cx));
    assert_eq!(
        refer(&chat, &[typo()], cx),
        Err(NoComposer::CheckoutMissing)
    );
    chat.update(cx, |c, cx| c.set_archived(cx));
    assert_eq!(refer(&chat, &[typo()], cx), Err(NoComposer::Archived));
    assert_eq!(text(&chat, cx), "draft");
}
