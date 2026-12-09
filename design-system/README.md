# RealInvoice design system

RealInvoice is **one product with two runtimes**:

| | REALINVOICE-WEB | Office Console |
| --- | --- | --- |
| Language | Elixir | Rust |
| Framework | Phoenix LiveView | Tauri v2 |
| Renders from | HEEx | plain HTML + `app.js` |
| Repository | `phravins/REALINVOICE-WEB` | `phravins/REALINVOICE` |

Everything in that table is an implementation detail. **The runtime is the only thing
allowed to differ.** A cashier trained on one has to recognise the other on sight, and a
figure has to read the same in both.

These two files are how that is enforced.

```
design-system/
  tokens.css      every colour, radius, rail width and type step — the literal values
  components.css  the shell, panel, table, button, field, tag and state components
```

## The rule

> **Neither repository may define a colour, a radius, a control height or a type step of
> its own.** They are declared here once and consumed by both. A runtime maps its own
> framework's variables *onto* these — never the reverse.

```css
/* desktop — daisyUI */            /* web — shadcn / SaladUI */
--color-base-100: var(--color-surface);   --card:       var(--color-surface);
--color-base-200: var(--color-subtle);    --background: var(--color-subtle);
--color-base-300: var(--color-line);      --border:     var(--color-line);
--color-base-content: var(--color-ink);   --foreground: var(--color-ink);
--color-primary: var(--color-brand);      --primary:    var(--color-brand);
```

Written that way round, a change here reaches both apps, and neither can drift.

## How each runtime imports it

**Desktop** — `desktop/assets/css/app.css`, compiled by `tools/build-css.sh`:

```css
@import "tailwindcss" source(none);
@source "../../frontend/index.html";
@source "../../frontend/app.js";
@source "../../frontend/ui.js";

@import "../../../design-system/tokens.css";
@import "../../../design-system/components.css";
```

**Web** — `assets/css/app.css`, after `salad_ui.css` and before `invoice.css`:

```css
@import "tailwindcss" source(none);
@source "../../lib/realinvoice_cloud_web";

@import "../../../design-system/tokens.css";
@import "../../../design-system/components.css";
@import "./realinvoice-daisy-bridge.css";  /* maps shadcn vars onto the tokens */
@import "./invoice.css";                    /* printed document — must stay last */
```

The two files are byte-identical in both repositories. Keep them so: vendor them with a
subtree, a submodule or a sync script, but never hand-edit one copy.

> **The printed invoice is out of scope.** `invoice.css`, `invoice_document.ex` and
> `receipt_voucher.ex` own the paper. A bill on paper is black ink on white and is not
> themed, so nothing here may leak into it — which is why the import above puts it last.

## The vocabulary

Four surfaces, back to front. Canvas is the desk; a panel sits on it.

| Token | Light | Dark | What it is |
| --- | --- | --- | --- |
| `--color-canvas` | `#f3f3f3` | `#141414` | behind everything; the sidebar sits on it |
| `--color-surface` | `#ffffff` | `#1b1b1b` | the panel, inputs, menus |
| `--color-subtle` | `#fafafa` | `#1d1d1d` | table footers, quiet fills |
| `--color-hover` | `#f1f1f1` | `#222222` | hover and selected |
| `--color-press` | `#ebebeb` | `#272727` | pressed, sidebar hover |

Four inks, because that is how many distinctions a dense screen can carry.

| Token | Light | Dark | What it is |
| --- | --- | --- | --- |
| `--color-ink` | `#333333` | `#ebebeb` | what the row says |
| `--color-ink-2` | `#666666` | `#b3b3b3` | what labels it |
| `--color-ink-3` | `#999999` | `#818181` | what heads the column |
| `--color-ink-4` | `#b3b3b3` | `#666666` | placeholders, disabled |

Three hairlines: `--color-line` (default), `--color-line-strong` (input borders),
`--color-line-soft` (cell dividers).

**One colour that is not grey.** `--color-brand` is OSWORKS rust, `#c1571f`. It marks the
action a screen exists for and nothing else — a second accent would make the first mean
nothing. Dark gets a lighter cast of the same hue (`#e0763a`) rather than the same hex,
because rust at full strength on near-black is muddy and fails contrast.

`--color-pos` is money in, `--color-neg` money out and anything destructive,
`--color-warn` a thing that needs attention but is not wrong.

### Metrics

One set of numbers, so moving between the two does not mean re-learning where things are.

| Token | Value |
| --- | --- |
| `--sidebar-w` | `232px` |
| `--topbar-h` | `52px` |
| `--control-h` / `--control-h-sm` | `32px` / `28px` |
| `--row-h` / `--row-head-h` | `36px` / `34px` |
| `--ri-radius-sm` / `--ri-radius-md` | `4px` / `8px` |

### Type

Inter, 13px body. The steps are Twenty CRM's, declared in rem against a 16px root so
neither runtime has to convert: **11 / 12 / 13 / 16 / 20 / 24**. Line height is 1.5 for
anything read in quantity and 1.1 for display sizes.

## Page anatomy

Both runtimes build a screen the same way, from the outside in:

```
.app-shell                      grid: sidebar | main
  .sidebar                      on canvas, no border, no white
    .workspace-btn              brand + node
    .nav-section                a caps label
    .nav-item[.is-active]       a row; the active one lifts onto surface
      .nav-icon .nav-badge
  .main-col
    .topbar                     slim; carries the PAGE TITLE and its actions
      .topbar-title h1
      .topbar-actions
    .panel                      the page — the one box in the system
      .viewbar-row              filters and search
      .dt-wrap > table.dt       the list
        th > .th                icon + label
        td.num                  money, tabular
        .cell-id .cell-actions
        tfoot                   totals
      .pager                    sticky at the panel's foot
```

Forms use `.field` / `.field-label` / `.input` / `.select` / `.form-actions`, in a
`.modal` side panel or inline. Status is a `.tag`.

## Where separation comes from

**A hairline, not a card.** A rule between two things, never a box drawn around each. The
one box is `.panel`, which is the page itself. Stage 21 of the desktop took the panels off
the data and that still holds in both runtimes.

**A chevron is a promise that the thing behind it is optional.** Fold what most people,
most of the time, do not need — a discount that four bills in five do not carry, a
settings block. Never fold what is answered every time. See
`docs/office-console-stage-28-restraint.md`.

## Changing it

1. Edit `tokens.css` or `components.css` here.
2. Rebuild both runtimes and look at both.
3. Update `docs/parity.md` if the change adds or removes a component.

A component that exists in one runtime and not the other is a parity bug, not a platform
difference.

## Known: `.btn` is not usable on the desktop yet

The desktop compiles daisyUI, whose own `.btn` lands in Tailwind's `utilities` layer. The
kit's components are in the `components` layer, and **utilities outrank components**, so
on the Office Console `.btn-primary`, `.btn-danger` and the rest match the element and
then lose — the button renders as daisyUI's plain button with no error anywhere. Checking
the class is on the element is not enough; the computed background is what tells you.

So a new desktop button is written with the explicit utility classes every other button
on that page uses, until daisyUI is either dropped or the kit is moved into a layer that
outranks it. Both runtimes should move together; doing it for a couple of buttons leaves
the page half in one system and half in the other, which is worse than either.

The web runtime does not compile daisyUI and is unaffected.
