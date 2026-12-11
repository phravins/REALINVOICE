# Web / desktop parity

RealInvoice is **one product with two runtimes**. REALINVOICE-WEB is Phoenix LiveView in
Elixir; the Office Console is Tauri in Rust. That is the whole of the difference, and it
is not a licence for the two to look or behave differently.

**The web is the reference.** Where the two disagree, the desktop is wrong. The desktop
copies the web's CSS verbatim (`tools/sync-web-css.sh` → `desktop/assets/css/web/`)
and rebuilds the web's markup screen by screen; it adds no colour, radius or type step of
its own.

## The test

> A cashier trained on one must recognise the other on sight, and a figure must read the
> same in both.

If a change fails that, it is a parity bug, and the fix goes in the desktop.

## What must be identical

| | Rule |
| --- | --- |
| **Look** | The web's CSS, copied, not re-typed: the TransAcct kit, the bridge, the palette. Cream canvas `#f7f4ee`, white panel, rust brand `#c1571f`, Inter 13px. |
| **Shell** | `Layouts.app/1`: the workspace button, navigation grouped under *Sales*, *Catalogue*, *Insights*, *Admin*, the signed-in person at the foot with a menu that opens upwards, and a topbar with the page's icon, title, count and one line of context. |
| **Vocabulary** | The same thing has the same name on both. Invoices, Quotations, Customers, Items & services, Reports & exports, Settings. A bill being written is a *New invoice*. |
| **Figures** | Every amount is computed in Rust (`core`) or Elixir (the context) and *displayed*, never recomputed in JavaScript. Both round with the same rule and show `₹` with Indian grouping. |
| **GST** | Intra-state splits CGST + SGST, inter-state is IGST, decided by place of supply against the home state. Identical wording on both. |
| **Status words** | `Paid`, `Part-paid`, `Unpaid` for invoices; `Draft`, `Sent`, `Converted`, `Expired`, `Rejected` for quotations. One `.tag` colour per word, the same on both. |
| **Permissions** | Owner-only is owner-only on both. |

## What may differ, and only this

| | Web | Desktop |
| --- | --- | --- |
| Data | Postgres, multi-tenant | local SQLite, one shop |
| Reach | any browser, signed in | one machine, offline-first |
| Push | LiveView over a socket | `sync_queue` drained by a worker |
| Printing | browser print / server PDF | the console's own print view |
| Install | a URL | an installer and an app icon |
| Session | cookie, server-held | a row in the local database |
| Landing | Dashboard | **New invoice** — a till opens on the bill |
| Keyboard | — | F2 / F5 / F9 / Esc, with their hints under the bill |
| Sync state | — | a *Connected* badge in the topbar and a *Sync* page |
| Screens | Purchases, Vendors, Receipts, GST, Billing desks | Quotations, Sync, Users |

The last row is a difference of *scope*, not of design: the desktop does not list a
screen it has no data behind, and its own screens are drawn with the web's parts.

## The rebuild, stage by stage

| Stage | What | State |
| --- | --- | --- |
| 1 | The web's CSS, copied; daisyUI's `.btn` and `--border` collisions removed; the shell — grouped sidebar, workspace button, account menu, page header | **done** |
| 2 | Lists as the web's tables — Invoices, Customers, Items: S.No, header icons, status tags, row actions, toolbar, count line | next |
| 3 | The invoice form as the web's (details grid, line items, notes, summary), keeping F2/F5/Esc and the scanner | |
| 4 | Dashboard (period switcher, stat cards, chart) and the invoice document view | |
| 5 | Settings as the web's settings shell, with Sync and Users inside it | |

Until a screen is rebuilt it still carries daisyUI utility classes. They render in the
web's palette (daisyUI's theme variables point at the web's tokens in `app.css`), so the
colours already match; the structure catches up stage by stage.

## Keeping the copy current

```
bash tools/sync-web-css.sh /path/to/REALINVOICE-WEB
bash tools/build-css.sh
```

Each copied file is stamped with the web commit it came from. Never edit them here.

`tools/patch-daisyui.sh` renames daisyUI's `--border` (a *width*) to `--dz-border`, because
the web uses `--border` as a *colour*. Run it again after upgrading the vendored daisyUI.

## Changing either one

1. If it is visual, change the web, then run the sync script here.
2. If it is a flow, a word or a figure, change **both** in the same week and note it here.
3. A screen that looks different in one runtime is a bug on the backlog, not a decision.
