# Two-way sync

The original protocol (`sync-protocol.md`) goes one way: the till pushes what it wrote and
the back office listens. This adds the other direction, so that **a customer entered on
the web appears on the till, and an item edited on the till appears on the web**.

Both runtimes implement what is below. The merge rule is a pure function in
`core/src/sync.rs` with 25 tests against it (`core/tests/two_way_sync.rs`); the Elixir
side has to produce the same answers, and those tests are the statement of what "the same"
means.

## Three things one-way sync never needed

**Identity.** `sync_queue.row_id` is a local `AUTOINCREMENT`. The web creates customer 7
and a till creates customer 7, and they are different people with the same key. Pushing
that was survivable because the server could scope by node. Pulling it is not.

Every synced row now carries a **`uid`** — a UUID, unique across every node and every
runtime — and that is what the two ends talk about. Local integer ids stay exactly as they
are and keep doing the in-node foreign keys. On the desktop the uid is filled by a
database trigger, not by application code, because there are twenty write paths and one of
them forgetting would not be a crash: it would be a row that silently never syncs.

**Deletions.** A row that has been deleted cannot carry a flag saying so, so deletions
travel as records of their own — tombstones — and the `op` vocabulary grows a third word.

**A clock.** Two nodes editing one customer need a rule that picks the same winner on both
sides without asking a server.

## The clock

```
stamp = (updated_at_ms, origin_node)
```

Compared in that order: time first, then node id as the tie-break.

`updated_at_ms` is milliseconds since the epoch as the *writing* node saw it. This is not a
wall clock anybody trusts — two tills and a web server do not agree on the time, and NTP is
not something a hardware shop runs. What it gives is a **total order both ends compute
identically**, which is all a merge needs.

The node tie-break is not decoration. Without it two nodes that wrote in the same
millisecond would each keep their own version and the two databases would stay different
forever, each believing it had converged.

Milliseconds rather than seconds because two edits to one customer inside the same second
are ordinary, and a clock that cannot separate them falls through to the tie-break far more
often than it should.

## The two classes of record

This is the distinction the whole merge turns on, and it is a domain fact rather than a
technical one.

### Ledger — a record of something that happened

`invoices` · `invoice_lines` · `credit_notes` · `credit_note_lines` · `payments` ·
`stock_movements` · `purchases` · `purchase_lines`

An invoice was issued. Money was taken. Stock moved. These are written once and never
edited, because the event they describe is over — you do not amend a bill the customer is
holding, you issue a credit note, which is another ledger row.

So two nodes cannot disagree about one. The merge is just "do I already have this?".

> **Sync may not delete a ledger row.** Not "should not" — the merge refuses it and says
> why. A bill, a payment or a stock movement is the shop's evidence of what happened; if it
> was wrong the remedy is a credit note or an adjustment, each of which is its own row and
> leaves the original standing. A sync that could erase one would make the books depend on
> whatever the network last delivered.

### Catalogue — a record of how things are

`customers` · `items` · `price_lists` · `item_prices` · `quotations` · `quotation_lines`

A customer's phone number. An item's rate. A quotation still being negotiated. Edited by
either side, repeatedly. Here disagreement is real: **later stamp wins.**

An unknown table is treated as catalogue. That is the cautious answer — it resolves by
clock rather than refusing, so a table shipped on the web before a till is upgraded still
syncs instead of silently dropping.

## The merge, in full

| We hold | Class | Incoming | Result |
| --- | --- | --- | --- |
| nothing | either | anything | **Accept** |
| a row | ledger | insert / update | **AlreadyHave** — a replay |
| a row | ledger | delete | **Refuse** |
| a row | catalogue | newer stamp | **Accept** |
| a row | catalogue | older stamp | **Keep** |
| a row | catalogue | equal stamp | **AlreadyHave** |
| a *different* row under the same natural key | catalogue | anything | **Accept**, onto our row — see below |
| a *different* row under the same natural key | ledger | anything | **Collision** |

"We hold" means the row **or its tombstone**: when a row was deleted here, the tombstone's
stamp stands in for it. That is what stops a deleted customer coming back. A till that was
offline during the deletion still holds the old row and will push it; that push is older
than the tombstone, so it loses.

The tombstone is one stamp among the others, not the answer: a customer with bills keeps
its row when the far end deletes it, and an edit made here afterwards is later than the
deletion and wins against anything older. An edit that is accepted after a deletion
clears the tombstone rather than leaving it beside a live row.

The merge is **commutative** — two nodes handed the same writes in different orders end up
holding the same row. `both_ends_reach_the_same_answer_whatever_order_they_see_things_in`
is the test.

## When one real thing has two identities

A uid is minted where the row is written, so the same real record keyed in on two nodes
gets two of them. This is not an edge case. It happens in three ways, and they do not all
want the same answer.

**A row every node is shipped.** Migration 007 inserts the `Retail` price list, so every
node has one by construction. Reconciling these after the fact cannot be made to work: the
first thing that crosses may be a *rename*, which arrives under a name the other node has
never held and so matches nothing. The shipped row therefore gets a fixed uid, written
rather than generated, that every node computes identically —
`00000000-0000-4000-8000-00000000ffff`. **A runtime that seeds its own copy of a shipped
row must use the same literal.** It is deliberately not a shape a uid trigger can produce.

**A catalogue row two operators keyed in.** Both shops add item `BOLT-M8` on a morning the
office is unreachable. Same natural key, so the same product — and the two identities are
recorded as aliases of each other in `uid_aliases`:

```
uid_aliases (table_name, alias_uid, canonical_uid)
```

Each node keeps **its own** row as canonical and records that the far end's uid means the
same thing. Both ends do this independently and symmetrically, so neither has to be told
whose identity is the real one, and **no uid is ever rewritten** — rewriting one would
strand every row already pushed that points at it. Resolution order on an arriving row:
an alias we already hold, then a live row under the sender's uid, then a live row under
the same natural key. Parent uids resolve through the same map, so a rate naming the far
end's `BOLT-M8` lands against ours.

**A ledger document with a clashing number.** Two different bills are both
`RI-2026-0001`. These must **never** be fused: a bill is evidence, and merging two would
make the books depend on whichever arrived second. The row is refused as a `Collision`,
the message names the number, and it is shown on the Sync screen rather than only
counted.

That refusal is now the backstop rather than the normal case, because each node can be
given a **series tag** — see below.

The natural keys are declared per table in `SYNC_TABLES`, and every one of them is a
UNIQUE constraint in the schema — which is the whole reason this is needed, rather than
something that could be left to settle itself.

## Series tags: how two nodes avoid clashing in the first place

Every node allocates its next number from the highest in its **own** database. Two nodes
that have never spoken both issue `RI-2026-0001`, and go on agreeing forever: the second
node's bills are refused as collisions, so its numbers never reach the first to push its
counter along. A shop with a till and a back office could not bill from both at all.

A node may therefore be given a short tag, which sits between the prefix and the year:

```
RI-2026-0001     a node with no tag        (unchanged, and still valid)
RI-A-2026-0001   the node tagged A
RI-B-2026-0001   the node tagged B
```

Rule 46(b) of the CGST Rules allows an invoice number "in one or multiple series", so the
tag names the series — which is why it goes with the prefix rather than glued to the
sequence: `RI-A` is the series, `0001` is its first document. The same rule caps the
number at **sixteen characters**, which is where the three-character limit comes from:
`RI-XXX-2026-9999` is exactly sixteen. A tag is `[A-Z0-9]{0,3}`, stored upper case.

Three rules both runtimes must implement the same way:

1. **An empty tag reproduces the old format byte for byte.** Nothing is ever renumbered —
   issued numbers are on printed invoices and in filed returns. The untagged series simply
   belongs to whoever has no tag, and only a *second* node needs one.
2. **A node continues its own series and no other.** "The highest number here" is the
   wrong question once another node's bills are in the database; it has to be "the highest
   number in *my* series", or the two walk over each other from the first sync onwards.
3. **The tag is configured, never derived.** There is no string on a node that is both
   unique and short enough — the desktop's own node name is a hardcoded constant today.
   It is set when a node is provisioned, on the Sync screen beside the endpoint and token.

Changing a tag does not renumber anything: it closes the old series and starts a new count
at 0001. Legal, but deliberate, so the screen says so before doing it.

## Automatic, or only when asked

A till syncs on its own by default. It can be told to sync only when somebody presses
Sync Now (`sync.auto`), which the worker re-reads on every pass rather than capturing at
startup — the screen can change it while the worker is parked, and a cached answer would
keep it polling through the change, or keep it parked after it was switched back on.

The subtlety is **why** the worker woke. A timer already running when somebody switches
to manual must not fire one last sync; a person pressing the button always gets one. The
two reasons are kept apart rather than collapsed into "something happened".

## A row this till cannot store

An apply that fails is **named**, not just counted. `pull_refused` says how many records
did not land; this says which one and why.

A count alone leaves somebody knowing a record went missing with no way to find out
which, so there is nothing they can do about it — and what goes wrong here is usually a
single field on a single row, which is a five-second fix once you know. It was found
exactly that way: a customer arrived from the office with a null place of supply, the
till's `NOT NULL` refused it, and the row was counted and forgotten.

The cursor still moves. One row the office cannot phrase in terms a till accepts must
not stop that shop receiving everything behind it. Catalogue rows re-sync on their next
change, so this is visible rather than final.

## Paused by the back office

The office can stop a desk syncing **without touching its credentials**. That is a
different thing from revoking, which is a security action: the token stops working and
the desk has to be rotated and re-registered. Pausing is "stop sending for now" and is
reversible with one switch.

| Answer | Means | The desk should |
| --- | --- | --- |
| `401 unauthorized` | the credential will not work | stop, and ask for a new token |
| `423 paused` | the office has paused this desk | wait, and keep its queue |
| `429 rate_limited` | too many requests this minute | wait as long as `Retry-After` says, and keep its queue |

The server check sits at the **end** of the auth chain, after HTTPS, the token, the rate
limit and the signature: a paused desk is a desk in good standing that has been asked to
stop, so pausing must never become a way around any of those.

On the desk, a 423 is neither a failure nor a credential problem and is counted as
neither — counting it as a failure would back the worker off to five-minute retries and
light the badge as though something had broken. The queue is left exactly as it is, the
till keeps billing, and everything goes on the first poll after the pause lifts.

A 429 is treated the same way. The desk waits exactly as long as `Retry-After` asks (a
minute if it does not say, never more than five), does not count it as a failure or grow
its backoff, keeps its queue and its pull cursor, and shows "Back office busy" rather than
an error. Sync Now still sends at once. The back office allows 120 requests a minute per
desk, twice what an idle desk makes on the default two-second poll (a push and a pull each
cycle), so this is the rare case of a desk paging through a long backlog.

Paused and revoked are **independent**. A desk can be both, and resuming lifts the pause
and nothing else.

## Columns only one row may hold

`price_lists.is_default` has a partial unique index: at most one row may have it set. Two
nodes each have exactly one default, and if they are not the same list, writing the
arriving one straight in is rejected by the index and the row is **lost**. So a row that
claims such a column takes it from whoever holds it, in the same transaction, cleared
before the write and set by it — the same order `set_default_price_list` uses locally.
Declared as `exclusive` in `SYNC_TABLES`.

## Pull

```
POST <endpoint>/pull
authorization: Bearer <token>
x-realinvoice-node: POS-01

{ "node_id": "POS-01", "cursor": 4172 }
```

`cursor` is the highest `server_seq` this node has applied; `0` asks for everything.

```jsonc
{
  "rows": [
    { "server_seq": 4173,
      "table_name": "customers",
      "uid": "9f1c…",              // the global id; what to key on
      "op": "insert",              // insert | update | delete
      "updated_at_ms": 1765200000123,
      "origin_node": "WEB",
      "payload": { "...": "the whole record" } }
  ],
  "cursor": 4173,                  // the server's highest as of this answer
  "more": false                    // a till that was off for a week pulls in pages
}
```

`server_seq` is the server's own monotonic sequence across every node. It is **not** a
timestamp: it answers "have I seen this", while the stamp answers "which is newer". They
are different questions and conflating them is how a sync loses writes.

The cursor is stored **only once every row of a page has been applied**, so an interrupted
pull is repeated rather than skipped. A replayed page is a no-op — that is the normal case,
not the exceptional one, because a response lost on the way back is indistinguishable from
a request that never arrived.

## Two rules the server must keep

**Never echo a row back to the node that wrote it.** The row carries `origin_node`; a pull
by `POS-01` must not return rows whose origin is `POS-01`. The desktop guards its own side
too — an applied row is written directly and logged nowhere, so it cannot be pushed back —
but a server that echoes makes every node do pointless work.

**Order a page by `server_seq`, and put parents before children.** An invoice line whose
invoice has not arrived has nowhere to go.

## What the desktop does with an applied row

It does **not** go through the ordinary write paths. `create_customer` and friends
validate, allocate numbers, recompute balances and write to the change log. Running a
pulled row through them would queue it straight back to the server, which would hand it to
the next node, which would queue it again: the row would circulate forever, growing a log
entry on every hop.

An applied row is written directly, under the uid the far end gave it, and nothing is
logged. `applying_a_pulled_row_does_not_push_it_back` is the test.

Two fields are deliberately **not** taken from a pulled row:

- **`items.stock_quantity`** — this node's own running total of its own stock movements.
  Taking the far end's would overwrite what is on these shelves with what is on somebody
  else's.
- **`id`** — the local integer key. The row is matched by `uid`; the till numbers it in its
  own sequence. `the_row_keeps_one_identity_on_both_nodes` is the test.

## State on the desktop

| Table | What it holds |
| --- | --- |
| `sync_queue` | what this node wrote, with `uid`, `updated_at_ms` and `origin_node` |
| `sync_applied` | what it took from the far end, with the stamp it arrived at |
| `deletes` | tombstones: `table_name`, `uid`, stamp, and the reason where there is one |
| `settings.sync_cursor` | the highest `server_seq` applied |

A row's current stamp is the **newer of** its `sync_queue` entry and its `sync_applied`
entry. A row that was pulled and then edited here has both, and the local edit is later.
Reading only one of the two is a bug that shows up as a replayed page being applied twice.

## The cycle

The worker polls every **2 seconds** and does **push, then pull** in one pass. Pulling
only after a successful push keeps the ordering a shop expects: what this till did is on
the server before it starts taking what everyone else did.

A pull pages until the server says `more: false`, to a cap of 20 pages per cycle — a till
that has been off for a week catches up over several cycles rather than one request that
times out, and a server that always claims there is more cannot starve the push side.

Three things the loop will not do:

- **Move the cursor on a partial page.** It advances only once every row is in *and*
  nothing is still waiting for a parent. A deferred row has to be offered again, and the
  cursor is the only thing that would bring it back.
- **Turn the badge red on a back office that has not built `/pull` yet.** A 404 is
  silently fine; a till whose push works is not broken.
- **Fail the cycle because the pull failed.** The push already succeeded and the cursor
  has not moved, so nothing is lost by stopping early.

`sync_status` reports `last_pulled`, `pull_deferred` and `pull_refused`, so the Sync
screen can say what actually happened rather than just "synced".

## Which tables, and what travels with them

All fourteen sync. `SYNC_TABLES` in `core/src/sync.rs` is the single declaration, read by
**both** directions — `enqueue` uses it to write each foreign key's UID alongside its
integer id, and the apply path uses it to turn those UIDs back into local ids. Declaring
it once is what stops the two halves disagreeing about who the parents are.

Columns are **not** declared. They are read from the schema with `PRAGMA table_info`, so a
migration that adds a field gets it synced without anybody remembering to come back, and a
field the far end sends that this node does not have is ignored rather than crashing a
till on a version skew.

Two kinds of column are never taken from a pulled row:

| Column | Why |
| --- | --- |
| `items.stock_quantity` | this node's own running total of its own shelves |
| `invoices.sync_status`, `payments.sync_status` | whether *this* node has pushed the row |
| `*.created_by_user_id` | users are not synced — replicating password hashes off a till is a worse idea than losing who keyed a purchase in |
| `id` | the local integer key; the row is matched by `uid` |

### Figures that move with the fact that caused them

Applying a row is not always just a row. A pulled **payment** or **credit note** changes
what its invoice still owes; a pulled **stock movement** moves the shelf count. The apply
path calls the owners of those figures rather than repeating the arithmetic — one function
per derived number, the rule everywhere else in the codebase.

Those owners log their writes, as they should when a cashier causes them. A thread-local
guard held for the duration of an apply suppresses that, so a pulled row cannot echo back
out through a figure it happened to move. A flag threaded through twenty call sites would
be forgotten by the twenty-first; the guard covers every helper, however deep, and
restores itself on drop even when the apply returns an error.

## Deleting

`delete_catalogue_row` writes the tombstone, queues the deletion and removes the row **in
one transaction**. A deletion that is only local is worse than no deletion: the next pull
brings the row straight back and nobody can work out why.

It is refused when the ledger still points at the row — a customer who has been billed, an
item that has been sold or whose stock has moved, a price list customers are billed from.
The error names the reason. A pulled deletion is checked by the same function, so the two
ends cannot disagree about what is safe to remove.

On the desktop it is `delete_record`, owner-only, and it syncs immediately rather than
waiting for the next tick.

## When the office cancels a bill

A tax invoice is never deleted. When the owner cancels one of this till's bills in the back
office, the next pull carries an `invoice_cancellations` row — not a table, an event — with
the invoice's uid, when and why:

```json
{ "table_name": "invoice_cancellations", "uid": "<invoice uid>", "op": "insert",
  "payload": { "invoice_uid": "…", "invoice_no": "RI-2026-0001",
               "cancelled_at": "2026-12-08T11:00:00Z", "reason": "Billed twice" } }
```

It is applied by setting `invoices.cancelled_at` and `cancel_reason` (migration 015) on the
bill with that uid. The first cancellation stands; a replay is "already have"; a bill this
till never held is accepted and ignored, so the cursor moves past it. Only the till that
issued the bill is sent it.

A cancelled bill **counts towards nothing**: its `amount_due` goes to zero (so it leaves
the customer's balance, the open invoices a payment can go against, and the customer
list's outstanding), and the sales register, GST summary, sales summary, daily totals,
top items and payment mix all skip it. It stays on record, tagged "Cancelled" with the
office's reason. The till refuses a payment or a credit note against it.

## The seller: the company profile

Every tax invoice names its supplier, and on a linked till the office is the only place
that is edited. Each save of Settings › Company in the back office puts one
`company_profile` row on every till's next pull — one row, under a fixed uid, never
deleted:

```json
{ "table_name": "company_profile", "uid": "00000000-0000-4000-8000-00000000c0de",
  "op": "update",
  "payload": { "legal_name": "…", "trade_name": "…", "address": "…", "state": "KA",
               "gstin": "29…", "pan": "…", "phone": "…", "email": "…", "bank_name": "…",
               "bank_account": "…", "ifsc": "…", "upi_id": "…", "invoice_terms": "…" } }
```

`state` is the till's own two-letter code. The till stores the row in `company_profile`
(migration 019), takes its state as the home state that decides CGST and SGST against IGST,
and merges it as a catalogue row: later wins, a replay is "already have". It is not
re-validated — the office is the authority — but a row with no name is reported rather
than stored, and a state the till does not recognise keeps the one it had. Nothing about
the seller is ever pushed, and the app refuses to edit it on a till with a back office
address.

A customer's billing address rides on the `customers` row both ways (`customers.address`,
migration 020): the office already sent it, and now the till keeps it, prints it under
*Bill to*, and sends its own. An edit that does not mention the address keeps the one on
file.

HSN and SAC codes ride on rows that already sync: `items.hsn_sac`, and `invoice_lines.hsn_sac`,
the code copied from the item when the line was billed so a later correction to the item
does not rewrite an issued invoice.

## When the office merges two customers

Two tills can each save their own record of one person under the same mobile. When the
other till's record arrives here, the natural key (the mobile) connects the two: this node
keeps its own row and records the far end's uid as an alias of it (`uid_aliases`,
migration 016), so documents naming either uid land on the same customer.

The back office still holds two records, and nothing merges them on its own. The owner
merges them on the web (Customers → Possible duplicates): one is kept, the other's
documents move to it, and the other is deleted there. Here that arrives as a deletion of
one uid, then an update of the other, stamped later.

An ordinary deletion of either uid deletes the record: the two are one record here, and
clearing the shared samples on one node has to clear them on the other. A merge is not
that. Its tombstone names the uid it was merged into (`merged_into` in the payload), and
when that uid is the same record here, only the merged-away uid is retired: the row
stays, under the same local id, and takes the kept record's details when they arrive. A
merge into a record this till holds separately (or does not hold) is an ordinary
deletion: the merged-away row goes, unless its bills point at it.

## Still to do

- **Ten thousand invoices in one year from one tagged node** would produce a
  seventeen-character number, one past what Rule 46(b) allows. Asserted as a known edge in
  `numbering.rs` rather than handled.
- **Retention.** `deletes` and `sync_applied` grow without bound. Both are small per row,
  but neither is ever pruned.
- **No end-to-end test in CI.** Each end is tested against the other's described shape,
  and the two have been run against each other by hand (below), but nothing repeats that
  run automatically.

## Run against the real back office

Two real tills (this crate's sync worker, each with its own database, signed credentials
and series tag) against a running RealInvoice Web, on both `main` branches as of
2026-12-13. Each result was checked in both databases, not taken from the responses.

| What | Result |
|---|---|
| Signed push and pull; each till bills under its own series (`RI-C-…`, `RI-D-…`) | as designed |
| Shared catalogue: a till's customer and item reach the other till; an office invoice reaches neither | as designed |
| A payment taken at a till becomes one receipt in the office, allocated to its bill | as designed |
| The same batch sent again (twice) | no second receipt |
| A bill and its payment in one batch | one receipt, nothing owed |
| The office cancels a bill the till was paid against | refused (`has_receipts`) |
| The office cancels an unpaid till bill | cancelled on the till, nothing owed |
| Company profile saved in the office, then saved again | both tills hold the latest; state as `KA` |
| HSN: a till's item and invoice line keep 8544; an office change reaches both tills | as designed |
| Billing address: till → office → other till, office edits back; a till edit that omits it | kept everywhere |
| The office merges one customer saved at both tills under one mobile | each till keeps its row and local id, under the kept name |
