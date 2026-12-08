# Web / desktop parity

RealInvoice is **one product with two runtimes**. REALINVOICE-WEB is Phoenix LiveView in
Elixir; the Office Console is Tauri in Rust. That is the whole of the difference, and it
is not a licence for the two to look or behave differently.

This file is the contract. `design-system/` enforces the half of it that is CSS; the rest
is here because it cannot be.

## The test

> A cashier trained on one must recognise the other on sight, and a figure must read the
> same in both.

If a change fails that, it is a parity bug — whichever runtime it landed in.

## What must be identical

| | Rule |
| --- | --- |
| **Vocabulary** | The same thing has the same name on both. A bill is an Invoice, an offer is a Quotation, a return is a Credit Note, the shop's own code is an Item Code and the manufacturer's is a Barcode. Never "Bill" on one and "Invoice" on the other. |
| **Navigation** | The same sections, in the same order, under the same labels: Billing, Quotations, History, Customers, Inventory, Analytics, Reports, Sync, Settings, Users. |
| **Page anatomy** | Sidebar → topbar with the page title → one `.panel`. Filters in a `.viewbar-row`, lists in `table.dt`, totals in `tfoot`, paging in `.pager`. |
| **Figures** | Every amount is computed in Rust (`core`) or Elixir (the context) and *displayed*, never recomputed in JavaScript. Both round with the same rule and show `₹` with Indian grouping. |
| **GST** | Intra-state splits CGST + SGST, inter-state is IGST, decided by place of supply against the home state. Identical wording on both. |
| **Status words** | `Draft`, `Sent`, `Converted`, `Expired`, `Rejected` for quotations; `Paid`, `Part paid`, `Unpaid` for invoices. One `.tag` colour per word, the same on both. |
| **Keyboard** | F2 search item, F5 save and print, F9 settings, Esc clear. The web binds the same keys. |
| **Empty and error states** | Same wording. "No items added yet", "Attach a customer first", "barcode … is already on …". |
| **Permissions** | Owner-only is owner-only on both: price lists, the discount ceiling, the scanner threshold, stock adjustment, demo data, user accounts. |

## What may differ, and only this

| | Web | Desktop |
| --- | --- | --- |
| Data | Postgres, multi-tenant | local SQLite, one shop |
| Reach | any browser, signed in | one machine, offline-first |
| Push | LiveView over a socket | `sync_queue` drained by a worker |
| Printing | browser print / server PDF | the console's own print view |
| Scanner | browser keydown timing | the same timing, read by `app.js` |
| Install | a URL | an installer and an app icon |
| Session | cookie, server-held | a row in the local database |

Anything not in that table is meant to match.

## Component map

`design-system/components.css` is imported byte-for-byte by both. Where a runtime still
calls something by its own name, that name is an **alias**, not a second implementation:

| Shared class | Web | Desktop |
| --- | --- | --- |
| `.app-shell .sidebar .topbar .panel` | `Layouts.app/1` | `index.html` shell |
| `.nav-item` `.nav-icon` `.nav-badge` | `Layouts.app/1` | `index.html`, `showPane()` |
| `table.dt` | `<.th>` + stream rows | `.grid-table`, same rules |
| `.btn .btn-primary .btn-icon` | `core_components.button/1` | utility classes |
| `.input .select .field` | `core_components.input/1` | utility classes |
| `.tag .tag-*` | `core_components.tag/1` | `statusTag()` |
| `.pager` | `Paging.pager/1` | list footers |
| `.empty` | `empty_state/1` | `#empty-rows` |
| `.modal` | `core_components.modal/1` | inline panels |

## Where each stands today

Desktop is the reference implementation: it consumes the kit and is the only one of the
two that has been compiled against it.

**Done on desktop** — shared tokens and the rust brand; the shell (canvas, sidebar on
canvas, topbar carrying the page title, one white panel); table metrics; 13px Inter;
foldable sections; the sticky billing footer.

**Still to do on desktop**

- Page actions (`Record Purchase`, `Add Item`, `Export CSV`) still sit inside the panel.
  The kit puts them in `.topbar-actions`.
- `.grid-table` should be renamed `.dt` so the markup matches the web's.
- No `.tag` yet: statuses are hand-rolled spans. `.pager` is unused — the lists are not
  paged.
- The F-key strip below the panel has no equivalent in the kit or the web.

**Still to do on web** — all of it. The kit has never been compiled there. The steps are
in `REALINVOICE_CLOUD_PROMPT.md`; `design-system/README.md` says how to import it, and
the desktop proves it compiles under Tailwind v4 as an imported file, `@theme` included.

## Changing either one

1. If it is visual, change `design-system/` — never one app's own CSS.
2. If it is a flow, a word or a figure, change **both** in the same week and note it here.
3. A component in one runtime and not the other is a bug on the backlog, not a decision.
