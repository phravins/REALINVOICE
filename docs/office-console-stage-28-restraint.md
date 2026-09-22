# Office Console — Stage 28 (chevrons where they earn it, and a footer that stays)

Stage 27 put a chevron on everything. That was wrong, and the correction is the point of
this stage.

## What a chevron promises

A chevron says *the thing behind me is optional*. Spend one on something the user needs
every single time and it stops being progressive disclosure — it is a click nobody asked
for. Worse, a screen where everything folds teaches that nothing is worth reading, because
the chevrons stop meaning anything at all.

So the rule is now explicit, and written into the stylesheet beside the component:

> **A section folds when most people, most of the time, do not need what is inside it.
> Everything else gets the heading and the rule and stays open.**

| | Folds | Why |
| --- | --- | --- |
| Customer | **no** | you answer it on every bill |
| Items | **no** | it is the thing being worked on |
| Payment | **no** | every bill is paid somehow |
| Discount | yes | four bills in five carry none |
| Grand Total breakdown | yes | the headline is always shown; the working rarely is |
| Item form — Pricing, Stock | **no** | both are part of filling in one form |
| Settings — all six | yes | a settings page is "go to the one thing you came for" |

That takes the count from twelve chevrons to seven, and the five that went were the ones on
the screen a cashier uses all day.

The heads that stayed open lose the button and keep everything else — title, rule, and the
running summary on the right. `.section-head-static` is a label, not a control, so it does
not highlight on hover either: a thing that lights up under the pointer and then does
nothing is worse than a thing that does not light up.

## Folding now moves

`hidden` cannot be animated. It is `display: none`, and there is nothing between none and
block to tween — so every fold in stage 27 blinked.

A shut body now keeps its box and loses its height instead, and `inert` does the job
`hidden` was doing: out of the tab order, away from a screen reader. Both directions
measure the real height and animate from or to it, so nothing is clipped by a guess at how
tall a price list might get, and the height is released back to `auto` once the transition
ends — a section that is opened and then grows a row must be free to grow.

`prefers-reduced-motion` turns the tween off and keeps the states. Restoring folds on a
pane change is instant too: six sections tweening open on arrival looks like the screen is
assembling itself.

## The total stays on screen

Every till worth using keeps the running total in sight. This one did not: a bill of five
lines pushed the figure — and the button that ends the sale — off the bottom, so the number
a customer was about to be told had to be scrolled to.

The billing pane now splits into a scrolling body and a strip under it that does not move.
The lines scroll; **Grand Total and Print & Lock never do.**

### Why it is a split and not `position: sticky`

Sticky was the obvious answer and it did nothing, twice. The reason turned out to be three
levels up:

```html
<div class="flex min-h-screen ...">   <!-- the shell -->
```

`min-h-screen`, not `h-screen`. The shell was free to grow past the window, so the **body**
was the scroller and `main`'s own `overflow-y-auto` never engaged — which also meant the
sticky header at the top of every screen had never been doing anything either. With no
scrolling ancestor, a sticky footer has nothing to stick to.

The shell is now `h-screen overflow-hidden` and `main` scrolls, as the markup had assumed
all along. The billing pane owns its scroll on top of that (`min-height: 0` is what lets a
flex item shrink below its content at all), and the footer is a plain sibling that cannot
be scrolled away by construction rather than by a property that has to be argued with.

Fixing the shell fixed the header everywhere as a side effect: the top bar and the sidebar
now stay put on every long screen instead of scrolling off.

## What was checked in the running app

- Five-line bill: the lines scroll, the total and the button stay.
- The saved invoice locks with the footer in place, actions gone, total still shown.
- The Discount fold opens and shuts on the transition, and still opens itself when a
  discount is set.
- Settings folds expand to full height with nothing clipped.
- Customer, Items and Payment have no chevron and no hover highlight.
- Inventory, Reports, Quotations and Settings all scroll correctly under the new shell.
- Light and dark.

`cargo fmt`, clippy, the full test suite and `node --check` all clean. No Rust changed.
