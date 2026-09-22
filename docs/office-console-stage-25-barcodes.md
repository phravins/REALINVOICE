# Office Console — Stage 25 (barcode scanning)

A keyboard-wedge barcode scanner is a keyboard. It has no driver, sends no signal saying
what it is, and produces exactly the same events a person's fingers do. The whole of this
stage rests on one question with no reliable answer: *did that come from a scanner?*

Everything below follows from how that question is answered, and from which way it is
allowed to be wrong.

## The rule

**When unsure, it was typing.**

A scan that is not recognised falls through to the item search that was already there.
The cashier clicks the item in the list, which is one click, and the day carries on.

A burst of typing wrongly called a scan puts an item on a bill that nobody asked for. It
is priced, taxed, totalled and printed, and it leaves the shop with a customer. Nobody
catches it, because nothing looks wrong.

The costs are not comparable, so the detector is biased hard towards missing scans.

## Detection

No keyboard-wedge library was used. The only `package.json` in this repository sits inside
vendored daisyUI; adopting one for the frontend would mean `node_modules` and a bundler,
which this product deliberately does not have. The timing logic is hand-rolled, and the
threshold it compares against is a setting rather than a constant.

`watchForScans(input, onScan)` in `desktop/frontend/app.js` watches one input. It records
a timestamp per printable keydown, and on Enter calls the burst a scan only if **all** of
these hold:

| Test | Why |
| --- | --- |
| No editing key was pressed | A scanner never corrects itself. A backspace, a delete, an arrow, Home or End means a person is at the keyboard, and the burst is abandoned for good. |
| At least 4 characters | Real barcodes are eight digits and up. Nobody scans a three-character code, so requiring a few costs nothing and stops a short item code plus Enter from qualifying. |
| Every character in the box was typed here | `times.length === input.value.length`. A paste produces no per-character keystrokes and is therefore correctly read as typing, and a burst that began before the box was cleared cannot be vouched for. |
| Average gap ≤ the threshold (50 ms by default) | A scanner types a few milliseconds a character; a person a hundred and fifty or more. The two populations do not overlap, which is the only reason any of this works. |

The **average** gap is used rather than the largest. One scheduling hiccup in the middle of
an otherwise instant burst should not disqualify it, and a person's average is nowhere near
the line either way — the choice is forgiving in the direction that does not matter.

A pause of a second ends a burst, as does focus, blur, Escape, Tab or any modifier.

## Lookup

`Db::find_item_by_barcode` is an **exact match**. No `LIKE`, no stripping of leading zeros,
no nearest-neighbour fallback:

```
8901234500024   → OPC 53 Grade Cement
890123450002    → nothing
89012345000240  → nothing
8901234500025   → nothing
08901234500024  → nothing
```

A scan is not a search. The scanner read a specific code off a specific box, and the only
honest answers are "this item" or "nothing". Guessing at a near miss would put the wrong
product on a bill, which is worse than saying no.

Custom one-off items are excluded from the query. They exist for one bill, never carry a
barcode, and one matching here would mean something went wrong upstream.

`find_item_by_barcode_priced` wraps it with `resolve_rate`, because a scan skips the picker
entirely and the picker is where the customer's price list is normally applied. Reading the
base rate at the counter would quietly bill a wholesale customer the retail price.

## The three outcomes at the counter

**Found.** Straight onto the bill at quantity 1. No results list, no second click — the
scanner already made an unambiguous choice, and asking the cashier to confirm it is exactly
the queue-lengthening step this feature exists to remove. The picker stays open and empty
so the next unit can go over the glass without touching the mouse.

**Found, and already on the bill.** The existing line's quantity goes up by one. Five units
scanned one at a time is a line of five, not five lines of one — that is what the bill would
have said if it had been typed. Matched on `item_id`, so the line found is the same item
however it got there.

**Not found.** `No item found for barcode 8909999000015.` with a `+ Add as new item` button
that opens the Inventory form with the barcode already filled in. Deliberately not the
existing one-off offer: a barcode is printed on a packet by whoever made it, so the shop
will see that product again, and a one-off would have to be re-typed next time.

**Anything not recognised as a scan** reaches the search box untouched. Typing `8901234500024`
at human speed leaves the text in the box and runs the ordinary search, exactly as before.

## The barcode column

`013_barcodes` adds one nullable column and one partial index:

```sql
ALTER TABLE items ADD COLUMN barcode TEXT;
CREATE UNIQUE INDEX idx_items_barcode ON items (barcode) WHERE barcode IS NOT NULL;
```

The barcode is the manufacturer's code, distinct from `item_code`, which is the shop's own.
An item may have both, one, or neither. Blank is an ordinary answer: services, licences and
loose goods carry no barcode at all.

Blank has to become `NULL` rather than `""`, and both the command layer and core enforce
that. Two barcode-less items would otherwise both hold `""` and collide on the unique index,
and the second one saved would be refused for a clash that does not exist.

The `WHERE barcode IS NOT NULL` clause is what SQLite would do anyway — it treats NULLs as
distinct — but writing it says what is meant: unique *when set*.

Before saving, `upsert_item` looks for another item already holding the code, so the error
names it:

```
barcode 8909999000015 is already on NAIL-3IN
```

"That barcode is taken" would leave an owner searching the catalogue by hand.

## Restocking

The purchase entry screen takes the same scan. It stops at finding the item: a purchase line
still needs the cost that was actually paid, and no barcode carries that, so the caret lands
in the cost box exactly as it does after a search. The scan skips the looking-up, not the
entering.

An unknown barcode is only reported there. The catalogue is next door in the same pane, so
there is nothing to jump to.

## Settings

An owner-only **Barcode Scanner** section holds the keystroke gap (5–500 ms, default 50) and
a test box. The test box reports what the detector made of the keystrokes and does nothing
else — no lookup, no catalogue, no bill:

```
Detected a scan: 8901234500017 (13 characters).
Read as typing, not a scan: 8901234500017. Raise the gap if a scanner sent this.
```

Saying so in both directions is the useful part. A threshold set too low shows up here as
"read as typing" rather than as silence, which is what a shop needs to see before trusting
a new scanner at the counter.

`scan_threshold_ms` is readable by anyone signed in, because the billing screen cannot tell
a scan from typing without it. `set_scan_threshold_ms` requires an owner.

## What was checked in the running app

- `8901234500024` at scanner speed → OPC 53 Grade Cement on the bill at ₹410, qty 1.
- The same code twice more → **one** line at qty 3, total ₹1,230 — priced by core.
- `8909999000015` → `No item found for barcode 8909999000015.` with the add shortcut.
- That shortcut → Inventory, Add item, barcode pre-filled, saved as `NAIL-3IN`.
- `8909999000015` at scanner speed after that → Wire Nails 3 inch at ₹85.
- The same digits at **human** speed → left in the search box, ordinary search, one-off
  offer. Nothing added to the bill.
- Saving that barcode onto a second item →
  `barcode 8909999000015 is already on NAIL-3IN`.
- A scan on the purchase form → line added, caret in the empty Cost box.
- Threshold raised to 200 ms → typing at 120 ms per character was then read as a scan,
  live, without a restart; `settings` holds `barcode_scan_gap_ms = 200`.
- Signed in as a cashier → no Barcode Scanner section on Settings, and scanning at the
  counter still works.
- A scanned line saved as `RI-2026-0001`, ₹731.60, queued for sync like any other.

## Tests

`core/tests/barcode_flow.rs` — 16 tests. The ones worth naming:

- a scan is an exact match and never a near one (short, long, one digit off, leading zero);
- a licence is unscannable and a one-off never has a barcode;
- two items cannot share a barcode, and the error names the other one;
- a barcode moves between items in two steps, never one;
- an existing catalogue comes through `013` with no barcodes invented;
- a scan is priced off the customer's list, not the sticker.

`desktop/src-tauri/tests/command_wiring.rs` — a barcode from the form reaches core trimmed,
and blank in any of its three forms arrives as `None`.
