# Office Console — Stage 26 (Twenty's type scale and grey ramp)

No behaviour changed in this stage. No command, no query, no stored figure. What changed is
the size of the letters and the colour of the ink, ported from Twenty CRM's design tokens
rather than approximated by eye.

## Where the numbers came from

Not from a screenshot. From the source that generates Twenty's stylesheet:

| File | What it gave |
| --- | --- |
| `packages/twenty-ui/design-tokens/font.ts` | the seven size steps, the three weights, `Inter` |
| `packages/twenty-ui/src/theme/constants/GrayScaleLight.ts` / `GrayScaleDark.ts` | the twelve greys, per theme |
| `packages/twenty-ui/src/theme/constants/ThemeLight.ts` / `ThemeDark.ts` | which grey each font role uses |
| `packages/twenty-ui/src/theme/constants/ThemeCommon.ts` | the two line-height ratios |

Twenty writes its greys in `display-p3`. On the neutral axis — where r, g and b are equal —
P3 and sRGB agree, so `color(display-p3 0.2 0.2 0.2)` and `#333333` are the same colour and
the hexes in this repo are exact rather than converted.

The screenshot was used once, at the end, to check the reading: sampling the darkest pixel
of the glyphs in it returns `#3B3B3B` for a cell value, `#969696` for a column header and
`#717171` for a sidebar row — antialiasing off `#333`, `#999` and `#666`, which is what the
token files say they are.

## The type scale

Twenty declares its sizes in rem against a **13px root**, which is the thing worth knowing:

```
xxs 0.625   xs 0.85   sm 0.92   md 1   lg 1.23   xl 1.54   xxl 1.85
```

At 13px those are 8.1, 11, 12, 13, 16, 20, 24. The round numbers are how you know the root
is 13 and not 16 — at 16 the same tokens give 10, 13.6, 14.7, 16, 19.7, 24.6, 29.6, and
nobody designs to 14.7.

This app keeps Tailwind's class names and declares against the browser's 16px root, so each
name is pinned to the Twenty step nearest the size it already was:

| Class | Was | Now | Twenty step |
| --- | --- | --- | --- |
| `text-2xs` | 10.5px | **11px** | xs |
| `text-xs` | 12px | **12px** | sm |
| `text-sm` | 13px | **13px** | md |
| `text-base` | 13.5px | **13px** | md |
| `text-lg` | 15px | **16px** | lg |
| `text-xl` | 16px | **20px** | xl |
| `text-2xl` | 20px | **20px** | xl |
| `text-3xl` | 24px | **24px** | xxl |

The order never changes, so nothing in the app moves rank. Two pairs collapse onto one
value because Twenty has six usable steps where this scale had eight.

`text-xl` is the only step that goes **up**. A page `<h1>` and the section `<h2>` under it
are both `font-semibold`, so with nothing but size between them they have to be different
sizes or they are not a hierarchy — and at 16 and 15 they very nearly were not. Twenty has
no step between 13 and 16, so the title takes the next one up and the gap becomes an obvious
16/20 instead of a point and a half nobody can see.

Line heights are now Twenty's two ratios rather than fixed rems: **1.5** for anything read in
quantity, **1.1** for display sizes. That is what stops a 20px figure from carrying the
leading of a paragraph.

## The grey ramp

This is the part that was actually wrong, rather than merely different.

Every muted grey in this app was derived by fading one ink into the page:
`color-mix(… var(--color-base-content) 60%, transparent)`, and `base-content` was
`oklch(21% 0.006 285.885)` — a **violet**. So a "muted label" was not grey. It was pale
lilac, and thirteen of them down a form read as a cast that nobody could name but everybody
could see.

Twenty's greys are `r = g = b` at every step. That is the difference in the reference
screenshot.

Five roles, because that is how many distinctions a dense screen can carry:

| Role | Light | Dark | What it is |
| --- | --- | --- | --- |
| primary | `#333333` | `#ebebeb` | what the row says |
| secondary | `#666666` | `#b3b3b3` | what labels it |
| tertiary | `#999999` | `#818181` | what heads the column |
| light | `#b3b3b3` | `#666666` | a caps section label |
| extraLight | `#cccccc` | `#4c4c4c` | a disabled control |

The surfaces come from the same ramp: `base-100` `#ffffff` / `#171717`, `base-200`
`#f9f9f9` / `#1b1b1b`, `base-300` `#ebebeb` / `#222222`.

## The sweep

404 hand-mixed opacities became five named classes:

```
text-base-content/70  (20)  ─┐
text-base-content/60  (227) ─┴→ text-fg-secondary
text-base-content/45  (80)   → text-fg-tertiary
text-base-content/40  (64)   → text-fg-light
text-base-content/30  (5)   ─┐
text-base-content/25  (8)   ─┴→ text-fg-extra-light
```

`/70` and `/60` collapse because they were the same thing written twice — both are "the
label beside the value", and Twenty has one colour for that. The four component rules that
mixed their own (`.nav-item`, `.report-tab`, the column header and its icon) now read from
the same ramp, so there is one place a grey is decided.

A further 17 uppercase micro-labels moved from tertiary to **light**. A caps section heading
is the faintest thing Twenty puts on a screen — its `WORKSPACE` label samples at `#b3b3b3`,
not the `#999` that heads a column.

## Column headers

Twenty heads a column the **same size as the cells under it** — 13px, medium weight,
sentence case — and separates it by colour alone. This app had 12px semibold uppercase with
wide tracking.

That is now one rule on `.grid-table thead th` rather than an edit to the hundred-odd `<th>`
elements that are one. It is unlayered CSS, so it beats the utilities the markup still
carries; the classes left on those cells are inert.

**This is a visible change and it was a judgement call.** Sentence case is what the reference
shows and what "same as Twenty" means. The caps treatment came from an earlier request and
reverting to it is the four properties in that one rule.

## What was checked in the running app

Rendered pixels, sampled from screenshots of the real window, against the token files:

| | Sampled | Token |
| --- | --- | --- |
| Table cell value | `#333333` | gray12 ✓ |
| Column header | `#999999` | gray9 ✓ |
| Sidebar row, inactive | `#666666` | gray11 ✓ |
| Sidebar row, active | `#333333` | gray12 ✓ |
| Page subtitle | `#666666` | gray11 ✓ |
| Cell value, dark | `#ebebeb` | gray12 ✓ |
| Column header, dark | `#818181` | gray9 ✓ |
| Sidebar row, dark | `#b3b3b3` | gray11 ✓ |

Cap heights were measured by counting rows of ink through a capital letter: 9 rows in the
reference, 9 in the console, both at 13px Inter.

Billing, Inventory, Customers, Quotations, Reports and Settings were each opened in both
themes.

## What was deliberately not changed

**The surfaces are assigned the other way round from Twenty.** Twenty puts its chrome on
grey and its content on white; this console puts the sidebar on white and the content on
`#f9f9f9`. Both now use the same ramp, but the assignment is this app's and predates the
stage. Swapping them is a layout decision, not a typographic one, and was not asked for.

Borders, focus rings and hover fills are still derived by opacity from `base-content`. They
are no longer tinted — `base-content` is neutral now, so they came along for free — and
rewriting them is a separate job from the one this stage was given.
