# Office Console — Stage 23 (quotations)

A customer asks what a job would cost. Until now the only way to answer was to bill it and
then credit it back, or to write a figure on paper that the software had never seen — and
then to re-enter every line when the customer said yes.

## The rule

**A quotation is an offer. An invoice is a record of something that happened.**

They live in separate tables, and that is the whole design. An invoice is never edited and
never deleted, because it was handed to a customer and a GST return was filed on it. A
quote is meant to be reworked until the customer agrees. A `draft` flag on `invoices`
would have made one table be both, and the rule that makes invoices trustworthy is the one
that would have had to give.

```
quotations       quote_no (Q-YYYY-NNNN), date, valid_until, customer_id (nullable),
                 status, the invoice summary shape, converted_invoice_id, notes
quotation_lines  mirrors invoice_lines, every frozen discount figure included
```

**Nothing a quotation does touches stock or the ledger.** It does not reserve goods and it
does not put anybody in debt. Both begin at conversion, and only there.

## The same arithmetic, not a second copy of it

The point of a quote is that the number on it is the number the customer will be charged.
That is a claim about code, so it is made structurally rather than by intention:
`create_invoice` and both quotation writers now go through one private function,
`Db::price_document`, which resolves the price list, picks the place of supply, applies
line discounts, then the bill-level discount, then tax. A quote's arithmetic cannot drift
from a bill's because it is not a separate arithmetic.

The test that matters builds the same lines twice — once as a quote, once as an invoice —
and asserts every figure matches, down to each line's apportioned share of the bill-level
discount.

The screen is reused the same way. There is no quotation form: the **billing screen runs
in a quotation mode**. Customer attach, price-list resolution, the item picker, per-line
and per-bill discounts, the GST summary — all of it is the billing screen, unchanged. What
differs is the header, the payment selector, the save button and which command it calls. A
second copy of that screen would have been a second set of arithmetic to keep in step.

## What a quote promises, it keeps

A quotation line stores the rate **as quoted**, frozen. If it re-read the price list at
conversion, a quote would be a promise the shop could break by editing a number.

This turned out to matter in a place I had not expected. Reopening a draft first re-priced
it at today's rates, so a quote saved at ₹410 displayed as ₹450 the moment somebody opened
it to fix a typo in the note — and saving would have made that stick. Rows loaded from a
saved quotation now carry their quoted rate through the live re-quote and back into the
save. A line added fresh from the picker has no quoted rate and is resolved live, which is
equally right.

## Prices that moved

Before converting, core compares each quoted rate against what the customer's price list
says today and reports the differences. It **refuses to convert while any of them is
unanswered**:

```
CEM-OPC-53 is now 450.00 (was 410.00) — say whether to keep the quoted price
before converting
```

The dialog asks per line, and neither option is preselected. Honouring a stale price and
charging today's are both defensible, and both are the shop's call — a default here would
be the software quietly deciding whether a shop honours its own quote. Answering per quote
rather than per line would make "honour the cement, re-rate the steel" unexpressible,
which is a real thing to want.

The two answers map onto machinery that already existed: `rate: Some(quoted)` bills what
was promised, `rate: None` lets the price list resolve today's. No third path was invented
for conversion.

## Conversion

Converting writes the invoice through `Db::insert_invoice` — the same function every sale
goes through — so stock moves, a payment is recorded and the balance changes here and
nowhere earlier. `create_invoice` was split into its read half and that write half
precisely so conversion could reuse it **inside one transaction that also closes the
quotation**. An invoice that existed for even a moment while its quote was still open would
be a quote that could be converted twice.

It also passes through the same gates a bill typed at the counter passes: the discount
ceiling and the credit limit are checked against the figures core computes at conversion,
not the ones the quote was saved with. A quote drafted last month must not be a way around
a limit set last week.

Payment type is asked for in the conversion dialog rather than on the quotation screen,
because that is the moment a payment decision exists. A quote is not paid by anything.

## Status

`draft → sent → converted | rejected`, with `expired` arriving on its own.

Only a **draft** can be edited — and an **expired** one, because extending the offer is how
a lapsed quote comes back. A sent quote is not editable: the customer is holding a piece of
paper, and editing the row behind it would leave the two disagreeing with nothing to say
which is real. An expired quote escapes that objection because the paper is void on its own
face — it says what date it lapsed on — so rewriting it contradicts nothing. A sent quote
is still very much convertible; not editable and not convertible are different things, and
an early version of the screen conflated them.

Expiry is **stored, not computed**. A status that existed only as a derivation would have
to be re-derived identically everywhere, and the place that forgot would cheerfully offer
to convert a dead quote. The sweep runs at sign-in and on every list load — no timer, so a
till switched off for a week catches up the moment it is switched on. The status is also
settled from the dates on every write, in both directions, so a stored status never
disagrees with the dates beside it; the sweep is left with one job, the passage of time.
`convert_quotation` re-checks the date itself, because a screen open since yesterday is
showing a quote that was live when it was drawn.

`valid_until` is nullable and that means "does not lapse" — not an expiry of today.

## Verified in the running app

1. A draft for Sri Balaji Traders, 40 bags at ₹410 with 10% off the bill: ₹16,400 →
   ₹14,760 taxable → **₹18,892.80**, saved as `Q-2026-0001`.
2. Reopened and given a second line (12 rods at ₹620) → **₹26,794.08**, still
   `Q-2026-0001` with its lines replaced rather than accumulated.
3. Converted on credit → `RI-2026-0003` at ₹26,794.08. Cement stock **67 → 27**, a
   `sale −40` movement against invoice 3, the invoice `unpaid` with ₹26,794.08 due, and
   the quote `converted` pointing at invoice 3. None of that existed while it was a quote.
4. `Q-2026-0002` for 20 bags at ₹410; the Retail rate then changed to ₹450. Converting
   raised **"Prices have changed"**, refused to proceed with *"Choose a price for
   CEM-OPC-53."*, and on **Quoted** billed `RI-2026-0004` at ₹410 against a ₹450 list.
5. `Q-2026-0003` with a valid-until date, aged past it: the list swept it to **EXPIRED**
   ("0 still open") and opening it offers no Convert — only Save, so the offer can be
   extended.

251 tests pass (up from 223); clippy is clean. Includes a migration test that builds a
database at `010_stock`, puts an invoice in it, and checks nothing is invented.

## Also in this change

Three bugs found by watching the screen rather than the tests:

- **Reopening a draft re-priced it**, described above — the one that would have mattered
  most to a shop.
- **A read-only quote lost its Convert button.** Freezing a quote reused the invoice lock,
  which hides the whole action bar. Correct for a saved invoice, wrong here: a sent quote
  is exactly the one you want to convert. Locking is now mode-aware in one place rather
  than each screen fighting the other for the same elements.
- **A conversion reported failure after succeeding.** The message read `openQuote.quote_no`
  after the mode reset had already cleared it, so a perfectly good invoice was announced as
  `Not saved: null is not an object`.

`QuotationDetail` carries the catalogue rows its lines point at, so a screen can name what
was quoted without one round trip per line. An item deleted since the quote was drafted
shows as `(removed)` with its figures intact, rather than blanking a real offer.

## Not done

**`quotation_lines` is not synced.** The quotation travels with its totals; its working
does not, so the back office can list and reconcile a quote but cannot reprint one. That
wants an envelope of its own, and it is recorded in `docs/sync-protocol.md` rather than
quietly omitted.

**A quotation cannot be printed.** There is no quotation sheet to hand a customer, which is
most of what a quote is for on a counter — the print path renders invoices only, and a
proforma has its own required wording that deserves doing properly rather than by
relabelling `TAX INVOICE`.

Converting always bills the whole quote. There is no partial conversion, so a customer
accepting three of five lines needs a new quote, and no quote can be converted twice even
for the remainder.

A GST rate is deliberately **not** frozen on a quoted line: if the statutory rate changes
between quote and sale, the invoice charges the rate in force when the sale happens,
whatever was quoted. So honouring a quoted *price* can still produce a total that differs
from the quote. That is correct and it is not explained anywhere on screen.

Nothing links a customer's quotes to their ledger, there is no "quotes awaiting an answer"
figure anywhere, and an expired quote has to be extended by hand — nothing offers to
re-date a batch of them.
