# Office Console — Stage 21 (density)

A screenshot from the counter showed the problem plainly: a billing screen with three item
rows on it, each data area sitting inside its own bordered, shadowed, rounded panel, and
the totals block spending six lines to say what the operator already knew. The panels were
not holding anything together that the data did not hold together by itself. They were
spending screen height.

## The rule

**Chrome belongs to the frame, not to the data.** The sidebar and the title bar keep their
panel look — they are the frame, and their edges tell you where the application ends and
the work begins. Everything inside that frame — tables, forms, totals, ledgers, account
lists — sits directly on the page.

A card around a table draws a box around something that is already a box. The table's own
column headers and row rules do the entire job of saying "these figures belong together",
and they do it without the 2rem of padding, the border and the shadow that a card adds on
four sides. Removing them is not a matter of taste: on a 768px-high till screen it is the
difference between six item rows and three.

## The totals strip

The totals were the worst offender, because they are the most repeated block in the
product — billing, invoice detail, credit notes — and the least often read in full. The
operator needs the grand total on every single sale. They need the CGST/SGST split perhaps
once a day, when a customer asks why the figure is not the shelf price.

So the breakdown collapses behind a chevron:

```
Grand Total  ⌄                                    ₹24,510.30
```

One click opens Subtotal / Discount / Taxable Value / CGST / SGST (or IGST) beneath it.
Closed, it costs one line instead of six. Open, it is the full working — **collapsing the
totals hides them, it must never remove them**, because a cashier who cannot answer "why is
this the price" in front of a waiting customer will reach for a calculator, and the
calculator will be wrong.

Two details this needed:

**The open/shut state lives outside the DOM.** `renderTotals` rewrites the block's contents
on every re-quote, and a quote re-runs on every keystroke in a quantity field. State stored
in the element would snap the panel shut while somebody was reading it. It is kept in a
module-level map keyed by element id, so a panel opened during a sale stays open as the
sale is edited.

**A discount still announces itself when closed.** If the invoice has a discount, the
collapsed strip carries a small `₹1,240.00 off` beside the label. A discount the operator
cannot see is a discount they cannot notice is wrong.

`renderSummary` is the same strip for figures that are already formatted — the invoice
detail's "Net after credits" — so a total reads the same way wherever a total appears.

**No money moved into JavaScript for any of this.** Every figure in the strip is a number
Rust computed and sent; the strip decides only whether a row is on screen.

## What lost its box

Nine data panels across billing, history, the invoice detail, customers, the customer
ledger, inventory, analytics, settings and sync. The invoice-level discount control keeps a
light `rounded-field` outline because it is an input group, not a data area, and inputs are
meant to look like inputs.

Four panels were kept deliberately, because each is a real surface rather than a box drawn
around data: the account dropdown (it floats over the page and needs an edge to say where
it ends), the saved-invoice banner (a transient notice), the ledger's outstanding-balance
headline (one figure deliberately raised above the table), and the owner-approval overlay (a
modal, which must read as interrupting).

The print preview was not touched. That sheet is paper, not a panel, and a GST invoice must
print its full tax breakdown every time — a chevron has no business on a document somebody
hands to a customer.

## De-boxing exposed two things

**The account list was not a list.** Each account had been a card of `Display Name /
Username / Role / Created` label-value pairs. With the cards gone, two accounts became
eight near-identical rows with nothing to say where one person ended and the next began. It
is now a table: the four labels appear once as column headers, and each account is one row.
Eight rows of chrome became two rows of data.

**Credit notes needed their own separator.** The same repetition problem, solved the same
way a ledger solves it — a rule above each note and its own number at the top, rather than
a panel around it.

Both were latent. The cards had been covering for layouts that were not doing their own
work.

## Verified in the running app

Driven through the real binary under Xvfb, signed in as an owner:

1. Billing: six item rows visible at once without scrolling, where three fit before.
2. The collapsed strip showing `Grand Total ⌄ ₹0.00`; one click opening Subtotal
   ₹21,265.50 / CGST ₹1,622.40 / SGST ₹1,622.40 / Grand Total ₹24,510.30.
3. Changing a quantity from 1 to 7 re-quoted to ₹27,659.10 **with the panel still open** —
   the state survives a re-render.
4. Invoice detail: both strips. `Grand Total` opening to ₹1,06,400.00 + ₹10,396.00 +
   ₹10,396.00 = ₹1,27,192.00, and `Net after credits` opening to ₹1,27,192.00 −
   ₹53,100.00 = ₹74,092.00.
5. The customer ledger flat, with invoice, credit note and payment rows and a running
   balance to ₹16,222.00.
6. Users as a four-column table; Sync, History, Customers, Inventory, Analytics, Settings
   and the login screen all flat.
7. The print preview unchanged, still carrying Subtotal / CGST / SGST / Grand Total in full.

189 tests pass; clippy is clean. No Rust changed in this stage — the test run is a
statement that nothing did.

## Also in this change

Three wrapping bugs the flat layout made visible, all of them splitting a single fact
across two lines:

- A `Partially paid` pill wrapping inside its own border (`whitespace-nowrap`).
- An invoice number breaking after `RI-2026-` in the ledger, which reads as two different
  documents (`whitespace-nowrap`, and the column widened to `w-44`).
- A credit-note reference touching the Detail column beside it (a `pr-4` gutter).

## Not done

Density is now uniform, but it is not adjustable: there is no compact/comfortable setting,
and the row height is one judgement applied everywhere. If a till turns up with a much
shorter screen, that becomes a real setting rather than another pass of hand-tuning.

The collapsed/expanded state is per-session and per-element, not remembered across
restarts. An operator who always wants the breakdown open has to open it each morning. That
wants a stored preference, which wants somewhere to store per-user UI preferences — a table
that does not exist yet.

Nothing was done about horizontal density. Wide tables still scroll sideways on a narrow
window rather than dropping or stacking columns, and the ledger is the one most likely to
need it first.
