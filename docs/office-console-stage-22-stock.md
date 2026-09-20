# Office Console — Stage 22 (stock)

Until now the catalogue knew what an item costs and nothing about whether there was one.
A shop could bill four hundred bags of cement out of an empty storeroom and the console
would price it correctly to the paisa.

## The rule

**`stock_movements` is the truth. `items.stock_quantity` is a cache of its sum.**

```
stock_movements  id, item_id, movement_type, quantity_change (signed), reference_id,
                 notes, created_at, created_by_user_id
purchases        id, supplier_name, date, invoice_ref, total_amount, created_by_user_id
purchase_lines   purchase_id, item_id, quantity, cost_price, line_total
items          + is_stock_tracked, stock_quantity, low_stock_threshold
```

That ordering is the whole design. A stock figure that disagrees with the shelf is the
normal state of every shop that has ever counted anything, and the only useful answer to
"why does this say 40 when there are 37" is a list of what happened. A bare number cannot
be argued with, only overwritten — and overwriting it is how the next disagreement gets
created.

So **one function writes both**, `Db::apply_stock_movement`, inside the caller's
transaction: it inserts the movement and moves the running total together, and nothing
else touches either. Same discipline as `refresh_invoice_balance` in stage 20, for the
same reason — two things that can disagree will, unless exactly one function is allowed
to move them.

The invariant this buys is worth stating plainly, and nearly every test in
`core/tests/stock_flow.rs` ends by asserting it: **the number on the item equals the sum
of its movements.** In the running app, after a purchase of 100, a sale of 40, a credit
return of 10 and a correction of −3, the item said 67 and its four movements added to 67.

## Opt in, not opt out

`is_stock_tracked` defaults to false and an owner turns it on per item. Most of a
catalogue cannot run out — labour, delivery, a licence — and forcing every row into
tracking would put a permanent low-stock warning on things that have no stock, which
teaches an owner to ignore low-stock warnings. A **custom one-off item is never tracked
whatever the flag says**: it is created for one bill and never restocked, so counting it
would strand an item at −1 that no purchase will ever bring back up.

Three states, and collapsing any two would mislead:

| | `is_stock_tracked` | `stock_quantity` | reads as |
| --- | --- | --- | --- |
| Nobody counts it | false | `null` | `—` |
| Counted, empty | true | `0` | `0` |
| Counted, low | true | `≤ threshold` | `0` **LOW** |

`low_stock_threshold` is nullable for the same reason: `null` means "do not tell me",
zero means "tell me when it is gone".

## Selling more than you have is a warning, never a block

A shop sells what is physically on the shelf, not what the database believes is on the
shelf, and the two differ constantly — a delivery signed for but not entered, a miscount,
a return nobody logged. So `check_stock` answers the billing screen with advice, the line
shows **Only 100 in stock** in amber as the quantity is typed, and **Print & Lock stays
enabled**.

The quantity is then allowed to go negative. That is not a bug being tolerated: it is the
honest reading, and it says the shop sold more than it ever logged receiving — a real
thing, and a number somebody can act on. Clamping at zero would throw that away and
quietly make the books agree with themselves.

## A credit note puts the goods back

Issuing one restores stock as part of the same transaction, not as a step somebody has to
remember. A credit note is the shop saying these came back; needing a second manual action
to say so again is how stock drifts upward-wrong on every return nobody got round to.

Not every credit note is a return — some correct a price — but the credited quantity is
the quantity the customer is no longer being charged for, and it is the one signal there
is. An owner who credited a price error and does not want the stock back corrects it with
an adjustment, which says so in the history. The alternative is stock that silently never
comes back.

`add_line_item` deducts too. That path is easy to forget precisely because it is the rare
one, and a stock figure that is right on the common path and wrong on the rare one is
worse than one that is always wrong: nobody goes looking for the cause.

## Cost is not price

`purchase_lines.cost_price` is what was paid, on one delivery, from one supplier, on one
day. The selling rate lives on the item and in the price lists. Writing a cost into
`items.rate` would silently re-price a shop's entire catalogue off a supplier's invoice,
so nothing does — verified with a test, and in the app: cement bought at ₹325 still sells
at ₹410.

## The one path that sets a number by hand

**Stock Adjustment**, owner-only, reason required — enforced in Rust, not only in the
form. It takes **the figure somebody counted, not a delta**: a storeroom counts 37, and
making them work out that this means −3 is asking for arithmetic that has no reason to be
right. The dialog shows the arithmetic back ("Removes 3, from 70 to 67") rather than
demanding it.

An adjustment is the only movement with no document behind it, which is exactly why it is
the only one that must carry a note. An unexplained correction is indistinguishable from a
mistake, and a shop that can silently overwrite its own count has no audit trail worth the
name.

## What travels to the back office

`stock_movements`, `purchases` and `purchase_lines` are queued. **The item row is not
re-queued when a sale moves its quantity** — the movements are the whole history, so the
far end can sum them and get the same number, and being told the total separately is how
the two come to disagree when a queue is applied out of order. A four-line sale also has
no business queueing four item updates behind it. Recorded in `docs/sync-protocol.md`,
including the warning that `reference_id` points at three different tables depending on
`movement_type` and cannot be joined blind.

## Verified in the running app

Driven through the real binary under Xvfb, against a database that **predates this
migration** — so this is the upgrade path, not a fresh seed:

1. Existing items came through untracked, `—` in the Stock column, no badge. Cement opted
   in showed `0`, which is a different thing from `—`.
2. Purchase: 100 bags @ ₹325 from Dalmia Distributors, bill DD/2026/8841 → ₹32,500, stock
   0 → **100**, one `purchase +100` movement. Selling rate still ₹410.
3. Billing 150 against 100 showed **Only 100 in stock** in amber with Print & Lock still
   enabled; dropping to 40 cleared it live.
4. The sale locked → stock **60**, `sale −40` against invoice `RI-2026-0002`.
5. Credit note for 10 bags → stock **70**, `credit_return +10` against `CN-2026-0002`.
6. Threshold 50 against 70 on hand: no badge. Threshold 80: **LOW** badge, sidebar count
   `1`, and the Low-stock filter showing one row — "1 item(s) at or below the reorder
   point, of 7".
7. Adjustment: blank reason refused; 67 with "Three bags split in the rain" → stock **67**,
   `adjustment −3`, `reference_id` null, reason stored.
8. Final audit: `100 − 40 + 10 − 3 = 67`, matching `items.stock_quantity` exactly.

223 tests pass (up from 189); clippy is clean. The migration itself has a test that builds
a database at `009_ledger`, puts a catalogue in it, and checks nothing is opted in behind
the shop's back — a backfill only ever run against an empty database has not been tested.

## Also in this change

Two bugs found by looking at screenshots rather than at code:

- **The stock quantity was invisible on a low item.** `text-warning-content` is the colour
  for text *on* solid amber — near-white in the light theme — so on the page background
  the number vanished and only the badge showed. The number now stays in the ordinary text
  colour and the badge carries solid `bg-warning text-warning-content`, which is the
  pairing those tokens exist for and works in both themes.
- **The purchase picker rendered "undefined undefined".** `search_item` answers with
  *priced* items — the item wrapped alongside the rate billing would charge — and the
  picker was reading the wrapper as an item.

The demo seed marks the physical goods tracked and the software licence not, but ships
**no reorder points**. Everything starts at zero because nobody has told a fresh install
what is in its storeroom, so seeding thresholds would open it on five items shouting
"reorder", every one of them a lie about a shelf nobody has counted.

`ITEM_COLUMNS` now exists beside `INVOICE_COLUMNS`: three columns went into four queries
at once, and the fifth one somebody writes next year should get them for free.

## Not done

There is no suppliers table. `supplier_name` is plain text, so two spellings of one
supplier are two suppliers, and there is no purchase history per supplier and no payables
ledger. That wants its own screen, its own GSTIN handling and its own ledger; inventing
half of one here would leave a table to be migrated the moment it is taken seriously.

A purchase records no tax. `total_amount` is the sum of the lines, and input credit is a
back-office matter this till does not pretend to compute.

Stock is per till. Two consoles in one shop each keep their own count and neither knows
about the other's sales, because the back office that would reconcile them does not exist
yet. A shop running two tills should track stock on one.

Nothing warns at the moment of saving — the warning is live while the quantity is typed,
but Print & Lock does not re-check and ask "are you sure". That was deliberate here, since
the whole point is not to interrupt a sale; a shop that wants a hard stop wants a setting,
and a setting wants somewhere to put per-shop policy beyond the one discount threshold.

There is no stock valuation, no moving-average or FIFO cost, and no reorder quantity —
only a reorder *point*. `Db::stock_ledger` exists and is tested but has no screen yet: the
per-item movement history is reachable from the API and not from the UI.
