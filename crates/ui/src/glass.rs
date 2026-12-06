use gpui::prelude::*;
use gpui::{App, Hsla, Pixels, px};

use crate::theme::ActiveTheme as _;

/// How much of the popover colour a glass control keeps over what it blurs.
pub const GLASS_FILL: f32 = 0.2;
/// How hard a glass control blurs what is behind it.
pub const GLASS_BLUR: Pixels = px(8.);
/// How faint a menu's fill is at full glass strength, and how much of it the strength adds.
/// Menus stay much clearer than bars, the way Fluent themes do: a menu at full strength
/// keeps only a quarter of its colour over the blur behind it.
const MENU_FILL_BASE: f32 = 0.05;
const MENU_FILL_STRENGTH: f32 = 0.2;
/// Below this strength a menu snaps to nearly opaque instead of staying faintly see-through,
/// since a faint fill over busy content leaves its text unreadable.
const MENU_FLOOR: f32 = 0.3;
const MENU_FLOOR_FILL: f32 = 0.9;
/// How much of a bar's base colour the glass strength thins away: a bar at full strength
/// keeps a little over half of it, denser than any menu.
const BAR_THIN: f32 = 0.45;
/// How far the player bar's tint mixes towards the popover colour: a quarter at no strength,
/// a little over half at full strength.
const BAR_TINT_BASE: f32 = 0.25;
const BAR_TINT_STRENGTH: f32 = 0.3;
/// Raised surfaces retain contrast even over bright artwork, while a faint backdrop remains visible.
const POPOVER_FILL: f32 = 0.82;
/// How far a frosted bar mixes what passes under it towards the popover colour, how far it
/// blurs it and how much it saturates it first. The fill and the blur are thicker than a
/// menu's, since a bar sits over the page for good and its text has to read over whatever
/// scrolls by. The saturation lets the colours under the fill come through as a glow, so the
/// bar still reads as glass.
const BAR_FILL: f32 = 0.7;
const BAR_BLUR: Pixels = px(18.);
const BAR_SATURATION: f32 = 1.8;

/// Whether a surface that only frosts for the look of it should frost at all. A backdrop blur
/// is the priciest thing the renderer does per frame, so the setting turns those off and each
/// one falls back to a flat fill. The settings header and the fullscreen chrome frost whatever
/// it answers: their haze is what keeps text readable over the content passing under it.
pub fn blurring(cx: &App) -> bool {
    cx.theme().blur
}

/// How strong the liquid glass reads, from faint to dense. 0 keeps the lightest fill and
/// blur, 1 the heaviest.
pub fn glass_strength(cx: &App) -> f32 {
    cx.theme().glass_intensity.clamp(0., 1.)
}

/// Whether chrome wears liquid glass. Sites that paint a surface read it through `liquid`
/// rather than reaching for the theme field, so every site asks the same question.
pub fn liquid_glass(cx: &App) -> bool {
    cx.theme().liquid_glass
}

/// How much of its colour a menu keeps over the blur behind it at `strength`: faint at full
/// strength, and nearly opaque below the floor, where a faint fill would leave its text
/// unreadable over whatever passes behind it.
fn menu_fill(strength: f32) -> f32 {
    match strength < MENU_FLOOR {
        true => MENU_FLOOR_FILL,
        false => MENU_FILL_BASE + MENU_FILL_STRENGTH * strength,
    }
}

/// Styles an element as frosted glass: a faint popover fill over a hard blur of
/// whatever it floats on. Over a flat colour the blur shows nothing, so the fill is all
/// that separates the control from the page there. A site the blur setting reaches asks
/// `blurring` before calling this, since the thin fill needs the wash to read. While
/// liquid glass is on, the fill follows its strength — much fainter than a bar's, and
/// snapping to nearly opaque below the floor where a faint fill would leave text unreadable
/// — instead of the fixed glass constants.
pub fn glass<E: Styled>(element: E, cx: &App) -> E {
    let theme = cx.theme();
    match theme.liquid_glass {
        true => {
            let strength = glass_strength(cx);
            element
                .bg(theme.popover.opacity(menu_fill(strength)))
                .backdrop_blur(px(4. + 20. * strength))
        }
        false => element
            .bg(theme.popover.opacity(GLASS_FILL))
            .backdrop_blur(GLASS_BLUR),
    }
}

/// Styles a chrome surface as liquid glass while the setting is on: the base colour thinned
/// by the glass strength over a blur of what passes behind it. A bar keeps a little over half
/// of its colour at full strength, denser than any menu. With the setting off it is
/// the plain base colour, so a site calls this in place of its own fill.
pub fn liquid<E: Styled>(element: E, cx: &App, base: Hsla) -> E {
    let theme = cx.theme();
    match theme.liquid_glass {
        true => {
            let strength = glass_strength(cx);
            element
                .bg(base.opacity(1. - BAR_THIN * strength))
                .backdrop_blur(px(4. + 20. * strength))
        }
        false => element.bg(base),
    }
}

/// The fill shared by context menus and raised translucent panels. With blur disabled it
/// becomes opaque, since there is no wash behind the text to preserve its contrast. While
/// liquid glass is on it follows the menu curve: faint at full strength, nearly opaque
/// below the floor.
pub fn popover_fill(cx: &App) -> Hsla {
    let theme = cx.theme();
    match blurring(cx) {
        true => match theme.liquid_glass {
            true => theme.popover.opacity(menu_fill(glass_strength(cx))),
            false => theme.popover.opacity(POPOVER_FILL),
        },
        false => theme.popover,
    }
}

/// Gives a raised panel the same fill, foreground and backdrop blur as a context menu.
pub fn popover_surface<E: Styled>(element: E, cx: &App) -> E {
    let element = element
        .bg(popover_fill(cx))
        .text_color(cx.theme().popover_foreground);
    match blurring(cx) {
        true => frost_at(element, cx),
        false => element,
    }
}

/// Styles chrome that stays over scrolling content, the player bar and a table's head: a wide,
/// saturated blur mixed most of the way to the popover colour at the window's own opacity. On a
/// see-through window the bar then hides most of what scrolls under it, and over the page's own
/// ground lets the desktop through as much as the page does. Artwork under it hides the desktop
/// itself, and the bar keeps a little of that density there, as glass would. The caller asks
/// `blurring` first, since without the blur the text would sit on the bare page.
pub fn bar_surface<E: Styled>(element: E, cx: &App) -> E {
    let theme = cx.theme();
    match theme.liquid_glass {
        true => {
            let strength = glass_strength(cx);
            element
                .backdrop_blur(px(10. + 18. * strength))
                .backdrop_saturate(BAR_SATURATION)
                .backdrop_tint(
                    theme.popover.opacity(theme.opacity),
                    BAR_TINT_BASE + BAR_TINT_STRENGTH * strength,
                )
        }
        false => element
            .backdrop_blur(BAR_BLUR)
            .backdrop_saturate(BAR_SATURATION)
            .backdrop_tint(theme.popover.opacity(theme.opacity), BAR_FILL),
    }
}

/// Blurs what is behind an element by the glass width and nothing more, for a hover fill
/// that is already translucent. Only hovers that float over real content go through it;
/// on flat paint the blur shows nothing, so those stay plain fills. The caller asks
/// `blurring` first, since this one has no theme to read.
pub fn frost<E: Styled>(element: E) -> E {
    element.backdrop_blur(GLASS_BLUR)
}

/// Blurs what is behind an element by the glass width, scaled by the liquid glass strength
/// while it is on. The caller asks `blurring` first, as with `frost`.
pub fn frost_at<E: Styled>(element: E, cx: &App) -> E {
    match cx.theme().liquid_glass {
        true => element.backdrop_blur(px(4. + 20. * glass_strength(cx))),
        false => frost(element),
    }
}

/// The padding inside a bento box, and the room between two of them.
pub const BENTO_PAD: Pixels = px(12.);
/// How round a bento box's corners are.
pub const BENTO_RADIUS: Pixels = px(20.);

/// Styles an element as a bento box: its own rounded surface with a gap around it.
/// The secondary surface thinned to liquid glass while the look is on, so a card over a
/// wash or a picture frosts instead of sitting flat on it. It sets no text colour, so the
/// content inside keeps the page's own colours.
pub fn bento<E: Styled + ParentElement>(element: E, cx: &App) -> E {
    let theme = cx.theme();
    liquid(
        element
            .rounded(BENTO_RADIUS)
            .border_1()
            .border_color(theme.border),
        cx,
        theme.secondary,
    )
}
