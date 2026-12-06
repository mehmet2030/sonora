use std::rc::Rc;

use crate::chrome::Chrome;
use crate::shared::menus::{Item, ItemMenu};
use gpui::accesskit::Role;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Entity, MouseDownEvent, Pixels, Point, Render, ScrollHandle,
    WeakEntity, Window, div, linear_color_stop, linear_gradient, px, relative,
};
use i18n::t;
use music::GenreItem;
use state::{Home, Network, Playback, Sonora};
use ui::{ActiveTheme as _, Artwork, Lazy, Mode, Popup, Scrollbar, Scroller};

use crate::shared::picks::{Picks, Shape};
use crate::shared::shelves::Shelves;
use crate::shared::tracks::{PlaybackStatus, playback_status};
use crate::shared::trouble;

const STEADY: Pixels = px(0.5);
/// How tall the playing cover's wash behind the top of the home page stands.
const WASH_HEIGHT: Pixels = px(420.);
/// How much of the page's colour lies over the wash, so the sections over it stay readable.
const WASH_DIM: f32 = 0.35;
/// The blur over the wash's cover, enough to leave only its colours.
const WASH_BLUR: Pixels = px(48.);
/// Where down the wash the page's colour starts to deepen towards solid.
const WASH_HOLD: f32 = 0.5;

pub(crate) struct HomeView {
    home: Entity<Home>,
    playback: Entity<Playback>,
    playback_status: PlaybackStatus,
    shelves: Entity<Shelves>,
    width: Pixels,
    quick_picks: Pager,
    scrollbar: Entity<Scrollbar>,
    /// The submenu state of a track's context menu.
    menus: ItemMenu,
    context_menu: Option<(Item, Point<Pixels>)>,
}

#[derive(Default)]
struct Pager {
    columns: usize,
    page: usize,
}

impl Pager {
    fn fit(&mut self, columns: usize, pages: usize) -> usize {
        if self.columns != columns {
            self.columns = columns;
            self.page = 0;
        }
        self.page = self.page.min(pages.saturating_sub(1));
        self.page
    }
}

impl HomeView {
    pub(crate) fn new(
        home: Entity<Home>,
        playback: Entity<Playback>,
        cx: &mut Context<Self>,
    ) -> Self {
        let me = cx.entity_id();
        let playlist_scrollbar = cx.new(|_| Scrollbar::inset().watching(me));
        let menus = ItemMenu::new(playlist_scrollbar, cx);

        cx.observe(&home, |this, _, cx| {
            this.menus.reset(cx);
            this.context_menu = None;
            cx.notify();
        })
        .detach();
        let chrome = Chrome::entity(cx);
        cx.observe(&chrome, |_, _, cx| cx.notify()).detach();

        let library = Sonora::global(cx).library.clone();
        cx.observe(&library, |_, _, cx| cx.notify()).detach();

        let shelves = cx.new(|_| Shelves::new("home-shelf", me, playback.clone()));
        cx.observe(&shelves, |_, _, cx| cx.notify()).detach();

        let current_playback = playback_status(&playback, cx);
        cx.observe(&playback, |this, playback, cx| {
            let current = playback_status(&playback, cx);
            if this.playback_status != current {
                this.playback_status = current;
                cx.notify();
            }
        })
        .detach();

        Self {
            home,
            playback,
            playback_status: current_playback,
            shelves,
            width: Pixels::ZERO,
            quick_picks: Pager::default(),
            scrollbar: cx.new(|_| Scrollbar::new(ScrollHandle::new()).watching(me)),
            menus,
            context_menu: None,
        }
    }

    /// Tells the feed whether this page is the one on screen, so it lands changes to what is
    /// drawn only while nobody is looking.
    pub(crate) fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        self.home
            .update(cx, |home, cx| home.set_visible(visible, cx));
    }

    /// Fetches the feed and the library it mixes from again.
    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        self.home.update(cx, |home, cx| home.refresh(cx));
    }

    /// Whether Quick picks or the shelves are still on their way.
    pub(crate) fn is_loading(&self, cx: &App) -> bool {
        let home = self.home.read(cx);
        home.is_loading(cx) || home.is_feeding()
    }

    /// The Quick picks deck, the one deck on the page: what the provider lists as played lately
    /// and its picks after them, a skeleton while they are on their way.
    fn quick_picks(&mut self, width: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let items = self.home.read(cx).quick_picks();
        let shape = Shape::new(width, items.len());
        let pages = shape.pages;
        let page = self.quick_picks.fit(shape.columns, shape.pages);
        let opened = items.clone();
        let home = cx.entity().downgrade();

        Picks::mixed("quick-picks", items, self.playback.clone(), width, page)
            .title("home-quick-picks")
            .vacancy("home-quick-picks-empty")
            .loading(self.home.read(cx).is_loading(cx))
            .on_previous(cx.listener(|this, _, _, cx| {
                this.quick_picks.page = this.quick_picks.page.saturating_sub(1);
                this.context_menu = None;
                cx.notify();
            }))
            .on_next(cx.listener(move |this, _, _, cx| {
                this.quick_picks.page = (this.quick_picks.page + 1).min(pages.saturating_sub(1));
                this.context_menu = None;
                cx.notify();
            }))
            .on_context_menu(move |place, event, _, cx| {
                open_item_menu(&home, &opened, place, event, cx);
            })
            .into_any_element()
    }

    /// The page home shows in place of its shelves: the No connection state the moment the
    /// network is gone, since every row here comes from the provider, and the reason its feed
    /// failed otherwise. Asking for the feed again is the retry, and it starts the pauses
    /// between tries over.
    fn failure(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if self.home.read(cx).is_local(cx) {
            return None;
        }
        let reason = match Network::lost(cx) {
            true => None,
            false => Some(self.home.read(cx).error()?.to_owned()),
        };
        let home = self.home.clone();

        Some(
            trouble::lost(
                "home-lost",
                t!("trouble-not-loaded"),
                reason.as_deref(),
                move |_, _, cx| {
                    home.update(cx, |home, cx| home.retry(cx));
                },
                cx,
            )
            .size_full()
            .into_any_element(),
        )
    }
}

impl Render for HomeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = Sonora::global(cx).session.read(cx);
        if session.local_only() && session.local_paths().is_empty() && !session.scanning() {
            return div()
                .size_full()
                .child(crate::shared::local::unconfigured("home-local-folder", cx))
                .into_any_element();
        }
        if let Some(failure) = self.failure(cx) {
            return div()
                .id("home-failure")
                .role(Role::Alert)
                .size_full()
                .child(failure)
                .into_any_element();
        }

        let theme = *cx.theme();
        // The side padding sits on whole pixels, so Quick picks and the shelves under it are
        // laid out from one width and end on the same pixel at either side.
        let margin = Chrome::margin(window, cx);
        let pad = window.pixel_snap(theme.metrics.inset + margin);
        let shift = Chrome::shift(margin, window, cx);
        let available = (Chrome::content(window, cx) - pad * 2.).max(ui::MIN_CONTENT);
        if (available - self.width).abs() >= STEADY {
            self.width = available;
        }
        let context_menu = self.context_menu.clone().map(|(item, position)| {
            let menu = item.menu(&self.menus, self.playback.clone(), false, cx);
            Popup::new(position, menu).on_close(cx.listener(|this, _, _, cx| {
                this.context_menu = None;
                cx.notify();
            }))
        });

        let view = cx.entity();
        let picks = Lazy::new("home-quick-picks", move |_, cx| {
            view.update(cx, |this, cx| this.quick_picks(available, cx))
        });
        let sections = self.home.read(cx).sections();
        let feeding = self.home.read(cx).is_feeding();
        let width = self.width;
        let bento = Sonora::global(cx).settings.read(cx).bento();
        // The playing cover washed behind the top of the page, fading out down it.
        let wash = self
            .playback
            .read(cx)
            .shown_track(cx)
            .and_then(|track| track.cover.clone());
        let shelves = self
            .shelves
            .update(cx, |shelves, cx| match sections.is_empty() && feeding {
                true => shelves.pending(width, window, cx),
                false => vec![shelves.render(sections, Mode::Grid, bento, width, window, cx)],
            });

        Scroller::new("home-page", &self.scrollbar)
            .hold()
            .bottom_inset(crate::chrome::Chrome::track_bottom(cx))
            .top_inset(crate::chrome::Chrome::sheet_corners(cx).top_right)
            .py(theme.metrics.inset)
            .pl(pad + shift)
            .pr(pad - shift)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_8()
                    .relative()
                    .when_some(wash, |column, cover| {
                        column.child(
                            div()
                                .absolute()
                                .top(-theme.metrics.inset)
                                .left(-pad)
                                .right(-pad)
                                .h(WASH_HEIGHT)
                                .child(wash_behind(cover, available + pad * 2., theme)),
                        )
                    })
                    .child(match bento {
                        true => ui::bento(
                            div()
                                .p(ui::BENTO_PAD)
                                .child(ui::held("home-quick-picks", picks)),
                            cx,
                        )
                        .into_any_element(),
                        false => ui::held("home-quick-picks", picks).into_any_element(),
                    })
                    .children(shelves),
            )
            .when_some(context_menu, |this, menu| this.child(menu))
            .into_any_element()
    }
}

/// The playing cover washed behind the top of the home page, blurred to its colours and
/// dimmed so the sections over it stay readable, fading out down the page.
fn wash_behind(cover: String, width: Pixels, theme: ui::Theme) -> impl IntoElement {
    // Every copy reaches past the box by twice the blur, so no blur pulls in the
    // transparent edge, and the picture is centred in the box.
    let spread = WASH_BLUR * 2.;
    div()
        .absolute()
        .inset_0()
        .overflow_hidden()
        .child(
            Artwork::new(Some(cover))
                .size(width + spread)
                .wide(WASH_HEIGHT + spread)
                .overlay()
                .absolute()
                .left(relative(0.5))
                .ml(-(width / 2. + WASH_BLUR))
                .top(-WASH_BLUR)
                .blur(WASH_BLUR),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .bg(theme.background.opacity(WASH_DIM))
                .child(div().absolute().inset_0().bg(linear_gradient(
                    180.,
                    linear_color_stop(theme.background.opacity(0.), WASH_HOLD),
                    linear_color_stop(theme.background.opacity(1.), 1.),
                ))),
        )
}

fn open_item_menu(
    home: &WeakEntity<HomeView>,
    items: &Rc<Vec<GenreItem>>,
    place: usize,
    event: &MouseDownEvent,
    cx: &mut gpui::App,
) {
    let Some(item) = items.get(place).and_then(Item::of) else {
        return;
    };
    let Some(home) = home.upgrade() else {
        return;
    };
    home.update(cx, |this, cx| {
        this.menus.reset(cx);
        this.context_menu = Some((item, event.position));
        cx.notify();
    });
}
