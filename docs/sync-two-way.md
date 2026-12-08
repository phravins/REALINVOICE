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

"We hold" means the row **or its tombstone**: when a row was deleted here, the tombstone's
stamp stands in for it. That is what stops a deleted customer coming back. A till that was
offline during the deletion still holds the old row and will push it; that push is older
than the tombstone, so it loses.

The merge is **commutative** — two nodes handed the same writes in different orders end up
holding the same row. `both_ends_reach_the_same_answer_whatever_order_they_see_things_in`
is the test.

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

## Not done yet

- **Apply is implemented for `customers` and `items`.** Any other table reports
  `Refuse("this node cannot apply that table yet")` rather than guessing — visible instead
  of silently dropped. The remaining tables are mechanical: the merge and the echo guard
  already cover them.
- **The HTTP pull loop is not wired.** The types (`PullRequest`, `PullResponse`,
  `RemoteRow`), the cursor and the apply path exist and are tested; the worker in
  `sync.rs` still only pushes.
- **`price_lists`, `item_prices` and `quotation_lines` are still not pushed**, as under the
  one-way protocol.
