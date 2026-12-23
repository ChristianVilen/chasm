//! The pieces a status bar item is made of, drawn: the user's own items in
//! the bar, in their cards and in a chat, and Chasm's own.

use chasm_model::status_bar::{Piece, words};
use gpui::{
    Context, EventEmitter, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    Window, div,
};

use crate::style::{self, Typed as _};

/// Where a picture is shown, which decides its measures and how a clickable
/// piece looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// Side by side on the status bar's one line.
    Bar,
    /// Below each other in a card, larger, and clickable pieces as buttons.
    Card,
}

/// The piece called `id` was clicked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Clicked {
    pub id: String,
}

/// Draws the bar or the card of one item's picture, and holds what its
/// drawings need from one frame to the next.
pub struct PictureView {
    place: Place,
    pieces: Vec<Piece>,
    faint: bool,
}

impl EventEmitter<Clicked> for PictureView {}

impl PictureView {
    pub fn new(place: Place, _: &mut Context<Self>) -> Self {
        Self {
            place,
            pieces: Vec::new(),
            faint: false,
        }
    }

    /// Shows `pieces`, faint while nothing keeps them up to date.
    pub fn show(&mut self, pieces: &[Piece], faint: bool, cx: &mut Context<Self>) {
        if self.pieces != pieces || self.faint != faint {
            self.pieces = pieces.to_vec();
            self.faint = faint;
            cx.notify();
        }
    }
}

impl Render for PictureView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let color = match self.faint {
            true => style::faint(),
            false => style::text2(),
        };
        let role = match self.place {
            Place::Bar => style::ty::CAPTION,
            Place::Card => style::ty::LABEL,
        };
        div()
            .flex_none()
            .ty(role)
            .text_color(color)
            .child(SharedString::from(words(&self.pieces)))
    }
}
