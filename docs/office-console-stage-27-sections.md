# Office Console — Stage 27 (foldable sections)

One screen is not one thing. A bill is four questions asked in order — who is this for,
what is on it, how was it paid, what did it come to — and until now they ran into each
other with nothing between them. The payment row sat directly under the item table with no
rule, no title and no space, so the eye had to find the seams itself.

This stage gives every such block a name, a line above it, and a chevron.

## The component

A section is three things:

```html
<section class="section">
  <button class="section-head" data-section-toggle="payment" aria-expanded="true">
    <span class="hero-chevron-down section-chevron size-4"></span>
    <span class="section-title">Payment</span>
    <span class="section-summary" data-section-summary="payment">Cash</span>
  </button>
  <div class="section-body"> … </div>
</section>
```

No new mechanism. The totals strip has folded on a chevron since stage 21, and a fold is a
button and the element after it — so the delegated listener that already handled
`[data-totals-toggle]` now handles `[data-section-toggle]` as well. One idiom, so learning
it once is learning it everywhere.

The two differ in one detail. A totals strip rotates a utility class, because its markup is
built in JavaScript; a section leaves the chevron to CSS, which reads the `aria-expanded`
the button has to carry anyway.

### The rule is the separation

A hairline above each head, not a card around each body. Stage 21 took the panels off the
data and that still holds: a line between two sections is not a box around each.

### Nothing is hidden without saying so

Every head carries a summary on the right that reads while the body is shut. This is the
part that makes folding safe rather than merely tidy:

| Section | Folded, it says |
| --- | --- |
| Customer | `Sri Balaji Traders · Retail`, or `Walk-in — no customer attached` |
| Items | `2 lines · 2 units`, or `Nothing added yet` |
| Payment | `Cash` |
| Discount | `No discount`, or `10% · −₹123.00` |

A fold that loses the answer is worse than no fold.

The Items summary counts lines and units and deliberately shows **no money**. The Grand
Total strip is three inches below it, and two figures that differ only by the tax on them is
a question nobody needs asked.

`refreshBillingSummaries()` writes all four from the same state the sections render from, so
a summary cannot drift from the thing it is summarising. The item count and the discount
come from `lastQuote` — core's answer — not from a total added up in the browser. A summary
is still a number somebody might read off the screen.

## Defaults

Customer, Items and Payment open. **Discount folded**, because most bills carry none and a
control that says "No discount" on four bills out of five is four bills of nothing.

The fifth bill is why `renderQuote` calls `setSection("discount", true)` the moment a
discount is actually set: folded-by-default must not put the control somebody is about to
argue over behind a chevron.

Folds are remembered for the session in `openSections` and restored by `showPane`, so a
cashier who puts the discount away does not find it back on the next bill. Seeded from
whatever `aria-expanded` the markup ships, which is the default only until somebody
disagrees with it.

## Where they went

**Billing** — Customer, Items, Payment, Discount, then the existing Grand Total strip. The
whole bill now fits one screen without scrolling, which it did not before: the empty item
table carried `flex-1` and stretched until the total fell off the bottom.

**Quotations** is the billing screen in another mode, so it inherits all of it — minus
Payment, which `setDocMode` now hides outright. Nothing has been settled on a quotation and
how it will be is asked at conversion, so a section standing there claiming "Cash" was
simply wrong.

That move orphaned the GST basis line, which had been living under Payment. It is a note
about how the totals were worked out rather than about how they were paid, so it now sits
directly above the figures it explains, where a quotation can still read it.

**Settings** was three screens of scrolling to reach the last block. It is now six lines and
a chevron, each carrying its answer:

```
Account Information    priya · owner
About                  RealInvoice 0.2.0
Discount Limit         15.00% at the counter
Price Lists            1 list
Barcode Scanner        50 ms keystroke gap
Demo Data              Sample customers and stock
```

Somebody checking the discount ceiling reads it without opening anything. The pane also
gained a real `<h1>` — "Account Information" had been doing that job while also being one
of the blocks.

**Inventory's item form** folds Pricing (`Base rate ₹410.00`) and Stock (`Tracked · 1 in
stock`, or `Not tracked`). The form now fits without scrolling too.

## A confusion this uncovered

Billing and Quotations are the same DOM in two modes, and `showPane("billing")` never reset
the mode — so arriving at Billing from an open quotation left the quote on screen with the
Billing tab lit. Pre-existing, and invisible until the Payment section started disappearing
along with it.

An empty quotation is nothing to lose, so it now becomes a bill. One with a customer or a
line on it is somebody's work, and it stays, with a line saying why:

```
Still editing Q-2026-0003 — save or abandon it to start a bill.
```

## What was checked in the running app

- All four billing sections fold and unfold, and the chevron turns with them.
- Summaries track: attaching a customer, scanning two items, switching payment, setting a
  discount.
- A discount set while the section is folded opens it.
- Folds survive leaving the pane and coming back.
- A saved invoice locks correctly — search and detach gone, quantities read-only, Discount
  section removed, Payment stated as `CASH` rather than offered.
- A quotation shows no Payment section and still shows its GST basis.
- Billing → Quotations → Billing returns to invoice mode with Payment back.
- The item form folds Pricing and Stock, and the Stock summary follows the tracking box.
- Settings folds all six, in light and dark.

`cargo fmt`, clippy, the full test suite and `node --check` all clean. No Rust changed in
this stage.
