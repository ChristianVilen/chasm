//! The pieces a status bar item is made of, drawn: the user's own items in
//! the bar, in their cards and in a chat, and Chasm's own.
//!
//! What Chasm's own items share with the user's are the functions at the
//! end: an icon, a text, a percentage and a meter.

mod paint;
mod svg;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use chasm_model::Harness;
use chasm_model::status_bar::{Align, Art, Color, Hue, Paint, Piece, Shape, ThemeColor, words};
use gpui::{
    AnyElement, App, Background, Context, Div, ElementId, EventEmitter, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, Rems, Render, RenderImage, Rgba,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task, Transformation,
    Window, div, img, linear_color_stop, linear_gradient, prelude::FluentBuilder as _, px,
    relative,
};

use self::paint::Grid;
use self::svg::{Ask, Drawn, Fit, Ink};
use crate::icons::Icon;
use crate::style::{self, Pressable as _, Typed as _, ty::Type};

/// Where a picture is shown, which decides its measures and how a clickable
/// piece looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// Side by side on the status bar's one line.
    Bar,
    /// Below each other in a card, larger, and clickable pieces as buttons.
    Card,
}

/// The measures of a place, in points at the design's text size, for what
/// a piece leaves out and for what it asks too much of.
struct Measures {
    text: Type,
    icon: f32,
    dot: f32,
    /// A graph's width and height.
    graph: (f32, f32),
    /// A meter's width and height.
    meter: (f32, f32),
    ring: f32,
    gap: f32,
    /// The widest and tallest anything is.
    most: (f32, f32),
}

impl Place {
    fn measures(self) -> Measures {
        match self {
            Place::Bar => Measures {
                text: style::ty::CAPTION,
                icon: 13.,
                dot: 7.,
                graph: (44., 13.),
                meter: (34., 3.),
                ring: 16.,
                gap: 6.,
                most: (240., 20.),
            },
            Place::Card => Measures {
                text: style::ty::LABEL,
                icon: 14.,
                dot: 8.,
                graph: (240., 48.),
                meter: (120., 4.),
                ring: 32.,
                gap: 7.,
                most: (400., 240.),
            },
        }
    }
}

/// The piece called `id` was clicked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Clicked {
    pub id: String,
}

/// Draws the bar or the card of one item's picture, and holds what its
/// drawings need from one frame to the next.
///
/// SVGs are made into images away from the main thread, and a picture is
/// shown once all of its own are, so what it draws and what it says never
/// disagree. The one before stays until then.
pub struct PictureView {
    place: Place,
    shown: Frame,
    /// Being drawn, to be shown next.
    making: Option<Frame>,
    /// The newest one given, once there are `making` and `shown`.
    next: Option<Frame>,
    /// The images of the SVGs in `shown`, and those made for `making`.
    kept: HashMap<Ask, Kept>,
    /// What SVGs are asked for with.
    look: Option<Look>,
    job: Option<Task<()>>,
    /// A drawing goes on that was given up.
    stuck: bool,
    /// Draws again once the window is shown, for what moves.
    visibility: Option<Subscription>,
    _theme: Subscription,
}

#[derive(Clone, Default)]
struct Frame {
    pieces: Arc<Vec<Piece>>,
    faint: bool,
    /// The SVGs in it, in the order they are drawn.
    asks: Vec<Option<Ask>>,
}

/// What became of an SVG.
enum Kept {
    Drawn(Drawn),
    /// It draws nothing.
    Refused,
    /// It draws nothing until the one that is stuck is done.
    Skipped,
}

/// What an SVG's image depends on besides its text.
#[derive(Clone, Copy, PartialEq)]
struct Look {
    grid: Grid,
    colors: style::ColorRevision,
}

/// How long a picture's SVGs may take before it is shown without them. One
/// done later still fills its place.
const PATIENCE: Duration = Duration::from_secs(1);

impl EventEmitter<Clicked> for PictureView {}

impl PictureView {
    pub fn new(place: Place, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| {
            this.keep(|_| false, None, cx);
        })
        .detach();
        Self {
            place,
            shown: Frame::default(),
            making: None,
            next: None,
            kept: HashMap::new(),
            look: None,
            job: None,
            stuck: false,
            visibility: None,
            _theme: style::observe_theme_colors(cx),
        }
    }

    /// Shows `pieces`, faint while nothing keeps them up to date.
    pub fn show(&mut self, pieces: &[Piece], faint: bool, cx: &mut Context<Self>) {
        let newest = (self.next.as_ref())
            .or(self.making.as_ref())
            .unwrap_or(&self.shown);
        if *newest.pieces != pieces || newest.faint != faint {
            self.next = Some(Frame {
                pieces: Arc::new(pieces.to_vec()),
                faint,
                asks: Vec::new(),
            });
            cx.notify();
        }
    }

    /// Moves on to the newest picture if its drawings are there, and has
    /// them drawn if not.
    fn advance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let look = Look {
            grid: Grid::of(window),
            colors: style::ColorRevision::current(cx),
        };
        if self.look.replace(look) != Some(look) && self.next.is_none() {
            let newest = self.making.as_ref().unwrap_or(&self.shown);
            if newest.asks.iter().any(Option::is_some) {
                self.next = Some(newest.clone());
            }
        }
        if self.making.is_some() {
            return;
        }
        let Some(mut next) = self.next.take() else {
            return;
        };
        next.asks.clear();
        gather(&next.pieces, self.place, look.grid, &mut next.asks);
        let mut missing: Vec<Ask> = Vec::new();
        for ask in next.asks.iter().flatten() {
            if !self.kept.contains_key(ask) && !missing.contains(ask) {
                missing.push(ask.clone());
            }
        }
        if self.stuck {
            for ask in missing.drain(..) {
                self.kept.insert(ask, Kept::Skipped);
            }
        }
        if missing.is_empty() {
            self.land(next, Some(window), cx);
        } else {
            self.making = Some(next);
            self.make(missing, cx);
        }
    }

    /// Shows `frame`, and frees the images it doesn't use: kept, those of a
    /// program that draws a new one every second fill the graphics memory.
    fn land(&mut self, frame: Frame, window: Option<&mut Window>, cx: &mut App) {
        self.shown = frame;
        let used: HashSet<Ask> = self.shown.asks.iter().flatten().cloned().collect();
        self.keep(|ask| used.contains(ask), window, cx);
    }

    fn keep(&mut self, used: impl Fn(&Ask) -> bool, mut window: Option<&mut Window>, cx: &mut App) {
        self.kept.retain(|ask, kept| {
            let keep = used(ask);
            if let Kept::Drawn(drawn) = kept
                && !keep
            {
                cx.drop_image(drawn.image.clone(), window.as_deref_mut());
            }
            keep
        });
    }

    /// Has `missing` drawn, then shows the picture that waits for them.
    fn make(&mut self, missing: Vec<Ask>, cx: &mut Context<Self>) {
        let (done, drawn) = async_channel::unbounded();
        let mut left = missing.len();
        let asks = missing.clone();
        run(cx, move || {
            for ask in asks {
                let made = svg::draw(&ask);
                if done.try_send((ask, made)).is_err() {
                    break;
                }
            }
        });
        let executor = cx.background_executor().clone();
        self.job = Some(cx.spawn(async move |this, cx| {
            let late = executor.timer(PATIENCE);
            let given_up = async {
                late.await;
                None
            };
            let mut given_up = Box::pin(given_up);
            while left > 0 {
                let made = async { drawn.recv().await.ok() };
                let Some((ask, made)) = futures_lite::future::or(made, &mut given_up).await else {
                    break;
                };
                left -= 1;
                let kept = this.update(cx, |this, _| {
                    this.kept
                        .insert(ask, made.map_or(Kept::Refused, Kept::Drawn));
                });
                if kept.is_err() {
                    return;
                }
            }
            let landed = this.update(cx, |this, cx| {
                for ask in missing {
                    this.kept.entry(ask).or_insert(Kept::Refused);
                }
                this.stuck = left > 0;
                if let Some(frame) = this.making.take() {
                    this.land(frame, None, cx);
                }
                cx.notify();
            });
            if left == 0 || landed.is_err() {
                return;
            }
            while let Ok((ask, made)) = drawn.recv().await {
                let filled = this.update(cx, |this, cx| {
                    if let (Some(kept), Some(made)) = (this.kept.get_mut(&ask), made) {
                        *kept = Kept::Drawn(made);
                        cx.notify();
                    }
                });
                if filled.is_err() {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.stuck = false;
                let before = this.kept.len();
                this.kept.retain(|_, kept| !matches!(kept, Kept::Skipped));
                if this.kept.len() < before && this.next.is_none() {
                    this.next = Some(this.shown.clone());
                }
                cx.notify();
            });
        }));
    }
}

/// Runs `work` on a thread of its own: one that takes long would hold up
/// whatever shares its thread, and can't be stopped.
#[cfg(not(test))]
fn run(_: &App, work: impl FnOnce() + Send + 'static) {
    // Room for the deepest SVG that is read.
    let _ = std::thread::Builder::new()
        .name("status-bar-svg".into())
        .stack_size(16 << 20)
        .spawn(work);
}

/// Runs `work` where a test's clock waits for it, or has the test hold it.
#[cfg(test)]
fn run(cx: &App, work: impl FnOnce() + Send + 'static) {
    if tests::HOLDS.get() {
        tests::HELD.with_borrow_mut(|held| held.push(Box::new(work)));
        return;
    }
    cx.background_executor()
        .spawn(async move { work() })
        .detach();
}

/// The SVGs in `pieces`, in the order [`Pen::shape`] draws them.
fn gather(pieces: &[Piece], place: Place, grid: Grid, asks: &mut Vec<Option<Ask>>) {
    let measures = place.measures();
    let named = |name: &str| {
        let color = ThemeColor::ALL.into_iter().find(|c| c.name() == name)?;
        Some(theme_color(color, place))
    };
    let (wide, tall) = (grid.dots(measures.most.0), grid.dots(measures.most.1));
    for piece in pieces {
        match &piece.shape {
            Shape::Svg { svg, height } => asks.push(Some(Ask {
                svg: svg::fill_in(svg, named),
                fit: match (height, place) {
                    (Some(h), _) => Fit::Tall(grid.dots(h.min(measures.most.1))),
                    (None, Place::Bar) => Fit::Tall(grid.dots(measures.icon)),
                    (None, Place::Card) => Fit::Own {
                        per_unit: (grid.zoom * grid.scale * 100.).round() as u32,
                        most: tall,
                    },
                },
                ink: Ink::Own,
                widest: wide,
                turns: false,
            })),
            Shape::Icon {
                icon: Art::Drawn { svg },
                size,
                original,
                spin,
            } => {
                let side = size.unwrap_or(measures.icon).min(measures.most.1);
                let color = solid(piece.color, ThemeColor::Muted, place);
                asks.push(Some(Ask {
                    svg: svg::fill_in(svg, named),
                    fit: Fit::Square(grid.dots(side)),
                    ink: match original {
                        true => Ink::Quiet,
                        false => Ink::One(svg::bytes(color)),
                    },
                    widest: wide,
                    turns: spin.is_some() && !original,
                }));
            }
            Shape::Row { pieces, .. } | Shape::Column { pieces, .. } | Shape::Stack { pieces } => {
                gather(pieces, place, grid, asks)
            }
            _ => {}
        }
    }
}

#[cfg(test)]
thread_local! {
    /// How many times each picture rendered on this thread.
    pub static RENDERS: std::cell::RefCell<std::collections::HashMap<gpui::EntityId, usize>> =
        std::cell::RefCell::default();
}

impl Render for PictureView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        RENDERS.with_borrow_mut(|n| *n.entry(cx.entity_id()).or_default() += 1);
        self.advance(window, cx);
        let frame = self.shown.clone();
        let place = self.place;
        let measures = place.measures();
        let mut pen = Pen {
            view: self,
            grid: Grid::of(window),
            measures: place.measures(),
            still: frame.faint,
            faint: frame.faint,
            asks: frame.asks.iter(),
            clickables: 0,
            moves: None,
            within: Within::default(),
        };
        let pieces: Vec<_> = (frame.pieces.iter())
            .map(|piece| pen.piece(piece, cx))
            .collect();
        let moves = pen.moves;
        if moves.is_some() && self.visibility.is_none() {
            let again = cx.observe_window_visibility(window, |_, _, _, cx| cx.notify());
            self.visibility = Some(again);
        }
        let said = words(&frame.pieces);
        div()
            .id("picture")
            .relative()
            .flex()
            .ty(measures.text)
            .text_color(style::text2())
            .whitespace_nowrap()
            .map(|d| match place {
                Place::Bar => d
                    .flex_none()
                    .items_center()
                    .gap(style::r(measures.gap))
                    .h(style::r(measures.most.1))
                    .max_w(style::r(measures.most.0))
                    .overflow_hidden(),
                Place::Card => d
                    .flex_col()
                    .items_start()
                    .gap(style::space::S9)
                    .w_full()
                    .max_w(style::r(measures.most.0)),
            })
            .when(!said.is_empty(), |d| {
                d.role(gpui::Role::Group).aria_label(said)
            })
            .children(pieces)
            .children(moves.map(chasm_ui::spin::ticks))
    }
}

/// What a piece is inside of, which changes how it is drawn.
#[derive(Clone, Copy, Default)]
struct Within {
    /// Another piece, rather than on its own line of a card.
    any: bool,
    stack: bool,
    /// A column on the bar's one line, which has room for two lines of
    /// smaller text.
    tight: bool,
    button: bool,
}

/// Draws the pieces of one frame.
struct Pen<'a> {
    view: &'a PictureView,
    grid: Grid,
    measures: Measures,
    /// Nothing moves.
    still: bool,
    faint: bool,
    asks: std::slice::Iter<'a, Option<Ask>>,
    /// The clickable pieces drawn so far, which tells apart two of one ID.
    clickables: usize,
    /// How soon what moves is drawn again.
    moves: Option<Duration>,
    within: Within,
}

/// The size of text in a column in the bar.
const TIGHT: f32 = 8.5;

/// How faint a pulse gets.
const PULSE: f32 = 0.25;

/// A pulse is slow, so it looks smooth at 15 frames a second.
const PULSE_FRAME: Duration = Duration::from_micros(1_000_000 / 15);

impl<'a> Pen<'a> {
    fn piece(&mut self, piece: &Piece, cx: &mut Context<PictureView>) -> AnyElement {
        let outer = self.within;
        let clicks = piece.id.as_ref().filter(|_| !outer.button);
        self.within.button |= clicks.is_some() && self.view.place == Place::Card;
        let drawn = self.shape(piece, cx);
        self.within = outer;
        let drawn = match piece.pulse.filter(|_| !self.still) {
            Some(every) => {
                self.moves(PULSE_FRAME);
                let every = seconds(every);
                div()
                    .flex_none()
                    .opacity(chasm_ui::spin::breathe(PULSE, every, cx))
                    .child(drawn)
                    .into_any_element()
            }
            None => drawn,
        };
        match clicks {
            Some(id) => self.clickable(id, piece, drawn, cx),
            None => drawn,
        }
    }

    fn moves(&mut self, frame: Duration) {
        self.moves = Some(self.moves.map_or(frame, |moves| moves.min(frame)));
    }

    /// `drawn` as a button that tells the program `id`.
    fn clickable(
        &mut self,
        id: &str,
        piece: &Piece,
        drawn: AnyElement,
        cx: &mut Context<PictureView>,
    ) -> AnyElement {
        self.clickables += 1;
        let place = self.view.place;
        let name = ElementId::NamedInteger(id.to_owned().into(), self.clickables as u64);
        let said = match words(std::slice::from_ref(piece)) {
            said if said.is_empty() => id.to_owned(),
            said => said,
        };
        let clicked = id.to_owned();
        let target = crate::dev_control::maybe_target(|| match place {
            Place::Bar => format!("status-bar-piece-{id}"),
            Place::Card => format!("status-card-piece-{id}"),
        });
        div()
            .id(name)
            .role(gpui::Role::Button)
            .aria_label(said)
            .relative()
            .flex_none()
            .flex()
            .items_center()
            .cursor_pointer()
            .map(|d| match place {
                Place::Bar => d
                    .h(style::height::H18)
                    .px(style::space::S4)
                    .rounded(style::radius::R4)
                    .tinted(),
                Place::Card => d
                    .min_h(style::height::H22)
                    .px(style::space::S8)
                    .rounded(style::radius::R5)
                    .border_1()
                    .border_color(style::edge())
                    .bg(style::panel2())
                    .hover(|s| s.bg(style::hover()).border_color(style::edge_hover()))
                    .active(|s| s.bg(style::press())),
            })
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                cx.emit(Clicked {
                    id: clicked.clone(),
                });
            }))
            .child(drawn)
            .children(target)
            .into_any_element()
    }

    /// A color of `piece`, faint with the rest of a picture that is out of
    /// date.
    fn solid(&self, color: Option<Paint>, usual: ThemeColor) -> Hsla {
        self.dim(solid(color, usual, self.view.place).into())
    }

    fn dim(&self, color: Hsla) -> Hsla {
        match self.faint {
            true => color.opacity(OUTDATED),
            false => color,
        }
    }

    fn paint(&self, color: Option<Paint>) -> Background {
        let of = |c| self.dim(mixed(c, self.view.place).into());
        match color {
            Some(Paint {
                color,
                to: Some(to),
            }) => linear_gradient(
                180.,
                linear_color_stop(of(color), 0.),
                linear_color_stop(of(to), 1.),
            ),
            _ => self.solid(color, ThemeColor::Muted).into(),
        }
    }

    fn all(&mut self, pieces: &[Piece], cx: &mut Context<PictureView>) -> Vec<AnyElement> {
        pieces.iter().map(|piece| self.piece(piece, cx)).collect()
    }

    fn shape(&mut self, piece: &Piece, cx: &mut Context<PictureView>) -> AnyElement {
        let place = self.view.place;
        let (widest, tallest) = self.measures.most;
        let tall = |asked: Option<f32>, usual: f32| asked.unwrap_or(usual).min(tallest);
        let wide = |asked: Option<f32>, usual: f32| asked.unwrap_or(usual).min(widest);
        let within = self.within;
        match &piece.shape {
            Shape::Text {
                text,
                bold,
                size,
                width,
                align,
            } => {
                let usual = match within.button {
                    true => (ThemeColor::Text, style::ty::CAPTION),
                    false => (ThemeColor::Text2, self.measures.text),
                };
                let color = self.solid(piece.color, usual.0);
                let size = size.or(within.tight.then_some(TIGHT));
                let role = size.map_or(usual.1, |size| sized(usual.1, size.min(tallest * 0.8)));
                let role = match within.tight {
                    true => Type {
                        line: Rems(role.size.0 * 1.06),
                        ..role
                    },
                    false => role,
                };
                // Room for two digits, so what follows stays put.
                let room = (place == Place::Bar && size.is_none()).then_some(PERCENT_ROOM);
                let drawn = match figure(text) {
                    Some((number, short)) => {
                        let room = width.or(room.filter(|_| short));
                        percentage(number.to_owned(), role, color, cx)
                            .when_some(room, |d, w| d.min_w(style::r(w.min(widest))))
                            .map(|d| match align {
                                Align::Start => d.justify_start(),
                                Align::Center => d.justify_center(),
                                Align::End => d,
                            })
                    }
                    None => label(text.clone(), color).when_some(*width, |d, w| {
                        let d = d.min_w(style::r(w.min(widest))).flex();
                        match align {
                            Align::Start => d,
                            Align::Center => d.justify_center(),
                            Align::End => d.justify_end(),
                        }
                    }),
                };
                drawn
                    .ty(role)
                    .when(*bold, |d| d.font_weight(FontWeight::SEMIBOLD))
                    // Alone on its line of a card, it may take several.
                    .when(place == Place::Card && !within.any, |d| {
                        d.max_w_full().whitespace_normal()
                    })
                    .into_any_element()
            }
            Shape::Icon {
                icon,
                size,
                original,
                spin,
            } => {
                let spin = spin.filter(|_| !self.still && !original);
                let turn = spin.map(|every| {
                    let every = seconds(every);
                    let turn = chasm_ui::spin::turn(every, cx);
                    Transformation::rotate(gpui::percentage(turn))
                });
                let drawn = match icon {
                    Art::Named { name } => self.named(name, piece.color, *size, *original, turn),
                    Art::Drawn { .. } => {
                        let side = style::r(tall(*size, self.measures.icon));
                        let color = self.solid(piece.color, ThemeColor::Muted);
                        let drawn = self.drawing().map(|drawn| match turn {
                            Some(turn) => turning(drawn, self.grid, color, turn),
                            None => self.picture(drawn),
                        });
                        slot(side).children(drawn).into_any_element()
                    }
                };
                if spin.is_some() {
                    self.moves(chasm_ui::spin::SPIN_FRAME);
                }
                drawn
            }
            Shape::Svg { .. } => match self.drawing() {
                Some(drawn) => self.picture(drawn),
                None => gpui::Empty.into_any_element(),
            },
            Shape::Dot { size } => {
                let dot = div()
                    .flex_none()
                    .size(style::r(tall(*size, self.measures.dot)))
                    .rounded_full()
                    .bg(self.paint(piece.color));
                match within.stack {
                    true => dot.into_any_element(),
                    false => {
                        crate::icons::beside_text(dot, self.measures.text, cx).into_any_element()
                    }
                }
            }
            Shape::Graph {
                points,
                style,
                min,
                max,
                width,
                height,
            } => paint::graph(
                self.grid,
                wide(*width, self.measures.graph.0),
                tall(*height, self.measures.graph.1),
                &paint::Graph {
                    points: points.clone(),
                    style: *style,
                    min: *min,
                    max: *max,
                },
                self.dim(style::wash().into()),
                self.paint(piece.color),
            ),
            Shape::Meter {
                value,
                width,
                height,
            } => {
                let w = style::r(wide(*width, self.measures.meter.0));
                let h = tall(*height, self.measures.meter.1);
                meter(*value, self.paint(piece.color))
                    .w(w)
                    .h(style::r(h))
                    .into_any_element()
            }
            Shape::Ring { value, size } => paint::ring(
                self.grid,
                tall(*size, self.measures.ring),
                *value,
                self.dim(style::wash().into()),
                self.paint(piece.color),
            ),
            Shape::Cells {
                cells,
                rows,
                size,
                gap,
                round,
            } => {
                let cells = (cells.iter())
                    .map(|cell| Some(self.dim(mixed((*cell)?, place).into())))
                    .collect();
                let look = (size.unwrap_or(6.), gap.unwrap_or(1.), round.unwrap_or(1.));
                paint::cells(self.grid, cells, *rows as usize, look, (widest, tallest))
            }
            Shape::Row {
                pieces,
                gap,
                width,
                spread,
            } => {
                self.within.any = true;
                let pieces = self.all(pieces, cx);
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(style::r(gap.unwrap_or(self.measures.gap)))
                    .when_some(*width, |d, w| d.w(style::r(w.min(widest))))
                    .when(*spread, |d| d.justify_between())
                    .when(*spread && width.is_none() && place == Place::Card, |d| {
                        d.self_stretch()
                    })
                    .children(pieces)
                    .into_any_element()
            }
            Shape::Column { pieces, gap } => {
                self.within.any = true;
                self.within.tight |= place == Place::Bar && pieces.len() > 1;
                let children = self.all(pieces, cx);
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(style::r(gap.unwrap_or(match place {
                        Place::Bar => 2.,
                        Place::Card => 4.,
                    })))
                    .children(children)
                    .into_any_element()
            }
            Shape::Stack { pieces } => {
                self.within.any = true;
                self.within.stack = true;
                let mut children = self.all(pieces, cx).into_iter();
                let first = children.next();
                div()
                    .flex_none()
                    .relative()
                    .children(first)
                    .children(children.map(|child| {
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(child)
                    }))
                    .into_any_element()
            }
        }
    }

    /// One of Chasm's own icons. A provider's logo looks as it does beside
    /// its plan meter, unless it is given a colour.
    fn named(
        &self,
        name: &str,
        color: Option<Paint>,
        size: Option<f32>,
        original: bool,
        turn: Option<Transformation>,
    ) -> AnyElement {
        let harness = match name {
            "agy" => Some(Harness::Agy),
            "claude" => Some(Harness::Claude),
            "codex" => Some(Harness::Codex),
            "opencode" => Some(Harness::OpenCode),
            "pi" => Some(Harness::Pi),
            _ => None,
        };
        let usual = match harness {
            Some(_) => self.measures.icon - 1.,
            None => self.measures.icon,
        };
        let side = style::r(size.unwrap_or(usual).min(self.measures.most.1));
        match harness {
            Some(harness) if (color.is_none() || original) && turn.is_none() => {
                let strength = match self.faint {
                    true => OUTDATED,
                    false => 1.,
                };
                let tone = style::alpha(style::faint(), strength);
                crate::harness::mark(harness, side, tone, svg::QUIET * strength)
            }
            _ => {
                let Some(glyph) = Icon::named(name) else {
                    return gpui::Empty.into_any_element();
                };
                icon(glyph, side, self.solid(color, ThemeColor::Muted))
                    .when_some(turn, |d, turn| d.with_transformation(turn))
                    .into_any_element()
            }
        }
    }

    /// The next SVG, if it could be drawn.
    fn drawing(&mut self) -> Option<&'a Drawn> {
        let ask = self.asks.next()?.as_ref()?;
        match self.view.kept.get(ask)? {
            Kept::Drawn(drawn) => Some(drawn),
            Kept::Refused | Kept::Skipped => None,
        }
    }

    /// An SVG's image, each of its pixels one of the display's.
    fn picture(&self, drawn: &Drawn) -> AnyElement {
        let (w, h) = extent(&drawn.image, self.grid);
        img(drawn.image.clone())
            .flex_none()
            .w(w)
            .h(h)
            .when(self.faint, |d| d.opacity(OUTDATED))
            .into_any_element()
    }
}

fn seconds(every: f32) -> Duration {
    Duration::try_from_secs_f32(every.max(0.1)).unwrap_or(Duration::from_secs(2))
}

/// How strong a picture is that nothing keeps up to date.
const OUTDATED: f32 = 0.45;

fn extent(image: &RenderImage, grid: Grid) -> (gpui::Pixels, gpui::Pixels) {
    let size = image.size(0);
    (grid.px(size.width.0 as f32), grid.px(size.height.0 as f32))
}

fn slot(side: Rems) -> Div {
    div()
        .flex_none()
        .size(side)
        .flex()
        .items_center()
        .justify_center()
}

/// A drawn icon in `color`, turned. GPUI turns only what it draws from SVG
/// text, and keeps each text it has drawn for good: past a number of
/// different ones, for programs that change what turns, new ones stand
/// still.
fn turning(drawn: &Drawn, grid: Grid, color: Hsla, turn: Transformation) -> AnyElement {
    thread_local! {
        static TURNED: RefCell<HashSet<Arc<[u8]>>> = RefCell::default();
    }
    const MOST: usize = 64;
    let (w, h) = extent(&drawn.image, grid);
    let outline = drawn.outline.as_ref().filter(|outline| {
        TURNED.with_borrow_mut(|turned| {
            turned.contains(*outline) || turned.len() < MOST && turned.insert((*outline).clone())
        })
    });
    match outline {
        Some(outline) => gpui::svg()
            .data(outline)
            .flex_none()
            .w(w)
            .h(h)
            .text_color(color)
            .with_transformation(turn)
            .into_any_element(),
        None => img(drawn.image.clone())
            .flex_none()
            .w(w)
            .h(h)
            .into_any_element(),
    }
}

/// A colour of the theme as an item names it, on `place`.
fn theme_color(color: ThemeColor, place: Place) -> Rgba {
    match color {
        ThemeColor::Background => match place {
            Place::Bar => style::panel(),
            Place::Card => style::panel2(),
        },
        ThemeColor::Text => style::text(),
        ThemeColor::Text2 => style::text2(),
        ThemeColor::Muted => style::muted(),
        ThemeColor::Faint => style::faint(),
        ThemeColor::Wash => style::wash(),
        ThemeColor::Accent => style::accent(),
        ThemeColor::Green => style::run(),
        ThemeColor::Orange => style::wait(),
        ThemeColor::Red => style::fail(),
        ThemeColor::Purple => style::merged(),
        ThemeColor::Claude => style::claude(),
    }
}

fn mixed(color: Color, place: Place) -> Rgba {
    let solid = match color.hue {
        Hue::Theme(color) => theme_color(color, place),
        Hue::Own(rgb) => gpui::rgb(rgb),
    };
    solid.opacity(f32::from(color.percent) / 100.)
}

/// `color`, a gradient's top one, or `usual` without one.
fn solid(color: Option<Paint>, usual: ThemeColor, place: Place) -> Rgba {
    color.map_or_else(
        || theme_color(usual, place),
        |paint| mixed(paint.color, place),
    )
}

/// `role` at `size` points, its line growing with it.
fn sized(role: Type, size: f32) -> Type {
    role.scaled(style::r(size.max(1.)).0 / role.size.0)
}

/// The number of a text that is a percentage, and whether it is short
/// enough to be given room for two digits.
fn figure(text: &str) -> Option<(&str, bool)> {
    let number = text.strip_suffix('%')?;
    let digits = number.trim_start_matches(['-', '+', '−']);
    let plain = |c: char| c.is_ascii_digit() || c == '.' || c == ',';
    (digits.starts_with(|c: char| c.is_ascii_digit()) && digits.chars().all(plain)).then(|| {
        (
            number,
            number.len() <= 3 && number.chars().all(|c| c.is_ascii_digit()),
        )
    })
}

/// The room a percentage takes in the bar, for two digits and its sign.
pub const PERCENT_ROOM: f32 = 24.;

/// An icon in one colour.
pub fn icon(icon: Icon, size: Rems, color: impl Into<Hsla>) -> gpui::Svg {
    crate::icons::icon(icon, size).text_color(color)
}

/// One line of text.
pub fn label(text: impl Into<SharedString>, color: impl Into<Hsla>) -> Div {
    div()
        .flex_none()
        .text_color(color.into())
        .child(text.into())
}

/// A percentage at the right of the room it is given: its sign is a unit,
/// smaller and quieter than its figure of `role`.
pub fn percentage(
    number: impl Into<SharedString>,
    role: Type,
    color: impl Into<Hsla>,
    cx: &App,
) -> Div {
    let sign = Type {
        size: Rems(role.size.0 * 0.82),
        ..role
    };
    div()
        .flex_none()
        .flex()
        .justify_end()
        .items_center()
        .text_color(color.into())
        .child(number.into())
        .child(div().ty_beside(sign, role, cx).opacity(0.7).child("%"))
}

/// A bar filled from the left by `share`, 0 to 1, for its holder to size.
pub fn meter(share: f32, fill: impl Into<Background>) -> Div {
    track().child(
        filling(fill)
            .top_0()
            .bottom_0()
            .left_0()
            .w(relative(share))
            .min_w(px(1.)),
    )
}

/// A [`meter`] filled from the bottom.
pub fn upright_meter(share: f32, fill: impl Into<Background>) -> Div {
    track().overflow_hidden().child(
        filling(fill)
            .bottom_0()
            .left_0()
            .right_0()
            .h(relative(share))
            .min_h(px(1.)),
    )
}

fn track() -> Div {
    div()
        .flex_none()
        .relative()
        .rounded(style::radius::R1_5)
        .bg(style::wash())
}

fn filling(fill: impl Into<Background>) -> Div {
    div()
        .absolute()
        .rounded(style::radius::R1_5)
        .bg(fill.into())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui::{
        AppContext as _, Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext,
        WindowVisibility, point,
    };

    use super::*;

    thread_local! {
        /// Whether [`run`] leaves its work in [`HELD`].
        pub static HOLDS: Cell<bool> = const { Cell::new(false) };
        pub static HELD: RefCell<Vec<Box<dyn FnOnce() + Send>>> = const { RefCell::new(Vec::new()) };
    }

    fn read(pieces: &str) -> Vec<Piece> {
        let line = format!(r#"{{"bar": [{pieces}]}}"#);
        let reading = chasm_model::status_bar::read(&line, &|_| Err("no files".into())).unwrap();
        assert!(reading.warnings.is_empty(), "{:?}", reading.warnings);
        reading.picture.bar
    }

    fn square(color: &str) -> String {
        format!(
            r#"{{"svg": "<svg viewBox='0 0 9 9'><rect width='9' height='9' fill='{color}'/></svg>"}}"#
        )
    }

    /// Two items side by side, each in a view of its own.
    struct Host {
        first: Entity<PictureView>,
        second: Entity<Second>,
    }

    struct Second(Rc<Cell<usize>>);

    impl Render for Second {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.0.set(self.0.get() + 1);
            div().size_full()
        }
    }

    impl Render for Host {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            window.set_rem_size(chasm_ui::theme::rem(cx));
            let mut half = div().size_full();
            let half = half.style().clone();
            div()
                .size_full()
                .flex()
                .items_start()
                .child(
                    div()
                        .flex_none()
                        .debug_selector(|| "picture".into())
                        .child(self.first.clone()),
                )
                .child(gpui::AnyView::from(self.second.clone()).cached(half))
        }
    }

    struct Stage<'a> {
        view: Entity<PictureView>,
        others: Rc<Cell<usize>>,
        cx: &'a mut VisualTestContext,
    }

    fn stage(place: Place, cx: &mut TestAppContext) -> Stage<'_> {
        cx.update(chasm_ui::theme::init);
        cx.update(|cx| cx.set_reduce_motion(false));
        let others = Rc::new(Cell::new(0));
        let counted = others.clone();
        let (host, cx) = cx.add_window_view(|_, cx| Host {
            first: cx.new(|cx| PictureView::new(place, cx)),
            second: cx.new(|_| Second(counted)),
        });
        cx.run_until_parked();
        let view = host.read_with(cx, |host, _| host.first.clone());
        Stage { view, others, cx }
    }

    impl Stage<'_> {
        fn show(&mut self, pieces: &str) {
            let pieces = read(pieces);
            self.view
                .update(self.cx, |view, cx| view.show(&pieces, false, cx));
            self.cx.run_until_parked();
        }

        fn bounds(&mut self) -> Bounds<Pixels> {
            self.cx.debug_bounds("picture").unwrap()
        }

        fn says(&self) -> String {
            self.view
                .read_with(self.cx, |view, _| words(&view.shown.pieces))
        }

        /// The image of the first SVG shown.
        fn image(&self) -> Option<Arc<RenderImage>> {
            self.view.read_with(self.cx, |view, _| {
                match view.kept.get(view.shown.asks.first()?.as_ref()?)? {
                    Kept::Drawn(drawn) => Some(drawn.image.clone()),
                    _ => None,
                }
            })
        }

        fn uploaded(&mut self, image: &RenderImage) -> bool {
            self.cx
                .update(|window, _| window.has_image_atlas_entry(image))
        }
    }

    #[gpui::test]
    fn nothing_makes_an_item_taller_than_the_bar_or_wider_than_its_share(cx: &mut TestAppContext) {
        let mut stage = stage(Place::Bar, cx);
        stage.show("");
        assert_eq!(stage.bounds().size.width, px(0.));
        for zoom in [0.75, 1., 2.] {
            stage.cx.update(|_, cx| chasm_ui::theme::set_zoom(zoom, cx));
            for greedy in [
                r#""81%""#.to_owned(),
                r#"{"text": "tall", "size": 500}"#.to_owned(),
                r#"{"icon": "memory", "size": 500}"#.to_owned(),
                r#"{"dot": "green", "size": 500}"#.to_owned(),
                r#"{"ring": 0.5, "size": 500}"#.to_owned(),
                r#"{"meter": 0.5, "width": 500, "height": 500}"#.to_owned(),
                r#"{"graph": [1, 2], "width": 500, "height": 500}"#.to_owned(),
                r#"{"cells": ["green", "red"], "rows": 2, "size": 500, "gap": 500}"#.to_owned(),
                r#"{"column": ["a", "b", "c", "d"], "gap": 500}"#.to_owned(),
                square("#fff"),
                r#"{"text": "long", "width": 600, "id": "x"}"#.to_owned(),
            ] {
                stage.show(&greedy);
                let size = stage.bounds().size;
                assert_eq!(size.height, px(20. * zoom), "{greedy} at {zoom}");
                assert!(size.width <= px(240. * zoom + 1.), "{greedy} at {zoom}");
            }
        }
    }

    #[gpui::test]
    fn a_click_tells_the_innermost_piece_once(cx: &mut TestAppContext) {
        for place in [Place::Bar, Place::Card] {
            let mut stage = stage(place, cx);
            let clicked = Rc::new(RefCell::new(Vec::new()));
            let _heard = stage.cx.update(|_, cx| {
                let clicked = clicked.clone();
                cx.subscribe(&stage.view, move |_, Clicked { id }, _| {
                    clicked.borrow_mut().push(id.clone())
                })
            });
            stage.show(r#"{"text": "Wake", "id": "wake"}"#);
            let at = stage.bounds().center();
            let left = point(stage.bounds().left() + px(10.), at.y);
            stage.cx.simulate_click(left, Modifiers::default());
            assert_eq!(*clicked.borrow(), ["wake"]);

            // In a card only the outer one is a button.
            stage.show(r#"{"row": [{"text": "Wake it", "id": "in"}], "id": "out"}"#);
            stage.cx.simulate_click(left, Modifiers::default());
            let heard = match place {
                Place::Bar => "in",
                Place::Card => "out",
            };
            assert_eq!(*clicked.borrow(), ["wake", heard]);
            stage.show(r#""Asleep""#);
            stage.cx.simulate_click(left, Modifiers::default());
            assert_eq!(clicked.borrow().len(), 2);
        }
    }

    #[gpui::test]
    fn a_picture_waits_for_its_drawings_and_frees_the_ones_before(cx: &mut TestAppContext) {
        let mut stage = stage(Place::Bar, cx);
        stage.show(&format!(r#"{}, "one""#, square("var(--green)")));
        assert_eq!(stage.says(), "one");
        let one = stage.image().unwrap();
        assert!(stage.uploaded(&one));

        HOLDS.set(true);
        stage.show(&format!(r#"{}, "two""#, square("var(--red)")));
        assert_eq!(stage.says(), "one", "the text went ahead of its drawing");
        // Newer ones wait their turn, and all but the newest are left out.
        stage.show(r#""three""#);
        stage.show(r#""four""#);
        assert_eq!(stage.says(), "one");
        assert!(stage.uploaded(&one), "the old drawing went early");
        HOLDS.set(false);
        HELD.take().into_iter().for_each(|work| work());
        stage.cx.run_until_parked();
        assert_eq!(stage.says(), "four");
        assert!(!stage.uploaded(&one));
        stage
            .view
            .read_with(stage.cx, |view, _| assert!(view.kept.is_empty()));
    }

    #[gpui::test]
    fn a_drawing_that_hangs_is_given_up_and_nothing_piles_up(cx: &mut TestAppContext) {
        let mut stage = stage(Place::Bar, cx);
        HOLDS.set(true);
        stage.show(&format!(r#"{}, "slow""#, square("#111")));
        assert_eq!(stage.says(), "");
        stage.cx.executor().advance_clock(PATIENCE);
        stage.cx.run_until_parked();
        assert_eq!(stage.says(), "slow");
        assert!(stage.image().is_none());

        // The next ones don't start another beside it, or wait.
        stage.show(&format!(r#"{}, "next""#, square("#222")));
        assert_eq!(stage.says(), "next");
        assert_eq!(HELD.with_borrow(Vec::len), 1);

        // Once it is done, what was left out is drawn after all.
        HOLDS.set(false);
        HELD.take().into_iter().for_each(|work| work());
        stage.cx.run_until_parked();
        assert!(stage.image().is_some());
    }

    #[gpui::test]
    fn drawings_follow_the_theme_and_the_text_size(cx: &mut TestAppContext) {
        use chasm_config::{ThemeId, ThemeSetting};
        let mut stage = stage(Place::Bar, cx);
        let theme = |stage: &mut Stage, id| {
            stage.cx.update(|_, cx| {
                chasm_ui::theme::set_theme_config(ThemeSetting::Fixed(id), id, id, cx)
            });
            stage.cx.run_until_parked();
        };
        theme(&mut stage, ThemeId::Default);
        stage.show(&square("var(--green)"));
        let middle = |stage: &Stage| {
            let image = stage.image().unwrap();
            let bytes = image.as_bytes(0).unwrap();
            let px = &bytes[bytes.len() / 2..][..4];
            (u32::from_be_bytes([px[2], px[1], px[0], px[3]]), image)
        };
        let (color, dark) = middle(&stage);
        assert_eq!(color, svg::bytes(style::run()));
        theme(&mut stage, ThemeId::CatppuccinLatte);
        let (color, light) = middle(&stage);
        assert_eq!(color, svg::bytes(style::run()));
        assert_ne!(dark, light);
        assert!(!stage.uploaded(&dark));

        let before = light.size(0);
        stage.cx.update(|_, cx| chasm_ui::theme::set_zoom(2., cx));
        stage.cx.run_until_parked();
        let after = stage.image().unwrap().size(0);
        assert_eq!(after.height.0, before.height.0 * 2);
    }

    #[gpui::test]
    fn one_item_changing_or_moving_leaves_what_is_beside_it_alone(cx: &mut TestAppContext) {
        let mut stage = stage(Place::Bar, cx);
        stage.show(r#""1%""#);
        let before = stage.others.get();
        for n in 2..12 {
            stage.show(&format!(r#""{n}%""#));
        }
        assert_eq!(stage.others.get(), before);

        let frames = Rc::new(Cell::new(0));
        let _count = stage.cx.update(|_, cx| {
            let frames = frames.clone();
            cx.observe(&stage.view, move |_, _| frames.set(frames.get() + 1))
        });
        let second = |stage: &mut Stage| {
            frames.set(0);
            for _ in 0..60 {
                stage
                    .cx
                    .executor()
                    .advance_clock(Duration::from_micros(1_000_000 / 60));
                stage.cx.run_until_parked();
            }
            frames.get()
        };
        // Another width moves the neighbour, once.
        stage.show(r#"{"icon": "refresh", "spin": 2}, {"dot": "red", "pulse": 2}"#);
        let before = stage.others.get();
        assert!((15..=31).contains(&second(&mut stage)));
        assert_eq!(stage.others.get(), before, "a turn drew its neighbour");

        stage.cx.update(|_, cx| cx.set_reduce_motion(true));
        second(&mut stage);
        assert_eq!(second(&mut stage), 0, "it moves with reduced motion");
        stage.cx.update(|_, cx| cx.set_reduce_motion(false));
        stage.show(r#""still""#);
        second(&mut stage);
        assert_eq!(second(&mut stage), 0, "a still picture draws again");

        stage.show(r#"{"dot": "red", "pulse": 2}"#);
        assert!(second(&mut stage) > 5);
        stage
            .cx
            .simulate_visibility_change(WindowVisibility::Hidden);
        second(&mut stage);
        assert_eq!(second(&mut stage), 0, "it moves out of sight");
        stage
            .cx
            .simulate_visibility_change(WindowVisibility::Visible);
        assert!(second(&mut stage) > 5, "it stays still once shown again");
    }

    #[test]
    fn a_percentage_is_a_plain_number_and_its_sign() {
        assert_eq!(figure("81%"), Some(("81", true)));
        assert_eq!(figure("100%"), Some(("100", true)));
        assert_eq!(figure("12.5%"), Some(("12.5", false)));
        assert_eq!(figure("-3%"), Some(("-3", false)));
        for text in ["81", "%", "about 5%", "x%", "5 %"] {
            assert_eq!(figure(text), None, "{text}");
        }
    }
}
