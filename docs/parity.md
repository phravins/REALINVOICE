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
| **Status words** | `Paid`, `Part-paid`, `Unpaid`, `Cancelled` for invoices; `Draft`, `Sent`, `Converted`, `Expired`, `Rejected` for quotations. One `.tag` colour per word, the same on both. |
| **Invoice document** | The web's invoice document (`invoice.css`): what the till shows and prints is what the back office shows. |
| **Permissions** | Owner-only is owner-only on both. |
| **Buttons** | The web's, in place and in behaviour. Each page's own header action (*New invoice* on Invoices, *New customer* on Customers, *New item* on Items; none on the dashboard, which has the web's Shortcuts). A record opens from its name; the row offers verbs, with Delete as a red trash icon. A save button says *Saving…* and is disabled while it works (`phx-disable-with`); a form's primary reads *Add …* when new and *Save changes* when editing, with a ghost *Cancel* beside it. The bill's save waits until there is a line. Every confirmation is the web's confirm box (`#app-confirm`), red and starting on Cancel for anything destructive — never the browser's `confirm()` or `prompt()`. |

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
| Keyboard | — | F2 find item, F5 save & print, F9 sync, Esc clear the bill, with their hints under the bill |
| Sync state | Billing desks (every till) | a *Connected* badge in the topbar, and Settings › Sync (this till) |
| Screens | Purchases, Vendors, Receipts, GST, Billing desks, Audit log, Backup | Quotations, Price lists, Discount limit, Barcode scanner, Demo data |
| Company | Settings › Company, where it is edited | Settings › Company, the same form: read-only on a till linked to a back office (the office's copy arrives on the pull as `company_profile`), editable on a till that stands alone |
| Summary | beside the form only on very wide screens | beside the form from 1024px, sticky: a till keeps its total in sight |

The last row is a difference of *scope*, not of design: the desktop does not list a
screen it has no data behind, and its own screens are drawn with the web's parts.

## The rebuild, stage by stage

| Stage | What | State |
| --- | --- | --- |
| 1 | The web's CSS, copied; daisyUI's `.btn` and `--border` collisions removed; the shell — grouped sidebar, workspace button, account menu, page header | done |
| 2 | Lists as the web's tables — Invoices, Quotations, Customers, Items: filter bar, count line, S.No, icon headers, status tags, row actions. A record opens as the web's record page (customer, item, purchase) | done |
| 3 | The bill as the web's invoice form (Invoice details, Line items, Summary), keeping F2/F5/F9/Esc and the scanner | done |
| 4 | Dashboard (period switcher, stat cards, sparklines, daily chart, breakdown cards), the web's invoice document on screen and on paper, and Reports & exports | done |
| 5 | Settings as the web's settings shell — the sidebar becomes the settings menu, with Sync and Users & roles inside it — plus the sign-in page, dialogs and toasts | done |
| 6 | The seller and the codes: Settings › Company, HSN/SAC on items (form and list) and on every invoice line, and the invoice document's supplier, bank, UPI and terms, with the tax summary by HSN/SAC and rate | done |
| 7 | Buttons as the web's: per-page header actions, the dashboard Shortcuts, the customer form (new and edit), Delete as a row action, busy labels, the bill's Cancel, and the web's confirm box in place of the browser's | done |
| 8 | The buyer's billing address: on the customer form and page, and under *Bill to* as the web prints it (name, address, GSTIN, its state, mobile); synced both ways | done |

No screen still uses daisyUI's components: only its radius utilities are compiled, and
its theme variables point at the web's tokens.

## Keeping the copy current

```
bash tools/sync-web-css.sh /path/to/REALINVOICE-WEB
bash tools/vendor-icons.sh /path/to/REALINVOICE-WEB/deps/heroicons/optimized
bash tools/build-css.sh
```

Each copied file is stamped with the web commit it came from. Never edit them here.

`tools/patch-daisyui.sh` renames daisyUI's `--border` (a *width*) to `--dz-border`, because
the web uses `--border` as a *colour*. Run it again after upgrading the vendored daisyUI.

## Changing either one

1. If it is visual, change the web, then run the sync script here.
2. If it is a flow, a word or a figure, change **both** in the same week and note it here.
3. A screen that looks different in one runtime is a bug on the backlog, not a decision.
