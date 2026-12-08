# The sync protocol

What the Office Console POSTs, and what the back office has to answer.

> **This document covers the push direction only.** Pull — the back office handing changes
> *down* to a till, so that a customer entered on the web appears at the counter — is in
> [`sync-two-way.md`](sync-two-way.md), along with the global ids, tombstones and merge
> rule it needs. Everything below still holds; two-way adds to it rather than replacing
> it, and `op` now admits a third value, `delete`.

> **The back office that answers this is RealInvoice Web** (`phravins/realinvoice-web`),
> at `https://<your back office>/api/sync/v2` — that is the address to enter on the Sync
> screen; pull goes to `/api/sync/v2/pull` beside it. It was built against this document
> (its own copy is `docs/SYNC_PROTOCOL.md` there, section "v2"). Register the till in the
> back office under **the same name as this till's node id**: the back office stamps every
> row with the name of the till that authenticated, and the merge's tie-break compares
> those names on every node, so the two must be the same string.

## The request

```
POST <configured endpoint>
authorization: Bearer <token>
x-realinvoice-node: POS-01
content-type: application/json
```

The token is **issued per node** by the back office when the till is registered. There is
no default, no fallback and nothing hardcoded: a node with no token does not send at all,
so an unregistered till cannot manufacture a 401 against itself.

It is stored in that node's own SQLite `settings` table, never in source and never in a
file that could be committed. The desktop never renders it back — the Sync screen shows
only whether one is set and its last four characters.

### Signing

When the back office issued a **signing secret** with the token and it is saved on the Sync
screen, every request — push and pull — carries three more headers:

```
x-ri-timestamp: 1765180800            # Unix seconds
x-ri-nonce: Xb7Q2kR9mT4vW1nP8sL3dF6h  # 24 random [A-Za-z0-9], new every request
x-ri-signature: 957ad6fc…             # lowercase hex
```

`x-ri-signature` is HMAC-SHA256, keyed with the secret, of

```
METHOD \n PATH \n QUERY \n TIMESTAMP \n NONCE \n hex(SHA-256(body))
```

— `POST`, the URL's path (`/api/sync/v2/pull`), its query string (empty), and the body
exactly as sent. The back office refuses a stale timestamp, a reused nonce and a wrong
signature with 401, which stops the worker like a wrong token does. `sync.rs` pins a
signature computed by the back office's own code, so the two cannot drift silently.

The secret is stored like the token — in this node's `settings` table only, never shown
again. Without one the till sends unsigned requests, which a back office set to require
signing refuses.

## The body

```json
{
  "node_id": "POS-01",
  "sent_at": "2026-09-13T16:40:37+05:30",
  "rows": [
    {
      "id": 13,
      "table_name": "invoices",
      "row_id": 1,
      "op": "insert",
      "recorded_at": "2026-09-13 16:39:48",
      "uid": "9f1c2a7e-…",
      "updated_at_ms": 1765200000123,
      "origin_node": "POS-01",
      "payload": { "uid": "9f1c2a7e-…", "...": "the whole record" }
    }
  ]
}
```

| Field | Meaning |
| --- | --- |
| `node_id` | Which till. Also in the header. |
| `sent_at` | When this request was built, ISO 8601 with offset. |
| `rows[].id` | The queue row's id **on that node**. Unique per node, never reused. |
| `rows[].table_name` | `customers`, `items`, `invoices`, `invoice_lines`, `credit_notes`, `credit_note_lines`, `payments`, `stock_movements`, `purchases`, `purchase_lines` or `quotations`. **`price_lists`, `item_prices` and `quotation_lines` are not sent yet** — see the notes under `customers` and `quotations` below. |
| `rows[].row_id` | The record's primary key on that node. |
| `rows[].op` | `insert` or `update`. |
| `rows[].recorded_at` | When the write happened locally, `YYYY-MM-DD HH:MM:SS`, local time. |
| `rows[].uid` | The record's **global** id, the same on every node. Also inside `payload`. Absent only for a row queued before migration 014. |
| `rows[].updated_at_ms` | The write's stamp time, milliseconds. With `origin_node`, what the merge compares (see `sync-two-way.md`). |
| `rows[].origin_node` | The node that wrote it. The back office uses the authenticated node instead and keeps this only to check against. |
| `rows[].payload` | The full record as a JSON **object**, keys matching the column names. Each foreign key travels with its parent's uid beside it: `customer_id` with `customer_id_uid`, `item_id` with `item_id_uid`, and so on for every parent in `SYNC_TABLES`. |

### Two properties the far end can rely on

**Rows arrive in dependency order.** They are sent oldest-queued first, and a customer is
queued before the invoice that references it, an invoice before its lines. A batch never
contains a row whose parent has not already been sent or is not earlier in the same batch.

**`(node_id, id)` is the idempotency key.** A batch that fails is retried as the same
batch with the same ids. The endpoint must treat a repeat as a no-op, not as a duplicate
record — the till has no way to know whether a request that timed out was applied.

### An empty `rows` array is a heartbeat

When a till has nothing queued it still POSTs, with `rows: []`. Answer it 200. It is how
an idle till knows it can still reach the back office, and it is what keeps the cashier's
badge honest rather than flipping to "Offline" on a shop that is simply up to date.

## Payloads

Keys are the column names. Money is a JSON number in rupees; `id` fields are integers.

```jsonc
// customers
{ "id": 1, "name": "Sri Balaji Traders", "mobile": "9840012345",
  "gstin": "33AABCS1429B1ZP",        // null when unregistered
  "place_of_supply": "TN",
  "price_list_id": null }             // which price list this buyer is billed from;
                                      // null means whichever list is default, rather
                                      // than "no pricing". Absent on rows queued before
                                      // this field existed, and read as null.
                                      //
                                      // NOTE: a non-null value names a `price_lists` row
                                      // the far end has not been sent — those tables are
                                      // not queued yet. Treat it as opaque, or as null,
                                      // until the lists themselves are part of this
                                      // protocol.

// items
{ "id": 7, "item_code": "SAND-M-UNIT", "description": "M-Sand per unit",
  "rate": 4800.0, "tax_rate": 5.0, "uom": "UNIT",
  "custom": false,                    // true for a one-off typed onto a single bill:
                                      // a real row so its invoice line can point at it,
                                      // but not part of the node's catalogue. Absent on
                                      // rows queued before this field existed, and read
                                      // as false.
  "is_stock_tracked": true,           // opt-in, per item. False for anything that cannot
                                      // run out, and always false for a custom item.
  "stock_quantity": 67.0,             // null when the item is not counted. A LOCAL
                                      // running total of stock_movements — an item row
                                      // is not re-queued when a sale moves it, so treat
                                      // this as a snapshot and sum the movements.
  "low_stock_threshold": 80.0,        // null means no reorder point was set, which is
                                      // NOT a reorder point of zero.
  "barcode": "8901234500024" }        // the MANUFACTURER's code off the packet, distinct
                                      // from item_code. Unique across items when set, and
                                      // null for anything that does not carry one, which
                                      // is every service and all loose goods. Absent on
                                      // rows queued before this field existed.

// invoices
{ "id": 1, "invoice_no": "RI-2026-0001", "date": "2026-09-13", "customer_id": 1,
  "pre_discount_subtotal": 45000.0,   // before any discount
  "discount_amount": 0.0,             // line discounts plus the invoice discount
  "invoice_discount_type": "none",    // "none" | "percentage" | "flat"
  "invoice_discount_value": 0.0,      // 10 for 10%, or 500 for a flat 500 off
  "invoice_discount_amount": 0.0,     // the rupees that came to
  "subtotal": 45000.0,                // the TAXABLE value, after every discount
  "cgst": 4050.0, "sgst": 4050.0, "igst": 0.0,
  "grand_total": 53100.0,
  "payment_type": "cash",             // "cash" | "upi" | "card" | "credit".
                                      // "credit" means the sale went on the customer's
                                      // account and no money was received.
  "amount_paid": 53100.0,             // received against this invoice so far
  "amount_due": 0.0,                  // grand_total less payments and credit notes
  "payment_status": "paid",           // "unpaid" | "partially_paid" | "paid"
  "sync_status": "pending",           // this node's own bookkeeping; ignore it
  "created_at": "2026-09-13 16:39:48",
  "created_by_user_id": 1 }           // null on invoices raised before sign-in existed

// payments — money actually received. `invoice_id` is null for a payment against the
// customer's account rather than one bill; a payment larger than the invoice it was
// aimed at arrives as two rows, one allocated and one not.
{ "id": 1, "customer_id": 1, "invoice_id": 2, "amount": 2000.0,
  "payment_method": "cash", "date": "2026-09-16",
  "notes": "Part payment by hand",   // null when none was typed
  "sync_status": "pending",          // this node's own bookkeeping; ignore it
  "created_at": "2026-09-16 11:36:02",
  "created_by_user_id": 1 }

// quotations — an offer, not a sale. Nothing here has moved stock or money: a quotation
// affects neither until it is converted, at which point an ordinary `invoices` row
// arrives and `converted_invoice_id` points at it.
//
// The lines are NOT sent. `quotation_lines` has no envelope yet, so the far end gets the
// document and its totals without its working — enough to list and reconcile a quote,
// not enough to reprint one. Recorded here rather than quietly omitted.
//
// A quote may have NO customer_id: one can be priced before anybody is named. It cannot
// be converted in that state, but it is a real row and it is sent.
{ "id": 3, "quote_no": "Q-2026-0003", "date": "2026-08-01",
  "valid_until": "2026-08-31",        // null means the offer does not lapse, which is
                                      // NOT the same as an expiry of today
  "customer_id": 1,                   // may be null
  "status": "expired",                // "draft" | "sent" | "converted" | "rejected" |
                                      // "expired". Expired is derived from valid_until
                                      // by the till and then stored, so a row can arrive
                                      // expired without anybody having touched it.
  "pre_discount_subtotal": 620.0,
  "discount_amount": 0.0,
  "invoice_discount_type": "none", "invoice_discount_value": 0.0,
  "invoice_discount_amount": 0.0,
  "subtotal": 620.0,                  // the TAXABLE value, after every discount
  "cgst": 55.8, "sgst": 55.8, "igst": 0.0,
  "grand_total": 731.6,
  "converted_invoice_id": null,       // the invoices row this became, once it did
  "notes": null,
  "sync_status": "pending",           // this node's own bookkeeping; ignore it
  "created_at": "2026-09-20 12:04:11",
  "updated_at": "2026-09-20 12:09:02",
  "created_by_user_id": 1 }

// stock_movements — every reason a quantity changed, and the only stock record sent.
//
// The item row is deliberately NOT re-queued when its stock_quantity moves. These
// movements are the whole history, so the far end can add them up and get the same
// number; being told the total separately is how the two come to disagree, since a
// queue applied out of order would leave a stale total sitting on top of a correct sum.
// Sum quantity_change per item_id rather than trusting any total.
//
// reference_id points at a DIFFERENT TABLE depending on movement_type: an invoice for
// "sale", a purchase for "purchase", a credit note for "credit_return", and null for
// "adjustment", which has no document behind it. Read it accordingly; it is not a
// foreign key and cannot be joined blind.
{ "id": 4, "item_id": 3, "movement_type": "adjustment",
                                      // "sale" | "purchase" | "credit_return" |
                                      // "adjustment"
  "quantity_change": -3.0,            // signed: negative off the shelf, positive back on
  "reference_id": null,
  "notes": "Three bags split in the rain",  // required for an adjustment, else null
  "sync_status": "pending",           // this node's own bookkeeping; ignore it
  "created_at": "2026-09-20 11:42:07",
  "created_by_user_id": 1 }

// purchases — what the shop bought, from whom. supplier_name is plain text: there is no
// suppliers table yet, so do not expect an id to resolve.
{ "id": 1, "supplier_name": "Dalmia Distributors", "date": "2026-09-02",
  "invoice_ref": "DD/2026/8841",      // the SUPPLIER's bill number, not ours, and not
                                      // unique — two suppliers may both call a bill "1"
  "total_amount": 65000.0,            // sum of the lines; carries no tax
  "sync_status": "pending",
  "created_at": "2026-09-02 09:14:00",
  "created_by_user_id": 1 }

// purchase_lines — cost_price is what was PAID. It is never the selling rate and must
// never be written back to items.rate or to a price list.
{ "id": 1, "purchase_id": 1, "item_id": 3,
  "quantity": 200.0, "cost_price": 325.0, "line_total": 65000.0 }

// invoice_lines
{ "id": 1, "invoice_id": 1, "item_id": 1,
  "qty": 1.0, "rate": 45000.0, "tax_rate": 18.0,
  "line_total": 45000.0,              // qty x rate, BEFORE any discount
  "discount_type": "none",            // this line's own discount
  "discount_value": 0.0,
  "discount_amount": 0.0,             // what it came to, in rupees
  "invoice_discount_share": 0.0,      // this line's share of the invoice-level discount
  "taxable_value": 45000.0 }          // line_total less both discounts: what tax was
                                      // charged on. Every one of these is frozen at
                                      // billing time — recompute none of them.
```

`created_by_user_id` refers to a user **on that node**. Accounts are deliberately never
synced, so the back office cannot resolve it to a person yet.

Intra-state sales carry `cgst` and `sgst` with `igst` at 0; inter-state carries `igst`
with the other two at 0. Never both.

## The response

| Status | What the till does |
| --- | --- |
| any 2xx | Marks that batch sent and moves on to the next. |
| **401** | Marks nothing, and **stops**. See below. |
| any other | Marks **nothing**. The same batch is retried, unchanged, after a backoff. |
| no answer | Same as above. |

### 401 means stop, not retry

A revoked or invalid token does not become valid by being sent again, so a 401 puts the
worker into a disabled state instead of a retry loop: it stops attempting, the badge reads
**"Sync disabled — invalid token"**, and the Sync screen asks for a new one. Nothing is
lost — the queue is untouched and goes as soon as a working token is entered.

It resumes only on a human action: saving a token, or pressing Sync Now. Use 401 **only**
for credential problems. A 401 for a malformed batch or a server fault would take the till
off sync until somebody visits the counter.

The body of a 2xx is not read. A non-2xx must therefore never mean "I took some of it":
partial acceptance would silently lose the rows that were not taken, because the till
marks a batch all or nothing.

## Timing

| | |
| --- | --- |
| Poll interval | 10s |
| Batch size | 50 rows |
| Backoff | doubles from the poll interval, capped at 5 minutes |
| Request timeout | 20s |
| After a 401 | stopped, until a token (or signing secret) is saved or Sync Now is pressed |

Backoff starts at the poll interval rather than at zero, so one failure costs one ordinary
poll and only a run of them backs further off. A till that has been offline overnight
recovers on its own within five minutes of the link returning.
