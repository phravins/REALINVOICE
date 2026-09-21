# Office Console — Stage 24 (reports)

Read-only. No table, no column and no stored figure changed in this stage. Everything the
three reports show already existed and was already correct; what was missing was a way to
ask for it.

That makes this the stage most likely to produce misleading numbers, because nothing would
break if it did. A wrong report throws no error and fails no test unless somebody writes
the test.

## The rule

**Revenue means billed less credited.** A shop that billed ₹1,00,000 and credited ₹20,000
back did not do ₹1,00,000 of business, and no figure on any of these screens says it did.

Three things follow, and each one was a place to get it wrong:

**The stored figures are the record.** Every tax number here is the one the invoice or the
credit note already stored — `subtotal`, `cgst`, `sgst`, `igst`, `taxable_value` — never
recomputed from a rate and a quantity. Those stored figures are what was actually charged,
discounts and all, and a report that re-derived them would eventually disagree with the
paper the customer is holding.

**Both sides of a subtraction must be on the same basis.** This one was already wrong.
`top_items` ranked on `invoice_lines.line_total`, which is `qty × rate` *before* any
discount, and subtracted `credit_note_lines.line_total`, which is `qty × effective_rate`
and therefore already *after* it. Every discounted item was overstated. Sales now read
`taxable_value`, which is what the shop actually earned on the line after its own discount
and its share of the bill's, and the two sides finally mean the same thing.

**Billed and collected are different questions.** See below.

## Net sales is not "collected"

The register shows both, separately, and they will usually differ:

| | |
| --- | --- |
| **Net sales** | billed in the period, less credited in it |
| **Collected** | money that actually arrived in the period, against any invoice |

A payment taken today against last week's bill is cash in hand today and is not today's
sales. A credit sale made today is today's sales and put nothing in the till. Showing one
number for both is the single most misleading thing a sales report can do, so `collected`
carries its own note — and, when any of it was against older bills, says how much.

**Outstanding created** is a third figure again: what the period's own invoices still owe.

## Credit notes count on the day they were issued

Not pushed back to the date of the invoice they correct. A return in October reduces
October, because October is the month somebody has to file, and the register has to agree
with the return. A day of nothing but returns therefore shows negative net sales, which is
the honest reading rather than a floor at zero.

This was already the convention in `sales_summary`; the reports follow it rather than
inventing a second one.

## GST, by the rate actually charged

Grouped by each line's own `tax_rate`, not by any business-wide setting: a shop sells 5%
cement beside 28% paint, and a report that assumed one rate would be wrong for every shop
that has two. The CGST/SGST-versus-IGST split is read from the *document*, so a customer
whose place of supply is edited after a sale does not retroactively change the tax that was
charged.

Three blocks — sales, credit notes, and **net**, which is the figure that matters for
GSTR-1. Gross invoice tax alone would overstate the liability of any shop that ever took a
return. A rate that appears on only one side still gets a net row: a period whose only 12%
activity was a return still has a 12% figure to file.

The CSV adds a block grouped by place of supply, GSTIN and rate. That is the realistic
minimum for handing to an accountant. Full GSTN e-invoicing integration is explicitly out
of scope — this is a prep report, not a filing tool — and credit notes are kept out of that
block because GSTR-1 reports them separately and merging them would produce a table
matching no section of the return.

## CSV is rendered in Rust

By `core::report_csv`, from the same structs the screen renders. A second formatter in
JavaScript would be a second chance to round differently, and the disagreement would
surface in somebody's return.

Amounts are written as plain numbers — `53034.08`, not `₹53,034.08` — because the column
gets summed in a spreadsheet. Fields are quoted per RFC 4180, which is not optional when a
customer is called `Sharma & Co, Chennai` or a credit note reason contains a comma.

There is no file picker: this console has no dialog plugin, and adding one to ask a
question with one sensible answer would be a dependency and a permission for nothing.
Exports land in an `exports` folder beside the database and the screen states the full
path.

## Indexes

`invoices.date` and `credit_notes.date` were already indexed. Three gaps were not:

- `payments` had only `(customer_id, date)` — right for one customer's ledger, useless for
  "everything collected on Tuesday", because the leading column is the one not being
  constrained. The register asks that second question on every load.
- Neither line table had an index on `item_id`, so the top-sellers grouping was a full scan
  that grew with every bill ever raised.
- Neither had one on `tax_rate`, which the GST breakdown groups by.

## Verified in the running app

Against a day built through the real screens — a full-price sale, a discounted sale, a
credit note against one of them, and a credit sale part-paid the same day:

| | Hand | Screen | CSV |
| --- | --- | --- | --- |
| Gross sales | 48,440.00 | ✓ | ✓ |
| Discounts | 2,384.00 | ✓ | ✓ |
| Taxable value | 46,056.00 | ✓ | ✓ |
| Invoiced total | 58,282.08 | ✓ | ✓ |
| Less credit notes | 5,248.00 | ✓ | ✓ |
| **Net sales** | **53,034.08** | ✓ | ✓ |
| **Collected** | **38,282.08** | ✓ | ✓ |
| **Outstanding created** | **20,000.00** | ✓ | ✓ |

GST per rate: 18% on ₹6,696 → ₹602.64 each side; 28% on ₹39,360 → ₹5,510.40 each side;
totals ₹12,226.08, matching the register's tax line. Credit notes reversed ₹1,148.00 at
28%, leaving **₹11,078.08** to file — and the 28% net taxable value, ₹35,260, equals the
cement's net revenue on the top-sellers report, which is a useful cross-check that the two
reports are reading the same data.

Top items: cement 100 sold less 10 returned = **90**, revenue ₹39,360 − ₹4,100 =
**₹35,260**; steel at **₹6,696**, which is its 10%-discounted value and not the ₹7,440
sticker price. Cement's current stock, 7, rides along with a **LOW** badge.

275 tests pass (up from 251); clippy is clean.

## Also in this change

The glance card's amber figures were invisible — `text-warning-content` is the colour for
text *on* solid amber, near-white in the light theme. The same trap the stock badges hit in
stage 22, caught the same way, by looking at a screenshot.

A deduction column showed `−0.00` for IGST on an intra-state shop. A minus sign on zero
reads as a tiny negative number; it is only drawn now when there is something to take away.

The report tables were redrawn after looking at them on a real window. Ten fixed columns
summed to more than the pane was wide, so every cell compressed and wrapped —
`RI-2026-` / `0001`, `Sri Balaji` / `Traders` — which made each row two ragged lines and
left nothing to tell one row from the next. Now: every cell is `whitespace-nowrap`, long
names truncate with the full text on hover rather than wrapping, dates read `14 Sep`
(the year is already in the period filter), each cell carries a right gutter, and the rows
use the same rule weight and hover the billing and history tables use — these had been
drawn a shade lighter, a second convention for no reason.

The per-invoice **Total** column came off the screen to make that fit. It is `Gross + Tax`,
it was the one column here the spec did not ask for, and it is still in the totals block
and in every CSV — which is unchanged and still carries Grand Total, Taxable Value, the
per-tax split and full dates.

The register says "Paid" out loud in its Status column. The shared badge stays silent on a
paid invoice, which is right in History where blank means "the ordinary case" — but in a
register a blank status cell reads as missing data.

## Not done

**No PDF.** CSV was the priority and is what an accountant actually wants; a PDF would need
a layout engine this console does not have, and the print path renders invoices only.

**No report is scheduled, emailed or synced.** Reports are computed on demand from local
data; the back office gets the underlying rows and can compute its own.

The GSTR-1 block is a prep report. It groups by place of supply, GSTIN and rate, which is
the realistic minimum, but it does not distinguish B2B from B2CL from B2CS, does not split
by invoice value thresholds, and produces no JSON the portal would accept.

`collected_against_earlier` only counts payments tied to a specific invoice. A payment made
on account, against no particular bill, is counted in `collected` but cannot be attributed
to an earlier period, because there is nothing to attribute it to. That is honest but it
means the "of which" line understates in shops that take many on-account payments.

Reports are unpaged: a year of invoices renders as one long table. The indexes make the
query fast; the rendering is the next thing to give.
