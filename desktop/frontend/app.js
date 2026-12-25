/*
 * Office Console — Billing pane (stage 2).
 *
 * Plain ES5-compatible DOM code, no framework and no build step: what these SME billing
 * machines load is these three files and nothing else.
 *
 * The one rule that shapes this file: no money is computed here. Row totals, the GST
 * split and the grand total all come back from the `quote_invoice` command, which calls
 * core's GST module — the same code that will price the invoice when stage 3 saves it.
 * JavaScript only formats what core returns.
 */

(function () {
  "use strict";

  var invoke =
    window.__TAURI__ && window.__TAURI__.core ? window.__TAURI__.core.invoke : null;

  var $ = function (id) {
    return document.getElementById(id);
  };

  function status(text) {
    $("status-line").textContent = text;
  }

  function escapeHtml(value) {
    return String(value).replace(/[&<>"']/g, function (ch) {
      return { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[ch];
    });
  }

  /** Indian grouping, two decimals: 1,23,900.00 */
  function money(value) {
    return Number(value).toLocaleString("en-IN", {
      minimumFractionDigits: 2,
      maximumFractionDigits: 2,
    });
  }

  /**
   * A quantity as a count rather than as money.
   *
   * `money` would write a single unit as "1.00", which reads as a price. Three decimals
   * are kept where they are actually used — half a kilo of nails is 0.5 — and dropped
   * where they are not.
   */
  function countOf(value) {
    return String(Math.round(value * 1000) / 1000);
  }

  function rupees(value) {
    return "₹" + money(value);
  }

  function errText(err) {
    return err && err.message ? err.message : String(err);
  }

  function bridgeMissing(where) {
    status(where + ": Tauri bridge unavailable — run this through the desktop app.");
  }

  /* ------------------------------------------------------------- busy buttons */

  /**
   * The web's `phx-disable-with`: while a save is in flight its button is disabled and
   * says what is happening ("Saving…"), so a second click cannot send it twice and
   * nobody wonders whether the first one registered. `idle` puts the label back.
   */
  function busy(button, label) {
    if (!button) return;
    if (button.dataset.idleHtml === undefined) button.dataset.idleHtml = button.innerHTML;
    button.disabled = true;
    button.textContent = label || "Saving…";
  }

  function idle(button) {
    if (!button) return;
    button.disabled = false;
    if (button.dataset.idleHtml !== undefined) {
      button.innerHTML = button.dataset.idleHtml;
      delete button.dataset.idleHtml;
    }
  }

  /* ------------------------------------------------------------ confirm box */

  /**
   * The web's confirm box (assets/js/confirm_dialog.js), as a promise.
   *
   * `opts`: `message`, and optionally `title` ("Please confirm"), `ok` ("Confirm"),
   * `tone: "danger"` for a red confirm button, and `value` to ask for a line of text —
   * then the promise resolves to the text, or null when cancelled. Otherwise it resolves
   * true or false.
   *
   * A destructive action starts on Cancel, so Enter never confirms by accident; a click
   * on the dimmed backdrop is Cancel, and so is Esc.
   */
  function askConfirm(opts) {
    var box = $("app-confirm");
    var asking = typeof opts.value === "string";
    var danger = opts.tone === "danger";
    var ok = $("app-confirm-ok");
    var okDanger = $("app-confirm-ok-danger");
    var input = $("app-confirm-input");

    $("app-confirm-title").textContent = opts.title || "Please confirm";
    $("app-confirm-message").textContent = opts.message || "";
    ok.hidden = danger;
    okDanger.hidden = !danger;
    ok.textContent = opts.ok || "Confirm";
    okDanger.textContent = opts.ok || "Confirm";
    box.querySelector('[data-confirm-icon="default"]').hidden = danger;
    box.querySelector('[data-confirm-icon="danger"]').hidden = !danger;
    input.hidden = !asking;
    input.value = asking ? opts.value : "";

    return new Promise(function (resolve) {
      box.returnValue = "";
      box.addEventListener("close", function () {
        var yes = box.returnValue === "ok";
        if (asking) resolve(yes ? input.value : null);
        else resolve(yes);
      }, { once: true });
      if (typeof box.showModal === "function") {
        box.showModal();
      } else {
        // A webview without <dialog>: fall back to the browser's own boxes.
        box.returnValue = asking
          ? ((input.value = window.prompt(opts.message, opts.value)) != null ? "ok" : "cancel")
          : (window.confirm(opts.message) ? "ok" : "cancel");
        box.dispatchEvent(new Event("close"));
        return;
      }
      if (asking) {
        input.focus();
        input.select();
      } else {
        (danger ? $("app-confirm-cancel") : ok).focus();
      }
    });
  }

  // A click on the dimmed backdrop (outside the panel) closes it, like Cancel.
  $("app-confirm").addEventListener("click", function (event) {
    if (event.target === $("app-confirm")) $("app-confirm").close("cancel");
  });

  // While the box is open it owns the keyboard: Esc closes it (the dialog's own
  // behaviour) and must not also clear the bill behind it, and F2/F5/F9 must not act on
  // a screen the cashier cannot see properly.
  window.addEventListener("keydown", function (event) {
    if (!$("app-confirm").open) return;
    event.stopImmediatePropagation();
    if (/^F\d+$/.test(event.key)) event.preventDefault();
    // Enter in the text field confirms, as typing a new name and pressing Enter should.
    if (event.key === "Enter" && event.target === $("app-confirm-input")) {
      event.preventDefault();
      $("app-confirm").close("ok");
    }
  }, true);

  /* --------------------------------------------------------------------- state */

  /** The resolved customer, or null. `place_of_supply` drives the GST split. */
  var customer = null;

  /**
   * Every price list, and the one the bill on screen is being priced from.
   *
   * `activeList` is the attached customer's list, or the default when nobody is
   * attached — which is what a walk-in would pay, and what the picker quotes before
   * anyone is resolved. It is a cache of a decision core owns: the save re-resolves from
   * the stored customer and refuses if the two disagree.
   */
  var priceLists = [];
  var activeList = null;

  /**
   * The whole-bill discount, and the ceiling a cashier may reach without an owner.
   *
   * Both are only ever *displayed* from here. The discount is sent to core with the save
   * and re-applied there, and the ceiling is enforced in Rust — a gate the frontend can
   * open is not a gate.
   */
  var invoiceDiscount = { type: "none", value: 0 };
  var discountLimitPct = 15;

  /** What the attached customer already owes, for the badge and the credit-limit check. */
  var customerBalance = 0;

  /* --------------------------------------------------------------- scanner input */

  /**
   * The largest average gap between keystrokes, in milliseconds, that still reads as a
   * barcode scan rather than as typing.
   *
   * Refreshed from core at sign-in and whenever an owner changes it. The 50 here is only
   * what the detector uses in the moment between the screen appearing and that answer
   * coming back; core owns the real value.
   */
  var scanGapMs = 50;

  /**
   * The fewest characters a burst must carry before it can be called a scan.
   *
   * Real barcodes are eight digits and up. Requiring a few characters keeps a fast
   * two-letter code followed by Enter from being read as a scan, and costs nothing:
   * nobody scans a three-character barcode.
   */
  var SCAN_MIN_LENGTH = 4;

  /** A pause this long ends a burst. Two scans in a row are two bursts, not one. */
  var SCAN_BURST_GAP_MS = 1000;

  /**
   * Watches one input for keyboard-wedge scanner bursts.
   *
   * A wedge scanner is a keyboard as far as the browser is concerned: it types the
   * barcode and presses Enter. Nothing in the event says which device sent it, so the
   * only thing left to read is the timing — a scanner puts characters down a few
   * milliseconds apart, a person a hundred and fifty or more. The two populations do not
   * overlap, which is what makes this workable at all.
   *
   * It is deliberately biased towards *missing* a scan. A burst that is not recognised
   * falls through to the search list the cashier was already using, which costs one
   * click. A burst wrongly called a scan puts an item on a bill nobody asked for, and
   * that goes out of the shop with a customer. So every doubt resolves to "typing":
   *
   *   * the average gap is used rather than the largest, so one scheduling hiccup in the
   *     middle of an otherwise instant burst does not disqualify it — but the average of
   *     a human's gaps is nowhere near the threshold either way;
   *   * any editing key at all — a backspace, a delete, an arrow — abandons the burst,
   *     because a scanner never corrects itself. Somebody who backspaces is typing;
   *   * a pause resets it, as does leaving the box or pressing Escape;
   *   * a paste produces no per-character keystrokes, so it is left as typing.
   *
   * `onScan` is called with the trimmed text, and the Enter is swallowed. Anything not
   * recognised is left completely alone — the input behaves exactly as it did before.
   */
  function watchForScans(input, onScan) {
    var times = [];
    var edited = false;

    function reset() {
      times = [];
      edited = false;
    }

    input.addEventListener("focus", reset);
    input.addEventListener("blur", reset);

    input.addEventListener("keydown", function (event) {
      // A modifier means a shortcut, not a barcode.
      if (event.ctrlKey || event.metaKey || event.altKey) return reset();

      if (event.key === "Enter") {
        var text = input.value.trim();
        var scanned =
          !edited &&
          text.length >= SCAN_MIN_LENGTH &&
          // Every character in the box has to have been typed here. A burst that
          // started before the box was cleared, or text that arrived by paste, is not
          // something this detector can vouch for.
          times.length === input.value.length &&
          averageGap(times) <= scanGapMs;
        reset();
        if (!scanned) return;
        event.preventDefault();
        onScan(text);
        return;
      }

      // A scanner emits the code and Enter, nothing else. Correcting or moving the caret
      // is a person at a keyboard, so the burst stops being a candidate.
      if (
        event.key === "Backspace" ||
        event.key === "Delete" ||
        event.key.indexOf("Arrow") === 0 ||
        event.key === "Home" ||
        event.key === "End"
      ) {
        edited = true;
        times = [];
        return;
      }

      if (event.key === "Escape" || event.key === "Tab") return reset();

      // Printable characters only: Shift, CapsLock and friends carry no timing of their
      // own and would otherwise show up as two keystrokes zero milliseconds apart.
      if (event.key.length !== 1) return;

      var now = Date.now();
      if (times.length && now - times[times.length - 1] > SCAN_BURST_GAP_MS) reset();
      times.push(now);
    });

    return { reset: reset };
  }

  /** The mean interval between keystrokes, or Infinity when there are too few to tell. */
  function averageGap(times) {
    if (times.length < 2) return Infinity;
    return (times[times.length - 1] - times[0]) / (times.length - 1);
  }

  function listName(id) {
    var match = priceLists.filter(function (l) { return l.id === id; })[0];
    return match ? match.name : "";
  }

  /** Billing rows: { item_id, item_code, description, qty, rate, tax_rate, total }. */
  var rows = [];

  /** Guards against an older quote landing after a newer one. */
  var quoteSeq = 0;

  /** Last quote returned by core, for the Print & Lock payload. */
  var lastQuote = null;

  /** True once a save succeeds. A locked screen is read-only until New Transaction. */
  var locked = false;

  /** The invoice this screen just saved, for the print preview. */
  var lastSaved = null;

  /** Rows currently listed in the History pane. */
  var historyRows = [];

  /* ----------------------------------------------- shared renderers (billing + history) */

  /**
   * The financial summary. One implementation, two callers: the billing card feeds it a
   * live quote from core, the history detail feeds it a saved invoice. Intra-state shows
   * CGST + SGST, inter-state shows IGST — never both.
   */
  /**
   * The totals block, on the billing card and on a saved invoice alike.
   *
   * Collapsed to one line — the grand total and a chevron — because on a screen full of
   * item rows the grand total is the only figure anyone reads most of the time, and six
   * lines of breakdown push real data off the bottom. The chevron opens the working.
   *
   * When anything was discounted the working shows all of it: what it would have cost,
   * what came off, and what tax was then charged on. Collapsing the discount into the
   * subtotal would leave a cashier unable to answer "why is this not the shelf price",
   * and an auditor unable to answer it at all — so the detail is one click away, never
   * absent.
   */

  /**
   * Which totals blocks the operator has opened, by element id.
   *
   * Kept outside the element because `renderTotals` rewrites its contents on every
   * re-quote: state stored in the DOM would snap shut on every keystroke.
   */
  var openTotals = {};

  function renderTotals(el, t) {
    // The web's summary (`#invoice-summary`): one row per figure that is not zero, the
    // grand total last. No fold: on the web the working is always shown, and a cashier
    // asked "why is this not the shelf price" needs the discount row in sight.
    function row(label, value, cls) {
      return (
        '<div class="flex items-baseline justify-between gap-6 py-3">' +
        '<dt class="text-ink-2">' + label + "</dt>" +
        '<dd' + (cls ? ' class="' + cls + '"' : "") + ">" + value + "</dd></div>"
      );
    }
    var rows = "";
    if (t.discount_amount > 0) {
      rows += row("Before discount", rupees(t.pre_discount_subtotal));
      rows += row("Discount", "−" + rupees(t.discount_amount), "neg");
    }
    rows += row("Taxable value", rupees(t.subtotal));
    if (t.intra_state) {
      rows += row("CGST", rupees(t.cgst)) + row("SGST", rupees(t.sgst));
    } else {
      rows += row("IGST", rupees(t.igst));
    }
    el.innerHTML =
      '<dl class="divide-y divide-line border-y border-line tnum">' + rows +
      '<div class="flex items-baseline justify-between gap-6 py-3">' +
      '<dt class="font-medium">Grand total</dt>' +
      '<dd class="text-xl font-semibold" data-grand-total>' + rupees(t.grand_total) + "</dd></div>" +
      "</dl>";
  }

  // An empty bill shows a summary of noughts, as the web's does, rather than a blank
  // space where the total will be: the shape of the answer is there before the question.
  renderTotals($("billing-totals"), {
    intra_state: true, discount_amount: 0, pre_discount_subtotal: 0, subtotal: 0,
    cgst: 0, sgst: 0, igst: 0, grand_total: 0,
  });

  /**
   * One listener for every fold on every page, present and future.
   *
   * Delegated from the document because the totals blocks are rewritten constantly and
   * live on five different screens; a listener per render would leak one per keystroke.
   * The foldable sections are static markup and could have had their own, but there is no
   * reason for two mechanisms: a fold is a button and the element after it, everywhere.
   *
   * The two differ only in how the chevron is drawn. A totals strip rotates a utility
   * class because its markup is built in JavaScript; a section leaves it to CSS, which
   * reads the aria-expanded the button has to carry anyway.
   */
  document.addEventListener("click", function (event) {
    var toggle = event.target.closest("[data-totals-toggle], [data-section-toggle]");
    if (!toggle) return;

    var panel = toggle.nextElementSibling;
    if (!panel) return;

    var key = toggle.getAttribute("data-section-toggle");
    var open = key ? panel.classList.contains("is-shut") : panel.hidden;

    if (key) {
      foldTo(panel, open);
    } else {
      panel.hidden = !open;
    }
    toggle.setAttribute("aria-expanded", String(open));

    var spun = toggle.querySelector(".hero-chevron-down");
    if (spun && toggle.hasAttribute("data-totals-toggle")) {
      spun.classList.toggle("rotate-180", open);
    }

    // Remembered for the session, so a cashier who folds the discount away does not have
    // it back on the next bill. Keyed by the section's own name where it has one, and by
    // the block's id for the totals strips, which is what they already used.
    if (key) {
      openSections[key] = open;
    } else if (toggle.parentElement && toggle.parentElement.id) {
      openTotals[toggle.parentElement.id] = open;
    }
  });

  /**
   * Opens or shuts one section body on a height transition.
   *
   * `hidden` cannot be animated: it is `display: none`, and there is nothing between none
   * and block to tween. So the body keeps its box and loses its height instead, and
   * `inert` is what actually takes a shut one out of the tab order and away from a screen
   * reader — the job `hidden` used to do.
   *
   * Both directions measure the real height first and animate from or to it, so nothing is
   * clipped by a guess at how tall a price list might get. On the way open the height is
   * released back to `auto` once the transition ends, because a section that has been
   * opened and then had a row added to it must be free to grow.
   *
   * `instant` skips the tween for the restore-on-pane-change path, where animating six
   * sections the user has not touched would look like the screen was assembling itself.
   */
  function foldTo(panel, open, instant) {
    var reduced =
      window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    var quiet = instant || reduced;

    if (open) {
      panel.classList.remove("is-shut");
      panel.removeAttribute("inert");
      panel.setAttribute("aria-hidden", "false");
      if (quiet) {
        panel.style.height = "";
        return;
      }
      panel.style.height = panel.scrollHeight + "px";
      panel.addEventListener("transitionend", function done(event) {
        if (event.propertyName !== "height") return;
        panel.removeEventListener("transitionend", done);
        // Back to auto, or a section that grows a row afterwards would be cut off at the
        // height it happened to have when it opened.
        panel.style.height = "";
      });
      return;
    }

    panel.setAttribute("aria-hidden", "true");
    panel.setAttribute("inert", "");
    if (quiet) {
      panel.style.height = "";
      panel.classList.add("is-shut");
      return;
    }
    // From its real height, not from auto: a transition out of `auto` does not run.
    panel.style.height = panel.scrollHeight + "px";
    // Read back, so the browser commits that height before the class changes it.
    void panel.offsetHeight;
    panel.style.height = "";
    panel.classList.add("is-shut");
  }

  /**
   * Which sections are open, by name, for this session.
   *
   * Seeded from the markup on first paint — whatever `aria-expanded` the HTML ships is
   * the default — and overwritten from then on by what the user actually does.
   */
  var openSections = {};

  /**
   * Opens or shuts one section from code, without pretending a click happened.
   *
   * Used where the app knows better than the default: a discount that is actually set
   * must not stay folded away just because the last bill had none.
   */
  function setSection(name, open) {
    var toggle = document.querySelector('[data-section-toggle="' + name + '"]');
    if (!toggle) return;
    var panel = toggle.nextElementSibling;
    if (!panel) return;
    foldTo(panel, open);
    toggle.setAttribute("aria-expanded", String(open));
    openSections[name] = open;
  }

  /** Writes the line a section shows while it is shut. */
  function sectionSummary(name, text) {
    var el = document.querySelector('[data-section-summary="' + name + '"]');
    if (el) el.textContent = text;
  }

  // Restores the session's folds whenever a pane is shown, because the markup's own
  // aria-expanded is only right the first time.
  function restoreSections(root) {
    Array.prototype.forEach.call(
      root.querySelectorAll("[data-section-toggle]"),
      function (toggle) {
        var name = toggle.getAttribute("data-section-toggle");
        if (!(name in openSections)) return;
        var panel = toggle.nextElementSibling;
        if (!panel) return;
        // Instant: the user did not press anything, and six sections tweening open on
        // arrival looks like the screen is assembling itself.
        foldTo(panel, openSections[name], true);
        toggle.setAttribute("aria-expanded", String(openSections[name]));
      }
    );
  }

  /** A saved invoice's totals, in the shape renderTotals expects. */
  function totalsOf(invoice) {
    return {
      // A stored invoice carries the split itself: IGST is only ever set inter-state.
      intra_state: !(invoice.igst > 0),
      // Read from the row as stored, never recomputed — which is what makes reopening a
      // discounted invoice show the breakdown it was billed with.
      pre_discount_subtotal: invoice.pre_discount_subtotal,
      discount_amount: invoice.discount_amount,
      subtotal: invoice.subtotal,
      cgst: invoice.cgst,
      sgst: invoice.sgst,
      igst: invoice.igst,
      grand_total: invoice.grand_total,
    };
  }

  /**
   * The item rows. `editable` gives each row a Qty box and a remove button for the
   * billing card; without it the same columns render as plain text for the read-only
   * detail view and the printable sheet.
   */
  function lineRowsHtml(lines, editable) {
    return lines
      .map(function (line, index) {
        var qty = editable
          ? '<input class="input input-sm w-full text-right tnum" type="number" min="0" ' +
            'step="any" value="' + line.qty + '" data-index="' + index +
            '" aria-label="Quantity for ' + escapeHtml(line.item_code) + '" />'
          : escapeHtml(String(line.qty));

        var remove = editable
          ? '<td class="cell-actions"><button type="button" class="btn btn-ghost btn-sm" ' +
            'data-remove="' + index + '" title="Remove line" aria-label="Remove ' +
            escapeHtml(line.item_code) + '"><span class="hero-x-mark size-4" ' +
            'aria-hidden="true"></span></button></td>'
          : "";

        // The web's Disc column. Here it opens the one discount editor rather than being
        // a box per row: most rows never carry one.
        var discounted = line.discount_type && line.discount_type !== "none" &&
                         line.discount_value > 0;
        var disc;
        if (editable) {
          disc =
            '<button type="button" data-discount="' + index + '" ' +
            'title="Discount this line" aria-label="Discount ' + escapeHtml(line.item_code) +
            '" class="btn btn-ghost btn-xs ' + (discounted ? "text-neg" : "text-ink-3") + '">' +
            (discounted ? escapeHtml(discountLabel(line)) : "—") + "</button>";
        } else if (discounted) {
          disc = '<span class="neg">−' + money(line.discount_amount) +
            (line.discount_type === "percentage" ? " (" + escapeHtml(discountLabel(line)) + ")" : "") +
            "</span>";
        } else {
          disc = '<span class="text-ink-4">—</span>';
        }

        // The item as the web shows it, by what it is called, with the code under it. A
        // one-off's code is a generated key nobody reads, so it carries a tag instead.
        var code = line.custom
          ? kitTag("gray", "One-off")
          : '<span class="text-xs text-ink-3">' + escapeHtml(line.item_code) + "</span>";

        return (
          "<tr>" +
          '<td class="sno-cell cell-id"></td>' +
          '<td class="min-w-56"><span class="block">' + escapeHtml(line.description) + "</span>" +
          code +
          // Filled in by showStockWarnings() once core has answered. An id per row rather
          // than a re-render, so a warning appearing cannot move the caret out of the
          // quantity box that is being typed in.
          '<span data-stock-warn="' + index + '"></span>' +
          "</td>" +
          '<td class="' + (editable ? "" : "num") + '">' + qty + "</td>" +
          '<td class="num">' + money(line.rate) + "</td>" +
          '<td class="num">' + disc + "</td>" +
          '<td class="num">' + escapeHtml(String(Number(line.tax_rate))) + "%</td>" +
          '<td class="num font-medium" data-total="' + index + '">' + money(line.total) + "</td>" +
          remove +
          "</tr>"
        );
      })
      .join("");
  }

  /** Paise, the way core rounds. Only ever used to subtract two figures core produced. */
  function gstRound(value) {
    return Math.round(value * 100) / 100;
  }

  /** `partially_paid` -> "Partially paid". */
  function statusWords(status) {
    return {
      unpaid: "Unpaid",
      partially_paid: "Part-paid",
      paid: "Paid",
    }[status] || status;
  }

  /**
   * A pill for an invoice's payment status.
   *
   * "Paid" gets no pill: it is the ordinary case, and a column of green ticks buries the
   * two rows somebody is actually looking for.
   */
  /**
   * A column header: an icon, then the label.
   *
   * The icon is what turns a row of words into a row of columns — you find the money
   * column by its shape before you have read anything. `extra` carries the width and
   * alignment, which stay per-table because only the table knows them.
   *
   * `iconClass` is the **whole** class, `"hero-banknotes"` and not `"banknotes"`.
   * Tailwind emits only the classes it can literally see in the source, so a name
   * assembled here from a fragment would produce an empty square and no error.
   */
  function colHead(iconClass, label, extra) {
    // The web's `<.th>`: a right-aligned column is `num`, which the kit right-aligns and
    // whose icon it moves to the far side of the label.
    var cls = (extra || "").replace(/\btext-right\b/, "num");
    return (
      '<th class="' + cls + '"><span class="th">' +
      (iconClass ? '<span class="' + iconClass + '" aria-hidden="true"></span>' : "") +
      escapeHtml(label) + "</span></th>"
    );
  }

  /**
   * A small coloured square carrying a name's initials.
   *
   * The colour is a hash of the name, so it is stable: the same customer is the same
   * colour on every screen, after every restart, on every till. That stability is the
   * whole point — an unstable colour would be decoration, a stable one lets somebody
   * find a row without reading it.
   *
   * Two letters from two words ("Sri Balaji" → SB), otherwise the first two characters,
   * which is what makes item codes like CEM-OPC-53 read as CE rather than as a blur.
   */
  function tile(name) {
    var text = String(name || "?").trim();
    var words = text.split(/[\s\-_/]+/).filter(Boolean);
    var initials =
      words.length > 1
        ? words[0].charAt(0) + words[1].charAt(0)
        : text.slice(0, 2);

    // djb2, because it is short and spreads short strings well. Any stable hash would
    // do; what matters is that it never changes.
    var hash = 5381;
    for (var i = 0; i < text.length; i += 1) {
      hash = ((hash << 5) + hash + text.charCodeAt(i)) | 0;
    }

    return (
      '<span class="tile tile-' + (Math.abs(hash) % 8) + '" aria-hidden="true">' +
      escapeHtml(initials) + "</span>"
    );
  }

  /** A name with its tile, for the cell that identifies a row. */
  function named(name) {
    // The web lists a name as plain text. The monogram tiles were the console's own.
    return '<span class="block truncate">' + escapeHtml(name) + "</span>";
  }

  /* ------------------------------------------------------- the web's components

     The few pieces of RealInvoice Web's core_components.ex that the lists are built
     from, written out once so every table draws them the same way. */

  /** `<.tag color dot>`: a coloured status word with a dot before it. */
  function kitTag(color, label, title) {
    return (
      '<span class="tag tag-' + color + '"' +
      (title ? ' title="' + escapeHtml(title) + '"' : "") +
      '><span class="dot"></span>' + escapeHtml(label) + "</span>"
    );
  }

  /**
   * `<.invoice_status>`: Cancelled, Paid, Part-paid or Unpaid, in the web's colours.
   * The web's Overdue and Credited need a due date and credit totals the till's list does
   * not carry, so they are not drawn here.
   */
  function invoiceStatusTag(invoice) {
    if (invoice.cancelled_at) {
      return kitTag("outline", "Cancelled",
        "Cancelled in the back office" + (invoice.cancel_reason ? ": " + invoice.cancel_reason : ""));
    }
    if (invoice.payment_status === "paid" || !(invoice.amount_due > 0)) return kitTag("green", "Paid");
    if (invoice.payment_status === "partially_paid") return kitTag("yellow", "Part-paid");
    return kitTag("gray", "Unpaid");
  }

  /**
   * `<.row_actions>`: the icon buttons at the end of a row. Each action is
   * `{icon, label, data, danger, disabledReason}`; `data` is the attribute the list's
   * click handler looks for, e.g. `data-print="3"`.
   */
  function rowActions(actions) {
    return (
      '<div class="row-actions">' +
      actions
        .map(function (a) {
          var button =
            '<button type="button" class="btn btn-icon' + (a.danger ? " is-danger" : "") + '" ' +
            (a.data || "") + ' aria-label="' + escapeHtml(a.label) + '"' +
            (a.disabledReason ? " disabled" : ' title="' + escapeHtml(a.label) + '"') + ">" +
            '<span class="' + a.icon + ' size-4" aria-hidden="true"></span></button>';
          // The tooltip sits on a wrapper, as on the web: a disabled button takes no
          // pointer events, so its own title would never show.
          return a.disabledReason
            ? '<span class="inline-flex cursor-not-allowed" title="' +
                escapeHtml(a.disabledReason) + '">' + button + "</span>"
            : button;
        })
        .join("") +
      "</div>"
    );
  }

  var MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

  /** "2026-12-11" (or a timestamp) -> "11 Dec 2026", the web's `date/1`. */
  function shortDate(iso) {
    var m = /^(\d{4})-(\d{2})-(\d{2})/.exec(String(iso || ""));
    if (!m) return iso || "—";
    return Number(m[3]) + " " + MONTHS[Number(m[2]) - 1] + " " + m[1];
  }

  /** "credit" -> "Credit": payment types read as words, as the web prints them. */
  function titleCase(word) {
    word = String(word || "");
    // Initialisms stay capitals: "UPI", not "Upi".
    if (/^(upi|neft|rtgs|imps)$/i.test(word)) return word.toUpperCase();
    return word.charAt(0).toUpperCase() + word.slice(1);
  }

  /** Runs `fn` once input has paused for `ms` — the web's `phx-debounce`. */
  function debounce(fn, ms) {
    var timer = null;
    return function () {
      clearTimeout(timer);
      timer = setTimeout(fn, ms);
    };
  }

  /** "3 invoices", "1 invoice". */
  function plural(n, one, many) {
    return n + " " + (n === 1 ? one : many || one + "s");
  }


  /** "10%" or "₹500" — how a line's discount was expressed, not what it came to. */
  function discountLabel(line) {
    if (line.discount_type === "percentage") return money(line.discount_value) + "%";
    if (line.discount_type === "flat") return "₹" + money(line.discount_value);
    return "";
  }

  /** `YYYY-MM-DD HH:MM:SS` -> `YYYY-MM-DD HH:MM`, falling back to the invoice date. */
  function stamp(invoice) {
    var at = invoice.created_at || "";
    return at.length >= 16 ? at.slice(0, 16) : invoice.date;
  }

  /* ----------------------------------------------------------------------- tabs */

  // Every sidebar item that opens a pane, in the main menu and the settings menu alike.
  var navItems = Array.prototype.slice.call(document.querySelectorAll(".nav-item[data-pane]"));

  /** The settings sections that are not panes of their own, as the web lists them. */
  var settingsItems = Array.prototype.slice.call(document.querySelectorAll(".nav-item[data-settings]"));

  /** The panes that live in Settings: the sidebar shows the settings menu for these. */
  var SETTINGS_PANES = { settings: true, sync: true, users: true };

  /** The section open in the Settings pane. */
  var settingsPage = "profile";

  /** The pane "Back to app" returns to: wherever the user was before Settings. */
  var appPane = "billing";

  var SETTINGS_PAGES = {
    profile: { icon: "hero-user-circle", subtitle: "Your account on this till" },
    account: { icon: "hero-key", subtitle: "How you sign in, and your password" },
    appearance: { icon: "hero-swatch", subtitle: "How this till looks" },
    company: { icon: "hero-building-office-2", subtitle: "Who is selling, as every invoice prints it" },
    numbering: { icon: "hero-hashtag", subtitle: "This till's invoice series" },
    pricelists: { icon: "hero-scale", subtitle: "What each kind of customer pays" },
    discount: { icon: "hero-receipt-percent", subtitle: "How far a cashier may discount" },
    scanner: { icon: "hero-qr-code", subtitle: "Telling a scan from typing" },
    demo: { icon: "hero-beaker", subtitle: "The sample data this till shipped with" },
    about: { icon: "hero-information-circle", subtitle: "This build of RealInvoice" },
  };

  /**
   * What each screen is called, the icon beside its name, and the one line under it —
   * the web's page header, written down once. The web names these in each LiveView's
   * `page_title`/`page_icon`/`page_subtitle`; the desktop has one script, so one table.
   *
   * Billing and Quotations are the same screen in two modes and name themselves ("New
   * invoice", "Quotation"), so `setDocMode` owns the title there and this steps aside.
   */
  var PAGES = {
    billing:    { title: "New invoice", icon: "hero-document-text",
                  subtitle: "Billed at this till" },
    history:    { title: "Invoices", icon: "hero-document-text",
                  subtitle: "Everything this till has billed" },
    quotations: { title: "Quotations", icon: "hero-document-duplicate",
                  subtitle: "Offers that have not been billed yet" },
    customers:  { title: "Customers", icon: "hero-users",
                  subtitle: "The people this till bills, and what they owe" },
    inventory:  { title: "Items & services", icon: "hero-cube",
                  subtitle: "What this till sells, and at what price" },
    analytics:  { title: "Dashboard", icon: "hero-squares-2x2",
                  subtitle: "How this till is doing" },
    reports:    { title: "Reports & exports", icon: "hero-chart-bar",
                  subtitle: "Money pending, and registers for your accountant" },
    sync:       { title: "Settings", icon: "hero-arrow-path",
                  subtitle: "Sync: this till's connection to the back office" },
    settings:   { title: "Settings", icon: "hero-cog-6-tooth",
                  subtitle: "Your account, the business, and who can do what" },
    users:      { title: "Settings", icon: "hero-user-group",
                  subtitle: "Users & roles: who can sign in on this till" }
  };

  /** The pane on screen, so a count that arrives late is only shown where it belongs. */
  var currentPane = "billing";

  /**
   * A record opened inside a pane — one customer's ledger, one invoice, an item being
   * edited — or null for the pane's own list. The web gives a record its own page, whose
   * topbar carries the record's name and its actions; this is that, without the route.
   */
  var currentView = null;

  /**
   * Shows the topbar actions for the current pane and view. An action declares where it
   * belongs with `data-page` (and `data-view` for a record), so the markup says it once.
   */
  function refreshPageActions() {
    var own = false;
    Array.prototype.forEach.call(document.querySelectorAll(".topbar-actions [data-page]"),
      function (el) {
        var show = el.dataset.page === currentPane &&
          (el.dataset.view || null) === currentView &&
          // An action can also be owner-only; the command refuses anyone else anyway.
          (el.dataset.owner === undefined || isOwner());
        el.hidden = !show;
        if (show) own = true;
      });
    // Every action carries the page (and record view) it belongs to, as the web's
    // topbars do: "New invoice" on Invoices, "New customer" on Customers, "New item" on
    // Items. A till still reaches a new bill from anywhere with F2, and from the
    // dashboard's Shortcuts.
    return own;
  }

  /**
   * Opens a record view in the current pane: its name becomes the page title, as on a
   * web show page. `setView(null)` goes back to the list and its title.
   */
  function setView(view, heading) {
    if (!view) return setPageTitle(currentPane);
    currentView = view;
    if (heading) {
      $("page-title").textContent = heading.title;
      $("page-subtitle").textContent = heading.subtitle || "";
      if (heading.icon) $("page-icon").className = "size-4 shrink-0 text-ink-3 " + heading.icon;
    }
    setPageCount(null);
    refreshPageActions();
  }

  function setPageTitle(name) {
    var el = $("page-title");
    if (!el) return;
    var page = PAGES[name] || { title: name, icon: "", subtitle: "" };
    if (name === "settings" && SETTINGS_PAGES[settingsPage]) {
      var section = SETTINGS_PAGES[settingsPage];
      page = { title: "Settings", icon: section.icon, subtitle: section.subtitle };
    }
    var icon = $("page-icon");
    if (icon) icon.className = "size-4 shrink-0 text-ink-3 " + page.icon;
    var sub = $("page-subtitle");
    if (sub) {
      sub.textContent = name === "billing" && docMode === "quotation"
        ? "An offer, priced as it would be billed. Nothing is billed until it is converted"
        : page.subtitle;
    }
    setPageCount(null);
    currentView = null;
    refreshPageActions();
    // The bill keeps the name `setDocMode` gave it ("Quotation"), so leaving for another
    // screen and coming back does not turn an open quotation into "New invoice".
    el.textContent = name === "billing" && lastTitle ? lastTitle : page.title;
  }

  /**
   * Lights the sidebar item a screen belongs to. The bill belongs to Invoices — or to
   * Quotations while a quotation is on it, since that is where the user came from.
   */
  function lightNav(name) {
    var inSettings = !!SETTINGS_PANES[name];
    $("tabs").hidden = inSettings;
    $("settings-tabs").hidden = !inSettings;
    $("settings-back").hidden = !inSettings;
    settingsItems.forEach(function (item) {
      var on = name === "settings" && item.dataset.settings === settingsPage;
      item.classList.toggle("is-active", on);
      if (on) item.setAttribute("aria-current", "page");
      else item.removeAttribute("aria-current");
    });
    var lit = name === "billing" && docMode === "quotation" ? "quotations" : name;
    navItems.forEach(function (item) {
      // `data-also` lights an item for a screen that belongs to it without being listed:
      // Invoices for a bill being written, as the web lights Invoices on /invoices/new.
      var also = (item.dataset.also || "").split(" ");
      var active = item.dataset.pane === lit || also.indexOf(lit) !== -1;
      item.classList.toggle("is-active", active);
      item.setAttribute("aria-selected", active ? "true" : "false");
    });
  }

  /**
   * The grey count beside the title ("Invoices 42"), as the web shows the size of the
   * list under it. Null hides it. Ignored if the user has moved on to another screen.
   */
  function setPageCount(count, pane) {
    var el = $("page-count");
    if (!el) return;
    if (pane && pane !== currentPane) return;
    var shown = count !== null && count !== undefined && count !== "";
    el.hidden = !shown;
    el.textContent = shown ? String(count) : "";
  }

  /** What `setDocMode` last called the open document, so returning to it keeps the name. */
  var lastTitle = null;

  function showPane(name) {
    if (!SETTINGS_PANES[name]) appPane = name;
    currentPane = name;
    lightNav(name);
    Array.prototype.forEach.call(document.querySelectorAll(".pane"), function (pane) {
      pane.classList.toggle("is-active", pane.id === "pane-" + name);
    });

    // The topbar carries the page title in both runtimes, so no pane draws its own. The
    // word comes from the nav item that opened it, which is the same word the user just
    // clicked — one source, so the two can never disagree.
    setPageTitle(name);
    // The seller can change under a linked till on any pull; re-read it on the way into
    // every screen, so the next document drawn names the office's current details.
    refreshCompany();
    var keys = $("shortcuts");
    if (keys) keys.hidden = name !== "billing";

    // Folds are a preference, not a property of the screen, so they survive leaving it.
    var shown = $("pane-" + name);
    if (shown) restoreSections(shown);
    if (name === "history") {
      // Reload on every visit so an invoice saved a moment ago is already listed.
      loadHistory();
    } else if (name === "settings") {
      showSettingsPage(settingsPage);
      refreshAbout();
      status("Settings.");
    } else if (name === "customers") {
      // Back to the list on every visit: a ledger left open from last time is somebody
      // else's account staring at whoever opens the tab next.
      closeLedger();
      status("Who owes what.");
    } else if (name === "inventory") {
      showItemForm(false);
      showPurchaseForm(false);
      loadCatalogue();
      status("The catalogue the billing screen prices from.");
    } else if (name === "reports") {
      loadReport();
      status("Net of credit notes, every figure.");
    } else if (name === "quotations") {
      loadQuotations();
      status("What a sale would come to, before it is one.");
    } else if (name === "billing") {
      // A sale or a credit note moves stock, so what was low a minute ago may not be.
      refreshLowStockBadge();
    } else if (name === "analytics") {
      loadAnalytics();
    } else if (name === "sync") {
      refreshSync();
      refreshSeries();
      if (syncState) renderNode(syncState.node_id);
      status("Copies of what this till bills are sent to the back office.");
    } else if (name === "users") {
      showUserForm(false);
      loadUsers();
      status("Accounts that can sign in on this machine.");
    } else if (name !== "billing") {
      status(name + ": coming soon.");
    }
  }

  navItems.forEach(function (item) {
    item.addEventListener("click", function () {
      showPane(item.dataset.pane);
    });
  });

  /** Shows one section of the Settings pane, as the web's settings pages are one each. */
  function showSettingsPage(key) {
    if (!SETTINGS_PAGES[key]) key = "profile";
    settingsPage = key;
    Array.prototype.forEach.call(document.querySelectorAll("[data-settings-page]"), function (pageEl) {
      pageEl.hidden = pageEl.dataset.settingsPage !== key;
    });
    if (key === "numbering") refreshSeries();
    if (key === "company") { renderCompany(); refreshCompany(); }
    if (key === "account") renderAccount();
    if (currentPane === "settings") {
      lightNav("settings");
      setPageTitle("settings");
    }
  }

  settingsItems.forEach(function (item) {
    item.addEventListener("click", function () {
      settingsPage = item.dataset.settings;
      if (currentPane !== "settings") showPane("settings");
      else showSettingsPage(settingsPage);
    });
  });

  $("settings-back").addEventListener("click", function () {
    showPane(SETTINGS_PANES[appPane] ? "billing" : appPane);
  });

  /**
   * The topbar's "New invoice". It used to be the Billing tab, and does what that did: an
   * open quotation with nothing on it is nothing to lose, so it becomes a bill; one with a
   * customer or a line on it is somebody's work, and it stays until they say otherwise.
   *
   * Here and not in showPane("billing"), which "New quotation" and "Open" also go through
   * — there the empty quotation is the point, and turning it into a bill on arrival made
   * the New quotation button open an invoice.
   */
  $("page-new-invoice").addEventListener("click", function () {
    if (docMode === "quotation" && !customer && rows.length === 0) {
      setDocMode("invoice", null);
      newTransaction();
    } else if (docMode === "quotation") {
      status("Still editing " + (openQuote ? openQuote.quote_no : "a quotation") +
             " — save or abandon it to start a bill.");
    }
    showPane("billing");
  });

  /* --------------------------------------------------------- title bar status */

  /** The status bar's line. The badge is painted by refreshSync() from the worker. */
  function loadNodeStatus() {
    if (!invoke) return bridgeMissing("node_status");
    invoke("node_status")
      .then(function (info) {
        status("db: " + info.db_path);
      })
      .catch(function (err) {
        status("node_status failed: " + errText(err));
      });
  }

  /* --------------------------------------------------------------- price lists */

  /**
   * Loads the lists once per sign-in, and settles on the default.
   *
   * Everything that draws a list dropdown reads `priceLists`, so they cannot disagree
   * about what exists or what it is called.
   */
  function loadPriceLists() {
    if (!invoke) return Promise.resolve([]);

    return invoke("price_lists")
      .then(function (lists) {
        priceLists = lists || [];
        if (!activeList) {
          activeList = priceLists.filter(function (l) { return l.is_default; })[0] || null;
        }
        renderPriceListOptions();
        renderPriceListRows();
        return priceLists;
      })
      .catch(function (err) {
        status("price_lists failed: " + errText(err));
        return [];
      });
  }

  /** Fills every <select> that offers a price list. */
  function renderPriceListOptions() {
    var options = priceLists
      .map(function (list) {
        return (
          '<option value="' + list.id + '">' + escapeHtml(list.name) +
          (list.is_default ? " (default)" : "") + "</option>"
        );
      })
      .join("");

    // "Default" is offered as its own choice rather than pre-selecting today's default:
    // a customer left on it follows the flag if the shop moves it later.
    $("nc-pricelist").innerHTML =
      '<option value="">Default</option>' + options;
    $("pricing-select").innerHTML = '<option value="">Default</option>' + options;
  }

  /**
   * Switches the bill to a different price list and re-rates what is already on it.
   *
   * This is the case the toast exists for. Items get added before the customer is
   * resolved all the time — the bag of cement is on the counter before the phone number
   * is — and those rows were priced at the default. Attaching a wholesale buyer has to
   * change them, and a total that changes silently is how a counter ends up arguing
   * about a printed bill.
   */
  function applyPriceList(list, reason) {
    var previous = activeList;
    activeList = list || null;
    renderCustomer();

    var changedList = !previous || !activeList || previous.id !== activeList.id;
    if (!activeList || !rows.length || !changedList) {
      renderCustomer();
      return Promise.resolve(0);
    }
    if (!invoke) return Promise.resolve(0);

    return invoke("resolve_rates", {
      itemIds: rows.map(function (row) { return row.item_id; }),
      priceListId: activeList.id,
    })
      .then(function (resolved) {
        var moved = 0;
        resolved.forEach(function (entry, index) {
          var row = rows[index];
          if (!row || row.rate === entry.rate) return;
          row.rate = entry.rate;
          row.from_price_list = entry.from_price_list;
          moved += 1;
        });

        if (moved) {
          renderRows();
          requote();
          UI.toast(
            "Prices updated for " + (reason || activeList.name) +
              " — " + activeList.name + " rates on " + moved + " line(s).",
            "info"
          );
        }
        return moved;
      })
      .catch(function (err) {
        status("resolve_rates failed: " + errText(err));
        return 0;
      });
  }

  /** Follows whoever is attached; falls back to the default when nobody is. */
  function syncPriceListToCustomer() {
    if (!invoke) return Promise.resolve(0);

    if (!customer) {
      var fallback = priceLists.filter(function (l) { return l.is_default; })[0];
      return applyPriceList(fallback || activeList, "a walk-in");
    }
    return invoke("price_list_for_customer", { customerId: customer.id })
      .then(function (list) {
        return applyPriceList(list, customer.name);
      })
      .catch(function (err) {
        status("price_list_for_customer failed: " + errText(err));
        return 0;
      });
  }

  /* ------------------------------------------------------------------ customer */

  /**
   * Draws the Customer section from `customer`. Exactly one of three boxes is on screen
   * at a time — the mobile search, the attached customer, or the "nobody matched"
   * prompt — so there is never a question of which one the operator is looking at.
   */
  function renderCustomer() {
    var attached = !!customer;

    $("customer-chip").hidden = !attached;
    $("customer-search").hidden = attached || locked;
    // Detaching is an edit, and a saved invoice is not editable.
    $("customer-detach").hidden = locked;
    if (attached) $("customer-miss").hidden = true;

    renderPricing();

    if (!attached) {
      $("customer-line").innerHTML = "";
      $("customer-outstanding").hidden = true;
      refreshBillingSummaries();
      return;
    }

    // "Billing to:" rather than a bare name. This line stays up for the whole bill, so it
    // has to read as a standing statement about the invoice, not as a search result that
    // happens to still be on screen.
    $("customer-line").innerHTML =
      '<span class="text-ink-2">Billing to:</span> ' +
      '<span class="font-medium text-ink">' + escapeHtml(customer.name) + "</span>" +
      ' <span class="text-ink-2">· GSTIN ' +
      escapeHtml(customer.gstin || "unregistered") +
      "</span>" +
      ' <span class="text-ink-3">· ' + escapeHtml(customer.mobile) +
      " · place of supply " + escapeHtml(customer.place_of_supply) + "</span>";

    refreshBillingSummaries();
  }

  /**
   * The four lines the billing sections show while they are folded.
   *
   * Written from the same state the sections themselves render from, in one function, so
   * a summary cannot drift from the thing it is summarising. Called after anything that
   * changes a bill; cheap enough that working out when not to would cost more than doing
   * it.
   *
   * The item count and the figure come from `lastQuote`, which is core's answer, not a
   * total added up here. A summary is still a number somebody might read off the screen.
   */
  function refreshBillingSummaries() {
    sectionSummary(
      "customer",
      customer
        ? customer.name + (activeList ? " · " + activeList.name : "")
        : "Walk-in — no customer attached"
    );

    // Lines and units, not money. The Grand Total strip is three inches below this one,
    // and two figures that differ by the tax on them is a question nobody needs asked.
    var count = rows.length;
    var units = rows.reduce(function (sum, row) { return sum + (row.qty || 0); }, 0);
    sectionSummary(
      "items",
      count === 0
        ? "Nothing added yet"
        : count + (count === 1 ? " line · " : " lines · ") +
            countOf(units) + (units === 1 ? " unit" : " units")
    );

    // What the choice means, under the control that already says which it is.
    sectionSummary("payment", {
      cash: "Paid in cash at the counter",
      upi: "Paid by UPI",
      card: "Paid by card",
      credit: "Not paid now: it goes on the customer's account",
    }[selectedPayment()] || paymentLabel(selectedPayment()));

    // What the discount actually came to, not what was typed into the box: a 10% that
    // core resolved to ₹123.00 is more use than "10".
    // Only the bill's own discount: the line discounts are in their rows, and counting
    // them here too would say the bill was discounted when only a line was.
    var amount = lastQuote ? lastQuote.invoice_discount_amount || 0 : 0;
    sectionSummary(
      "discount",
      invoiceDiscount.type === "none" || amount <= 0.005
        ? "No discount"
        : (invoiceDiscount.type === "percentage" ? money(invoiceDiscount.value) + "% · " : "") +
            "−" + rupees(amount)
    );
  }

  /** The payment radio's own wording, so the summary and the control cannot disagree. */
  function paymentLabel(value) {
    var radio = document.querySelector('input[name="payment"][value="' + value + '"]');
    var label = radio ? radio.closest("label") : null;
    return label ? label.textContent.trim() : value;
  }

  /**
   * The "Pricing: Wholesale" marker beside the customer.
   *
   * An owner gets a dropdown — the place you notice the wrong list is the place you
   * should be able to fix it — and everyone else the same thing as plain text. The
   * command behind it refuses a cashier regardless.
   */
  function renderPricing() {
    var badge = $("pricing-badge");
    var select = $("pricing-select");
    var owner = !!user && user.role === "owner";
    var editable = owner && !!customer && !locked;

    if (!activeList) {
      badge.hidden = true;
      select.hidden = true;
      return;
    }

    badge.hidden = editable;
    select.hidden = !editable;

    badge.textContent = "Pricing: " + activeList.name;
    badge.title = customer
      ? customer.name + " is billed from the " + activeList.name + " price list."
      : "No customer attached — pricing from the " + activeList.name + " list.";

    if (editable) {
      // The customer's own assignment, not the list in force: "Default" has to stay
      // distinguishable from "assigned to the list that happens to be default".
      select.value = customer.price_list_id == null ? "" : String(customer.price_list_id);
      select.title = badge.title;
    }
  }

  function setCustomer(found) {
    customer = found;
    hideNewCustomer();
    $("customer-miss").hidden = true;
    renderCustomer();
    requote();
    // Their list may not be the one the rows on screen were priced at.
    syncPriceListToCustomer();
    loadOutstanding();
  }

  /** What they already owe, shown beside their name before anyone extends more credit. */
  function loadOutstanding() {
    var badge = $("customer-outstanding");
    if (!invoke || !customer) {
      badge.hidden = true;
      customerBalance = 0;
      return Promise.resolve(0);
    }

    return invoke("customer_balance", { customerId: customer.id })
      .then(function (balance) {
        customerBalance = balance;
        if (!customer) return balance;

        if (balance > 0) {
          badge.textContent = "Outstanding: " + rupees(balance);
          badge.className = "tag tag-orange";
          badge.hidden = false;
        } else if (balance < 0) {
          // The shop is holding their money. Worth saying, for the same reason a debt is.
          badge.textContent = "In credit: " + rupees(-balance);
          badge.className = "tag tag-green";
          badge.hidden = false;
        } else {
          badge.hidden = true;
        }
        return balance;
      })
      .catch(function (err) {
        badge.hidden = true;
        status("customer_balance failed: " + errText(err));
        return 0;
      });
  }

  /** Puts the bill back to nobody attached, ready to search again. */
  function detachCustomer() {
    if (locked) return;
    var was = customer;
    customer = null;
    $("customer-miss").hidden = true;
    hideNewCustomer();
    renderCustomer();
    requote();
    // Back to what a walk-in would pay, and the rows follow.
    syncPriceListToCustomer();
    loadOutstanding();
    $("mobile-input").value = "";
    $("mobile-input").focus();
    status(was ? "Detached " + was.name + "." : "Customer detached.");
  }

  /**
   * Brings the Customer section into view and puts the caret in the mobile box.
   *
   * This is what "Attach a customer first" does when clicked. An error that names a
   * requirement but leaves the operator hunting for where to satisfy it is the bug this
   * whole section exists to fix, so the message is a way there, not just a complaint.
   */
  function focusCustomerSection() {
    var section = $("customer-section");
    section.scrollIntoView({ behavior: "smooth", block: "nearest" });

    // A brief ring, because the section may well have been on screen the whole time and
    // a silent scroll of nought pixels would look like nothing happened.
    section.classList.add("rounded-[var(--ta-radius-md)]", "ring-2", "ring-warn", "ring-offset-4",
                          "ring-offset-surface");
    window.setTimeout(function () {
      section.classList.remove("rounded-[var(--ta-radius-md)]", "ring-2", "ring-warn", "ring-offset-4",
                               "ring-offset-surface");
    }, 1200);

    if (!$("new-customer").hidden) $("nc-name").focus();
    else $("mobile-input").focus();
  }

  function searchCustomer() {
    var mobile = $("mobile-input").value.trim();
    if (!mobile) {
      $("mobile-input").focus();
      status("Enter a mobile number first.");
      return;
    }
    if (!invoke) return bridgeMissing("search_customer");

    status("Searching " + mobile + "…");
    invoke("search_customer", { mobile: mobile })
      .then(function (found) {
        if (found) {
          setCustomer(found);
          status("Customer #" + found.id + " attached.");
          return;
        }
        customer = null;
        hideNewCustomer();
        renderCustomer();
        // The miss is not an error. It is the second most common thing that happens at a
        // counter, so it gets an answer on the spot.
        $("customer-miss-text").textContent = "No customer with " + mobile + " yet.";
        $("customer-miss").hidden = false;
        status("No customer for " + mobile + " — add one below.");
      })
      .catch(function (err) {
        status("search_customer failed: " + errText(err));
      });
  }

  /* -------------------------------------------------------------- new customer */

  function showNewCustomer(mobile) {
    $("nc-name").value = "";
    $("nc-mobile").value = mobile || $("mobile-input").value.trim();
    $("nc-gstin").value = "";
    $("nc-pos").value = "TN";
    $("nc-pricelist").value = "";
    setMsg("nc-msg", "", false);
    $("customer-miss").hidden = true;
    $("new-customer").hidden = false;
    $("nc-name").focus();
  }

  function hideNewCustomer() {
    $("new-customer").hidden = true;
  }

  function createCustomer() {
    var payload = {
      name: $("nc-name").value.trim(),
      mobile: $("nc-mobile").value.trim(),
      gstin: $("nc-gstin").value.trim() || null,
      place_of_supply: $("nc-pos").value.trim().toUpperCase(),
      price_list_id: $("nc-pricelist").value ? Number($("nc-pricelist").value) : null,
    };

    if (!payload.name || !payload.mobile || !payload.place_of_supply) {
      return setMsg("nc-msg", "Name, mobile and place of supply are required.", true);
    }
    if (!invoke) return bridgeMissing("create_customer");

    setMsg("nc-msg", "Saving…", false);
    invoke("create_customer", { payload: payload })
      .then(function (created) {
        // Attached straight away: whoever filled this in is mid-sale, and making them
        // search for the number they just typed would be absurd.
        $("mobile-input").value = created.mobile;
        setCustomer(created);
        status("Registered " + created.name + " (#" + created.id + ") and attached.");
      })
      .catch(function (err) {
        setMsg("nc-msg", errText(err), true);
      });
  }

  /* ---------------------------------------------------------------- item rows */

  function renderRows() {
    var body = $("items-body");
    $("empty-rows").hidden = rows.length > 0;
    body.innerHTML = rows.length ? lineRowsHtml(rows, !locked) : "";
    // As the web's form: the save button waits until there is something to bill, and
    // says why underneath. Left alone mid-save, when busy() holds it.
    var save = $("print-lock");
    if (save.dataset.idleHtml === undefined) save.disabled = !rows.length;
    $("bill-hint").hidden = rows.length > 0;
  }

  /**
   * Puts an item on the bill.
   *
   * `rate` is the resolved rate for the active price list, not `item.rate` — the base
   * rate is a fallback inside core, not something this screen should be reading.
   */
  function addRow(item, rate, fromPriceList) {
    var resolved = rate == null ? item.rate : rate;
    rows.push({
      item_id: item.id,
      item_code: item.item_code,
      description: item.description,
      uom: item.uom,
      qty: 1,
      rate: resolved,
      tax_rate: item.tax_rate,
      total: resolved, // provisional; core's quote overwrites it
      custom: !!item.custom,
      from_price_list: !!fromPriceList,
    });
    renderRows();
    requote();
    status("Added " + item.item_code + ".");
  }

  function removeRow(index) {
    var gone = rows.splice(index, 1)[0];
    renderRows();
    requote();
    status(gone ? "Removed " + gone.item_code + "." : "Row removed.");
  }

  // Delegated so the handlers survive every re-render.
  $("items-body").addEventListener("click", function (event) {
    var discount = event.target.closest("[data-discount]");
    if (discount) {
      openLineDiscount(Number(discount.dataset.discount));
      return;
    }
    var button = event.target.closest("[data-remove]");
    if (button) removeRow(Number(button.dataset.remove));
  });

  $("items-body").addEventListener("input", function (event) {
    // Hooked on the data attribute, not on a styling class: what makes this input the
    // quantity is that it carries a row index, and that survives a restyle.
    var input = event.target.closest("input[data-index]");
    if (!input) return;

    var qty = parseFloat(input.value);
    var valid = isFinite(qty) && qty > 0;
    input.classList.toggle("is-invalid", !valid && input.value !== "");
    // A half-typed quantity prices as zero rather than throwing the totals away.
    rows[Number(input.dataset.index)].qty = valid ? qty : 0;
    requote();
  });

  /* -------------------------------------------------------------- item picker */

  function openPicker() {
    $("item-picker").hidden = false;
    $("item-query").value = "";
    closeOneOff();
    clearScanMiss();
    runItemSearch("");
    $("item-query").focus();
  }

  function closePicker() {
    $("item-picker").hidden = true;
    closeOneOff();
    clearScanMiss();
  }

  /**
   * Guards against an older search landing after a newer one — or after a scan.
   *
   * A scanner fires an input event per character, so a burst leaves a search for the
   * whole barcode in flight behind it. Without this, that search lands a moment after the
   * scan and paints "no catalogue item matches" over the answer the scan already gave.
   */
  var pickerSeq = 0;

  function runItemSearch(query) {
    var list = $("picker-results");
    if (!invoke) {
      list.innerHTML =
        '<li class="px-2 py-2 text-neg">Tauri bridge unavailable.</li>';
      return;
    }

    var seq = (pickerSeq += 1);
    invoke("search_item", {
      query: query,
      priceListId: activeList ? activeList.id : null,
    })
      .then(function (items) {
        if (seq !== pickerSeq) return;
        // The offer is only ever the way out of an empty result. Showing it alongside
        // matches would invite a duplicate one-off of something already in stock.
        offerOneOff(items.length === 0 ? query.trim() : "");

        if (!items.length) {
          list.innerHTML = query.trim()
            ? '<li class="px-2 py-2 text-ink-2">No catalogue item ' +
              "matches “" + escapeHtml(query.trim()) + "”.</li>"
            : '<li class="px-2 py-2 text-ink-2">No items match.</li>';
          return;
        }
        // `items` are PricedItems: the rate shown is the rate this customer will be
        // billed, resolved by core for the active list rather than the sticker price.
        list.innerHTML = items
          .map(function (priced, index) {
            var item = priced.item;
            return (
              '<li><button type="button" data-pick="' + index + '" ' +
              'class="menu-item h-auto min-h-9 items-baseline gap-3 py-1.5">' +
              '<span class="min-w-0 flex-1 truncate">' + escapeHtml(item.description) +
              ' <span class="text-xs text-ink-3">' + escapeHtml(item.item_code) + "</span></span>" +
              (priced.from_price_list
                ? '<span class="tag tag-gray">' + escapeHtml(activeList ? activeList.name : "List") + "</span>"
                : "") +
              '<span class="shrink-0 text-xs text-ink-3 tnum">' + rupees(priced.rate) +
              " · " + escapeHtml(String(Number(item.tax_rate))) + "% · " +
              escapeHtml(item.uom) + "</span>" +
              "</button></li>"
            );
          })
          .join("");
        list.dataset.items = JSON.stringify(items);
      })
      .catch(function (err) {
        if (seq !== pickerSeq) return;
        list.innerHTML =
          '<li class="px-2 py-2 text-neg">' + escapeHtml(errText(err)) + "</li>";
      });
  }

  /* ------------------------------------------------------------ one-off items */

  /**
   * Shows or hides the "add this as a one-off" offer.
   *
   * A one-off is billed but never filed: core gives it a row so the invoice line has
   * something to point at, flagged `custom` so it stays out of the catalogue that the
   * shop actually maintains. Typing a repair charge onto a bill must not quietly grow
   * the Inventory list by one item a day.
   */
  function offerOneOff(text) {
    var offer = $("oneoff-offer");
    if (!text || !$("oneoff-form").hidden || !$("scan-miss").hidden) {
      offer.hidden = true;
      return;
    }
    $("oneoff-offer-text").textContent = "Add “" + text + "” as a one-off item";
    offer.hidden = false;
  }

  function openOneOff(description) {
    $("oneoff-offer").hidden = true;
    $("oo-desc").value = description || "";
    $("oo-rate").value = "";
    $("oo-tax").value = "18";
    $("oo-qty").value = "1";
    $("oo-uom").value = "NOS";
    setMsg("oo-msg", "", false);
    $("oneoff-form").hidden = false;
    $("oo-rate").focus();
  }

  function closeOneOff() {
    $("oneoff-form").hidden = true;
    $("oneoff-offer").hidden = true;
  }

  function addOneOff(event) {
    if (event) event.preventDefault();
    if (!invoke) return bridgeMissing("create_custom_item");

    var description = $("oo-desc").value.trim();
    var rate = parseFloat($("oo-rate").value);
    var taxRate = parseFloat($("oo-tax").value);
    var qty = parseFloat($("oo-qty").value);

    // Shape only. The amounts themselves are still core's to validate and to price —
    // nothing here works out what the line costs.
    if (!description) return setMsg("oo-msg", "Enter a description.", true);
    if (!isFinite(rate) || rate < 0) return setMsg("oo-msg", "Enter a rate.", true);
    if (!isFinite(taxRate) || taxRate < 0 || taxRate > 100) {
      return setMsg("oo-msg", "Tax % must be between 0 and 100.", true);
    }
    if (!isFinite(qty) || qty <= 0) return setMsg("oo-msg", "Enter a quantity.", true);

    setMsg("oo-msg", "Adding…", false);
    invoke("create_custom_item", {
      description: description,
      rate: rate,
      taxRate: taxRate,
      uom: $("oo-uom").value.trim(),
    })
      .then(function (item) {
        // A one-off is priced at what was just typed on every list, so its rate is its
        // own and there is nothing to resolve.
        addRow(item, item.rate, false);
        // The quantity is part of the same entry, so it is applied rather than left at
        // the 1 that `addRow` assumes.
        rows[rows.length - 1].qty = qty;
        renderRows();
        requote();
        closePicker();
        status("Added one-off “" + item.description + "”.");
      })
      .catch(function (err) {
        setMsg("oo-msg", errText(err), true);
      });
  }

  $("oneoff-open").addEventListener("click", function () {
    openOneOff($("item-query").value.trim());
  });
  $("oneoff-form").addEventListener("submit", addOneOff);
  $("oo-cancel").addEventListener("click", function () {
    closeOneOff();
    offerOneOff($("item-query").value.trim());
    $("item-query").focus();
  });

  /* -------------------------------------------------------------- scan to bill */

  /** The barcode the picker last failed to find, for the "add as new item" shortcut. */
  var missedBarcode = "";

  function clearScanMiss() {
    $("scan-miss").hidden = true;
    missedBarcode = "";
  }

  /**
   * A barcode that matched nothing.
   *
   * The way out is a catalogue item rather than the one-off offer sitting below: a
   * barcode is printed on a packet by whoever made it, which means the shop will see the
   * same product again. A one-off exists for a single bill and would have to be re-typed
   * next time.
   */
  function showScanMiss(code) {
    missedBarcode = code;
    // The scan's answer replaces the list rather than sitting under it. The characters a
    // scanner types run through the search box on their way past, so without this the
    // barcode is reported missing twice — once as a failed search, once as a failed scan.
    $("picker-results").innerHTML = "";
    $("scan-miss-text").textContent = "No item found for barcode " + code + ".";
    $("scan-miss").hidden = false;
    $("oneoff-offer").hidden = true;
  }

  /**
   * Handles one scanned barcode on the billing screen.
   *
   * Straight onto the bill when it matches — no list, no second click. The scanner
   * already made an unambiguous choice, and asking the cashier to confirm it is the
   * queue-lengthening step this whole feature exists to remove.
   */
  function scanToBill(code) {
    if (!invoke) return bridgeMissing("scan_item");
    clearScanMiss();
    $("item-query").value = "";
    // Abandons the search the burst's own keystrokes started. It was a search for the
    // barcode, which is not what the box is for and would land on top of this answer.
    pickerSeq += 1;

    invoke("scan_item", {
      barcode: code,
      priceListId: activeList ? activeList.id : null,
    })
      .then(function (priced) {
        if (!priced) {
          showScanMiss(code);
          return;
        }
        bumpOrAddScanned(priced);
        // Left open and empty, because scanning rarely happens once: the next unit can
        // go over the glass without touching the mouse.
        runItemSearch("");
        $("item-query").focus();
      })
      .catch(function (err) {
        status("scan_item failed: " + errText(err));
      });
  }

  /**
   * Adds the scanned item, or puts one more of it on the line that is already there.
   *
   * Five units of the same thing scanned one at a time is a line of five, not five lines
   * of one — that is what the bill would have said if it had been typed. Matched on
   * `item_id` rather than on the barcode, so the line found is the same item however it
   * got onto the bill; a one-off is never matched, since it has no catalogue identity to
   * share.
   */
  function bumpOrAddScanned(priced) {
    var item = priced.item;
    for (var i = rows.length - 1; i >= 0; i -= 1) {
      if (!rows[i].custom && rows[i].item_id === item.id) {
        rows[i].qty = round3(rows[i].qty + 1);
        renderRows();
        requote();
        status("Scanned " + item.item_code + " — quantity now " + rows[i].qty + ".");
        return;
      }
    }
    addRow(item, priced.rate, priced.from_price_list);
    status("Scanned " + item.item_code + ".");
  }

  /** Quantities are stored to three places, same as core rounds them. */
  function round3(value) {
    return Math.round(value * 1000) / 1000;
  }

  watchForScans($("item-query"), scanToBill);

  $("scan-miss-new").addEventListener("click", function () {
    var code = missedBarcode;
    closePicker();
    showPane("inventory");
    showItemForm(true, null);
    $("it-barcode").value = code;
    setMsg("it-msg", "Barcode " + code + " is not in the catalogue yet.", false);
    $("it-code").focus();
  });

  $("add-item-btn").addEventListener("click", openPicker);
  $("picker-close").addEventListener("click", closePicker);

  $("item-query").addEventListener("input", function (event) {
    clearScanMiss();
    runItemSearch(event.target.value);
  });

  $("picker-results").addEventListener("click", function (event) {
    var button = event.target.closest("[data-pick]");
    if (!button) return;
    var items = JSON.parse($("picker-results").dataset.items || "[]");
    var picked = items[Number(button.dataset.pick)];
    if (picked) {
      addRow(picked.item, picked.rate, picked.from_price_list);
      closePicker();
    }
  });

  document.addEventListener("keydown", function (event) {
    if (event.key === "Escape" && !$("item-picker").hidden) {
      closePicker();
      event.stopImmediatePropagation();
    }
  });

  /* ----------------------------------------------------------------- summary */

  function renderQuote(quote) {
    lastQuote = quote;
    setMsg("id-msg", "", false);

    // Row totals are core's line values, not a number this file worked out.
    quote.line_totals.forEach(function (total, index) {
      if (rows[index]) rows[index].total = total;
      var cell = document.querySelector('#items-body [data-total="' + index + '"]');
      if (cell) cell.textContent = money(total);
    });
    (quote.line_discounts || []).forEach(function (amount, index) {
      if (rows[index]) rows[index].discount_amount = amount;
    });

    // What the shop's limit makes of this bill, before the save says so.
    var pct = quote.pre_discount_subtotal > 0
      ? (quote.discount_amount / quote.pre_discount_subtotal) * 100
      : 0;
    $("id-limit").textContent =
      quote.discount_amount > 0
        ? money(pct) + "% of the bill" + (needsApproval(pct) ? " · needs owner approval" : "")
        : "Cashiers may discount up to " + money(discountLimitPct) + "%";
    $("id-limit").className = needsApproval(pct)
      ? "text-xs text-neg"
      : "text-xs text-ink-3";

    renderTotals($("billing-totals"), quote);

    $("gst-mode").textContent = customer
      ? (quote.intra_state ? "Intra-state" : "Inter-state") +
        " · " + quote.home_state + " → " + customer.place_of_supply
      : "No customer — totals assume intra-state " + quote.home_state;

    refreshBillingSummaries();

    // A discount that is actually on the bill opens its own section. Folded-by-default is
    // right for the four bills in five that carry none; it would be wrong for the fifth,
    // where the control somebody is about to argue over would be behind a chevron.
    if (invoiceDiscount.type !== "none") setSection("discount", true);
  }

  /**
   * Clears a stale message. Anything that changes the transaction makes a previous
   * error wrong, and a stale line next to fresh totals is how a counter mis-bills.
   * The saved confirmation is not kept here — the banner carries it.
   */
  function clearMessage() {
    actionMsg("", false);
  }

  /**
   * The line under the Print & Lock button.
   *
   * `fix` is an optional { label, run } pair rendered as a button beside the text, for
   * errors that name something the operator can put right from here.
   */
  function actionMsg(text, isError, fix) {
    var msg = $("action-msg");
    msg.className = isError ? "text-xs text-neg" : "text-xs text-ink-3";
    msg.textContent = text || "";

    if (!text || !fix) return;

    var button = document.createElement("button");
    button.type = "button";
    button.textContent = fix.label;
    button.className =
      "btn btn-xs ml-2";
    button.addEventListener("click", fix.run);
    msg.appendChild(button);
  }

  /** Re-prices every row through core. Called on any change to rows or customer. */
  function requote() {
    clearMessage();
    if (!invoke) return bridgeMissing("quote_invoice");
    // Every command is gated on a session; there is nothing to price before sign-in.
    if (!user) return;

    // With no customer resolved yet, quote against the home state so the operator still
    // sees live figures; the split is re-quoted the moment one is attached. With one
    // attached, core uses *their* state and ignores this.
    var placeOfSupply = customer ? customer.place_of_supply : "TN";

    // Item and quantity and discount — no rates and no money. Core resolves the price
    // from the customer's list and does every sum, here exactly as it does on the save,
    // so the panel cannot show a figure the save would disagree with.
    var lines = rows.map(function (row) {
      return {
        item_id: row.item_id,
        qty: row.qty,
        // Null for an ordinary bill — the rate is core's to resolve from the customer's
        // price list. A row loaded from a saved quotation sends the rate that was
        // quoted, so the screen shows the offer rather than what the offer would be if
        // it were written today.
        rate: row.quoted_rate == null ? null : row.quoted_rate,
        tax_rate: null,
        discount_type: row.discount_type || "none",
        discount_value: row.discount_value || 0,
      };
    });

    var seq = ++quoteSeq;
    invoke("quote_invoice", {
      customerId: customer ? customer.id : null,
      placeOfSupply: placeOfSupply,
      lines: lines,
      invoiceDiscountType: invoiceDiscount.type,
      invoiceDiscountValue: invoiceDiscount.value,
    })
      .then(function (quote) {
        if (seq !== quoteSeq) return; // a newer edit already won
        renderQuote(quote);
        checkStock(seq);
      })
      .catch(function (err) {
        // A discount core refuses — bigger than the bill, say — leaves the last good
        // figures on screen and says why, rather than blanking the panel.
        setMsg("id-msg", errText(err), true);
        status("quote_invoice failed: " + errText(err));
      });
  }

  /**
   * Asks core what the shelf can cover, and says so beside the line.
   *
   * A warning, never a block. A shop sells what is physically there, not what the
   * database believes is there, and the two differ constantly — a delivery signed for but
   * not entered, a miscount, a return nobody logged. Refusing the sale would make the
   * counter's job harder without making the number any truer, so the save goes through
   * and the figure goes negative, which is the honest reading of having sold more than
   * was ever logged as received.
   *
   * Tied to `seq` like the quote it rides with: a warning from a superseded edit must not
   * land on top of a newer one.
   */
  function checkStock(seq) {
    if (!invoke) return;

    var wanted = rows.map(function (row) {
      return { item_id: row.item_id, qty: row.qty };
    });
    if (!wanted.length) return showStockWarnings([]);

    invoke("check_stock", { lines: wanted })
      .then(function (warnings) {
        if (seq !== quoteSeq) return;
        showStockWarnings(warnings);
      })
      .catch(function () {
        // Stock advice failing must never interrupt a sale. The bill is still right;
        // only the hint is missing.
        showStockWarnings([]);
      });
  }

  /** Puts "Only N in stock" beside each line that asks for more than there is. */
  function showStockWarnings(warnings) {
    var byItem = {};
    warnings.forEach(function (warning) {
      byItem[warning.item_id] = warning;
    });

    rows.forEach(function (row, index) {
      var slot = document.querySelector('[data-stock-warn="' + index + '"]');
      if (!slot) return;
      var warning = byItem[row.item_id];
      slot.innerHTML = warning
        ? '<span class="tag tag-orange mt-1">Only ' + escapeHtml(String(warning.available)) +
          " in stock</span>"
        : "";
    });
  }

  /* ---------------------------------------------------------------- discounts */

  /** Whether the shop's limit puts this discount behind an owner, for a cashier. */
  function needsApproval(percent) {
    return !!user && user.role !== "owner" && percent > discountLimitPct + 1e-9;
  }

  /** Which row the discount editor is open on, or null. */
  var discountRow = null;

  function openLineDiscount(index) {
    var row = rows[index];
    if (!row || locked) return;

    discountRow = index;
    $("ld-item").textContent = row.item_code;
    $("ld-type").value = row.discount_type || "none";
    $("ld-value").value = row.discount_value || "";
    setMsg("ld-msg", "", false);
    $("line-discount").hidden = false;
    closePicker();
    $("ld-value").focus();
  }

  function closeLineDiscount() {
    discountRow = null;
    $("line-discount").hidden = true;
  }

  function applyLineDiscount(event) {
    if (event) event.preventDefault();
    var row = rows[discountRow];
    if (!row) return closeLineDiscount();

    var kind = $("ld-type").value;
    if (kind === "none") return clearLineDiscount();

    var value = parseFloat($("ld-value").value);
    // Shape only — whether it is bigger than the line is core's to say, and it says so
    // when the re-quote comes back.
    if (!isFinite(value) || value <= 0) {
      return setMsg("ld-msg", "Enter a discount above zero.", true);
    }
    if (kind === "percentage" && value > 100) {
      return setMsg("ld-msg", "A percentage cannot be more than 100.", true);
    }

    row.discount_type = kind;
    row.discount_value = value;
    closeLineDiscount();
    renderRows();
    requote();
    status("Discounted " + row.item_code + " by " + discountLabel(row) + ".");
  }

  function clearLineDiscount() {
    var row = rows[discountRow];
    if (row) {
      row.discount_type = "none";
      row.discount_value = 0;
      row.discount_amount = 0;
    }
    closeLineDiscount();
    renderRows();
    requote();
    if (row) status("Discount removed from " + row.item_code + ".");
  }

  $("line-discount").addEventListener("submit", applyLineDiscount);
  $("ld-clear").addEventListener("click", clearLineDiscount);
  $("ld-cancel").addEventListener("click", function () {
    closeLineDiscount();
    status("Discount unchanged.");
  });

  /** The whole-bill control. A type of "none" disables the value box rather than hiding
   *  it, so the row does not jump about as somebody cycles through the options. */
  function syncInvoiceDiscountControls() {
    var kind = $("id-type").value;
    $("id-value").disabled = kind === "none";
    if (kind === "none") $("id-value").value = "";
  }

  function applyInvoiceDiscount() {
    var kind = $("id-type").value;
    var raw = $("id-value").value.trim();
    var value = parseFloat(raw);

    if (kind === "none") {
      invoiceDiscount = { type: "none", value: 0 };
      setMsg("id-msg", "", false);
      return requote();
    }
    if (!raw) {
      // Mid-typing: hold the last good discount rather than flickering to zero.
      return;
    }
    if (!isFinite(value) || value < 0) {
      return setMsg("id-msg", "Enter a discount of zero or more.", true);
    }
    if (kind === "percentage" && value > 100) {
      return setMsg("id-msg", "A percentage cannot be more than 100.", true);
    }

    invoiceDiscount = { type: kind, value: value };
    setMsg("id-msg", "", false);
    requote();
  }

  $("id-type").addEventListener("change", function () {
    syncInvoiceDiscountControls();
    applyInvoiceDiscount();
  });
  $("id-value").addEventListener("input", applyInvoiceDiscount);

  /* ---------------------------------------------------------- owner approval */

  /** Resolved with the credentials, or rejected when the prompt is cancelled. */
  var approvalPending = null;

  /** Why a discount needs signing off, in words. */
  function discountReason(percent) {
    return (
      "This bill discounts " + money(percent) + "% of " +
      money(discountLimitPct) + "% allowed at the counter. An owner has to sign it off."
    );
  }

  /**
   * Why a credit sale needs signing off, or null when it does not.
   *
   * Only asked for a sale going on the account: a bill paid at the counter adds nothing
   * to what anyone owes, however large. Core checks again on the way to the save, so a
   * stale answer here cannot let one through.
   */
  function creditApprovalReason(grandTotal, paymentType) {
    if (!invoke || !customer || !user || user.role === "owner") return Promise.resolve(null);
    // The billing screen's own selector by default; a conversion passes the one from its
    // dialog, because that is where the decision was actually made.
    if ((paymentType || selectedPayment()) !== "credit") return Promise.resolve(null);

    return invoke("check_credit_limit", { customerId: customer.id, amount: grandTotal })
      .then(function (check) {
        if (!check.over_limit) return null;
        return (
          "This sale would take " + customer.name + " to " +
          rupees(check.balance + check.amount) + " against a " +
          rupees(check.credit_limit) + " credit limit. An owner has to approve it."
        );
      })
      .catch(function () {
        // The save re-checks, so a failure here costs a prompt, not the control.
        return null;
      });
  }

  function askOwnerApproval(reason) {
    $("approval-why").textContent = reason;
    $("ap-user").value = "";
    $("ap-pass").value = "";
    setMsg("ap-msg", "", false);
    $("approval-overlay").hidden = false;
    UI.enhancePasswordFields($("approval-form"));
    $("ap-user").focus();

    return new Promise(function (resolve, reject) {
      approvalPending = { resolve: resolve, reject: reject };
    });
  }

  function closeApproval() {
    $("approval-overlay").hidden = true;
    approvalPending = null;
  }

  $("approval-form").addEventListener("submit", function (event) {
    event.preventDefault();
    var username = $("ap-user").value.trim();
    var password = $("ap-pass").value;
    if (!username || !password) {
      return setMsg("ap-msg", "Enter the owner's username and password.", true);
    }
    var waiting = approvalPending;
    closeApproval();
    if (waiting) waiting.resolve({ username: username, password: password });
  });

  $("ap-cancel").addEventListener("click", function () {
    var waiting = approvalPending;
    closeApproval();
    if (waiting) waiting.reject(new Error("Owner approval cancelled — nothing was saved."));
  });

  /* -------------------------------------------------------------- print & lock */

  /**
   * Locks or unlocks the whole card. A saved invoice is a printed document: nothing on
   * screen may still look editable, or an operator will "correct" a row that is already
   * in the books and on a customer's copy.
   */
  function setLocked(on) {
    locked = on;

    // A read-only *quotation* is locked by the same mechanism, so there is only ever one
    // idea of "frozen" on this screen. Three things differ, and each for a reason: the
    // quote keeps its header (that is where its number, its status and the way back to
    // the list live), it never shows the invoice-saved banner (no invoice was saved), and
    // it keeps the action bar, because a quote that has been sent is not editable but is
    // still very much convertible.
    var quoting = docMode === "quotation";

    // The editing header (customer search) and the editing controls are removed, not
    // disabled. A row of greyed-out buttons reads as broken; their absence reads as
    // finished.
    // The header carries a quotation's number, status and way back; a bill has none.
    $("txn-head").hidden = !quoting;
    $("saved-banner").hidden = !on || quoting;

    // The Customer section stays — a locked card must still say who it was billed to —
    // but its editing controls go with everything else.
    $("customer-search").hidden = on || !!customer;
    $("customer-detach").hidden = on;
    if (on) {
      $("customer-miss").hidden = true;
      hideNewCustomer();
    }
    // A locked card still says which list it was billed from, as a plain label: the
    // dropdown would imply the saved invoice could be repriced, and it cannot.
    renderPricing();
    $("add-item").hidden = on;
    $("txn-actions").hidden = on && !quoting;
    $("saved-actions").hidden = !on || quoting;
    // A saved invoice's discount is part of the document now, not a control.
    $("invoice-discount").hidden = on;
    // So are its terms, reference and notes: shown as saved, no longer editable.
    ["inv-terms", "inv-due", "inv-ref", "inv-rcm", "inv-notes"].forEach(function (id) {
      $(id).disabled = on;
    });
    if (on) closeLineDiscount();

    // "Saving…" was the last thing this row said; the banner has superseded it.
    clearMessage();

    // Payment becomes a stated fact rather than a choice still on offer — and on a
    // quotation it is neither, because nothing has been paid. It is asked for at
    // conversion, which is when money is actually involved.
    $("pay-group").hidden = on || quoting;
    $("pay-static").hidden = !on || quoting;
    $("upi-box").hidden = on || quoting || selectedPayment() !== "upi";

    // Re-rendering swaps the Qty boxes and remove buttons for plain text, because
    // lineRowsHtml only draws them when the table is editable.
    renderRows();

    if (on) {
      hideNewCustomer();
      closePicker();
      $("new-txn").focus();
    }
  }

  /** Assembles what core needs to store this transaction. */
  function buildPayload() {
    return {
      customer_id: customer.id,
      date: null, // core stamps today
      payment_type: selectedPayment(),
      invoice_discount_type: invoiceDiscount.type,
      invoice_discount_value: invoiceDiscount.value,
      // No rate and no tax rate. Both are core's to resolve, from the price list this
      // customer is actually on rather than from whatever this screen last displayed —
      // and the totals the screen *did* display are sent separately as `expected`, so a
      // stale price is refused rather than billed. The discounts travel as the type and
      // value they were entered as; core works out the rupees.
      lines: rows.map(function (row) {
        return {
          item_id: row.item_id,
          qty: row.qty,
          rate: null,
          tax_rate: null,
          discount_type: row.discount_type || "none",
          discount_value: row.discount_value || 0,
        };
      }),
    };
  }

  function saveError(message, fix) {
    actionMsg(message, true, fix);
    status("Not saved: " + message);
  }

  /**
   * Saves the transaction. The invoice number is allocated by core inside the same
   * transaction that writes the rows — never previewed here beforehand, so two consoles
   * billing at the same moment cannot be shown the same number.
   */
  function printAndLock() {
    if (locked) return; // already saved; New Transaction is the only way on
    // The screen is writing a quotation. Nothing to print, nothing to lock, and F5 must
    // not silently save a different kind of document than the one it names.
    if (docMode === "quotation") return;

    if (!customer) {
      // Not just a complaint: the message takes them to the box that satisfies it, and
      // the section is scrolled to and focused straight away so a keyboard-only operator
      // is already typing the mobile number.
      focusCustomerSection();
      return saveError("Attach a customer first.", {
        label: "Go to Customer",
        run: focusCustomerSection,
      });
    }
    if (!rows.length) return saveError("Add at least one item.");
    if (!lastQuote) return saveError("Totals not priced yet — try again.");

    var bad = rows.filter(function (row) {
      return !(row.qty > 0);
    });
    if (bad.length) return saveError("Every row needs a quantity above zero.");

    if (!invoke) return bridgeMissing("create_invoice");

    var button = $("print-lock");
    busy(button, "Saving…");
    actionMsg("Saving…", false);

    // What the panel is showing, discounts included. Core refuses the save if it prices
    // any of it differently.
    var expected = {
      subtotal: lastQuote.subtotal,
      cgst: lastQuote.cgst,
      sgst: lastQuote.sgst,
      igst: lastQuote.igst,
      grand_total: lastQuote.grand_total,
      pre_discount_subtotal: lastQuote.pre_discount_subtotal,
      discount_amount: lastQuote.discount_amount,
    };

    // Asked for here so the password reaches the same call that does the checking. The
    // prompt is a convenience: a cashier who skipped it is refused by core anyway, and
    // the same password covers both gates because an owner signing off a sale signs off
    // whatever about it needed signing.
    var percent = lastQuote.pre_discount_subtotal > 0
      ? (lastQuote.discount_amount / lastQuote.pre_discount_subtotal) * 100
      : 0;

    creditApprovalReason(lastQuote.grand_total)
      .then(function (creditReason) {
        if (needsApproval(percent)) return askOwnerApproval(discountReason(percent));
        if (creditReason) return askOwnerApproval(creditReason);
        return null;
      })
      .then(function (credentials) {
        return invoke("create_invoice", {
          payload: buildPayload(),
          expected: expected,
          approval: credentials,
          terms: currentTerms(),
        });
      })
      .then(function (saved) {
        idle(button);
        showSaved(saved);
        // Billing on credit moves what they owe, and the badge is beside their name.
        loadOutstanding();
      })
      .catch(function (err) {
        // Nothing was written — core rolls the whole transaction back — so the form stays
        // exactly as it was and the operator can retry.
        idle(button);
        saveError(errText(err));
      });
  }

  /** Shows the allocated number, renders the stored figures, and locks the card. */
  function showSaved(saved) {
    var invoice = saved.invoice;

    var badge = $("inv-no");
    badge.textContent = invoice.invoice_no;
    badge.hidden = false;

    // Render what was actually stored, not what was on screen a moment ago. The Total
    // column means the same thing locked as it did while editing: the line after its own
    // discount, with the invoice-level share left to the totals block.
    saved.lines.forEach(function (line, index) {
      var afterLineDiscount = gstRound(line.line_total - line.discount_amount);
      var cell = document.querySelector('#items-body [data-total="' + index + '"]');
      if (cell) cell.textContent = money(afterLineDiscount);
      if (rows[index]) {
        rows[index].total = afterLineDiscount;
        rows[index].discount_amount = line.discount_amount;
      }
    });
    renderTotals($("billing-totals"), totalsOf(invoice));

    $("saved-title").textContent = "Invoice " + invoice.invoice_no + " saved";
    $("saved-sub").textContent =
      rupees(invoice.grand_total) + " · " + saved.lines.length + " item" +
      (saved.lines.length === 1 ? "" : "s") + " · queued for sync";
    // A credit sale's locked card says what is still owed, not just how it was billed.
    $("pay-static").textContent =
      invoice.amount_due > 0
        ? titleCase(invoice.payment_type) + " · " + rupees(invoice.amount_due) + " due"
        : titleCase(invoice.payment_type);

    // Keep the saved invoice for the print preview the locked card now offers.
    lastSaved = saved;
    setLocked(true);

    status(
      "Saved " + invoice.invoice_no + " · " + rupees(invoice.grand_total) + " · " +
        saved.lines.length + " line(s) · " + saved.queued_sync_rows + " row(s) queued for sync."
    );
  }

  /** Clears the card back to a fresh empty state for the next customer. */
  /* ------------------------------------------------------------- invoice terms */

  /** Today plus `days`, as `YYYY-MM-DD`. */
  function daysFromToday(days) {
    var d = new Date();
    d.setDate(d.getDate() + days);
    return iso(d);
  }

  /** A blank bill's terms: due on receipt, today; no reference, notes or RCM. */
  function resetTerms() {
    $("inv-terms").value = "0";
    $("inv-due").value = iso(new Date());
    $("inv-due").min = iso(new Date());
    $("inv-ref").value = "";
    $("inv-rcm").checked = false;
    $("inv-notes").value = "";
  }

  /** What the save sends beside the bill. Blank text is sent as nothing. */
  function currentTerms() {
    return {
      due_date: $("inv-due").value || null,
      reference_no: $("inv-ref").value.trim() || null,
      notes: $("inv-notes").value.trim() || null,
      reverse_charge: $("inv-rcm").checked,
    };
  }

  // The web's rule: terms drive the due date; a due date typed by hand that the terms
  // would not give makes the terms "Custom date".
  $("inv-terms").addEventListener("change", function () {
    var days = $("inv-terms").value;
    if (days !== "custom") $("inv-due").value = daysFromToday(Number(days));
  });
  resetTerms();

  $("inv-due").addEventListener("change", function () {
    var days = $("inv-terms").value;
    if (days === "custom" || $("inv-due").value !== daysFromToday(Number(days))) {
      var match = ["0", "7", "15", "30", "45", "60"].filter(function (d) {
        return daysFromToday(Number(d)) === $("inv-due").value;
      })[0];
      $("inv-terms").value = match || "custom";
    }
  });

  function newTransaction() {
    customer = null;
    rows = [];
    // A blank screen is a blank bill unless somebody asks for a quotation. `newQuotation`
    // and `openQuotation` call this first and then set the mode, so this is only
    // resetting the ordinary case.
    if (docMode === "quotation" && !openQuote) docMode = "invoice";
    lastQuote = null;
    lastSaved = null;

    $("mobile-input").value = "";
    $("customer-miss").hidden = true;
    hideNewCustomer();
    invoiceDiscount = { type: "none", value: 0 };
    $("id-type").value = "none";
    $("id-value").value = "";
    syncInvoiceDiscountControls();
    setMsg("id-msg", "", false);
    closeLineDiscount();
    setPayment("cash");
    resetTerms();
    $("inv-no").hidden = true;
    $("inv-no").textContent = "";

    setLocked(false);
    clearMessage();

    renderCustomer();
    renderRows();
    requote();
    // The next bill starts as a walk-in, at whatever the default list says today.
    syncPriceListToCustomer();
    $("mobile-input").focus();
    status("Ready for the next customer.");
  }

  /* --------------------------------------------------------------------- history */

  /** The invoice open in the detail view, or null while the list is showing. */
  var openDetail = null;

  function iso(date) {
    var pad = function (n) {
      return (n < 10 ? "0" : "") + n;
    };
    return date.getFullYear() + "-" + pad(date.getMonth() + 1) + "-" + pad(date.getDate());
  }

  /** The web's filters: a date span (either end may be open), text, and credits. */
  function historyFilter() {
    return {
      from: $("f-from").value || null,
      to: $("f-to").value || null,
      text: $("f-text").value.trim() || null,
      credited: $("f-credited").value || null,
      limit: null,
    };
  }

  function loadHistory() {
    var body = $("history-body");
    var filter = historyFilter();
    // The web's Clear appears once anything narrows the list.
    $("f-clear").hidden = !(filter.from || filter.to || filter.text || filter.credited);

    if (!invoke) return bridgeMissing("list_invoices");

    status("Loading invoices…");
    invoke("list_invoices", { filter: filter })
      .then(function (list) {
        historyRows = list;
        setPageCount(list.length, "history");
        $("history-empty").hidden = list.length > 0;

        body.innerHTML = list
          .map(function (row, index) {
            var inv = row.invoice;
            var time = (inv.created_at || "").slice(11, 16);
            return (
              '<tr data-row="' + index + '">' +
              '<td class="sno-cell cell-id"></td>' +
              '<td class="whitespace-nowrap font-medium">' +
              '<button type="button" class="hover:underline' +
              (inv.cancelled_at ? " line-through" : "") + '" data-open="' + index + '">' +
              escapeHtml(inv.invoice_no) + "</button></td>" +
              '<td class="whitespace-nowrap tnum text-ink-2"' +
              (time ? ' title="' + escapeHtml(stamp(inv)) + '"' : "") + ">" +
              escapeHtml(shortDate(inv.date)) + "</td>" +
              '<td class="max-w-64 truncate">' + escapeHtml(row.customer_name) + "</td>" +
              '<td class="hidden text-ink-2 2xl:table-cell">' + escapeHtml(titleCase(inv.payment_type)) + "</td>" +
              "<td>" + invoiceStatusTag(inv) + "</td>" +
              // The web's Credits: what credit notes took back, and how many there were.
              '<td class="num">' + (row.credit_note_count > 0
                ? '<span class="neg">−' + rupees(row.credited_total) +
                  '<span class="ml-1 text-xs text-ink-3">(' + row.credit_note_count + ")</span></span>"
                : '<span class="text-ink-4">—</span>') + "</td>" +
              // Net of credits, with what was billed struck through beneath, as the web.
              '<td class="num font-medium">' + (row.credit_note_count > 0
                ? rupees(gstRound(inv.grand_total - row.credited_total)) +
                  '<span class="block text-xs font-normal text-ink-3 line-through">' +
                  rupees(inv.grand_total) + "</span>"
                : rupees(inv.grand_total)) + "</td>" +
              '<td class="cell-actions">' +
              rowActions([
                { icon: "hero-printer", label: "Print invoice " + inv.invoice_no,
                  data: 'data-print="' + index + '"' },
                { icon: "hero-arrow-down-tray", label: "Download invoice " + inv.invoice_no + " as PDF",
                  data: 'data-download="' + index + '"' },
              ]) +
              "</td></tr>"
            );
          })
          .join("");

        // The web's count line: what was billed, what credit notes took back, and the
        // net. A cancelled bill counts towards nothing, here as everywhere else.
        var live = list.filter(function (row) { return !row.invoice.cancelled_at; });
        var billed = gstRound(live.reduce(function (acc, row) { return acc + row.invoice.grand_total; }, 0));
        var credited = gstRound(live.reduce(function (acc, row) { return acc + (row.credited_total || 0); }, 0));

        $("history-count").textContent = plural(list.length, "invoice");
        $("history-total").innerHTML =
          (credited > 0 ? "Billed " + rupees(billed) + " less " + rupees(credited) + " credited · " : "") +
          'Net <strong class="font-semibold text-ink">' + rupees(gstRound(billed - credited)) + "</strong>";
        status(list.length + " invoice(s) in range.");
      })
      .catch(function (err) {
        body.innerHTML = "";
        $("history-empty").hidden = false;
        // Addressed by position, not by a styling class: the two <p>s are the title and
        // the hint, and that stays true however they are styled.
        var lines = $("history-empty").querySelectorAll("p");
        lines[0].textContent = "Could not load invoices";
        lines[1].textContent = errText(err);
        status("list_invoices failed: " + errText(err));
      });
  }

  /** Opens the read-only detail. Nothing here can change a stored invoice. */
  function openInvoice(invoiceId, then) {
    if (!invoke) return bridgeMissing("invoice_detail");

    invoke("invoice_detail", { invoiceId: invoiceId })
      .then(function (detail) {
        if (!detail) {
          status("Invoice " + invoiceId + " not found.");
          return;
        }
        openDetail = detail;

        var invoice = detail.invoice;
        var buyer = detail.customer;

        // The record titles the page, as on the web's invoice page.
        setView("invoice", {
          title: invoice.invoice_no,
          // As the web's invoice page: the date and the desk that raised it.
          subtitle: shortDate(invoice.date) + " · " + (tillNode || "this till"),
          icon: "hero-document-text",
        });
        $("invoice-document").innerHTML = invoiceDocumentHtml(detail);
        $("invoice-document").setAttribute("aria-label", "Tax invoice " + invoice.invoice_no);
        $("d-caption").innerHTML =
          "Invoice document · " + invoiceStatusTag(invoice) +
          (invoice.amount_due > 0 && !invoice.cancelled_at
            ? ' <span class="text-ink-3">' + rupees(invoice.amount_due) + " due</span>"
            : "") +
          (detail.created_by
            ? ' <span class="text-ink-3">· billed by ' + escapeHtml(detail.created_by.display_name) + "</span>"
            : "");
        $("d-cancelled").hidden = !invoice.cancelled_at;
        $("d-cancelled-text").textContent = invoice.cancelled_at
          ? "Cancelled in the back office" + (invoice.cancel_reason ? ": " + invoice.cancel_reason : "") +
            ". It stays on record and counts nowhere."
          : "";

        // Owner-only. The command refuses anyone else too — hiding the button is the
        // courtesy, not the control.
        $("credit-form").hidden = true;
        // Nothing to credit on a bill the back office has cancelled.
        $("d-credit").hidden = !canIssueCredits() || !!invoice.cancelled_at;
        loadCreditHistory(invoice.id);

        $("history-list-card").hidden = true;
        $("history-detail").hidden = false;
        $("history-detail").scrollTop = 0;
        $("d-back").focus();
        status("Viewing " + invoice.invoice_no + " (read-only).");
        if (then) then(detail);
      })
      .catch(function (err) {
        status("invoice_detail failed: " + errText(err));
      });
  }

  /** Saved lines in the shape the shared row renderer expects. */
  function detailLines(detail) {
    return detail.lines.map(function (entry) {
      return {
        item_code: entry.item_code,
        description: entry.description,
        uom: entry.uom,
        custom: entry.custom,
        // The code the line was billed under, frozen when it was written.
        hsn_sac: entry.line.hsn_sac || null,
        qty: entry.line.qty,
        rate: entry.line.rate,
        tax_rate: entry.line.tax_rate,
        // Straight off the stored row. A reprint shows the discount the invoice was
        // billed with, not one worked out again from today's prices.
        discount_type: entry.line.discount_type,
        discount_value: entry.line.discount_value,
        discount_amount: entry.line.discount_amount,
        total: gstRound(entry.line.line_total - entry.line.discount_amount),
        // What tax was charged on: the line's own discount and its share of the bill
        // discount both taken off. Stored on the line, never re-derived.
        taxable: entry.line.taxable_value,
      };
    });
  }

  function closeDetail() {
    openDetail = null;
    creditable = [];
    $("credit-form").hidden = true;
    $("credit-history").hidden = true;
    $("history-detail").hidden = true;
    $("history-list-card").hidden = false;
    if (currentPane === "history" && currentView === "invoice") setView(null);
    status("Invoice history.");
  }

  $("f-credited").addEventListener("change", loadHistory);
  $("f-clear").addEventListener("click", function () {
    $("f-text").value = "";
    $("f-from").value = "";
    $("f-to").value = "";
    $("f-credited").value = "";
    loadHistory();
  });

  // The web filters on change, with a 300ms pause on the search box; Enter is a form
  // submit, which here is the same thing without the wait.
  $("f-text").addEventListener("input", debounce(loadHistory, 300));
  $("history-filters").addEventListener("submit", function (event) {
    event.preventDefault();
    loadHistory();
  });
  $("f-from").addEventListener("change", loadHistory);
  $("f-to").addEventListener("change", loadHistory);

  $("history-body").addEventListener("click", function (event) {
    var opener = event.target.closest("[data-open]");
    if (opener) return openInvoice(historyRows[Number(opener.dataset.open)].invoice.id);
    var saver = event.target.closest("[data-download]");
    if (saver) {
      return invoke("invoice_detail", { invoiceId: historyRows[Number(saver.dataset.download)].invoice.id })
        .then(function (detail) { if (detail) downloadPdf(detail, saver); });
    }
    var printer = event.target.closest("[data-print]");
    if (printer) {
      openInvoice(historyRows[Number(printer.dataset.print)].invoice.id, function (detail) {
        renderPrintable(detail, "Reprint · " + detail.invoice.invoice_no);
      });
    }
  });

  $("d-back").addEventListener("click", closeDetail);

  /* -------------------------------------------------------------- printable sheet */

  /**
   * The printable document, built from a saved invoice. Print & Lock and Reprint both
   * come through here, so a reprint is the same layout and the same numbers — nothing is
   * re-entered or recomputed to produce it.
   */
  /* ---------------------------------------------------------- the invoice document

     The web's invoice document (InvoiceDocument in REALINVOICE-WEB), drawn from the same
     classes in invoice.css, so a bill printed at the till and the same bill opened in
     the back office are one document. Used on screen and for printing alike. */

  var GST_STATES = {
    JK: ["Jammu and Kashmir", "01"], HP: ["Himachal Pradesh", "02"], PB: ["Punjab", "03"],
    CH: ["Chandigarh", "04"], UK: ["Uttarakhand", "05"], HR: ["Haryana", "06"],
    DL: ["Delhi", "07"], RJ: ["Rajasthan", "08"], UP: ["Uttar Pradesh", "09"],
    BR: ["Bihar", "10"], SK: ["Sikkim", "11"], AR: ["Arunachal Pradesh", "12"],
    NL: ["Nagaland", "13"], MN: ["Manipur", "14"], MZ: ["Mizoram", "15"],
    TR: ["Tripura", "16"], ML: ["Meghalaya", "17"], AS: ["Assam", "18"],
    WB: ["West Bengal", "19"], JH: ["Jharkhand", "20"], OD: ["Odisha", "21"],
    CG: ["Chhattisgarh", "22"], MP: ["Madhya Pradesh", "23"], GJ: ["Gujarat", "24"],
    DN: ["Dadra and Nagar Haveli and Daman and Diu", "26"], MH: ["Maharashtra", "27"],
    KA: ["Karnataka", "29"], GA: ["Goa", "30"], LD: ["Lakshadweep", "31"],
    KL: ["Kerala", "32"], TN: ["Tamil Nadu", "33"], PY: ["Puducherry", "34"],
    AN: ["Andaman and Nicobar Islands", "35"], TS: ["Telangana", "36"],
    AP: ["Andhra Pradesh", "37"], LA: ["Ladakh", "38"],
  };

  /**
   * The other abbreviations in common use for one state, as core and the back office
   * read them: each names the state its canonical code does.
   */
  var STATE_ALIASES = { OR: "OD", TG: "TS", UT: "UK", CT: "CG", DD: "DN" };

  /** " or " -> "OD": an abbreviation as the canonical key of GST_STATES. */
  function canonicalState(code) {
    var key = String(code || "").trim().toUpperCase();
    return STATE_ALIASES[key] || key;
  }

  /** The state a GSTIN is registered in, from its first two digits: "33…" -> "TN". */
  function gstinState(gstin) {
    var digits = String(gstin || "").slice(0, 2);
    return Object.keys(GST_STATES).filter(function (code) {
      return GST_STATES[code][1] === digits;
    })[0] || null;
  }

  /** "TN" -> "Tamil Nadu": a state's name, as the web lists a place of supply. */
  function stateLabel(code) {
    var known = GST_STATES[canonicalState(code)];
    return known ? known[0] : code || "—";
  }

  /** "TN" -> "Tamil Nadu (33)", as the web prints a place of supply. */
  function stateName(code) {
    var known = GST_STATES[canonicalState(code)];
    return known ? known[0] + " (" + known[1] + ")" : code || "—";
  }

  /** 1180.5 -> "Rupees One Thousand One Hundred Eighty and Paise Fifty Only". */
  function amountInWords(amount) {
    var ones = ["", "One", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight", "Nine",
      "Ten", "Eleven", "Twelve", "Thirteen", "Fourteen", "Fifteen", "Sixteen", "Seventeen",
      "Eighteen", "Nineteen"];
    var tens = ["", "", "Twenty", "Thirty", "Forty", "Fifty", "Sixty", "Seventy", "Eighty", "Ninety"];
    function two(n) {
      return n < 20 ? ones[n] : tens[Math.floor(n / 10)] + (n % 10 ? " " + ones[n % 10] : "");
    }
    function three(n) {
      var h = Math.floor(n / 100), r = n % 100;
      return (h ? ones[h] + " Hundred" + (r ? " " : "") : "") + (r ? two(r) : "");
    }
    // The Indian grouping: crore, lakh, thousand, then hundreds.
    function words(n) {
      if (n === 0) return "Zero";
      var out = [];
      var crore = Math.floor(n / 1e7); n %= 1e7;
      var lakh = Math.floor(n / 1e5); n %= 1e5;
      var thousand = Math.floor(n / 1e3); n %= 1e3;
      if (crore) out.push(words(crore) + " Crore");
      if (lakh) out.push(two(lakh) + " Lakh");
      if (thousand) out.push(two(thousand) + " Thousand");
      if (n) out.push(three(n));
      return out.join(" ");
    }
    var paise = Math.round(Number(amount) * 100);
    var rupeesPart = Math.floor(paise / 100);
    var p = paise % 100;
    return "Rupees " + words(rupeesPart) + (p ? " and Paise " + two(p) : "") + " Only";
  }

  /** This till's node id, for the document's desk label; set from app_info. */
  var tillNode = "";

  /**
   * The seller, from `company_profile`: `{ profile, managed_by_office, home_state }`.
   * `profile` is null until somebody fills it in (or the office sends it).
   */
  var company = null;

  /**
   * The tax summary: taxable value and tax by HSN/SAC code and GST rate, grouped and
   * ordered as the web's `Tax.hsn_summary` — by code, then rate, with a line that has no
   * code under "—". Each row's tax is worked from its taxable value; the last row takes up
   * any paisa of rounding so the table adds up to the invoice's own CGST, SGST and IGST.
   */
  function taxSummary(invoice, lines, intra) {
    var groups = {};
    var order = [];
    // Each line's tax is rounded on its own, exactly as core rounds it, and only then
    // summed per code and rate: rounding a group's combined taxable value once can move a
    // paisa from one HSN code to another.
    lines.forEach(function (line) {
      var hsn = line.hsn_sac || "";
      var rate = Number(line.tax_rate);
      var key = hsn + "|" + rate;
      if (!(key in groups)) {
        groups[key] = { hsn: hsn, rate: rate, taxable: 0, half: 0, tax: 0 };
        order.push(key);
      }
      var g = groups[key];
      var raw = (line.taxable * rate) / 100;
      g.taxable += line.taxable;
      if (intra) g.half += gstRound(raw / 2);
      else g.tax += gstRound(raw);
    });
    order.sort(function (a, b) {
      var x = groups[a], y = groups[b];
      return x.hsn < y.hsn ? -1 : x.hsn > y.hsn ? 1 : x.rate - y.rate;
    });
    var rows = order.map(function (k) {
      var g = groups[k];
      var half = gstRound(g.half);
      return { hsn: g.hsn, rate: g.rate, taxable: gstRound(g.taxable), half: half,
               tax: intra ? gstRound(half * 2) : gstRound(g.tax) };
    });
    var head = intra
      ? '<th class="invoice-number">CGST rate</th><th class="invoice-number">CGST</th>' +
        '<th class="invoice-number">SGST/UTGST rate</th><th class="invoice-number">SGST/UTGST</th>'
      : '<th class="invoice-number">IGST rate</th><th class="invoice-number">IGST</th>';
    return (
      '<section class="invoice-lines-section"><h3 class="invoice-section-label">HSN/SAC-wise tax summary</h3>' +
      '<div class="invoice-table-scroll"><table class="invoice-lines"><thead><tr>' +
      '<th class="text-left">HSN/SAC</th><th class="invoice-number">Taxable value</th>' + head +
      '<th class="invoice-number">Total tax</th></tr></thead><tbody>' +
      rows.map(function (r) {
        var cells = intra
          ? '<td class="invoice-number">' + (r.rate / 2) + '%</td><td class="invoice-number">' + rupees(r.half) +
            '</td><td class="invoice-number">' + (r.rate / 2) + '%</td><td class="invoice-number">' + rupees(r.half) + "</td>"
          : '<td class="invoice-number">' + r.rate + '%</td><td class="invoice-number">' + rupees(r.tax) + "</td>";
        return "<tr><td>" + (r.hsn ? escapeHtml(r.hsn) : "—") + '</td><td class="invoice-number">' +
          rupees(r.taxable) + "</td>" + cells +
          '<td class="invoice-number">' + rupees(r.tax) + "</td></tr>";
      }).join("") +
      "</tbody></table></div></section>"
    );
  }

  /**
   * Whether an invoice was billed intra-state (CGST + SGST) or inter-state (IGST).
   *
   * The tax it carries says so whenever it carries any. A bill with none — every line at
   * 0%, or tax that rounded to nothing — is decided as core decides it, from the seller's
   * state against the place of supply, by GST state code so OD and OR are one state.
   */
  function invoiceIsIntraState(invoice, buyer) {
    if (invoice.igst > 0) return false;
    if (invoice.cgst > 0 || invoice.sgst > 0) return true;
    var home = (company && company.home_state) || "TN";
    return sameState(home, buyer && buyer.place_of_supply);
  }

  /** Two state abbreviations name one state: compared by GST code, as core compares. */
  function sameState(a, b) {
    var x = GST_STATES[canonicalState(a)];
    var y = GST_STATES[canonicalState(b)];
    if (x && y) return x[1] === y[1];
    return String(a || "").trim().toUpperCase() === String(b || "").trim().toUpperCase();
  }

  /** The web's invoice document, as an HTML string, for a saved invoice. */
  function invoiceDocumentHtml(detail) {
    var invoice = detail.invoice;
    var buyer = detail.customer;
    var lines = detailLines(detail);
    var node = tillNode || "this till";
    var discounted = invoice.discount_amount > 0;
    var intra = invoiceIsIntraState(invoice, buyer);
    // The seller, as the web's `Company.issuer`: the trade name if there is one, else the
    // legal name, and "RealInvoice" only on a till nobody has told who it is.
    var co = (company && company.profile) || null;
    var issuer = co ? co.trade_name || co.legal_name : "RealInvoice";
    var issuerState = (co && co.state) || (company && company.home_state) || "TN";
    var pan = co && (co.pan || (co.gstin ? co.gstin.slice(2, 12) : ""));
    function para(text, cls) {
      return text ? "<p" + (cls ? ' class="' + cls + '"' : "") + ">" + escapeHtml(text) + "</p>" : "";
    }
    var supplier =
      '<p class="invoice-party-name">' + escapeHtml(issuer) + "</p>" +
      (co ? para(co.address, "invoice-preserve-lines") : "") +
      (co && co.gstin ? "<p>GSTIN: <strong>" + escapeHtml(co.gstin) + "</strong></p>" : "") +
      (pan ? "<p>PAN: " + escapeHtml(pan) + "</p>" : "") +
      "<p>State: " + escapeHtml(stateName(issuerState)) + "</p>" +
      (co ? para(co.email) + para(co.phone) : "") +
      "<p>Billing desk · " + escapeHtml(node) + "</p>";
    // The bill's own notes first, then the seller's standing terms, as the web prints them.
    var payTo =
      para(invoice.notes, "invoice-preserve-lines") +
      (co ? para(co.invoice_terms, "invoice-preserve-lines") : "") +
      (co && co.bank_account
        ? '<p id="invoice-bank">Bank: ' + escapeHtml(co.bank_name || "") + " · A/c " +
          escapeHtml(co.bank_account) + " · IFSC " + escapeHtml(co.ifsc || "") + "</p>"
        : "") +
      (co && co.upi_id ? "<p>UPI: " + escapeHtml(co.upi_id) + "</p>" : "");

    var lineRows = lines.map(function (line, index) {
      return (
        "<tr>" +
        '<td class="invoice-row-number">' + (index + 1) + "</td>" +
        '<td class="invoice-item"><span class="invoice-item-name">' + escapeHtml(line.description) + "</span>" +
        '<span class="invoice-item-code">' + (line.custom ? "One-off" : escapeHtml(line.item_code)) +
        (line.uom ? " · " + escapeHtml(line.uom) : "") + "</span></td>" +
        '<td class="invoice-nowrap">' + (line.hsn_sac ? escapeHtml(line.hsn_sac) : "—") + "</td>" +
        '<td class="invoice-number">' + escapeHtml(String(line.qty)) +
        (line.uom ? '<span class="invoice-unit"> ' + escapeHtml(line.uom) + "</span>" : "") + "</td>" +
        '<td class="invoice-number">' + rupees(line.rate) +
        (line.discount_amount > 0
          ? '<span class="invoice-item-code">less ' + rupees(line.discount_amount) + "</span>"
          : "") + "</td>" +
        '<td class="invoice-number">' + escapeHtml(String(Number(line.tax_rate))) + "%</td>" +
        '<td class="invoice-number invoice-line-total">' + rupees(line.taxable) + "</td>" +
        "</tr>"
      );
    }).join("");

    function total(label, value, cls) {
      return "<div" + (cls ? ' class="' + cls + '"' : "") + "><dt>" + label + "</dt><dd>" + value + "</dd></div>";
    }
    var totals =
      (discounted
        ? total("Before discount", rupees(invoice.pre_discount_subtotal)) +
          total("Discount", "−" + rupees(invoice.discount_amount))
        : "") +
      total("Taxable value", rupees(invoice.subtotal)) +
      (!intra
        ? total("IGST", rupees(invoice.igst))
        : total("CGST", rupees(invoice.cgst)) + total("SGST", rupees(invoice.sgst))) +
      total("Amount payable", rupees(invoice.grand_total), "invoice-final-total") +
      (invoice.amount_due > 0 && invoice.amount_due < invoice.grand_total
        ? total("Received", rupees(invoice.amount_paid)) + total("Balance due", rupees(invoice.amount_due))
        : "") +
      total("Currency", "INR · Indian rupees", "invoice-currency");

    return (
      '<p class="invoice-copy-label">Original for recipient</p>' +
      '<header class="invoice-document-header">' +
      '<div class="invoice-brand"><div class="invoice-brand-mark" aria-hidden="true">' +
      '<span class="hero-receipt-percent"></span></div><div>' +
      '<p class="invoice-brand-name">' + escapeHtml(issuer) + "</p>" +
      '<p class="invoice-brand-caption">TAX INVOICE</p></div></div>' +
      '<div class="invoice-heading"><h2>' + escapeHtml(invoice.invoice_no) + "</h2>" +
      "<p>Issued " + escapeHtml(shortDate(invoice.date)) + "</p>" +
      '<span class="invoice-desk">' + escapeHtml(node) + "</span></div></header>" +
      '<div class="invoice-parties">' +
      "<section><h3>Supplier</h3>" + supplier + "</section>" +
      // The web's Bill to: name, address, GSTIN (or Unregistered), the GSTIN's state, mobile.
      "<section><h3>Bill to</h3>" +
      '<p class="invoice-party-name">' + escapeHtml(buyer.name) + "</p>" +
      para(buyer.address, "invoice-preserve-lines") +
      (buyer.gstin
        ? "<p>GSTIN: <strong>" + escapeHtml(buyer.gstin) + "</strong></p>" +
          (gstinState(buyer.gstin) ? "<p>State: " + escapeHtml(stateName(gstinState(buyer.gstin))) + "</p>" : "")
        : "<p>Unregistered</p>") +
      para(buyer.mobile) + "</section></div>" +
      '<dl class="invoice-metadata">' +
      "<div><dt>Invoice date</dt><dd>" + escapeHtml(shortDate(invoice.date)) + "</dd></div>" +
      "<div><dt>Place of supply</dt><dd>" + escapeHtml(stateName(buyer.place_of_supply)) + "</dd></div>" +
      "<div><dt>Reverse charge</dt><dd>" + (invoice.reverse_charge ? "Yes" : "No") + "</dd></div>" +
      "<div><dt>Payment type</dt><dd>" + escapeHtml(titleCase(invoice.payment_type)) + "</dd></div>" +
      (invoice.due_date
        ? "<div><dt>Due date</dt><dd>" + escapeHtml(shortDate(invoice.due_date)) + "</dd></div>" : "") +
      (invoice.reference_no
        ? "<div><dt>Reference / PO</dt><dd>" + escapeHtml(invoice.reference_no) + "</dd></div>" : "") +
      "</dl>" +
      '<section class="invoice-lines-section"><h3 class="invoice-section-label">Line items</h3>' +
      '<div class="invoice-table-scroll"><table class="invoice-lines"><thead><tr>' +
      '<th class="invoice-row-number text-left">#</th><th class="text-left">Item &amp; description</th><th class="text-left">HSN/SAC</th>' +
      '<th class="invoice-number">Qty</th><th class="invoice-number">Rate</th>' +
      '<th class="invoice-number">GST</th><th class="invoice-number">Taxable value</th>' +
      "</tr></thead><tbody>" + lineRows + "</tbody></table></div></section>" +
      taxSummary(invoice, lines, intra) +
      '<div class="invoice-bottom"><section class="invoice-notes"><h3>Notes</h3>' +
      payTo + "<p>Thank you for your business.</p>" +
      '<p class="invoice-amount-caption">Amount in words</p>' +
      '<p class="invoice-amount-words">' + escapeHtml(amountInWords(invoice.grand_total)) + "</p></section>" +
      '<dl class="invoice-totals" aria-label="Invoice totals">' + totals + "</dl></div>" +
      '<div class="invoice-sign-off"><p class="invoice-declaration">Declaration: we declare that ' +
      "this invoice shows the actual price of the goods or services described and that all " +
      "particulars are true and correct.</p>" +
      '<div class="invoice-signatory"><p>For ' + escapeHtml(issuer) + "</p>" + '<div class="invoice-signature-space"></div>' +
      "<p>Authorised signatory</p></div></div>" +
      '<footer class="invoice-document-footer"><span>Generated with RealInvoice · subject to the ' +
      "jurisdiction of the supplier's state</span><span>" + escapeHtml(node) + " · " +
      escapeHtml(invoice.invoice_no) + "</span></footer>"
    );
  }

  /** The invoice the print sheet holds, for its Download PDF. */
  var printableDetail = null;

  /**
   * The web's Download PDF: the invoice saved as a PDF in the Downloads folder.
   *
   * The PDF is the print sheet printed by the app's own WebView, so the sheet is filled
   * and shown first — as Print / preview shows it — and put away again afterwards if it
   * was not already open.
   */
  function downloadPdf(detail, button) {
    if (!invoke) return bridgeMissing("save_invoice_pdf");
    var wasOpen = !$("print-overlay").hidden && printableDetail === detail;
    renderPrintable(detail, detail.invoice.invoice_no);
    busy(button, "Saving…");
    return invoke("save_invoice_pdf", { invoiceNo: detail.invoice.invoice_no })
      .then(function (path) {
        idle(button);
        if (!wasOpen) $("print-overlay").hidden = true;
        UI.toast("Saved " + path, "success");
        status("Saved " + detail.invoice.invoice_no + " as " + path + ".");
        return path;
      })
      .catch(function (err) {
        idle(button);
        UI.toast("Could not save the PDF: " + errText(err), "error");
        status("save_invoice_pdf failed: " + errText(err));
      });
  }

  function renderPrintable(detail, label) {
    printableDetail = detail;
    // The same document as on screen, as the web prints the same document it shows.
    $("print-sheet").innerHTML =
      '<article class="invoice-document" aria-label="Tax invoice ' +
      escapeHtml(detail.invoice.invoice_no) + '">' + invoiceDocumentHtml(detail) + "</article>";

    $("print-label").textContent = label;
    $("print-overlay").hidden = false;
    $("print-close").focus();
  }

  $("print-close").addEventListener("click", function () {
    $("print-overlay").hidden = true;
  });

  $("print-now").addEventListener("click", function () {
    // The real printer call is the browser's own dialog; no printer configuration or
    // driver selection is wired up yet.
    try {
      window.print();
    } catch (err) {
      status("Printing unavailable here: " + errText(err));
    }
  });

  $("d-download").addEventListener("click", function () {
    if (openDetail) downloadPdf(openDetail, $("d-download"));
  });

  $("print-pdf").addEventListener("click", function () {
    if (printableDetail) downloadPdf(printableDetail, $("print-pdf"));
  });

  // Reprint: the same layout, from the saved invoice already on screen.
  $("d-reprint").addEventListener("click", function () {
    if (openDetail) renderPrintable(openDetail, "Reprint · " + openDetail.invoice.invoice_no);
  });

  // Print & Lock's own preview, from what the save returned.
  $("print-preview").addEventListener("click", function () {
    if (!lastSaved) return;
    renderPrintable(
      { invoice: lastSaved.invoice, customer: lastSaved.customer, lines: savedToDetailLines(lastSaved) },
      lastSaved.invoice.invoice_no
    );
  });

  /** A just-saved invoice reshaped to match what `invoice_detail` returns. */
  function savedToDetailLines(saved) {
    return saved.lines.map(function (line, index) {
      var source = rows[index] || {};
      return {
        line: line,
        item_code: source.item_code || "",
        description: source.description || "",
        uom: source.uom || "",
        custom: !!source.custom,
      };
    });
  }

  document.addEventListener("keydown", function (event) {
    if (event.key !== "Escape") return;
    if (!$("user-menu").hidden) {
      closeUserMenu();
      event.stopImmediatePropagation();
    } else if (!$("print-overlay").hidden) {
      $("print-overlay").hidden = true;
      event.stopImmediatePropagation();
    } else if (!$("history-detail").hidden) {
      closeDetail();
      event.stopImmediatePropagation();
    }
  });

  /* --------------------------------------------------------------------- sign-in */

  /** The signed-in user, or null. Mirrors the session the backend holds. */
  var user = null;

  /** `isError` separates a failure from a plain notice like "Signed out." */
  function showLogin(message, isError) {
    user = null;
    clearLockout();
    $("shell").hidden = true;
    $("setup-screen").hidden = true;
    $("login-screen").hidden = false;
    $("login-pass").value = "";
    setMsg("login-msg", message, isError);
    $("login-user").focus();
  }

  /** The first-run screen, shown in place of the gate when there are no accounts yet. */
  function showSetup() {
    user = null;
    $("shell").hidden = true;
    $("login-screen").hidden = true;
    $("setup-screen").hidden = false;
    $("setup-name").focus();
  }

  /**
   * The web's avatar: up to two initials, white, on a colour that comes from the person
   * so they keep it everywhere (`user_avatar/1` and `Banner.accent/1` on the web).
   */
  function paintAvatar(el, person) {
    var name = (person.display_name || person.username || "?").trim();
    el.textContent = name.split(/\s+/).slice(0, 2).map(function (word) {
      return word.charAt(0).toUpperCase();
    }).join("") || "?";
    var key = person.username || name;
    var hash = 0;
    for (var i = 0; i < key.length; i++) hash = (hash * 31 + key.charCodeAt(i)) >>> 0;
    el.style.backgroundColor = "hsl(" + (hash % 360) + ", 42%, 40%)";
  }

  function roleLabel(role) {
    return role ? role.charAt(0).toUpperCase() + role.slice(1) : "";
  }

  function showShell() {
    $("login-screen").hidden = true;
    $("setup-screen").hidden = true;
    $("shell").hidden = false;
    // Cashiers never see the Users item. The commands behind it refuse them anyway.
    $("nav-users").hidden = user.role !== "owner";
    paintAvatar($("avatar-initial"), user);
    $("menu-name").textContent = user.display_name || user.username;
    $("menu-role").textContent = roleLabel(user.role);
    $("menu-user-line").textContent = user.username;
    loadNodeStatus();
    // Before anything is billed: the picker quotes from the active list, so it has to
    // exist before the first search, and the panel has to know where the discount
    // ceiling sits before it can say whether a bill is over it.
    loadPriceLists();
    loadDiscountLimit();
    loadScanThreshold();
    refreshAbout();
    // The point of the badge is being visible from the billing screen, so it is filled in
    // before any pane is opened rather than when Inventory first is.
    refreshLowStockBadge();
    // Offers lapse by the calendar, not by anything anybody does, so a till that was off
    // for a week catches up the moment it is switched on rather than the next time
    // somebody happens to open the list.
    sweepExpiredQuotations();
    startSyncPolling();
    showPane("billing");
    $("mobile-input").focus();
  }

  /** Ticks the lockout countdown down. Cleared whenever the screen changes state. */
  var lockoutTimer = null;

  /** Which username is shut out. A lockout is per-account, and so is this. */
  var lockedUsername = null;

  function clearLockout() {
    if (lockoutTimer) clearInterval(lockoutTimer);
    lockoutTimer = null;
    lockedUsername = null;
    $("login-pass").disabled = false;
    $("login-submit").disabled = false;
  }

  /** `95` → `1:35`. Seconds matter here: a countdown that only moves once a minute
   *  looks stuck, and somebody waiting out a lockout is watching it. */
  function countdown(seconds) {
    var mins = Math.floor(seconds / 60);
    var secs = seconds % 60;
    return mins + ":" + (secs < 10 ? "0" : "") + secs;
  }

  /**
   * The locked-out state. Deliberately not the generic error line: the account is shut,
   * the password on screen may well be right, and saying "incorrect" would send somebody
   * hunting for a mistake they have not made.
   */
  function showLockout(username, seconds) {
    clearLockout();
    lockedUsername = username;
    // The username box stays usable on purpose. One account being shut out must not stop
    // a colleague signing in at the same till — the lockout is on a name, not on the
    // machine, and disabling the whole form would turn one person's typo into everybody's
    // problem.
    $("login-pass").disabled = true;
    $("login-submit").disabled = true;
    $("login-pass").value = "";

    var left = Math.max(0, Math.ceil(seconds));

    function paint() {
      if (left <= 0) {
        clearLockout();
        setMsg("login-msg", "You can try again now.", false);
        $("login-user").focus();
        return;
      }
      setMsg(
        "login-msg",
        "Too many failed attempts. Try again in " + countdown(left) + ".",
        true
      );
      left -= 1;
    }

    paint();
    lockoutTimer = setInterval(paint, 1000);
  }

  function signIn(event) {
    if (event) event.preventDefault();
    if (!invoke) return bridgeMissing("login");

    var username = $("login-user").value.trim();
    var password = $("login-pass").value;
    if (!username || !password) {
      setMsg("login-msg", "Enter a username and password.", true);
      return;
    }

    var button = $("login-submit");
    busy(button, "Signing in…");
    setMsg("login-msg", "Signing in…", false);

    invoke("login", { username: username, password: password })
      .then(function (session) {
        clearLockout();
        user = session.user;
        setMsg("login-msg", "", false);
        newTransaction();
        showShell();
        status("Signed in as " + user.display_name + ".");
      })
      .catch(function (err) {
        // The backend answers with a shape, not just a string: a lockout has to look
        // different from a wrong password, and it carries how long is left.
        if (err && err.kind === "locked_out") {
          showLockout(username.toLowerCase(), err.retry_after_seconds || 0);
          return;
        }

        idle(button);
        $("login-pass").value = "";
        setMsg("login-msg", errText(err), true);
        $("login-pass").focus();
      });
  }

  function signOut() {
    if (!invoke) return bridgeMissing("logout");
    stopSyncPolling();
    invoke("logout").then(function () {
      // Clear the screen before showing the gate, so a half-billed transaction is not
      // sitting there for whoever signs in next.
      newTransaction();
      historyRows = [];
      $("history-body").innerHTML = "";
      closeDetail();
      showLogin("Signed out.");
    });
  }

  /** Asks the backend who is signed in, and shows the gate or the shell accordingly. */
  function bootstrap() {
    if (!invoke) {
      showLogin("Tauri bridge unavailable — run this through the desktop app.", true);
      return;
    }

    invoke("auth_status")
      .then(function (info) {
        $("login-node").textContent = "Office Console · Node " + info.node;

        if (info.session) {
          user = info.session.user;
          showShell();
        } else if (info.needs_setup) {
          showSetup();
        } else {
          showLogin("");
        }
      })
      .catch(function (err) {
        showLogin(errText(err), true);
      });
  }

  $("login-form").addEventListener("submit", signIn);

  // Typing a different username lifts the display: that account is not the locked one.
  // The limiter in core is still the thing that decides — this only stops the screen
  // showing one account's lockout while somebody types another's name.
  $("login-user").addEventListener("input", function () {
    if (lockedUsername && $("login-user").value.trim().toLowerCase() !== lockedUsername) {
      clearLockout();
      setMsg("login-msg", "", false);
    }
  });

  /* ------------------------------------------------------------- first-run setup */

  /**
   * Shared by both places an account is created. Returns an error string, or "" when the
   * details are usable. The same rules are enforced in core — this is here so somebody
   * mistyping a password finds out before a round trip, not instead of one.
   */
  function accountProblem(displayName, username, password, confirm) {
    if (!displayName) return "Enter a display name.";
    if (!username) return "Enter a username.";
    if (/\s/.test(username)) return "A username cannot contain spaces.";
    if (password.length < 8) return "The password must be at least 8 characters.";
    if (password !== confirm) return "The two passwords do not match.";
    return "";
  }

  function setMsg(id, text, isError) {
    var el = $(id);
    var base =
      id === "setup-msg" || id === "login-msg"
        ? "min-h-[18px] text-center text-xs "
        : "text-xs ";
    el.className = base + (isError ? "text-neg" : "text-ink-2");
    el.textContent = text || "";
    // A message line on its own row takes no room until it has something to say; one
    // beside a button (a span) keeps its place so the button does not move.
    if (el.tagName === "P" && base === "text-xs ") el.hidden = !text;
  }

  function createFirstUser(event) {
    if (event) event.preventDefault();
    if (!invoke) return bridgeMissing("create_first_user");

    var displayName = $("setup-name").value.trim();
    var username = $("setup-user").value.trim();
    var password = $("setup-pass").value;
    var problem = accountProblem(displayName, username, password, $("setup-pass2").value);
    if (problem) return setMsg("setup-msg", problem, true);

    var button = $("setup-submit");
    busy(button, "Creating your account…");
    setMsg("setup-msg", "Creating your account…", false);

    invoke("create_first_user", {
      displayName: displayName,
      username: username,
      password: password,
    })
      .then(function (session) {
        idle(button);
        // Straight into the shell: they just chose these credentials, so asking them to
        // type them again would be ceremony, not security.
        user = session.user;
        $("setup-pass").value = "";
        $("setup-pass2").value = "";
        setMsg("setup-msg", "", false);
        newTransaction();
        showShell();
        status("Welcome, " + user.display_name + ". This account owns this machine.");
      })
      .catch(function (err) {
        idle(button);
        setMsg("setup-msg", errText(err), true);
      });
  }

  $("setup-form").addEventListener("submit", createFirstUser);

  /* -------------------------------------------------------------------- users */

  /** The account list: one row per account, the labels carried by the table head. */
  function loadUsers() {
    if (!invoke || !user || user.role !== "owner") return;

    invoke("list_users")
      .then(function (users) {
        // A row per account rather than a block of label/value pairs per account. Once
        // the panels came off, repeating "Display Name / Username / Role / Created" for
        // every account left nothing to say where one person ended and the next began.
        $("user-list").innerHTML = users
          .map(function (u) {
            var avatar = document.createElement("span");
            avatar.className = "inline-flex size-6 shrink-0 items-center justify-center rounded-full text-2xs font-semibold text-white";
            paintAvatar(avatar, u);
            return (
              "<tr>" +
              '<td class="sno-cell cell-id"></td>' +
              '<td><span class="flex min-w-0 items-center gap-2">' + avatar.outerHTML +
              '<span class="truncate font-medium">' + escapeHtml(u.display_name) + "</span>" +
              (u.id === user.id ? '<span class="text-xs text-ink-3">(you)</span>' : "") +
              "</span></td>" +
              '<td class="text-ink-2">' + escapeHtml(u.username) + "</td>" +
              "<td>" + escapeHtml(roleLabel(u.role)) + "</td>" +
              '<td class="whitespace-nowrap tnum text-ink-2">' + escapeHtml(shortDate(u.created_at)) + "</td></tr>"
            );
          })
          .join("");
      })
      .catch(function (err) {
        $("user-list").innerHTML =
          '<tr><td colspan="5" class="cell-empty text-neg">' +
          escapeHtml(errText(err)) + "</td></tr>";
      });
  }

  /** "2025-04-07T18:22:10" → "07 Apr 2025". Timestamps are stored local, so no parsing. */
  function dateOnly(stamp) {
    var months = ["Jan", "Feb", "Mar", "Apr", "May", "Jun",
                  "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    var parts = String(stamp || "").slice(0, 10).split("-");
    if (parts.length !== 3) return stamp || "—";
    return parts[2] + " " + (months[Number(parts[1]) - 1] || parts[1]) + " " + parts[0];
  }

  function showUserForm(on) {
    $("user-form").hidden = !on;
    $("user-add-toggle").hidden = on;
    if (on) $("user-name").focus();
  }

  function resetUserForm() {
    $("user-name").value = "";
    $("user-user").value = "";
    $("user-pass").value = "";
    $("user-pass2").value = "";
    $("user-role").value = "cashier";
    setMsg("user-msg", "", false);
  }

  function createUser(event) {
    if (event) event.preventDefault();
    if (!invoke) return bridgeMissing("create_user");

    var displayName = $("user-name").value.trim();
    var username = $("user-user").value.trim();
    var password = $("user-pass").value;
    var problem = accountProblem(displayName, username, password, $("user-pass2").value);
    if (problem) return setMsg("user-msg", problem, true);

    var button = $("user-save");
    busy(button, "Creating…");
    setMsg("user-msg", "Creating…", false);

    invoke("create_user", {
      displayName: displayName,
      username: username,
      password: password,
      role: $("user-role").value,
    })
      .then(function (created) {
        idle(button);
        resetUserForm();
        showUserForm(false);
        loadUsers();
        status(created.display_name + " can now sign in as a " + created.role + ".");
      })
      .catch(function (err) {
        idle(button);
        setMsg("user-msg", errText(err), true);
      });
  }

  $("user-add-toggle").addEventListener("click", function () {
    resetUserForm();
    showUserForm(true);
    UI.enhancePasswordFields($("user-form"));
  });
  $("user-cancel").addEventListener("click", function () {
    resetUserForm();
    showUserForm(false);
  });
  $("user-form").addEventListener("submit", createUser);
  /* ------------------------------------------------------------------ user menu */

  function closeUserMenu() {
    $("user-menu").hidden = true;
    $("avatar-btn").setAttribute("aria-expanded", "false");
  }

  function toggleUserMenu() {
    var open = $("user-menu").hidden;
    $("user-menu").hidden = !open;
    $("avatar-btn").setAttribute("aria-expanded", open ? "true" : "false");
  }

  $("avatar-btn").addEventListener("click", function (event) {
    event.stopPropagation();
    toggleUserMenu();
  });

  $("menu-about").addEventListener("click", function () {
    closeUserMenu();
    settingsPage = "profile";
    showPane("settings");
  });

  $("menu-signout").addEventListener("click", function () {
    closeUserMenu();
    signOut();
  });

  // Any click outside the menu dismisses it.
  document.addEventListener("click", function (event) {
    if (!$("user-menu").hidden && !event.target.closest(".avatar-wrap")) closeUserMenu();
  });

  /* -------------------------------------------------------------- payment type */

  function selectedPayment() {
    var chosen = document.querySelector('input[name="payment"]:checked');
    return chosen ? chosen.value : "cash";
  }

  function setPayment(value) {
    Array.prototype.forEach.call(document.querySelectorAll('input[name="payment"]'), function (radio) {
      radio.checked = radio.value === value;
    });
    $("upi-box").hidden = value !== "upi";
    refreshBillingSummaries();
  }

  Array.prototype.forEach.call(document.querySelectorAll('input[name="payment"]'), function (radio) {
    radio.addEventListener("change", function () {
      // UPI is the only one that needs anything on screen; the box is a placeholder
      // until QR generation lands.
      $("upi-box").hidden = radio.value !== "upi";
      refreshBillingSummaries();
      status("Payment: " + radio.value.toUpperCase());
    });
  });

  /* ---------------------------------------------------------------- shortcuts */

  /**
   * Clears an in-progress transaction. Confirms first if anything has been billed — a
   * stray Esc must not wipe a half-entered invoice.
   */
  /* ----------------------------------------------------------------- quotations */

  /**
   * Which document the billing screen is currently writing: `"invoice"` or `"quotation"`.
   *
   * The two share this screen rather than having one each. Everything that makes a total
   * — the customer, the price-list resolution, the per-line and per-bill discounts, the
   * GST split — is identical, and a second copy of it would be a second set of arithmetic
   * to keep in step with the first. What differs is the header, the payment selector, the
   * save button, and which command it calls.
   */
  var docMode = "invoice";

  /** The quotation open on the billing screen, or null when writing a fresh one. */
  var openQuote = null;

  function setDocMode(mode, quote) {
    docMode = mode;
    openQuote = quote || null;
    var quoting = mode === "quotation";
    var editable = !quoting || !openQuote || openQuote.status === "draft" ||
                   openQuote.status === "expired";

    // The document names itself, and the name is remembered so that leaving the screen
    // and coming back does not reset a quotation to "Billing".
    lastTitle = quoting
      ? openQuote
        ? "Quotation"
        : "New quotation"
      : "New invoice";
    if (currentPane === "billing") setPageTitle("billing");
    $("quote-fields").hidden = !quoting;
    $("invoice-fields").hidden = quoting;
    $("invoice-notes").hidden = quoting;
    $("quote-abandon").hidden = !quoting;

    // A quotation has no payment. Nothing has been settled, and how it will be is asked
    // at conversion, which is when money is actually involved — so the section goes
    // rather than standing there claiming "Cash".
    $("payment-section").hidden = quoting;
    $("quote-save").hidden = !quoting || !editable;
    $("print-lock").hidden = quoting;
    var convertible = quoting && openQuote &&
                      (openQuote.status === "draft" || openQuote.status === "sent");
    $("quote-convert").hidden = !convertible;

    var badge = $("quote-status");
    badge.hidden = !(quoting && openQuote);
    if (quoting && openQuote) {
      badge.className = "tag tag-" + ({ draft: "gray", sent: "blue", converted: "green",
        rejected: "red", expired: "orange" }[openQuote.status] || "gray");
      badge.textContent = titleCase(openQuote.status);
    }
    $("doc-section-title").textContent = quoting ? "Quotation" : "Invoice";
    $("txn-head").hidden = !quoting;

    $("inv-no").hidden = !(quoting && openQuote);
    if (quoting && openQuote) $("inv-no").textContent = openQuote.quote_no;

    // A quote that is no longer a draft is read-only on this screen, the same way a
    // locked invoice is — one mechanism, so there is no second idea of "frozen". Called
    // last, because `setLocked` reads `docMode` to decide what "frozen" means here.
    setLocked(quoting ? !editable : false);
  }

  /** Opens the billing screen as a blank quotation. */
  function newQuotation() {
    newTransaction();
    $("q-valid").value = "";
    $("q-notes").value = "";
    setDocMode("quotation", null);
    showPane("billing");
    $("mobile-input").focus();
    status("A quotation prices a sale without making one.");
  }

  /** Loads a saved quotation onto the billing screen. */
  function openQuotation(id) {
    if (!invoke) return bridgeMissing("get_quotation");

    invoke("get_quotation", { quotationId: id })
      .then(function (detail) {
        if (!detail) return status("That quotation no longer exists.");

        newTransaction();
        customer = detail.customer || null;

        // Rebuilt as ordinary billing rows, so every control on the screen — the discount
        // editor, the quantity boxes, the picker — works on them unchanged. The labels
        // come from the detail rather than from a lookup per line: a quotation line
        // stores an item id, and the name belongs to the catalogue.
        var byId = {};
        (detail.items || []).forEach(function (item) {
          byId[item.id] = item;
        });

        rows = detail.lines.map(function (line) {
          var item = byId[line.item_id] || {};
          return {
            item_id: line.item_id,
            // An item deleted since the quote was drafted still shows its figures; only
            // the name is gone, and blanking the row would hide a real offer.
            item_code: item.item_code || "(removed)",
            description: item.description || "",
            qty: line.qty,
            rate: line.rate,
            // The rate as quoted, carried so re-pricing and re-saving this quote keep
            // the promise. Without it, reopening a draft to fix a typo in the note would
            // silently re-rate the whole offer at today's prices — which is the one thing
            // a quotation exists to prevent. A line added fresh from the picker has no
            // quoted rate and is resolved live, which is equally right.
            quoted_rate: line.rate,
            tax_rate: line.tax_rate,
            total: line.line_total,
            discount_type: line.discount_type,
            discount_value: line.discount_value,
            discount_amount: line.discount_amount,
            custom: !!item.custom,
          };
        });

        invoiceDiscount = {
          type: detail.quotation.invoice_discount_type,
          value: detail.quotation.invoice_discount_value,
        };
        $("id-type").value = invoiceDiscount.type;
        $("id-value").value = invoiceDiscount.value || "";
        syncInvoiceDiscountControls();

        $("q-valid").value = detail.quotation.valid_until || "";
        $("q-notes").value = detail.quotation.notes || "";

        setDocMode("quotation", detail.quotation);
        showPane("billing");
        renderCustomer();

        renderRows();
        requote();
        loadOutstanding();
      })
      .catch(function (err) {
        status("get_quotation failed: " + errText(err));
      });
  }

  /** What the quotation screen posts. Same shape the billing screen posts, no payment. */
  function buildQuotePayload() {
    return {
      customer_id: customer ? customer.id : null,
      date: null,
      valid_until: $("q-valid").value || null,
      place_of_supply: customer ? customer.place_of_supply : "TN",
      invoice_discount_type: invoiceDiscount.type,
      invoice_discount_value: invoiceDiscount.value,
      notes: $("q-notes").value.trim() || null,
      // A line that was already on this quote keeps the rate it was quoted at; a line
      // just added is resolved from the price list, like a bill's. Sending null for both
      // would re-rate a reopened quote on every save.
      lines: rows.map(function (row) {
        return {
          item_id: row.item_id,
          qty: row.qty,
          rate: row.quoted_rate == null ? null : row.quoted_rate,
          tax_rate: null,
          discount_type: row.discount_type || "none",
          discount_value: row.discount_value || 0,
        };
      }),
    };
  }

  function saveQuotation() {
    if (!rows.length) return saveError("Add at least one item.");
    var bad = rows.filter(function (row) {
      return !(row.qty > 0);
    });
    if (bad.length) return saveError("Every row needs a quantity above zero.");
    if (!invoke) return bridgeMissing("create_quotation");

    var button = $("quote-save");
    busy(button, "Saving…");
    actionMsg("Saving…", false);

    var editing = openQuote && openQuote.id;
    var call = editing
      ? invoke("update_quotation", {
          quotationId: openQuote.id,
          quotation: buildQuotePayload(),
        })
      : invoke("create_quotation", { quotation: buildQuotePayload() });

    call
      .then(function (detail) {
        idle(button);
        setDocMode("quotation", detail.quotation);
        actionMsg("", false);
        status(
          (editing ? "Updated " : "Saved ") + detail.quotation.quote_no + " · " +
            rupees(detail.quotation.grand_total) + "."
        );
      })
      .catch(function (err) {
        idle(button);
        saveError(errText(err));
      });
  }

  /* ----------------------------------------------------- the quotations list */

  /** The quotations currently listed, by index, so a row click knows what it opened. */
  var quotations = [];

  /** A quotation's status as the web draws a status: a coloured tag with a dot. */
  function quoteStatusBadge(status) {
    var color = {
      draft: "gray",
      sent: "blue",
      converted: "green",
      rejected: "red",
      expired: "orange",
    }[status] || "gray";
    return kitTag(color, titleCase(status));
  }

  function loadQuotations() {
    if (!invoke || !user) return;

    var filter = {
      status: $("q-status").value || null,
      from: $("q-from").value || null,
      to: $("q-to").value || null,
      text: $("q-search").value.trim() || null,
    };

    invoke("list_quotations", { filter: filter })
      .then(function (list) {
        quotations = list;
        setPageCount(list.length, "quotations");
        $("quotes-body").innerHTML = list
          .map(function (entry, index) {
            var q = entry.quotation;
            return (
              '<tr data-row="' + index + '">' +
              '<td class="sno-cell cell-id"></td>' +
              '<td class="whitespace-nowrap font-medium"><button type="button" ' +
              'class="hover:underline" data-quote="' + index + '">' +
              escapeHtml(q.quote_no) + "</button></td>" +
              '<td class="whitespace-nowrap tnum text-ink-2">' + escapeHtml(shortDate(q.date)) + "</td>" +
              '<td class="max-w-64 truncate">' +
              (entry.customer_name
                ? escapeHtml(entry.customer_name)
                : '<span class="text-ink-3">No customer yet</span>') +
              "</td>" +
              '<td class="whitespace-nowrap tnum text-ink-2">' +
              (q.valid_until ? escapeHtml(shortDate(q.valid_until)) : '<span class="text-ink-4">—</span>') +
              "</td>" +
              "<td>" + quoteStatusBadge(q.status) + "</td>" +
              '<td class="num font-medium">' + rupees(q.grand_total) + "</td>" +
              '<td class="cell-actions">' +
              rowActions([{ icon: "hero-eye", label: "Open quotation " + q.quote_no,
                            data: 'data-quote="' + index + '"' }]) +
              "</td></tr>"
            );
          })
          .join("");

        $("quotes-empty").hidden = list.length > 0;
        var open = list.filter(function (entry) {
          return entry.quotation.status === "draft" || entry.quotation.status === "sent";
        }).length;
        $("quotes-count").textContent = plural(list.length, "quotation");
        $("quotes-open").textContent = list.length ? open + " still open" : "";
      })
      .catch(function (err) {
        $("quotes-body").innerHTML = "";
        $("quotes-empty").hidden = false;
        status("list_quotations failed: " + errText(err));
      });
  }

  /** Runs the expiry sweep at sign-in, and says so if anything lapsed while away. */
  function sweepExpiredQuotations() {
    if (!invoke) return;
    invoke("expire_quotations")
      .then(function (lapsed) {
        if (!lapsed) return;
        status(
          lapsed === 1
            ? "1 quotation has expired."
            : lapsed + " quotations have expired."
        );
      })
      .catch(function () {
        // A sweep that could not run is not worth a message on the sign-in screen; the
        // list runs it again when it loads.
      });
  }

  $("quote-new").addEventListener("click", newQuotation);
  $("q-search").addEventListener("input", debounce(loadQuotations, 300));
  ["q-status", "q-from", "q-to"].forEach(function (id) {
    $(id).addEventListener("change", loadQuotations);
  });
  $("quote-filters").addEventListener("submit", function (event) {
    event.preventDefault();
    loadQuotations();
  });
  $("quotes-body").addEventListener("click", function (event) {
    var row = event.target.closest("[data-quote]");
    if (row) openQuotation(quotations[Number(row.dataset.quote)].quotation.id);
  });
  $("quote-save").addEventListener("click", saveQuotation);
  $("quote-abandon").addEventListener("click", function () {
    setDocMode("invoice", null);
    newTransaction();
    showPane("quotations");
  });

  /* ------------------------------------------------------------- conversion */

  /** The drift rows currently being answered, and the quote they belong to. */
  var driftChanges = [];

  function startConversion() {
    if (!openQuote) return;
    if (!customer) {
      focusCustomerSection();
      return saveError("Attach a customer before converting this quotation.");
    }
    if (!invoke) return bridgeMissing("quotation_price_changes");

    actionMsg("Checking prices…", false);
    invoke("quotation_price_changes", { quotationId: openQuote.id })
      .then(function (changes) {
        actionMsg("", false);
        driftChanges = changes || [];
        // The dialog opens either way. Converting always needs a payment decision — a
        // quote is not paid by anything — and the prices that moved, when any have,
        // belong in the same breath as that decision rather than before it.
        showDrift(true);
      })
      .catch(function (err) {
        saveError(errText(err));
      });
  }

  function showDrift(on) {
    $("drift-overlay").hidden = !on;
    if (!on) return;

    $("drift-what").textContent = !driftChanges.length
      ? openQuote.quote_no + " becomes a real invoice: stock moves and the customer's " +
        "balance changes."
      : driftChanges.length === 1
        ? "One item on " + openQuote.quote_no + " is priced differently today."
        : driftChanges.length + " items on " + openQuote.quote_no +
          " are priced differently today.";
    $("drift-table").hidden = !driftChanges.length;
    $("drift-title").textContent = driftChanges.length
      ? "Prices have changed"
      : "Convert to invoice";
    setMsg("drift-msg", "", false);

    $("drift-body").innerHTML = driftChanges
      .map(function (change, index) {
        // Neither option is preselected. A default here is the software quietly deciding
        // whether the shop honours its own quote.
        var choice = function (value, label) {
          return (
            '<label class="seg-item">' +
            '<input type="radio" name="drift-' + index + '" value="' + value +
            '" class="sr-only" />' + label + "</label>"
          );
        };

        return (
          TR +
          '<td>' + escapeHtml(change.description) +
          '<span class="block text-xs text-ink-3">' + escapeHtml(change.item_code) + "</span></td>" +
          '<td class="num">' + rupees(change.quoted_rate) + "</td>" +
          '<td class="num' + (change.current_rate > change.quoted_rate ? " neg" : " pos") + '">' +
          rupees(change.current_rate) + "</td>" +
          '<td><span class="seg">' + choice("quoted", "Quoted") + choice("current", "New") + "</span></td></tr>"
        );
      })
      .join("");
  }

  $("drift-cancel").addEventListener("click", function () {
    showDrift(false);
  });
  $("drift-ok").addEventListener("click", function () {
    var choices = [];
    for (var index = 0; index < driftChanges.length; index += 1) {
      var picked = document.querySelector('input[name="drift-' + index + '"]:checked');
      if (!picked) {
        return setMsg(
          "drift-msg",
          "Choose a price for " + driftChanges[index].item_code + ".",
          true
        );
      }
      choices.push({
        quotation_line_id: driftChanges[index].quotation_line_id,
        keep_quoted_rate: picked.value === "quoted",
      });
    }
    showDrift(false);
    convertWith(choices);
  });

  /** What the conversion dialog's payment selector is set to. */
  function selectedConversionPayment() {
    var chosen = document.querySelector('input[name="conv-payment"]:checked');
    return chosen ? chosen.value : "cash";
  }

  /** Converts the open quotation, having settled any prices that moved. */
  function convertWith(choices) {
    if (!openQuote || !invoke) return;

    var button = $("quote-convert");
    busy(button, "Converting…");
    actionMsg("Converting…", false);

    // The same approval prompt a bill gets, because this *is* a bill: a quote drafted
    // last month must not be a way around a credit limit set last week.
    creditApprovalReason(
      lastQuote ? lastQuote.grand_total : 0,
      selectedConversionPayment()
    )
      .then(function (creditReason) {
        if (creditReason) return askOwnerApproval(creditReason);
        return null;
      })
      .then(function (credentials) {
        return invoke("convert_quotation", {
          quotationId: openQuote.id,
          paymentType: selectedConversionPayment(),
          priceChoices: choices,
          approval: credentials,
        });
      })
      .then(function (saved) {
        idle(button);
        // Read before the mode is reset: `setDocMode` clears `openQuote`, and the
        // sentence is about the quotation that has just stopped being one.
        var became = openQuote.quote_no;
        // It is an invoice now, so the screen becomes the one that shows an invoice.
        setDocMode("invoice", null);
        showSaved(saved);
        loadOutstanding();
        status(
          became + " became " + saved.invoice.invoice_no + " · " +
            rupees(saved.invoice.grand_total) + "."
        );
      })
      .catch(function (err) {
        idle(button);
        saveError(errText(err));
      });
  }

  $("quote-convert").addEventListener("click", startConversion);

  /**
   * The bill's Cancel, as the web form's: discard it and go back to Invoices. A bill with
   * lines on it is somebody's work, so that asks first.
   */
  function cancelBill() {
    function leave() {
      newTransaction();
      showPane("history");
      status("Bill discarded.");
    }
    if (!rows.length) return leave();
    askConfirm({
      title: "Discard this bill?",
      message: plural(rows.length, "line") + " will be discarded. Nothing has been saved.",
      ok: "Discard",
      tone: "danger",
    }).then(function (yes) {
      if (yes) leave();
    });
  }

  $("bill-cancel").addEventListener("click", cancelBill);

  /* ------------------------------------------------------- dashboard shortcuts */

  // The web dashboard's Shortcuts, each going where the web's link goes.
  $("pane-analytics").addEventListener("click", function (event) {
    var row = event.target.closest("[data-dash-customer]");
    if (row) {
      // A Top customers name opens that customer, as the web's link does.
      showPane("customers");
      showLedger(Number(row.dataset.dashCustomer));
      return;
    }
    var button = event.target.closest("[data-shortcut]");
    if (!button) return;
    var where = button.dataset.shortcut;
    if (where === "today") {
      // The web's link sets both ends of the date filter to today.
      var today = iso(new Date());
      $("f-from").value = today;
      $("f-to").value = today;
      $("f-credited").value = "";
      showPane("history");
    } else if (where === "new-invoice") {
      $("page-new-invoice").click();
    } else if (where === "reports") {
      showPane("reports");
      var gst = document.querySelector('[data-report="gst"]');
      if (gst) gst.click();
    } else if (where === "customers") {
      showPane("customers");
    } else if (where === "owing") {
      // Money pending opens Receivables, where the web's card goes.
      showPane("reports");
      var aged = document.querySelector('[data-report="receivables"]');
      if (aged) aged.click();
    } else if (where === "register") {
      // Money received: the register says what came in, and against what.
      showPane("reports");
      var register = document.querySelector('[data-report="register"]');
      if (register) register.click();
    }
  });

  function clearTransaction() {
    if (locked) return; // a saved invoice is cleared with New Transaction, not Esc

    if (!rows.length && !customer) {
      status("Nothing to clear.");
      return;
    }
    if (!rows.length) {
      newTransaction();
      status("Transaction cleared.");
      return;
    }
    askConfirm({
      title: "Clear this bill?",
      message: plural(rows.length, "line") + " will be discarded. Nothing has been saved.",
      ok: "Clear the bill",
      tone: "danger",
    }).then(function (yes) {
      if (!yes) return;
      newTransaction();
      status("Transaction cleared.");
    });
  }

  document.addEventListener("keydown", function (event) {
    // The login screen takes no shortcuts at all, Esc included.
    if (!$("login-screen").hidden) return;

    if (event.key === "F2") {
      event.preventDefault();
      if (!locked) {
        showPane("billing");
        openPicker();
      }
      return;
    }

    if (event.key === "F9") {
      event.preventDefault();
      // The sync worker's page: Settings › Sync.
      showPane("sync");
      return;
    }

    if (event.key === "Escape") {
      // Overlays and the detail view close first; only a bare Esc clears the counter.
      if (!$("print-overlay").hidden || !$("history-detail").hidden) return;
      if (!$("item-picker").hidden) return;
      if ($("pane-billing").classList.contains("is-active")) clearTransaction();
    }
  });

  /* ----------------------------------------------------------------------- theme */

  /**
   * boot.js has already set data-theme from the localStorage cache or the OS, so the
   * first paint was correct. This reconciles with core's settings table, which is the
   * authority — the cache only exists to avoid a flash.
   */
  function applyTheme(theme) {
    document.documentElement.setAttribute("data-theme", theme);
    // The web's palette keys on .dark; see boot.js.
    document.documentElement.classList.toggle("dark", theme === "dark");
    try {
      localStorage.setItem("ui.theme", theme);
    } catch (err) {
      // Blocked storage costs us the no-flash boot, nothing else.
    }
  }

  function currentTheme() {
    return document.documentElement.getAttribute("data-theme") === "light" ? "light" : "dark";
  }

  function loadTheme() {
    if (!invoke) return;
    invoke("get_theme")
      .then(function (saved) {
        // Nothing saved yet: keep whatever the OS gave us and leave it unsaved, so the
        // app keeps following the OS until someone actually chooses.
        if (saved === "light" || saved === "dark") applyTheme(saved);
      })
      .catch(function (err) {
        status("get_theme failed: " + errText(err));
      });
  }

  function toggleTheme() {
    var next = currentTheme() === "dark" ? "light" : "dark";
    applyTheme(next);
    refreshAbout();

    if (!invoke) return;
    invoke("set_theme", { theme: next }).catch(function (err) {
      status("Theme not saved: " + errText(err));
    });
  }

  $("theme-toggle").addEventListener("click", toggleTheme);
  $("theme-choice").addEventListener("click", function (event) {
    var choice = event.target.closest("[data-theme-choice]");
    if (choice && choice.dataset.themeChoice !== currentTheme()) toggleTheme();
  });

  /* ----------------------------------------------------------------------- about */

  /**
   * What each folded Settings block says about itself.
   *
   * The point of folding a settings page is that six heads beat three screens of
   * scrolling — but only if the heads carry the answer. Somebody checking the discount
   * ceiling should read it without opening anything.
   */
  function refreshSettingsSummaries() {
    if (user) {
      sectionSummary("settings-account", user.username + " · " + user.role);
    }
    sectionSummary("settings-discount", money(discountLimitPct) + "% at the counter");
    sectionSummary("settings-scanner", scanGapMs + " ms keystroke gap");
    sectionSummary(
      "settings-pricelists",
      priceLists.length + (priceLists.length === 1 ? " list" : " lists")
    );
  }

  /** Everything here is read from the running build; nothing is duplicated in the UI. */
  function refreshAbout() {
    if (!invoke || !user) return;

    // Owner-only sections are not offered to a cashier; the commands refuse them anyway.
    Array.prototype.forEach.call(document.querySelectorAll("[data-owner-only]"), function (el) {
      el.hidden = user.role !== "owner";
    });
    if (user.role !== "owner" && $("nav-users").hidden === false) $("nav-users").hidden = true;
    paintAvatar($("profile-avatar"), user);
    $("profile-name").textContent = user.display_name || user.username;
    $("profile-sub").textContent = "@" + user.username + " · " + roleLabel(user.role);
    $("profile-note").hidden = user.role !== "owner";
    Array.prototype.forEach.call(document.querySelectorAll("[data-theme-choice]"), function (b) {
      var on = b.dataset.themeChoice === currentTheme();
      b.classList.toggle("is-on", on);
      b.setAttribute("aria-checked", on ? "true" : "false");
    });
    setMsg("sc-msg", "", false);
    $("sc-value").value = scanGapMs;
    $("sc-test").value = "";
    refreshSettingsSummaries();
    $("sc-test-result").textContent = "Nothing scanned yet.";
    $("sc-test-result").className = "text-ink-2";
    setMsg("demo-msg", "", false);
    setMsg("pl-msg", "", false);
    setMsg("dl-msg", "", false);
    $("dl-value").value = discountLimitPct;
    renderPriceListRows();

    invoke("app_info")
      .then(function (info) {
        // The sidebar's version line. Guarded: this pane must still render its rows if
        // the shell ever stops carrying that element.
        var sideApp = $("side-app");
        if (sideApp) sideApp.textContent = info.name + " " + info.version;
        tillNode = info.node;
        sectionSummary("settings-about", info.name + " " + info.version);

        rowList($("about-rows"), [
          ["Display name", user.display_name],
          ["Username", user.username],
          ["Role", roleLabel(user.role)],
          ["Till", info.node],
          ["Theme", currentTheme() === "dark" ? "Dark" : "Light"],
        ]);

        rowList($("about-app-rows"), [
          ["Application", info.name],
          ["Version", info.version],
          ["Identifier", info.identifier],
          ["Build date", info.build_date],
          ["Database", info.db_path],
        ]);
      })
      .catch(function (err) {
        rowList($("about-rows"), [["Error", errText(err)]]);
      });
  }

  /** What each role may do, in the words the Users page uses. */
  var ROLE_WORDS = {
    owner: "Everything, including settings, users, price lists and stock corrections.",
    cashier: "Bills, quotations, customers and payments.",
  };

  /** The web's Account & security, for the person signed in. */
  function renderAccount() {
    if (!user) return;
    rowList($("account-rows"), [
      ["Name", user.display_name],
      ["Username", user.username],
      ["Role", roleLabel(user.role) + " — " + (ROLE_WORDS[user.role] || "")],
      ["Account created", user.created_at ? shortDate(user.created_at.slice(0, 10)) : ""],
    ]);
    $("account-policy").textContent =
      "Five failed attempts on a username pause its sign-ins for a minute. A wrong current " +
      "password below counts as one.";
    ["pw-current", "pw-new", "pw-new2"].forEach(function (id) { $(id).value = ""; });
    setMsg("pw-msg", "", false);
  }

  $("pw-form").addEventListener("submit", function (event) {
    event.preventDefault();
    if (!invoke) return bridgeMissing("change_password");
    var current = $("pw-current").value;
    var next = $("pw-new").value;
    if (!current) return setMsg("pw-msg", "Enter your current password.", true);
    if (next.length < 8) return setMsg("pw-msg", "The new password must be at least 8 characters.", true);
    if (next !== $("pw-new2").value) return setMsg("pw-msg", "The new passwords do not match.", true);
    if (next === current) return setMsg("pw-msg", "The new password is the same as the current one.", true);

    var button = $("pw-save");
    busy(button, "Changing…");
    setMsg("pw-msg", "", false);
    invoke("change_password", { current: current, newPassword: next })
      .then(function () {
        ["pw-current", "pw-new", "pw-new2"].forEach(function (id) { $(id).value = ""; });
        setMsg("pw-msg", "Password changed. Use the new one next time you sign in.", false);
        UI.toast("Password changed.", "success");
      })
      .catch(function (err) {
        $("pw-current").value = "";
        $("pw-current").focus();
        setMsg("pw-msg", err && err.message ? err.message : errText(err), true);
      })
      .then(function () { idle(button); });
  });

  $("pw-signout").addEventListener("click", signOut);

  /* ---------------------------------------------------------------- customers */

  /** The rows the Customers list is showing, and whose ledger is open. */
  var customerRows = [];
  var openLedger = null;

  function loadCustomers() {
    if (!invoke || !user) return;

    invoke("list_customers", {
      filter: {
        text: $("cu-filter").value.trim() || null,
        owing_only: $("cu-owing").checked,
        sort: $("cu-sort").value,
      },
    })
      .then(function (rows) {
        customerRows = rows;
        setPageCount(rows.length, "customers");
        $("customers-body").innerHTML = rows
          .map(function (row, index) {
            var owed = row.outstanding;
            var c = row.customer;
            return (
              '<tr data-row="' + index + '">' +
              '<td class="sno-cell cell-id"></td>' +
              '<td class="max-w-64 truncate font-medium"><button type="button" ' +
              'class="hover:underline" data-customer="' + index + '">' +
              escapeHtml(c.name) + "</button></td>" +
              '<td class="whitespace-nowrap">' +
              (c.gstin ? escapeHtml(c.gstin) : '<span class="text-ink-4">—</span>') + "</td>" +
              // The state's name, as the web lists it.
              '<td class="whitespace-nowrap">' + escapeHtml(stateLabel(c.place_of_supply)) + "</td>" +
              '<td class="whitespace-nowrap tnum">' + escapeHtml(c.mobile) + "</td>" +
              '<td class="num text-ink-2">' + row.invoice_count + "</td>" +
              '<td class="whitespace-nowrap tnum text-ink-2">' +
              (row.last_billed ? escapeHtml(shortDate(row.last_billed)) : '<span class="text-ink-4">—</span>') +
              "</td>" +
              // Only money actually owed is worth colouring. Zero is the normal case and
              // a screen of coloured zeroes says nothing.
              '<td class="num ' + (owed > 0 ? "font-medium text-warn" : owed < 0 ? "pos" : "text-ink-4") + '">' +
              (owed > 0 ? rupees(owed) : owed < 0 ? "−" + rupees(-owed) : "—") + "</td>" +
              '<td class="cell-actions">' +
              rowActions([
                { icon: "hero-pencil-square", label: "Edit customer " + c.name,
                  data: 'data-edit-customer="' + index + '"' },
                { icon: "hero-banknotes", label: "Record a payment from " + c.name,
                  data: 'data-pay="' + index + '"' },
              ].concat(isOwner() ? [{ icon: "hero-trash", danger: true,
                  label: "Delete customer " + c.name, data: 'data-delete-customer="' + index + '"' }] : [])) +
              "</td></tr>"
            );
          })
          .join("");

        $("customers-empty").hidden = rows.length > 0;
        var owing = rows.filter(function (r) { return r.outstanding > 0; });
        var total = owing.reduce(function (sum, r) { return sum + r.outstanding; }, 0);
        $("customers-count").textContent = plural(rows.length, "customer");
        $("customers-owed").innerHTML = owing.length
          ? plural(owing.length, "customer") + ' owe <strong class="font-semibold text-ink">' +
            rupees(total) + "</strong>"
          : rows.length ? "Nobody owes anything" : "";
      })
      .catch(function (err) {
        status("list_customers failed: " + errText(err));
      });
  }

  $("cu-filter").addEventListener("input", debounce(loadCustomers, 300));
  $("cu-sort").addEventListener("change", loadCustomers);
  $("cu-owing").addEventListener("change", loadCustomers);
  $("customer-filters").addEventListener("submit", function (event) {
    event.preventDefault();
    loadCustomers();
  });

  $("customers-body").addEventListener("click", function (event) {
    var editor = event.target.closest("[data-edit-customer]");
    if (editor) return showCustomerForm(customerRows[Number(editor.dataset.editCustomer)].customer);
    var remover = event.target.closest("[data-delete-customer]");
    if (remover) {
      var gone = customerRows[Number(remover.dataset.deleteCustomer)].customer;
      return deleteRecord("customers", gone.id, gone.name, "customers-msg", function () {
        status(gone.name + " deleted.");
        loadCustomers();
      });
    }
    var opener = event.target.closest("[data-customer]");
    var payer = event.target.closest("[data-pay]");
    var picked = opener
      ? customerRows[Number(opener.dataset.customer)]
      : payer ? customerRows[Number(payer.dataset.pay)] : null;
    if (!picked) return;
    // A payment is recorded on the customer's own page, where the balance it settles
    // is in front of whoever is taking the money.
    showLedger(picked.customer.id, payer ? openPaymentForm : null);
  });

  /* ------------------------------------------------------------------ ledger */

  function showLedger(customerId, then) {
    if (!invoke) return bridgeMissing("customer_ledger");

    invoke("customer_ledger", { customerId: customerId })
      .then(function (ledger) {
        openLedger = ledger;
        $("customers-list-card").hidden = true;
        $("customer-form-card").hidden = true;
        $("ledger-card").hidden = false;
        renderLedger(ledger);
        closePaymentForm();
        status(ledger.customer.name + ": " + describeBalance(ledger.balance) + ".");
        if (then) then();
      })
      .catch(function (err) {
        status("customer_ledger failed: " + errText(err));
      });
  }

  function closeLedger() {
    openLedger = null;
    $("ledger-card").hidden = true;
    $("customer-form-card").hidden = true;
    $("customers-list-card").hidden = false;
    if (currentPane === "customers") setView(null);
    loadCustomers();
  }

  /** The kit's `dl.fields`: label/value rows, the web's `<.detail_list>`. */
  function fieldRows(el, rows) {
    el.innerHTML = rows
      .map(function (row) {
        return "<dt>" + escapeHtml(row[0]) + '</dt><dd class="min-w-0">' +
          (row[1] === null || row[1] === undefined || row[1] === ""
            ? '<span class="text-ink-4">—</span>'
            : row[2] ? row[1] : escapeHtml(row[1])) +
          "</dd>";
      })
      .join("");
  }

  /** "owes ₹5,248.00", "in credit by ₹200.00", or "settled up". */
  function describeBalance(balance) {
    if (balance > 0) return "owes " + rupees(balance);
    if (balance < 0) return "in credit by " + rupees(-balance);
    return "settled up";
  }

  function renderLedger(ledger) {
    var buyer = ledger.customer;
    // The record's name titles the page, as on the web's customer page.
    setView("ledger", {
      title: buyer.name,
      subtitle: "Customer · " + describeBalance(ledger.balance),
      icon: "hero-users",
    });
    setMsg("lg-msg", "", false);

    fieldRows($("lg-fields"), [
      ["Name", buyer.name],
      // Line breaks kept, as the address was typed.
      ["Billing address", buyer.address ? escapeHtml(buyer.address).replace(/\n/g, "<br>") : "", true],
      ["GSTIN", buyer.gstin || ""],
      ["Place of supply", stateLabel(buyer.place_of_supply)],
      ["Mobile", buyer.mobile],
      ["Credit limit", buyer.credit_limit != null ? rupees(buyer.credit_limit) : "No limit"],
    ]);

    // Owing, in credit and settled are three different facts, so they get three
    // different labels rather than one number that changes sign.
    $("lg-balance-label").textContent =
      ledger.balance < 0 ? "In credit" : "Outstanding";
    $("lg-balance").textContent =
      ledger.balance < 0 ? rupees(-ledger.balance) : rupees(ledger.balance);
    $("lg-balance").className =
      "stat-value " + (ledger.balance > 0 ? "text-warn" : ledger.balance < 0 ? "pos" : "");

    $("lg-billed").textContent = rupees(ledger.billed_total);
    $("lg-paid").textContent = rupees(ledger.paid_total);
    $("lg-credited").textContent = rupees(ledger.credited_total);

    $("lg-limit-row").hidden = !user || user.role !== "owner";
    $("lg-limit").value = buyer.credit_limit == null ? "" : buyer.credit_limit;
    setMsg("lg-limit-msg", "", false);

    var kinds = {
      invoice: ["gray", "Invoice"],
      payment: ["green", "Payment"],
      credit_note: ["blue", "Credit note"],
    };

    $("ledger-body").innerHTML = ledger.entries
      .map(function (entry) {
        var kind = kinds[entry.kind] || ["gray", entry.kind];
        return (
          "<tr>" +
          '<td class="sno-cell cell-id"></td>' +
          '<td class="whitespace-nowrap tnum text-ink-2">' + escapeHtml(shortDate(entry.date)) + "</td>" +
          // Both on one line: an invoice number split across two lines reads as two
          // different documents.
          '<td class="whitespace-nowrap">' + kitTag(kind[0], kind[1]) +
          '<span class="ml-2 font-medium">' +
          // A payment's reference is how it was paid: "UPI", not "upi".
          escapeHtml(entry.kind === "payment" ? titleCase(entry.reference) : entry.reference) +
          "</span></td>" +
          '<td class="text-ink-2">' + escapeHtml(entry.description) + "</td>" +
          '<td class="num ' + (entry.change < 0 ? "pos" : "") + '">' +
          (entry.change < 0 ? "−" + rupees(-entry.change) : rupees(entry.change)) + "</td>" +
          '<td class="num font-medium">' +
          (entry.balance < 0 ? "−" + rupees(-entry.balance) : rupees(entry.balance)) +
          "</td></tr>"
        );
      })
      .join("");
    $("ledger-empty").hidden = ledger.entries.length > 0;
  }

  $("lg-back").addEventListener("click", closeLedger);

  $("lg-edit").addEventListener("click", function () {
    if (openLedger) showCustomerForm(openLedger.customer, true);
  });

  /* ----------------------------------------------------------- customer form */

  /** The customer the form is editing, or null for a new one. */
  var formCustomer = null;
  /** Whether Cancel goes back to the customer's page rather than the list. */
  var formFromLedger = false;

  function fillStateOptions(select) {
    if (select.options.length) return;
    select.innerHTML = '<option value="">Choose a state</option>' +
      Object.keys(GST_STATES)
        .sort(function (a, b) { return GST_STATES[a][0] < GST_STATES[b][0] ? -1 : 1; })
        .map(function (code) {
          return '<option value="' + code + '">' + escapeHtml(GST_STATES[code][0]) + "</option>";
        }).join("");
  }

  /** The web's form, new or edit. `fromLedger`: Cancel returns to the customer's page. */
  function showCustomerForm(existing, fromLedger) {
    formCustomer = existing || null;
    formFromLedger = !!fromLedger;
    $("customers-list-card").hidden = true;
    $("ledger-card").hidden = true;
    $("customer-form-card").hidden = false;
    fillStateOptions($("cf-pos"));
    setView("customer-form", {
      title: existing ? existing.name : "New customer",
      subtitle: existing ? "Customer · " + existing.mobile : "Added to this till's customers",
      icon: "hero-users",
    });
    $("cf-name").value = existing ? existing.name : "";
    $("cf-mobile").value = existing ? existing.mobile : "";
    $("cf-address").value = existing && existing.address ? existing.address : "";
    $("cf-gstin").value = existing && existing.gstin ? existing.gstin : "";
    $("cf-pos").value = existing ? canonicalState(existing.place_of_supply) : "";
    $("cf-save").textContent = existing ? "Save changes" : "Add customer";
    setMsg("cf-msg", "", false);
    renderCustomerTax();
    $("cf-name").focus();
  }

  function closeCustomerForm() {
    $("customer-form-card").hidden = true;
    if (formFromLedger && openLedger) {
      $("ledger-card").hidden = false;
      showLedger(openLedger.customer.id);
    } else {
      closeLedger();
    }
  }

  /** The web's "How they are taxed", from the place of supply against the home state. */
  function renderCustomerTax() {
    var pos = $("cf-pos").value;
    var home = (company && company.home_state) || "TN";
    $("cf-tax").textContent = !pos
      ? "Choose a place of supply, or type a GSTIN, to see which GST applies."
      : sameState(pos, home)
        ? "Intra-state: " + GST_STATES[pos][0] + " is this shop's state, so CGST + SGST applies."
        : "Inter-state: billed from " + (GST_STATES[home] ? GST_STATES[home][0] : home) +
          " to " + GST_STATES[pos][0] + ", so IGST applies.";
  }

  // A GSTIN names its state in its first two digits, so typing one picks it, as on the web.
  $("cf-gstin").addEventListener("input", function () {
    var digits = $("cf-gstin").value.trim().slice(0, 2);
    var match = Object.keys(GST_STATES).filter(function (code) {
      return GST_STATES[code][1] === digits;
    })[0];
    if (match) {
      $("cf-pos").value = match;
      renderCustomerTax();
    }
  });
  $("cf-pos").addEventListener("change", renderCustomerTax);

  function saveCustomerForm(event) {
    if (event) event.preventDefault();
    var payload = {
      name: $("cf-name").value.trim(),
      mobile: $("cf-mobile").value.replace(/\s+/g, ""),
      address: $("cf-address").value.trim() || null,
      gstin: $("cf-gstin").value.trim().toUpperCase() || null,
      place_of_supply: $("cf-pos").value,
      price_list_id: formCustomer ? formCustomer.price_list_id : null,
      credit_limit: formCustomer ? formCustomer.credit_limit : null,
    };
    if (!payload.name) return setMsg("cf-msg", "Enter a name.", true);
    if (!payload.mobile) return setMsg("cf-msg", "Enter a mobile number.", true);
    if (!payload.place_of_supply) return setMsg("cf-msg", "Choose a place of supply.", true);
    var command = formCustomer ? "update_customer" : "create_customer";
    if (!invoke) return bridgeMissing(command);
    var button = $("cf-save");
    busy(button, "Saving…");
    var args = formCustomer ? { id: formCustomer.id, payload: payload } : { payload: payload };
    invoke(command, args)
      .then(function (saved) {
        idle(button);
        status((formCustomer ? "Saved " : "Added ") + saved.name + ".");
        $("customer-form-card").hidden = true;
        // To the customer's page, as the web goes to the record after a save.
        formFromLedger = false;
        showLedger(saved.id);
      })
      .catch(function (err) {
        idle(button);
        setMsg("cf-msg", errText(err), true);
      });
  }

  $("customer-form").addEventListener("submit", saveCustomerForm);
  $("cf-cancel").addEventListener("click", closeCustomerForm);
  $("cf-back").addEventListener("click", closeCustomerForm);
  $("cu-new").addEventListener("click", function () {
    showCustomerForm(null);
  });

  $("lg-limit-save").addEventListener("click", function () {
    if (!invoke || !openLedger) return;
    var raw = $("lg-limit").value.trim();
    var limit = raw === "" ? null : parseFloat(raw);
    if (limit !== null && (!isFinite(limit) || limit < 0)) {
      return setMsg("lg-limit-msg", "Enter a limit of zero or more, or leave it blank.", true);
    }

    setMsg("lg-limit-msg", "Saving…", false);
    invoke("set_credit_limit", {
      customerId: openLedger.customer.id,
      creditLimit: limit,
    })
      .then(function () {
        setMsg(
          "lg-limit-msg",
          limit === null ? "Limit removed." : "Limit set to " + rupees(limit) + ".",
          false
        );
        return showLedger(openLedger.customer.id);
      })
      .catch(function (err) {
        setMsg("lg-limit-msg", errText(err), true);
      });
  });

  /* --------------------------------------------------------- record payment */

  function openPaymentForm() {
    if (!openLedger) return;

    $("pm-amount").value = "";
    $("pm-method").value = "cash";
    $("pm-date").value = todayIso();
    $("pm-notes").value = "";
    setMsg("pm-msg", "", false);

    // Open bills, oldest first, plus the "no particular bill" option a customer
    // clearing a running balance needs.
    $("pm-invoice").innerHTML =
      '<option value="">The account (no particular bill)</option>' +
      openLedger.open_invoices
        .map(function (invoice) {
          return (
            '<option value="' + invoice.id + '">' +
            escapeHtml(invoice.invoice_no) + " · " + rupees(invoice.amount_due) + " due" +
            "</option>"
          );
        })
        .join("");
    // The oldest open bill is what a shop settles first, so it is preselected.
    if (openLedger.open_invoices.length) {
      $("pm-invoice").value = String(openLedger.open_invoices[0].id);
    }

    $("payment-form").hidden = false;
    $("pm-amount").focus();
  }

  function closePaymentForm() {
    $("payment-form").hidden = true;
  }

  function todayIso() {
    var now = new Date();
    return (
      now.getFullYear() + "-" +
      String(now.getMonth() + 1).padStart(2, "0") + "-" +
      String(now.getDate()).padStart(2, "0")
    );
  }

  function submitPayment(event) {
    if (event) event.preventDefault();
    if (!invoke || !openLedger) return bridgeMissing("record_payment");

    var amount = parseFloat($("pm-amount").value);
    if (!isFinite(amount) || amount <= 0) {
      return setMsg("pm-msg", "Enter an amount above zero.", true);
    }

    var invoiceId = $("pm-invoice").value ? Number($("pm-invoice").value) : null;
    var button = $("pm-save");
    busy(button, "Recording…");
    setMsg("pm-msg", "Recording…", false);

    invoke("record_payment", {
      payment: {
        customer_id: openLedger.customer.id,
        invoice_id: invoiceId,
        amount: amount,
        payment_method: $("pm-method").value,
        date: $("pm-date").value || null,
        notes: $("pm-notes").value.trim() || null,
      },
    })
      .then(function (recorded) {
        idle(button);
        closePaymentForm();

        // A payment bigger than the bill it was aimed at becomes two rows. Saying so is
        // the difference between a customer trusting the receipt and wondering where the
        // rest of their money went.
        if (recorded.applied && recorded.on_account) {
          UI.toast(
            rupees(recorded.applied.amount) + " settled the invoice; " +
              rupees(recorded.on_account.amount) + " went to the account.",
            "success"
          );
        } else {
          UI.toast("Recorded " + rupees(amount) + ".", "success");
        }
        status(
          openLedger.customer.name + " now " + describeBalance(recorded.balance) + "."
        );
        return showLedger(openLedger.customer.id);
      })
      .catch(function (err) {
        idle(button);
        setMsg("pm-msg", errText(err), true);
      });
  }

  $("lg-pay").addEventListener("click", openPaymentForm);
  $("pm-cancel").addEventListener("click", closePaymentForm);
  $("payment-form").addEventListener("submit", submitPayment);

  /* ------------------------------------------------ price list management */

  /** The Settings table. Owner-only; the commands behind it refuse anyone else. */
  function renderPriceListRows() {
    var body = $("pl-rows");
    if (!body) return;

    body.innerHTML = priceLists
      .map(function (list, index) {
        return (
          "<tr>" +
          '<td class="font-medium">' + escapeHtml(list.name) + "</td>" +
          "<td>" +
          (list.is_default
            ? kitTag("green", "Default")
            : '<button type="button" data-default="' + index + '" class="btn btn-ghost btn-xs">Make default</button>') +
          "</td>" +
          '<td class="cell-actions"><div class="row-actions">' +
          '<button type="button" data-rename="' + index + '" class="btn btn-ghost btn-xs">Rename</button>' +
          // The default is not offered: there is no way to clear the flag without naming a
          // replacement, which keeps "exactly one default" from decaying into "none".
          (list.is_default || !isOwner()
            ? ""
            : '<button type="button" data-delete="' + index + '" class="btn btn-ghost btn-xs text-neg">Delete</button>') +
          "</div></td>" +
          "</tr>"
        );
      })
      .join("");
  }

  function addPriceList() {
    if (!invoke) return bridgeMissing("create_price_list");
    var name = $("pl-name").value.trim();
    if (!name) return setMsg("pl-msg", "Name the list first.", true);

    setMsg("pl-msg", "Creating…", false);
    invoke("create_price_list", { name: name })
      .then(function (created) {
        $("pl-name").value = "";
        setMsg("pl-msg", "Created " + created.name + ".", false);
        return reloadPriceLists();
      })
      .catch(function (err) {
        setMsg("pl-msg", errText(err), true);
      });
  }

  /**
   * Reloads the lists and re-resolves the bill against them.
   *
   * Moving the default changes what a walk-in pays, so a half-built bill on the Billing
   * pane has to follow rather than sit on rates that no longer exist anywhere.
   */
  function reloadPriceLists() {
    return loadPriceLists().then(function () {
      return syncPriceListToCustomer();
    });
  }

  $("pl-add").addEventListener("click", addPriceList);
  $("pl-name").addEventListener("keydown", function (event) {
    if (event.key === "Enter") addPriceList();
  });

  $("pl-rows").addEventListener("click", function (event) {
    var makeDefault = event.target.closest("[data-default]");
    var rename = event.target.closest("[data-rename]");
    var remove = event.target.closest("[data-delete]");
    if (!invoke) return;

    if (remove) {
      var doomed = priceLists[Number(remove.dataset.delete)];
      if (!doomed) return;
      return deleteRecord(
        "price_lists",
        doomed.id,
        "the " + doomed.name + " price list",
        "pl-msg",
        reloadPriceLists
      );
    }

    if (makeDefault) {
      var chosen = priceLists[Number(makeDefault.dataset.default)];
      if (!chosen) return;
      setMsg("pl-msg", "Updating…", false);
      invoke("set_default_price_list", { id: chosen.id })
        .then(function (list) {
          setMsg("pl-msg", list.name + " is now the default.", false);
          return reloadPriceLists();
        })
        .catch(function (err) {
          setMsg("pl-msg", errText(err), true);
        });
      return;
    }

    if (rename) {
      var target = priceLists[Number(rename.dataset.rename)];
      if (!target) return;
      askConfirm({ title: "Rename price list", message: "A new name for " + target.name + ".",
                   ok: "Rename", value: target.name })
        .then(function (next) {
          if (next == null || !next.trim() || next.trim() === target.name) return null;
          return invoke("rename_price_list", { id: target.id, name: next.trim() });
        })
        .then(function (list) {
          if (!list) return;
          setMsg("pl-msg", "Renamed to " + list.name + ".", false);
          return reloadPriceLists();
        })
        .catch(function (err) {
          setMsg("pl-msg", errText(err), true);
        });
    }
  });

  /** The dropdown on the customer chip. Owner-only, and the command enforces that. */
  $("pricing-select").addEventListener("change", function (event) {
    if (!invoke || !customer) return;
    var value = event.target.value;
    var priceListId = value ? Number(value) : null;

    invoke("set_customer_price_list", {
      customerId: customer.id,
      priceListId: priceListId,
    })
      .then(function (updated) {
        customer = updated;
        renderCustomer();
        return syncPriceListToCustomer();
      })
      .then(function () {
        status(customer.name + " is billed from " + (activeList ? activeList.name : "—") + ".");
      })
      .catch(function (err) {
        // Put the control back to what the database still says.
        renderPricing();
        status(errText(err));
      });
  });

  /* -------------------------------------------------------------- demo data */

  /**
   * Clears the sample catalogue.
   *
   * The wipe itself is core's, and it is deliberately narrow: a seeded item or customer
   * goes only if nothing has ever been billed against it. An invoice is a document that
   * has left the building, so anything it points at has to stay readable for as long as
   * the invoice does — which is why this reports what it kept as well as what it removed.
   */
  function clearDemoData() {
    if (!invoke) return bridgeMissing("clear_demo_data");

    // A bill in progress holds item ids that this is about to delete, and the save would
    // fail on a foreign key with nothing useful to say. Finish or clear the bill first.
    if (rows.length && !locked) {
      return setMsg(
        "demo-msg",
        "Finish or clear the transaction on the Billing screen first.",
        true
      );
    }

    askConfirm({
      title: "Clear demo data?",
      message: "Removes the seeded sample customers and stock items. Anything already " +
        "billed is kept, along with every invoice and credit note. This cannot be undone.",
      ok: "Clear demo data",
      tone: "danger",
    }).then(function (yes) {
      if (yes) runClearDemo();
    });
  }

  function runClearDemo() {
    var button = $("demo-clear");
    busy(button, "Clearing…");
    setMsg("demo-msg", "Clearing…", false);

    invoke("clear_demo_data")
      .then(function (result) {
        idle(button);
        var kept = result.items_kept + result.customers_kept;
        setMsg(
          "demo-msg",
          "Removed " + result.items_removed + " item(s) and " +
            result.customers_removed + " customer(s)." +
            (kept ? " Kept " + kept + " that have been billed." : ""),
          false
        );
        status("Demo data cleared.");
      })
      .catch(function (err) {
        idle(button);
        setMsg("demo-msg", errText(err), true);
      });
  }

  $("demo-clear").addEventListener("click", clearDemoData);

  /**
   * Loads the shop's discount ceiling. Read by everyone — a cashier needs to know where
   * the line is before they hit it — but only an owner can move it, and only core can
   * enforce it.
   */
  function loadDiscountLimit() {
    if (!invoke) return Promise.resolve();
    return invoke("discount_approval_threshold")
      .then(function (percent) {
        discountLimitPct = percent;
        $("dl-value").value = percent;
      })
      .catch(function (err) {
        status("discount_approval_threshold failed: " + errText(err));
      });
  }

  /**
   * Loads the scanner threshold. Read by everyone, because the billing screen cannot tell
   * a scan from typing without it; changed only by an owner.
   */
  function loadScanThreshold() {
    if (!invoke) return Promise.resolve();
    return invoke("scan_threshold_ms")
      .then(function (ms) {
        scanGapMs = ms;
        $("sc-value").value = ms;
      })
      .catch(function (err) {
        status("scan_threshold_ms failed: " + errText(err));
      });
  }

  $("sc-save").addEventListener("click", function () {
    if (!invoke) return bridgeMissing("set_scan_threshold_ms");
    var ms = parseInt($("sc-value").value, 10);
    if (!isFinite(ms)) return setMsg("sc-msg", "Enter a number of milliseconds.", true);

    setMsg("sc-msg", "Saving…", false);
    invoke("set_scan_threshold_ms", { ms: ms })
      .then(function (saved) {
        scanGapMs = saved;
        $("sc-value").value = saved;
        setMsg("sc-msg", "Bursts under " + saved + " ms apart now count as a scan.", false);
      })
      .catch(function (err) {
        setMsg("sc-msg", errText(err), true);
      });
  });

  // The test box. It reports what the detector made of the keystrokes and nothing else —
  // no lookup, no catalogue, no bill. A shop can hold a packet under a new scanner here
  // and find out whether the threshold suits it before trusting it at the counter.
  watchForScans($("sc-test"), function (code) {
    $("sc-test-result").textContent =
      "Detected a scan: " + code + " (" + code.length + " characters).";
    $("sc-test-result").className = "pos";
    $("sc-test").value = "";
  });

  $("sc-test").addEventListener("keydown", function (event) {
    // Reached only when the burst was *not* called a scan, because a scan swallows its
    // own Enter above. Saying so is the useful half of the test: a threshold set too low
    // shows up here as typing rather than as silence.
    // `watchForScans` listens first and swallows the Enter of a burst it recognised, so
    // a prevented event has already been reported as a scan above.
    if (event.key !== "Enter" || event.defaultPrevented) return;
    event.preventDefault();
    var text = $("sc-test").value.trim();
    if (!text) return;
    $("sc-test-result").textContent =
      "Read as typing, not a scan: " + text + ". Raise the gap if a scanner sent this.";
    $("sc-test-result").className = "text-warn";
    $("sc-test").value = "";
  });

  $("dl-save").addEventListener("click", function () {
    if (!invoke) return bridgeMissing("set_discount_approval_threshold");
    var percent = parseFloat($("dl-value").value);
    if (!isFinite(percent) || percent < 0 || percent > 100) {
      return setMsg("dl-msg", "Enter a percentage between 0 and 100.", true);
    }

    setMsg("dl-msg", "Saving…", false);
    invoke("set_discount_approval_threshold", { percent: percent })
      .then(function (saved) {
        discountLimitPct = saved;
        $("dl-value").value = saved;
        setMsg("dl-msg", "Cashiers may now discount up to " + money(saved) + "%.", false);
        requote();
      })
      .catch(function (err) {
        setMsg("dl-msg", errText(err), true);
      });
  });

  /** Label-left / value-right rows, separated by dividers — no boxes. */
  function rowList(el, rows) {
    if (!el) return;
    // The kit's `.fields` grid: the web's `<.detail_list>`.
    el.innerHTML = rows
      .map(function (row) {
        return "<dt>" + escapeHtml(row[0]) + '</dt><dd class="min-w-0 break-words">' +
          escapeHtml(row[1] == null || row[1] === "" ? "—" : row[1]) + "</dd>";
      })
      .join("");
  }


  /* ------------------------------------------------------------------ inventory */

  /** The catalogue, as last loaded. Kept so the edit button can prefill from it. */
  var catalogue = [];

  /**
   * How an item's stock reads in the catalogue list.
   *
   * Three different states, and collapsing any two of them would mislead: an item nobody
   * counts shows nothing at all, a counted item shows its number, and one at or below its
   * reorder point says so in amber. "—" is not zero and zero is not "low".
   */
  function stockCell(item) {
    if (!item.is_stock_tracked) {
      return '<td class="num text-ink-4" title="Not stock-tracked">—</td>';
    }
    var qty = item.stock_quantity == null ? 0 : item.stock_quantity;
    var low = item.low_stock_threshold != null && qty <= item.low_stock_threshold;
    // Below zero means the shop billed more than it ever logged receiving: a real state
    // worth seeing, not an error to hide.
    return (
      '<td class="num' + (qty < 0 ? " neg" : "") + '">' +
      (low ? kitTag("orange", "Low", "At or below the alert level of " +
        item.low_stock_threshold) + " " : "") +
      escapeHtml(String(qty)) + "</td>"
    );
  }

  /** Rate with GST on top, as the web's "Incl. GST" column and price preview show it. */
  function withGst(rate, taxRate) {
    return Math.round(Number(rate) * (1 + Number(taxRate) / 100) * 100) / 100;
  }

  /** Whether the catalogue is showing only what needs reordering. */
  var lowStockOnly = false;

  function loadCatalogue() {
    if (!invoke || !user) return;

    var text = $("it-filter").value.trim();
    invoke("list_items", { filter: { text: text || null, low_stock_only: lowStockOnly } })
      .then(function (items) {
        catalogue = items;
        setPageCount(items.length, "inventory");
        $("catalogue-body").innerHTML = items
          .map(function (item, index) {
            var code = escapeHtml(item.item_code);
            var actions = [{ icon: "hero-pencil-square", label: "Edit item " + item.item_code,
                             data: 'data-edit="' + index + '"' }];
            if (item.is_stock_tracked && isOwner()) {
              actions.push({ icon: "hero-adjustments-horizontal",
                             label: "Adjust the stock of " + item.item_code,
                             data: 'data-adjust="' + index + '"' });
            }
            // Delete, as the web's row: owner-only here, and refused by core for an item
            // that has been sold, with the reason shown above the list.
            if (isOwner()) {
              actions.push({ icon: "hero-trash", danger: true, label: "Delete item " + item.item_code,
                             data: 'data-delete-item="' + index + '"' });
            }
            return (
              '<tr data-row="' + index + '">' +
              '<td class="sno-cell cell-id"></td>' +
              '<td class="whitespace-nowrap font-medium"><button type="button" ' +
              'class="hover:underline" data-edit="' + index + '">' + code + "</button></td>" +
              "<td>" + escapeHtml(item.description) + "</td>" +
              '<td class="tnum">' + (item.hsn_sac
                ? escapeHtml(item.hsn_sac)
                : '<span class="text-xs text-neg" title="Rule 46 requires an HSN/SAC code on a tax invoice">Missing</span>') +
              "</td>" +
              "<td>" + (item.uom ? escapeHtml(item.uom) : '<span class="text-ink-4">—</span>') + "</td>" +
              '<td class="num">' + rupees(item.rate) + "</td>" +
              '<td class="num">' + escapeHtml(String(Number(item.tax_rate))) + "%</td>" +
              '<td class="num text-ink-2">' + rupees(withGst(item.rate, item.tax_rate)) + "</td>" +
              stockCell(item) +
              '<td class="cell-actions">' + rowActions(actions) + "</td>" +
              "</tr>"
            );
          })
          .join("");

        $("catalogue-empty").hidden = items.length > 0;
        return invoke("count_items");
      })
      .then(function (total) {
        var shown = catalogue.length;
        $("catalogue-count").textContent = lowStockOnly
          ? shown + " of " + plural(total, "item") + " at or below their alert level"
          : shown === total
            ? plural(total, "item")
            : shown + " of " + plural(total, "item") + " match";
        // The list just changed, and an adjustment or a purchase may have taken an item
        // off the low list — so the badge is refreshed from the same load.
        refreshLowStockBadge();
      })
      .catch(function (err) {
        $("catalogue-body").innerHTML = "";
        $("catalogue-empty").hidden = false;
        status("list_items failed: " + errText(err));
      });
  }

  /** The web's units, in its order. */
  var UNITS = ["Nos", "Pcs", "Box", "Set", "Pack", "Kg", "g", "Ltr", "Mtr", "Sqft", "Hrs", "Day", "Mon", "Yr"];

  /**
   * Fills the Unit select with the web's units, keeping an item's own unit when it is not
   * one of them — a till's older items may say BAG or NOS, and editing one must not
   * quietly change what its invoices print.
   */
  function fillUnits(current) {
    var units = UNITS.slice();
    if (current && units.indexOf(current) === -1) units.push(current);
    $("it-uom").innerHTML = units
      .map(function (u) { return '<option value="' + escapeHtml(u) + '">' + escapeHtml(u) + "</option>"; })
      .join("");
    $("it-uom").value = current || "Nos";
  }

  function showItemForm(on, existing) {
    $("item-view").hidden = !on;
    $("catalogue-list").hidden = on || !$("purchase-view").hidden;
    if (!on) {
      if (currentPane === "inventory" && currentView === "item") setView(null);
      return;
    }
    $("purchase-view").hidden = true;
    $("catalogue-list").hidden = true;
    setView("item", {
      title: existing ? existing.item_code : "New item",
      subtitle: existing ? existing.description : "Added to this till's catalogue",
      icon: "hero-cube",
    });
    $("it-code").value = existing ? existing.item_code : "";
    $("it-desc").value = existing ? existing.description : "";
    $("it-tax").value = existing ? String(existing.tax_rate) : "18";
    fillUnits(existing ? existing.uom : "Nos");
    // Blank is a real answer here, not a missing one: services and loose goods have no
    // barcode, and saving blank leaves the column null rather than storing an empty
    // string that a second blank item would then collide with.
    $("it-barcode").value = existing && existing.barcode ? existing.barcode : "";
    $("it-hsn").value = existing && existing.hsn_sac ? existing.hsn_sac : "";
    $("it-barcode-hint").textContent = "Click here and scan to fill it in";
    $("it-barcode-hint").className = "field-hint";

    // Stock. A new item starts untracked: an owner opts each one in.
    var tracked = !!(existing && existing.is_stock_tracked);
    $("it-tracked").checked = tracked;
    $("it-low").value =
      existing && existing.low_stock_threshold != null ? existing.low_stock_threshold : "";
    $("it-stock-now").textContent =
      existing && existing.stock_quantity != null ? String(existing.stock_quantity) : "0";
    // Adjusting needs something to adjust — an item that has not been saved yet has no
    // shelf, and only an owner may correct a count.
    $("it-adjust").hidden = !(existing && tracked && isOwner());
    adjustTarget = existing || null;
    // Nothing to delete until there is a saved row, and then only for an owner. Whether
    // this particular item CAN go — it cannot once it has been sold — is core's answer,
    // given by name when the button is pressed.
    formItem = existing || null;
    // The web's labels: adding is "Add item", editing is "Save changes".
    $("it-save").textContent = existing ? "Save changes" : "Add item";
    showStockFields(tracked);
    // The code is the key core matches on, so changing it while editing would quietly
    // create a second item rather than rename this one.
    $("it-code").readOnly = !!existing;
    $("it-code").classList.toggle("bg-subtle", !!existing);
    setMsg("it-msg", "", false);

    // Drawn empty first so the form is never showing the previous item's prices while
    // this one's are still in flight.
    renderItemPrices(existing ? existing.rate : null, []);
    sectionSummary(
      "item-pricing",
      existing ? "Base rate " + rupees(existing.rate) : "Leave a list blank to bill it at the base rate"
    );
    if (existing && invoke) {
      invoke("item_prices", { itemId: existing.id })
        .then(function (rowsForItem) {
          renderItemPrices(existing.rate, rowsForItem);
        })
        .catch(function (err) {
          setMsg("it-msg", errText(err), true);
        });
    }

    updatePricePreview();
    (existing ? $("it-desc") : $("it-code")).focus();
  }

  /** The web's "A customer pays": the base rate with this item's GST on top. */
  function updatePricePreview() {
    var rateBox = $("it-rate");
    var rate = rateBox ? parseFloat(rateBox.value) : NaN;
    var tax = parseFloat($("it-tax").value) || 0;
    var body = $("price-preview-body");
    if (!isFinite(rate) || rate < 0) {
      body.className = "mt-2 text-ink-3";
      body.textContent = "Enter a rate to see the price with GST.";
      return;
    }
    var gst = Math.round(rate * tax) / 100;
    body.className = "mt-2";
    body.innerHTML =
      '<span class="block text-xl font-semibold tnum text-ink">' + rupees(withGst(rate, tax)) + "</span>" +
      '<span class="mt-1 block text-xs text-ink-3 tnum">' + rupees(rate) + " + " +
      escapeHtml(String(tax)) + "% GST (" + rupees(gst) + ")</span>";
  }

  /**
   * The item's prices: the base rate, then one row per list.
   *
   * The base rate is required and is the fallback; a list row left blank has no entry at
   * all, which is what makes it fall back rather than bill zero. That distinction is why
   * the boxes are empty rather than pre-filled with the base rate — a number in the box
   * would read as "set", and saving would pin the list to today's base rate forever.
   */
  function renderItemPrices(baseRate, priceRows) {
    var box = "input input-sm ml-auto w-full max-w-36 text-right tnum";

    var base =
      "<tr>" +
      '<td><span class="font-medium">Base rate</span>' +
      '<span class="block text-xs text-ink-3">Billed by any list with no rate of its own</span></td>' +
      '<td class="num"><input id="it-rate" type="number" min="0" step="0.01" ' +
      'required aria-label="Base rate" value="' +
      (baseRate == null ? "" : baseRate) + '" class="' + box + '" /></td>' +
      "</tr>";

    var lists = priceLists
      .map(function (list) {
        var match = (priceRows || []).filter(function (r) {
          return r.price_list.id === list.id;
        })[0];
        var value = match && match.rate != null ? match.rate : "";
        return (
          "<tr>" +
          "<td>" + escapeHtml(list.name) +
          (list.is_default ? ' <span class="tag tag-gray ml-1">Default</span>' : "") +
          "</td>" +
          '<td class="num"><input type="number" min="0" step="0.01" ' +
          'data-price-list="' + list.id + '" placeholder="Base" aria-label="' +
          escapeHtml(list.name) + ' rate" value="' + value + '" class="' + box + '" /></td>' +
          "</tr>"
        );
      })
      .join("");

    $("it-prices").innerHTML = base + lists;
  }

  /** The list rows of the price table, as core wants them. Blank rows are simply absent. */
  function itemPricePayload(itemId) {
    var out = [];
    Array.prototype.forEach.call(
      $("it-prices").querySelectorAll("input[data-price-list]"),
      function (input) {
        var text = input.value.trim();
        if (!text) return;
        var rate = parseFloat(text);
        if (!isFinite(rate) || rate < 0) return;
        out.push({
          item_id: itemId,
          price_list_id: Number(input.dataset.priceList),
          rate: rate,
        });
      }
    );
    return out;
  }

  /** Shows the quantity and reorder boxes only when the item is actually counted. */
  function showStockFields(on) {
    $("it-stock-fields").hidden = !on;
    // The fold's own line. "Not tracked" is the honest answer for a licence or a delivery
    // charge, and it is the one somebody scanning a folded form needs to read.
    var now = $("it-stock-now").textContent;
    sectionSummary("item-stock", on ? "Tracked · " + now + " in stock" : "Not tracked");
  }

  /** Whether the signed-in user may correct a count or record a purchase. */
  function isOwner() {
    return !!user && user.role === "owner";
  }

  /**
   * Deletes one catalogue record, everywhere.
   *
   * One helper for every screen that offers this, because the dangerous part is not the
   * call — it is the sentence shown before it, and three screens writing their own would
   * end up promising three different things.
   *
   * What core will and will not allow is NOT re-checked here. A customer who has been
   * billed, an item that has been sold, a price list somebody is billed from: core
   * refuses those and the error names the reason, so the screen shows what it was told
   * rather than keeping a second copy of the rule that could drift from the first.
   *
   * `msgId` gets the outcome. `onDone` runs only on success.
   */
  function deleteRecord(table, id, describe, msgId, onDone) {
    if (!invoke) return bridgeMissing("delete_record");
    if (!isOwner()) {
      return setMsg(msgId, "Only an owner can delete records.", true);
    }
    askConfirm({
      title: "Delete " + describe + "?",
      message: "It is removed from every till and from the back office, not just this " +
        "screen. Anything already billed cannot be deleted. This cannot be undone.",
      ok: "Delete",
      tone: "danger",
    }).then(function (yes) {
      if (yes) runDelete(table, id, describe, msgId, onDone);
    });
  }

  function runDelete(table, id, describe, msgId, onDone) {
    setMsg(msgId, "Deleting…", false);
    invoke("delete_record", { table: table, id: id, reason: null })
      .then(function () {
        setMsg(msgId, describe + " deleted.", false);
        if (onDone) onDone();
      })
      .catch(function (err) {
        setMsg(msgId, errText(err), true);
      });
  }

  /** The saved item the form is editing, or null when it is adding a new one. */
  var formItem = null;

  /** The item the adjustment overlay is about, set when the form opens. */
  var adjustTarget = null;

  function saveItem(event) {
    if (event) event.preventDefault();
    if (!invoke) return bridgeMissing("save_item");

    var code = $("it-code").value.trim();
    var description = $("it-desc").value.trim();
    var rate = parseFloat($("it-rate").value);

    if (!code) return setMsg("it-msg", "Enter an item code.", true);
    if (!description) return setMsg("it-msg", "Enter a description.", true);
    if (!isFinite(rate) || rate < 0) {
      return setMsg("it-msg", "Enter a base rate of 0 or more.", true);
    }

    var badList = null;
    Array.prototype.forEach.call(
      $("it-prices").querySelectorAll("input[data-price-list]"),
      function (input) {
        var text = input.value.trim();
        if (!text) return;
        var listRate = parseFloat(text);
        if (!isFinite(listRate) || listRate < 0) {
          badList = input.getAttribute("aria-label") || "A price list";
        }
      }
    );
    if (badList) return setMsg("it-msg", badList + " must be 0 or more, or blank.", true);

    var lowText = $("it-low").value.trim();
    var lowThreshold = null;
    if ($("it-tracked").checked && lowText) {
      lowThreshold = parseFloat(lowText);
      if (!isFinite(lowThreshold) || lowThreshold < 0) {
        return setMsg("it-msg", "Low stock alert must be 0 or more, or blank.", true);
      }
    }

    var button = $("it-save");
    busy(button, "Saving…");
    setMsg("it-msg", "Saving…", false);

    invoke("save_item", {
      item: {
        item_code: code,
        description: description,
        rate: rate,
        tax_rate: parseFloat($("it-tax").value),
        uom: $("it-uom").value.trim(),
        // Sent as typed; core trims it and turns blank into null, and refuses the save
        // naming the other item if this barcode is already on one.
        barcode: $("it-barcode").value.trim() || null,
        // Spaces are dropped and the length checked in the command, as the web's form.
        hsn_sac: $("it-hsn").value.trim() || null,
        is_stock_tracked: $("it-tracked").checked,
        // Blank means no reorder point, which is not a reorder point of zero: zero says
        // "tell me when it is gone", blank says "do not tell me".
        low_stock_threshold: lowThreshold,
        // `stock_quantity` is deliberately absent. It moves only through a sale, a
        // purchase or an adjustment, each of which writes a movement explaining it.
      },
    })
      .then(function (saved) {
        // The prices go in a second call because a new item has no id until the first
        // one returns. Core replaces the whole table for this item, so a list the form
        // left blank has its entry removed rather than quietly kept.
        return invoke("set_item_prices", {
          itemId: saved.id,
          prices: itemPricePayload(saved.id),
        }).then(function () {
          return saved;
        });
      })
      .then(function (saved) {
        idle(button);
        showItemForm(false);
        loadCatalogue();
        status("Saved " + saved.item_code + " and its prices.");
      })
      .catch(function (err) {
        idle(button);
        setMsg("it-msg", errText(err), true);
      });
  }

  /**
   * The count beside Inventory in the sidebar.
   *
   * Its point is being visible from the billing screen: an owner should not have to open
   * Inventory to find out that something needs reordering. Hidden entirely at zero — a
   * badge reading "0" is a permanent piece of furniture that stops being read.
   */
  function refreshLowStockBadge() {
    if (!invoke || !user) return;
    invoke("count_low_stock")
      .then(function (count) {
        var badge = $("low-stock-badge");
        badge.hidden = !count;
        badge.textContent = count || "";
        badge.title =
          count === 1 ? "1 item needs reordering" : count + " items need reordering";
      })
      .catch(function () {
        // A badge is not worth a message on screen; the Inventory pane says the same
        // thing in full when it is opened.
        $("low-stock-badge").hidden = true;
      });
  }

  $("it-tracked").addEventListener("change", function () {
    showStockFields($("it-tracked").checked);
  });

  $("it-low-only").addEventListener("change", function () {
    lowStockOnly = $("it-low-only").checked;
    loadCatalogue();
  });

  /* ------------------------------------------------------------ stock adjustment */

  function showAdjust(on) {
    $("adjust-overlay").hidden = !on;
    if (!on) return;

    var item = adjustTarget;
    var current = item && item.stock_quantity != null ? item.stock_quantity : 0;
    $("adjust-what").textContent =
      item.item_code + " — " + item.description + ", counted at " + current + " now.";
    $("adj-qty").value = current;
    $("adj-reason").value = "";
    setMsg("adj-msg", "", false);
    showAdjustDelta();
    $("adj-qty").focus();
    $("adj-qty").select();
  }

  /**
   * Says what the correction will do, in the direction the operator thinks in.
   *
   * They type what they counted; this is where they see it means "3 fewer". Showing the
   * arithmetic beats asking them to do it.
   */
  function showAdjustDelta() {
    var item = adjustTarget;
    if (!item) return;
    var current = item.stock_quantity != null ? item.stock_quantity : 0;
    var counted = parseFloat($("adj-qty").value);
    if (!isFinite(counted)) return ($("adj-delta").textContent = "");

    var delta = Math.round((counted - current) * 1000) / 1000;
    $("adj-delta").textContent =
      delta === 0
        ? "That is the count already recorded — nothing to correct."
        : (delta > 0 ? "Adds " + delta : "Removes " + Math.abs(delta)) +
          ", from " + current + " to " + counted + ".";
  }

  $("it-adjust").addEventListener("click", function () {
    showAdjust(true);
  });
  $("adj-cancel").addEventListener("click", function () {
    showAdjust(false);
  });
  $("adj-qty").addEventListener("input", showAdjustDelta);
  $("adjust-form").addEventListener("submit", function (event) {
    event.preventDefault();
    if (!invoke) return bridgeMissing("adjust_stock");
    if (!adjustTarget) return;

    var counted = parseFloat($("adj-qty").value);
    if (!isFinite(counted) || counted < 0) {
      return setMsg("adj-msg", "Enter the quantity you counted.", true);
    }
    var reason = $("adj-reason").value.trim();
    if (!reason) return setMsg("adj-msg", "Say why the count is being corrected.", true);

    var button = $("adj-ok");
    busy(button, "Saving…");
    setMsg("adj-msg", "Saving…", false);

    invoke("adjust_stock", {
      itemId: adjustTarget.id,
      countedQuantity: counted,
      reason: reason,
    })
      .then(function (movement) {
        idle(button);
        showAdjust(false);
        showItemForm(false);
        loadCatalogue();
        status(
          "Corrected " + adjustTarget.item_code + " to " + counted +
            " (" + (movement.quantity_change > 0 ? "+" : "") + movement.quantity_change + ")."
        );
      })
      .catch(function (err) {
        idle(button);
        setMsg("adj-msg", errText(err), true);
      });
  });

  $("item-add-toggle").addEventListener("click", function () {
    showItemForm(true, null);
  });
  $("it-cancel").addEventListener("click", function () {
    showItemForm(false);
  });
  $("it-back").addEventListener("click", function () {
    showItemForm(false);
  });
  $("it-prices").addEventListener("input", function (event) {
    if (event.target.id === "it-rate") updatePricePreview();
  });
  $("it-tax").addEventListener("change", updatePricePreview);
  $("item-form").addEventListener("submit", saveItem);



  // Scanning into the box fills it in rather than saving the item: the barcode is one
  // field of several, and the Enter a scanner sends would otherwise submit a half-filled
  // form. The value is already in the box by the time this runs; all it adds is the
  // confirmation, so the owner can see the scanner was understood.
  watchForScans($("it-barcode"), function (code) {
    $("it-barcode").value = code;
    $("it-barcode-hint").textContent = "Scanned " + code;
    $("it-barcode-hint").className = "field-hint pos";
    $("it-desc").focus();
  });
  $("it-filter").addEventListener("input", debounce(loadCatalogue, 300));
  $("item-filters").addEventListener("submit", function (event) {
    event.preventDefault();
    loadCatalogue();
  });
  $("catalogue-body").addEventListener("click", function (event) {
    var remover = event.target.closest("[data-delete-item]");
    if (remover) {
      var gone = catalogue[Number(remover.dataset.deleteItem)];
      return deleteRecord("items", gone.id, gone.item_code, "catalogue-msg", function () {
        status(gone.item_code + " deleted.");
        loadCatalogue();
      });
    }
    var button = event.target.closest("[data-edit]");
    if (button) return showItemForm(true, catalogue[Number(button.dataset.edit)]);
    var adjust = event.target.closest("[data-adjust]");
    if (adjust) {
      adjustTarget = catalogue[Number(adjust.dataset.adjust)];
      showAdjust(true);
    }
  });

  /* ------------------------------------------------------------------- purchases */

  /**
   * The lines on the purchase being entered.
   *
   * Held here rather than read back out of the DOM, so a half-typed cost in an input is
   * never the thing a total is computed from.
   */
  var purchaseLines = [];

  function showPurchaseForm(on) {
    $("purchase-view").hidden = !on;
    if (!on) {
      $("catalogue-list").hidden = !$("item-view").hidden;
      if (currentPane === "inventory" && currentView === "purchase") setView(null);
      return;
    }
    $("item-view").hidden = true;
    $("catalogue-list").hidden = true;
    setView("purchase", {
      title: "Record purchase",
      subtitle: "Stock received from a supplier",
      icon: "hero-truck",
    });

    purchaseLines = [];
    $("pu-supplier").value = "";
    $("pu-ref").value = "";
    $("pu-date").value = todayIso();
    $("pu-search").value = "";
    hidePurchasePicker();
    setMsg("pu-msg", "", false);
    renderPurchaseLines();
    $("pu-supplier").focus();
  }

  function hidePurchasePicker() {
    $("pu-picker").hidden = true;
    $("pu-picker").innerHTML = "";
  }

  /** The catalogue search that feeds the purchase form, same shape as the billing one. */
  function searchPurchaseItems() {
    $("pu-scan-miss").hidden = true;
    var query = $("pu-search").value.trim();
    if (!invoke || query.length < 1) return hidePurchasePicker();

    invoke("search_item", { query: query })
      .then(function (priced) {
        if (!priced.length) {
          $("pu-picker").innerHTML =
            '<p class="px-3 py-3 text-sm text-ink-2">Nothing matches. ' +
            "Add it in the catalogue first.</p>";
          $("pu-picker").hidden = false;
          return;
        }

        // `search_item` answers with priced items — the item wrapped alongside the rate
        // the billing screen would charge. A purchase wants the item; the selling rate is
        // beside the point here, and writing one into a cost box would be worse than
        // beside the point.
        $("pu-picker").innerHTML = priced
          .map(function (entry, index) {
            var item = entry.item;
            purchasePicked[index] = item;
            return (
              '<button type="button" data-pick="' + index + '" ' +
              'class="menu-item h-auto items-baseline py-2">' +
              '<span class="font-medium">' + escapeHtml(item.item_code) + "</span>" +
              '<span class="flex-1 truncate text-ink-2">' +
              escapeHtml(item.description) + "</span>" +
              '<span class="shrink-0 text-2xs text-ink-3">' +
              (item.is_stock_tracked ? "in stock " + (item.stock_quantity || 0) : "not tracked") +
              "</span></button>"
            );
          })
          .join("");
        $("pu-picker").hidden = false;
      })
      .catch(function (err) {
        setMsg("pu-msg", errText(err), true);
      });
  }

  /** What the picker is currently offering, by index. */
  var purchasePicked = {};

  /**
   * The same scan-to-add behaviour, restocking instead of selling.
   *
   * It stops at finding the item. A purchase line still needs the cost that was actually
   * paid, and no barcode carries that, so the caret lands in the cost box exactly as it
   * does after a search — the scan skips the looking-up, not the entering.
   *
   * An unknown barcode is only reported here. The catalogue is next door in this same
   * pane, so there is nothing to jump to: the owner closes the form, adds the item, and
   * comes back.
   */
  function scanToPurchase(code) {
    if (!invoke) return bridgeMissing("scan_item");
    hidePurchasePicker();
    $("pu-search").value = "";
    $("pu-scan-miss").hidden = true;

    invoke("scan_item", { barcode: code })
      .then(function (priced) {
        if (!priced) {
          $("pu-scan-miss").textContent =
            "No item found for barcode " + code + ". Add it to the catalogue first.";
          $("pu-scan-miss").hidden = false;
          return;
        }
        addPurchaseLine(priced.item);
      })
      .catch(function (err) {
        setMsg("pu-msg", errText(err), true);
      });
  }

  watchForScans($("pu-search"), scanToPurchase);

  function addPurchaseLine(item) {
    // The same item twice is a second line rather than a merge: two deliveries of the
    // same thing can arrive at two different costs, and averaging them silently would
    // lose what was actually paid.
    purchaseLines.push({ item: item, quantity: 1, cost_price: 0 });
    $("pu-search").value = "";
    hidePurchasePicker();
    renderPurchaseLines();

    // Straight to the cost box of the line just added: the quantity usually defaults
    // right and the cost never does.
    var boxes = $("pu-lines").querySelectorAll("input[data-cost]");
    if (boxes.length) boxes[boxes.length - 1].focus();
  }

  function renderPurchaseLines() {
    var box = "input input-sm w-full text-right tnum";

    $("pu-lines").innerHTML = purchaseLines
      .map(function (line, index) {
        var total = Math.round(line.quantity * line.cost_price * 100) / 100;
        return (
          "<tr>" +
          '<td class="sno-cell cell-id"></td>' +
          '<td class="whitespace-nowrap font-medium">' + escapeHtml(line.item.item_code) + "</td>" +
          "<td>" + escapeHtml(line.item.description) +
          (line.item.is_stock_tracked
            ? ""
            : ' <span class="text-xs text-ink-3">· not stock-tracked</span>') +
          "</td>" +
          '<td><input type="number" min="0" step="0.001" ' +
          'data-qty="' + index + '" aria-label="Quantity" value="' + line.quantity +
          '" class="' + box + '" /></td>' +
          '<td><input type="number" min="0" step="0.01" ' +
          'data-cost="' + index + '" aria-label="Cost price" value="' +
          (line.cost_price || "") + '" class="' + box + '" /></td>' +
          '<td class="num" data-pu-total="' + index + '">' + rupees(total) + "</td>" +
          '<td class="cell-actions"><button type="button" data-drop="' + index +
          '" aria-label="Remove line" class="btn btn-ghost btn-sm">' +
          '<span class="hero-x-mark size-4" aria-hidden="true"></span></button></td></tr>'
        );
      })
      .join("");

    $("pu-empty").hidden = purchaseLines.length > 0;

    // The running total, in the same collapsible strip every other total uses. There is
    // no tax here: a purchase records what was paid, and input credit is a back-office
    // matter this till does not pretend to compute.
    var total = purchaseLines.reduce(function (sum, line) {
      return sum + Math.round(line.quantity * line.cost_price * 100) / 100;
    }, 0);
    total = Math.round(total * 100) / 100;
    renderPurchaseSum(total);
  }

  $("purchase-toggle").addEventListener("click", function () {
    if (!isOwner()) return status("Only an owner can record a purchase.");
    showPurchaseForm(true);
  });
  $("pu-cancel").addEventListener("click", function () {
    showPurchaseForm(false);
  });
  $("pu-back").addEventListener("click", function () {
    showPurchaseForm(false);
  });
  $("pu-search").addEventListener("input", searchPurchaseItems);
  $("pu-picker").addEventListener("click", function (event) {
    var button = event.target.closest("[data-pick]");
    if (button) addPurchaseLine(purchasePicked[Number(button.dataset.pick)]);
  });
  $("pu-lines").addEventListener("input", function (event) {
    var qty = event.target.closest("[data-qty]");
    var cost = event.target.closest("[data-cost]");
    if (qty) {
      purchaseLines[Number(qty.dataset.qty)].quantity = parseFloat(qty.value) || 0;
    } else if (cost) {
      purchaseLines[Number(cost.dataset.cost)].cost_price = parseFloat(cost.value) || 0;
    } else {
      return;
    }
    // Only the totals are redrawn, not the rows: rewriting the inputs would take the
    // caret out of the box being typed in.
    renderPurchaseTotalOnly();
  });
  $("pu-lines").addEventListener("click", function (event) {
    var drop = event.target.closest("[data-drop]");
    if (!drop) return;
    purchaseLines.splice(Number(drop.dataset.drop), 1);
    renderPurchaseLines();
  });

  /** The line totals and the grand total, without touching the inputs. */
  function renderPurchaseTotalOnly() {
    var total = 0;
    purchaseLines.forEach(function (line, index) {
      var lineTotal = Math.round(line.quantity * line.cost_price * 100) / 100;
      total += lineTotal;
      // Found by its own attribute rather than by column position, so a column added to
      // the table cannot quietly send the figure into the wrong cell.
      var cell = $("pu-lines").querySelector('[data-pu-total="' + index + '"]');
      if (cell) cell.textContent = rupees(lineTotal);
    });
    total = Math.round(total * 100) / 100;
    renderPurchaseSum(total);
  }

  /** The purchase's total, as the web's summary list. */
  function renderPurchaseSum(total) {
    $("pu-total").innerHTML = purchaseLines.length
      ? '<dl class="divide-y divide-line border-y border-line tnum">' +
        '<div class="flex items-baseline justify-between gap-6 py-3">' +
        '<dt class="font-medium">Purchase total</dt>' +
        '<dd class="text-base font-semibold">' + rupees(total) + "</dd></div></dl>"
      : "";
  }

  $("purchase-form").addEventListener("submit", function (event) {
    event.preventDefault();
    if (!invoke) return bridgeMissing("record_purchase");

    var supplier = $("pu-supplier").value.trim();
    if (!supplier) return setMsg("pu-msg", "Enter who it came from.", true);
    if (!purchaseLines.length) return setMsg("pu-msg", "Add at least one item.", true);

    var bad = purchaseLines.filter(function (line) {
      return !(line.quantity > 0) || !(line.cost_price >= 0);
    })[0];
    if (bad) {
      return setMsg("pu-msg", bad.item.item_code + " needs a quantity above zero.", true);
    }

    var button = $("pu-save");
    busy(button, "Saving…");
    setMsg("pu-msg", "Saving…", false);

    invoke("record_purchase", {
      purchase: {
        supplier_name: supplier,
        date: $("pu-date").value || null,
        invoice_ref: $("pu-ref").value.trim() || null,
        lines: purchaseLines.map(function (line) {
          return {
            item_id: line.item.id,
            quantity: line.quantity,
            cost_price: line.cost_price,
          };
        }),
      },
    })
      .then(function (detail) {
        idle(button);
        showPurchaseForm(false);
        loadCatalogue();
        status(
          "Recorded " + detail.lines.length + " line(s) from " +
            detail.purchase.supplier_name + ", " + rupees(detail.purchase.total_amount) + "."
        );
      })
      .catch(function (err) {
        idle(button);
        setMsg("pu-msg", errText(err), true);
      });
  });

  /* -------------------------------------------------------------------- reports */

  /** Which of the three reports is showing. */
  // Receivables first, as the web opens Reports on it.
  var openReport = "receivables";

  /**
   * The period the reports are for.
   *
   * Shares the financial-year rule with Analytics rather than inventing a second one: a
   * shop that reads "this financial year" in two places should get the same span both
   * times.
   */
  function reportRange() {
    var choice = $("rp-range").value;
    var now = new Date();

    if (choice === "custom") {
      return { from: $("rp-from").value || null, to: $("rp-to").value || null };
    }
    if (choice === "today") return { from: iso(now), to: iso(now) };
    if (choice === "week") {
      var monday = new Date(now);
      monday.setDate(now.getDate() - ((now.getDay() + 6) % 7));
      return { from: iso(monday), to: iso(now) };
    }
    if (choice === "month") {
      return { from: iso(new Date(now.getFullYear(), now.getMonth(), 1)), to: iso(now) };
    }
    var startYear = now.getMonth() >= 3 ? now.getFullYear() : now.getFullYear() - 1;
    return { from: iso(new Date(startYear, 3, 1)), to: iso(now) };
  }

  /** One figure on the glance card. */
  /** The web's report figure card: a label over a figure. */
  function figureCard(label, value, tone, id) {
    return '<div class="card p-3"><p class="text-xs text-ink-3">' + escapeHtml(label) +
      '</p><p class="text-base font-semibold tnum' + (tone ? " " + tone : "") + '"' +
      (id ? ' id="' + id + '"' : "") + ">" + value + "</p></div>";
  }

  /** A report section: the web's titled block. */
  function reportSection(title, note, body) {
    return '<section><div class="mb-3"><h2 class="section-title mb-0">' + escapeHtml(title) + "</h2>" +
      (note ? '<p class="mt-0.5 text-ink-2">' + escapeHtml(note) + "</p>" : "") + "</div>" + body + "</section>";
  }

  /** A totals line in a report footer. */
  function totalRow(label, value, note, strong) {
    return (
      '<div class="flex items-baseline justify-between gap-6 py-3">' +
      '<dt class="' + (strong ? "font-medium" : "text-ink-2") + '">' + escapeHtml(label) +
      (note ? '<span class="ml-2 text-xs font-normal text-ink-3">' + escapeHtml(note) + "</span>" : "") +
      "</dt><dd" + (strong ? ' class="text-base font-semibold"' : "") + ">" + value + "</dd></div>"
    );
  }

  var TH =
    '<tr>';

  /**
   * One data row of a report table.
   *
   * The same rule weight and hover the billing and history tables use — these had been
   * drawn a shade lighter, which on a ten-column table left nothing to tell one row from
   * the next. `whitespace-nowrap` on every cell is the other half: a wrapped cell makes
   * its row two ragged lines tall, and a column of those reads as one grey block.
   */
  var TR = '<tr class="[&>td]:whitespace-nowrap">';

  /** The web's ageing buckets, in its order and words. */
  var AGEING = [
    ["current", "Not yet due"],
    ["d30", "1–30 days"],
    ["d60", "31–60 days"],
    ["d90", "61–90 days"],
    ["over90", "Over 90 days"],
  ];

  /**
   * The web's Receivables: money pending aged into buckets, then by customer, then each
   * open invoice oldest due first. Every sum is core's.
   */
  function renderReceivables(report) {
    var ageing = report.ageing;
    var cards = '<div class="grid gap-3 sm:grid-cols-3 lg:grid-cols-6">' +
      figureCard("Money pending", rupees(ageing.total), "", "ageing-total") +
      AGEING.map(function (b) {
        var late = (b[0] === "d90" || b[0] === "over90") && ageing[b[0]] > 0;
        return figureCard(b[1], rupees(ageing[b[0]]), late ? "text-destructive" : "");
      }).join("") +
      "</div>";

    var groups = report.by_customer.length
      ? '<div class="dt-wrap"><table class="dt" id="receivables-groups"><thead>' + TH +
        '<th class="sno-col cell-id"><span class="th">S.No</span></th>' +
        colHead("hero-user", "Customer", "") +
        AGEING.map(function (b) { return colHead(null, b[1], "text-right"); }).join("") +
        colHead("hero-currency-rupee", "Total", "text-right") +
        "</tr></thead><tbody>" +
        report.by_customer.map(function (g) {
          return TR + '<td class="sno-cell cell-id"></td>' +
            '<td><button type="button" class="hover:underline" data-rv-customer="' + g.customer_id + '">' +
            escapeHtml(g.customer_name) + "</button>" +
            '<span class="ml-1 text-xs text-ink-3">' + g.open_count + " open</span></td>" +
            AGEING.map(function (b) { return '<td class="num">' + rupees(g.ageing[b[0]]) + "</td>"; }).join("") +
            '<td class="num font-medium">' + rupees(g.ageing.total) + "</td></tr>";
        }).join("") +
        "</tbody></table></div>"
      : '<p class="text-sm text-ink-3">Nothing outstanding.</p>';

    var open = report.open.length
      ? reportSection("Open documents, oldest due first", null,
          '<div class="dt-wrap"><table class="dt" id="receivables-items"><thead>' + TH +
          '<th class="sno-col cell-id"><span class="th">S.No</span></th>' +
          colHead("hero-hashtag", "Document", "") +
          colHead("hero-user", "Customer", "") +
          colHead("hero-calendar", "Due", "") +
          colHead(null, "Overdue", "text-right") +
          colHead("hero-currency-rupee", "Outstanding", "text-right") +
          "</tr></thead><tbody>" +
          report.open.map(function (r) {
            return TR + '<td class="sno-cell cell-id"></td>' +
              '<td><button type="button" class="font-medium hover:underline" data-rv-invoice="' +
              r.invoice_id + '">' + escapeHtml(r.invoice_no) + "</button></td>" +
              '<td class="max-w-56 truncate" title="' + escapeHtml(r.customer_name) + '">' +
              escapeHtml(r.customer_name) + "</td>" +
              '<td class="tnum text-ink-2">' + escapeHtml(shortDate(r.due)) + "</td>" +
              '<td class="num' + (r.days_overdue > 0 ? "" : " text-ink-4") + '">' +
              (r.days_overdue > 0 ? r.days_overdue + " days" : "—") + "</td>" +
              '<td class="num">' + rupees(r.outstanding) + "</td></tr>";
          }).join("") +
          "</tbody></table></div>")
      : "";

    return '<div class="space-y-3">' + cards + reportSection("By customer", null, groups) + open + "</div>";
  }

  function renderRegister(register) {
    var totals = register.totals;

    var invoiceRows = register.invoices
      .map(function (inv) {
        return (
          TR +
          '<td class="sno-cell cell-id"></td>' +
          '<td class="font-medium">' + escapeHtml(inv.invoice_no) + "</td>" +
          '<td class="tnum text-ink-2">' + escapeHtml(shortDate(inv.date)) + "</td>" +
          // Truncated rather than wrapped: a long name costs an ellipsis, not a ragged row.
          '<td class="max-w-56 truncate" title="' + escapeHtml(inv.customer_name) + '">' +
          escapeHtml(inv.customer_name) + "</td>" +
          '<td class="num">' + rupees(inv.gross_subtotal) + "</td>" +
          '<td class="num' + (inv.discount_amount > 0 ? " neg" : " text-ink-4") + '">' +
          (inv.discount_amount > 0 ? "−" + rupees(inv.discount_amount) : "—") + "</td>" +
          '<td class="num">' + rupees(inv.tax_total) + "</td>" +
          '<td class="num' + (inv.credited_total > 0 ? " neg" : " text-ink-4") + '">' +
          (inv.credited_total > 0 ? "−" + rupees(inv.credited_total) : "—") + "</td>" +
          '<td class="num font-medium">' + rupees(inv.net_total) + "</td>" +
          "<td>" + invoiceStatusTag(inv) + "</td>" +
          "</tr>"
        );
      })
      .join("");

    var creditRows = register.credit_notes
      .map(function (note) {
        return (
          TR +
          '<td class="sno-cell cell-id"></td>' +
          '<td class="font-medium">' + escapeHtml(note.credit_note_no) + "</td>" +
          '<td class="tnum text-ink-2">' + escapeHtml(shortDate(note.date)) + "</td>" +
          '<td class="max-w-48 truncate" title="' + escapeHtml(note.customer_name) + '">' +
          escapeHtml(note.customer_name) + "</td>" +
          '<td class="text-ink-2">' + escapeHtml(note.original_invoice_no) + "</td>" +
          '<td class="max-w-64 truncate text-ink-2" title="' + escapeHtml(note.reason) + '">' +
          escapeHtml(note.reason) + "</td>" +
          '<td class="num">' + rupees(note.tax_total) + "</td>" +
          '<td class="num neg">−' + rupees(note.grand_total) + "</td></tr>"
        );
      })
      .join("");

    var empty = function (text) {
      return '<div class="empty py-8"><p class="text-ink-2">' + escapeHtml(text) + "</p></div>";
    };

    return (
      '<div class="grid gap-3 sm:grid-cols-3 lg:grid-cols-6">' +
      figureCard("Net sales", rupees(totals.net_sales)) +
      figureCard("Tax charged", rupees(totals.total_tax)) +
      figureCard("Discounts", rupees(totals.total_discounts)) +
      figureCard("Credited", rupees(totals.credited_total)) +
      figureCard("Collected", rupees(totals.collected)) +
      figureCard("Put on account", rupees(totals.outstanding_created),
                 totals.outstanding_created > 0 ? "text-warn" : "") +
      "</div>" +
      reportSection("Invoices", plural(register.invoices.length, "invoice") + " in this period",
        register.invoices.length
          ? '<div class="dt-wrap"><table class="dt"><thead>' + TH +
            '<th class="sno-col cell-id"><span class="th">S.No</span></th>' +
            colHead("hero-hashtag", "Invoice No", "") +
            colHead("hero-calendar", "Date", "") +
            colHead("hero-user", "Customer", "") +
            colHead("hero-currency-rupee", "Gross", "text-right") +
            colHead("hero-receipt-percent", "Discount", "text-right") +
            colHead("hero-scale", "Tax", "text-right") +
            colHead("hero-receipt-refund", "Credited", "text-right") +
            colHead("hero-banknotes", "Net", "text-right") +
            colHead("hero-check-circle", "Status", "") +
            "</tr></thead><tbody>" + invoiceRows + "</tbody></table></div>"
          : empty("Nothing was billed in this period.")) +
      reportSection("Credit notes issued", null,
        register.credit_notes.length
          ? '<div class="dt-wrap"><table class="dt"><thead>' + TH +
            '<th class="sno-col cell-id"><span class="th">S.No</span></th>' +
            colHead("hero-receipt-refund", "Note No", "") +
            colHead("hero-calendar", "Date", "") +
            colHead("hero-user", "Customer", "") +
            colHead("hero-document-text", "Against", "") +
            colHead("hero-information-circle", "Reason", "") +
            colHead("hero-scale", "Tax", "text-right") +
            colHead("hero-currency-rupee", "Amount", "text-right") +
            "</tr></thead><tbody>" + creditRows + "</tbody></table></div>"
          : empty("Nothing came back in this period.")) +
      reportSection("Reconciliation", "From gross sales to what was collected.",
        '<dl class="max-w-lg divide-y divide-line border-y border-line tnum">' +
        totalRow("Gross sales", rupees(totals.gross_sales), "before discounts") +
        totalRow("Less discounts", "−" + rupees(totals.total_discounts)) +
        totalRow("Taxable value", rupees(totals.taxable_value)) +
        totalRow("Tax charged", rupees(totals.total_tax), "CGST + SGST + IGST") +
        totalRow("Invoiced total", rupees(totals.gross_total)) +
        totalRow("Less credit notes", "−" + rupees(totals.credited_total)) +
        totalRow("Net sales", rupees(totals.net_sales), null, true) +
        // Its own line and its own note: net sales and collected are the pair most often
        // misread as one number.
        totalRow("Collected", rupees(totals.collected),
          totals.collected_against_earlier > 0
            ? "incl. " + rupees(totals.collected_against_earlier) + " against earlier bills"
            : "money received in this period", true) +
        totalRow("Put on account", rupees(totals.outstanding_created),
                 "still owed on this period's bills") +
        "</dl>")
    );
  }

  /**
   * An amount in a block that is shown as a deduction.
   *
   * The minus is only put on a figure that has something to take away: "−0.00" reads as a
   * tiny negative number rather than as nothing, and a column of them on an intra-state
   * shop's IGST is noise.
   */
  function signed(value, negative) {
    return (negative && Math.abs(value) >= 0.005 ? "−" : "") + rupees(value);
  }

  function rateRows(rows, negative) {
    if (!rows.length) {
      return '<tr><td colspan="6" class="cell-empty">Nothing at any rate.</td></tr>';
    }
    return rows
      .map(function (r) {
        return (
          TR +
          "<td>" + escapeHtml(String(Number(r.tax_rate))) + "%</td>" +
          '<td class="num">' + signed(r.taxable_value, negative) + "</td>" +
          '<td class="num">' + signed(r.cgst, negative) + "</td>" +
          '<td class="num">' + signed(r.sgst, negative) + "</td>" +
          '<td class="num">' + signed(r.igst, negative) + "</td>" +
          '<td class="num font-medium">' + signed(r.tax_total, negative) + "</td></tr>"
        );
      })
      .join("");
  }

  function rateBlock(title, note, rows, totals, negative) {
    return reportSection(title, note,
      '<div class="dt-wrap"><table class="dt"><thead>' + TH +
      colHead("hero-receipt-percent", "Rate", "") +
      colHead("hero-currency-rupee", "Taxable value", "text-right") +
      colHead("hero-scale", "CGST", "text-right") +
      colHead("hero-scale", "SGST", "text-right") +
      colHead("hero-scale", "IGST", "text-right") +
      colHead("hero-banknotes", "Total tax", "text-right") +
      "</tr></thead><tbody>" + rateRows(rows, negative) + "</tbody>" +
      "<tfoot><tr><td>Total</td>" +
      '<td class="num">' + signed(totals.taxable_value, negative) + "</td>" +
      '<td class="num">' + signed(totals.cgst, negative) + "</td>" +
      '<td class="num">' + signed(totals.sgst, negative) + "</td>" +
      '<td class="num">' + signed(totals.igst, negative) + "</td>" +
      '<td class="num">' + signed(totals.tax_total, negative) + "</td></tr></tfoot>" +
      "</table></div>");
  }

  function renderGst(summary) {
    var placeRows = summary.by_place
      .map(function (p) {
        return (
          TR +
          '<td class="sno-cell cell-id"></td>' +
          "<td>" + escapeHtml(stateName(p.place_of_supply)) + "</td>" +
          "<td>" + (p.gstin ? escapeHtml(p.gstin) : kitTag("gray", "B2C")) + "</td>" +
          "<td>" + escapeHtml(String(Number(p.tax_rate))) + "%</td>" +
          '<td class="num">' + rupees(p.taxable_value) + "</td>" +
          '<td class="num">' + rupees(p.cgst) + "</td>" +
          '<td class="num">' + rupees(p.sgst) + "</td>" +
          '<td class="num">' + rupees(p.igst) + "</td>" +
          "</tr>"
        );
      })
      .join("");

    var net = summary.net_total;
    return (
      '<div class="grid gap-3 sm:grid-cols-3 lg:grid-cols-6">' +
      figureCard("Taxable value", rupees(net.taxable_value)) +
      figureCard("CGST", rupees(net.cgst)) +
      figureCard("SGST", rupees(net.sgst)) +
      figureCard("IGST", rupees(net.igst)) +
      figureCard("Total tax", rupees(net.tax_total)) +
      figureCard("Reversed by credits", rupees(summary.credits_total.tax_total)) +
      "</div>" +
      rateBlock("Sales", "Tax charged on what was billed.", summary.sales, summary.sales_total, false) +
      rateBlock("Credit notes issued", "Tax reversed by returns and corrections.",
                summary.credits, summary.credits_total, true) +
      rateBlock("Net: the figure to file",
                "Sales less credit notes. Gross invoice tax alone would overstate this.",
                summary.net, summary.net_total, false) +
      reportSection("By place of supply", "Sales only: GSTR-1 reports credit notes separately.",
        summary.by_place.length
          ? '<div class="dt-wrap"><table class="dt"><thead>' + TH +
            '<th class="sno-col cell-id"><span class="th">S.No</span></th>' +
            colHead("hero-map-pin", "Place of supply", "") +
            colHead("hero-identification", "GSTIN", "") +
            colHead("hero-receipt-percent", "Rate", "") +
            colHead("hero-currency-rupee", "Taxable value", "text-right") +
            colHead("hero-scale", "CGST", "text-right") +
            colHead("hero-scale", "SGST", "text-right") +
            colHead("hero-scale", "IGST", "text-right") +
            "</tr></thead><tbody>" + placeRows + "</tbody></table></div>"
          : '<div class="empty py-8"><p class="text-ink-2">Nothing was billed in this period.</p></div>')
    );
  }

  function renderTopItems(items) {
    if (!items.length) {
      return '<div class="empty"><span class="empty-icon"><span class="hero-cube" aria-hidden="true"></span></span>' +
        '<p class="empty-title">Nothing sold in this period</p><p class="text-ink-2">Pick a longer period.</p></div>';
    }
    var rows = items
      .map(function (item) {
        return (
          TR +
          '<td class="sno-cell cell-id"></td>' +
          '<td class="font-medium">' + escapeHtml(item.item_code) + "</td>" +
          '<td class="max-w-72 truncate" title="' + escapeHtml(item.description) + '">' +
          escapeHtml(item.description) + "</td>" +
          '<td class="num">' + countOf(item.qty) + "</td>" +
          '<td class="num' + (item.credited_qty > 0 ? " neg" : " text-ink-4") + '">' +
          (item.credited_qty > 0 ? "−" + countOf(item.credited_qty) : "—") + "</td>" +
          '<td class="num font-medium">' + rupees(item.revenue) + "</td>" +
          // Best seller and nearly out, in one glance rather than two screens.
          '<td class="num">' +
          (item.stock_quantity == null
            ? '<span class="text-ink-4">—</span>'
            : (item.low_stock ? kitTag("orange", "Low") + " " : "") + countOf(item.stock_quantity)) +
          "</td></tr>"
        );
      })
      .join("");

    return reportSection("Top selling items",
      "Quantity and revenue are both net of returns; revenue is after discounts.",
      '<div class="dt-wrap"><table class="dt"><thead>' + TH +
      '<th class="sno-col cell-id"><span class="th">S.No</span></th>' +
      colHead("hero-hashtag", "Code", "") +
      colHead("hero-bars-3-bottom-left", "Description", "") +
      colHead("hero-bars-3", "Qty sold", "text-right") +
      colHead("hero-receipt-refund", "Returned", "text-right") +
      colHead("hero-currency-rupee", "Revenue", "text-right") +
      colHead("hero-cube", "In stock", "text-right") +
      "</tr></thead><tbody>" + rows + "</tbody></table></div>");
  }

  function loadReport() {
    if (!invoke || !user) return;

    var custom = $("rp-range").value === "custom";
    var aged = openReport === "receivables";
    // Receivables are as of today, not a period, and the web offers no export of them.
    $("rp-range").hidden = aged;
    $("rp-custom").hidden = aged || !custom;
    $("rp-export").hidden = aged;
    $("rp-sort").hidden = openReport !== "items";
    setMsg("rp-msg", "", false);

    var range = reportRange();
    var call;
    if (aged) {
      call = invoke("receivables").then(renderReceivables);
    } else if (openReport === "register") {
      call = invoke("sales_register", { range: range }).then(renderRegister);
    } else if (openReport === "gst") {
      call = invoke("gst_summary", { range: range }).then(renderGst);
    } else {
      call = invoke("top_items_report", {
        range: range,
        sort: $("rp-sort").value,
        limit: 50,
      }).then(renderTopItems);
    }

    call
      .then(function (html) {
        $("rp-body").innerHTML = html;
      })
      .catch(function (err) {
        $("rp-body").innerHTML = "";
        setMsg("rp-msg", errText(err), true);
      });
  }

  Array.prototype.forEach.call(document.querySelectorAll("[data-report]"), function (tab) {
    tab.addEventListener("click", function () {
      openReport = tab.dataset.report;
      Array.prototype.forEach.call(
        document.querySelectorAll("[data-report]"),
        function (other) {
          other.setAttribute("aria-selected", String(other === tab));
          other.dataset.active = String(other === tab);
        }
      );
      loadReport();
    });
  });

  // A receivable opens what it names, as the web's links do.
  $("rp-body").addEventListener("click", function (event) {
    var inv = event.target.closest("[data-rv-invoice]");
    var cust = event.target.closest("[data-rv-customer]");
    if (inv) {
      showPane("history");
      openInvoice(Number(inv.dataset.rvInvoice));
    } else if (cust) {
      showPane("customers");
      showLedger(Number(cust.dataset.rvCustomer));
    }
  });

  $("rp-range").addEventListener("change", loadReport);
  $("rp-from").addEventListener("change", loadReport);
  $("rp-to").addEventListener("change", loadReport);
  $("rp-sort").addEventListener("change", loadReport);

  $("rp-export").addEventListener("click", function () {
    if (!invoke) return bridgeMissing("export_report");

    var kind = openReport === "register" ? "register"
             : openReport === "gst" ? "gst"
             : "top_items";

    var button = $("rp-export");
    busy(button, "Writing…");
    setMsg("rp-msg", "Writing…", false);

    invoke("export_report", {
      kind: kind,
      range: reportRange(),
      sort: openReport === "items" ? $("rp-sort").value : null,
    })
      .then(function (written) {
        idle(button);
        // The full path, because there is no file picker: the operator has to be able to
        // find it to attach it to an email.
        setMsg("rp-msg", "Saved " + written.file_name + " to " + written.path, false);
        status("Exported " + written.file_name + ".");
      })
      .catch(function (err) {
        idle(button);
        setMsg("rp-msg", errText(err), true);
      });
  });

  /* ------------------------------------------------------------------ analytics */

  /** The Dashboard's period, as the web's range tabs name them. */
  var anRange = "30d";

  /** The period's bounds, both inclusive. Null `from` is "since the first invoice". */
  function analyticsRange() {
    var now = new Date();
    function back(days) {
      var d = new Date(now);
      d.setDate(now.getDate() - days);
      return iso(d);
    }
    switch (anRange) {
      case "today": return { from: iso(now), to: iso(now) };
      case "7d": return { from: back(6), to: iso(now) };
      case "90d": return { from: back(89), to: iso(now) };
      case "fy": {
        // The Indian financial year, April to March: the span the invoice series uses.
        var startYear = now.getMonth() >= 3 ? now.getFullYear() : now.getFullYear() - 1;
        return { from: iso(new Date(startYear, 3, 1)), to: iso(now) };
      }
      default: return { from: back(29), to: iso(now) };
    }
  }

  /** "11 Dec 2026 – 11 Jan 2027 · FY 2026-27", the web's dashboard subtitle. */
  function rangeCaption(range, days) {
    var from = range.from || (days.length ? days[0].date : null);
    var to = range.to || iso(new Date());
    var fyStart = Number(to.slice(0, 4)) - (Number(to.slice(5, 7)) < 4 ? 1 : 0);
    // The web's period label: a single day is "Trading on" it.
    var period = from === to ? "Trading on " + shortDate(to)
      : (from ? shortDate(from) + " – " : "") + shortDate(to);
    return period + " · FY " + fyStart + "-" + String(fyStart + 1).slice(2);
  }

  /** Every day in the range, with the days nothing was billed filled in as zero. */
  function everyDay(range, daily) {
    var byDate = {};
    daily.forEach(function (d) { byDate[d.date] = d; });
    var start = range.from || (daily.length ? daily[0].date : iso(new Date()));
    var end = range.to || iso(new Date());
    var out = [];
    var d = new Date(start + "T00:00:00");
    var stop = new Date(end + "T00:00:00");
    // A whole financial year is 366 bars at most; "all time" is held to the last year so
    // the bars stay wide enough to point at.
    if (!range.from && (stop - d) / 864e5 > 365) d = new Date(stop.getTime() - 365 * 864e5);
    for (; d <= stop; d.setDate(d.getDate() + 1)) {
      var key = iso(d);
      out.push(byDate[key] || { date: key, net_total: 0, grand_total: 0, credited_total: 0,
                                 invoice_count: 0, cgst_sgst: 0, igst: 0 });
    }
    return out;
  }

  /** `2026-04-01` -> `1 Apr`, for the chart's axis. */
  function dayLabel(date) {
    var full = shortDate(date);
    return full.slice(0, full.lastIndexOf(" "));
  }

  function loadAnalytics() {
    if (!invoke || !user) return;
    var range = analyticsRange();

    var series = seriesRange(range);
    invoke("analytics", { range: range, series: series, previous: previousRange(range) })
      .then(function (report) {
        var s = report.summary;
        var f = report.figures;
        var days = everyDay(series, report.daily);
        var empty = s.invoice_count === 0 && s.credit_note_count === 0;

        $("page-subtitle").textContent = rangeCaption(range, report.daily);
        // The web's live line: when these figures were read.
        $("an-updated").textContent = "Live · updated " + new Date().toTimeString().slice(0, 8);
        $("an-empty").hidden = !empty;
        ["an-glance", "an-stats", "an-chart", "an-cards"].forEach(function (id) {
          $(id).hidden = empty;
        });
        if (empty) {
          status("Nothing billed in this period.");
          return;
        }

        // The web's owner summary, the questions a till can answer: what was billed, what
        // came in, what is owed, and the tax on it. A till keeps no purchase bills, so the
        // web's vendor and input-credit questions have nothing here to answer them.
        $("an-glance").innerHTML =
          UI.question({ id: "q-billed", icon: "hero-document-text", label: "Money billed",
                        value: rupees(s.net_total), hint: "net sales after credit notes" }) +
          UI.question({ id: "q-received", icon: "hero-arrow-down-left", label: "Money received",
                        value: rupees(f.received), hint: "counter sales + customer receipts",
                        link: { attr: "data-shortcut", value: "register" } }) +
          UI.question({ id: "q-pending", icon: "hero-clock", label: "Money pending",
                        value: rupees(f.pending), hint: "customers owe you, today",
                        link: { attr: "data-shortcut", value: "owing" },
                        tone: f.pending > 0 ? "attention" : null }) +
          UI.question({ id: "q-gst-sales", icon: "hero-receipt-percent", label: "GST on sales",
                        value: rupees(s.net_tax), hint: "output tax, after credit notes" });

        var prev = report.previous;
        var nets = days.map(function (d) { return d.net_total; });
        var counts = days.map(function (d) { return d.invoice_count; });
        var intraTax = f.cgst + f.sgst;

        $("an-stats").innerHTML =
          UI.kpi({ id: "kpi-revenue", label: "Net revenue", value: rupees(s.net_total),
                   delta: prev && trend(s.net_total, prev.net_total),
                   hint: s.credited_total > 0
                     ? rupees(s.grand_total) + " billed less " + rupees(s.credited_total) + " credited"
                     : "across " + plural(s.invoice_count, "invoice"),
                   spark: UI.sparkline(nets) }) +
          UI.kpi({ id: "kpi-invoices", label: "Invoices", value: String(s.invoice_count),
                   delta: prev && trend(s.invoice_count, prev.invoice_count),
                   hint: "avg ticket " + (s.invoice_count ? rupees(s.net_total / s.invoice_count) : "—"),
                   spark: UI.sparkline(counts) }) +
          UI.kpi({ id: "kpi-gst", label: "GST collected (net)", value: rupees(s.net_tax),
                   hint: f.igst > 0
                     ? UI.compact(intraTax) + " intra · " + UI.compact(f.igst) + " inter-state"
                     : "all intra-state (CGST + SGST)" }) +
          UI.kpi({ id: "kpi-credits", label: "Credits issued", value: rupees(s.credited_total),
                   hint: plural(s.credit_note_count, "credit note") + " · " +
                     (s.grand_total > 0
                       ? trimZero(((s.credited_total / s.grand_total) * 100).toFixed(1)) + "%"
                       : "0%") + " of billing" });

        $("an-chart").innerHTML = UI.card(
          "Daily net revenue",
          shortDate(days[0].date) + " – " + shortDate(days[days.length - 1].date) +
            " · hover a day for its figures; the pale column is what was billed before credits",
          UI.barChart(days.map(function (d) {
            return {
              label: dayLabel(d.date),
              date: shortDate(d.date),
              value: d.net_total,
              display: rupees(d.net_total),
              gross: d.grand_total,
              grossDisplay: rupees(d.grand_total),
              creditedDisplay: rupees(d.credited_total),
              sub: plural(d.invoice_count, "invoice"),
            };
          })),
          "revenue-chart"
        );

        // Slices are net of credits; one fully refunded has nothing to draw.
        var modes = report.payments
          .filter(function (p) { return p.grand_total > 0; })
          .map(function (p) {
            return { label: titleCase(p.payment_type), value: p.grand_total, display: rupees(p.grand_total) };
          });
        var registration = f.registration
          .filter(function (r) { return r.net > 0; })
          .map(function (r) { return { label: r.label, value: r.net, display: rupees(r.net) }; });
        var b2bShare = (function () {
          var total = registration.reduce(function (acc, r) { return acc + r.value; }, 0);
          var b2b = registration.filter(function (r) { return r.label.indexOf("B2B") === 0; })[0];
          return b2b && total > 0 ? Math.round((b2b.value / total) * 100) + "%" : "0%";
        })();
        var nothing = '<p class="text-sm text-ink-3">Nothing billed in this period.</p>';

        $("an-cards").innerHTML =
          UI.card("Payment modes", "Credits come off the mode of the invoice they correct.",
                  UI.donutChart(modes, UI.compact(s.net_total), "net") || nothing, "payment-chart") +
          UI.card("Output GST", "Tax charged on invoices, less tax reversed by credit notes.",
                  UI.stackBar([
                    { label: "CGST", value: Math.max(f.cgst, 0), display: rupees(f.cgst) },
                    { label: "SGST / UTGST", value: Math.max(f.sgst, 0), display: rupees(f.sgst) },
                    { label: "IGST", value: Math.max(f.igst, 0), display: rupees(f.igst) },
                  ]), "gst-chart") +
          UI.card("B2B vs B2C",
                  "Registered (GSTIN) against unregistered buyers — how GSTR-1 splits your sales.",
                  UI.donutChart(registration, b2bShare, "B2B") || nothing, "registration-chart") +
          UI.card("Top customers", "By net billing in this period.",
                  UI.barList(f.top_customers.map(function (row) {
                    return {
                      label: row.label,
                      sub: plural(row.invoice_count, "invoice"),
                      value: row.net,
                      display: rupees(row.net),
                      link: row.customer_id != null
                        ? { attr: "data-dash-customer", value: String(row.customer_id) }
                        : null,
                    };
                  }), "Nothing billed in this period."), "top-customers") +
          UI.card("Top items", "By taxable value (before GST), after credit-note lines.",
                  UI.barList(report.top_items.map(function (row) {
                    return {
                      label: row.description || row.item_code,
                      sub: row.hsn_sac ? "HSN " + row.hsn_sac : "",
                      value: row.revenue,
                      display: rupees(row.revenue),
                    };
                  }), "Nothing sold in this period."), "top-items");

        status(
          plural(s.invoice_count, "invoice") + " · " + rupees(s.grand_total) + " billed" +
            (s.credited_total > 0
              ? " · " + rupees(s.credited_total) + " credited · " + rupees(s.net_total) + " net"
              : "") + "."
        );
      })
      .catch(function (err) {
        status("analytics failed: " + errText(err));
      });
  }

  /** "12.5" stays, "12.0" is "12": the web prints a rate the way Decimal does. */
  function trimZero(text) {
    return text.replace(/\.0$/, "");
  }

  /**
   * The web's trend tag against the previous period of the same length:
   * `{dir: "up"|"down"|"flat", text: "12.5%"}`, or null when there was nothing before to
   * compare with — a percentage of nothing means nothing.
   */
  function trend(current, previous) {
    if (!previous) return null;
    var change = Math.round(((current - previous) / Math.abs(previous)) * 1000) / 10;
    return {
      dir: change > 0 ? "up" : change < 0 ? "down" : "flat",
      text: trimZero(Math.abs(change).toFixed(1)) + "%",
    };
  }

  /** The period of the same length just before `range`, as the web compares against. */
  function previousRange(range) {
    var from = new Date(range.from + "T00:00:00");
    var to = new Date(range.to + "T00:00:00");
    var days = Math.round((to - from) / 864e5) + 1;
    var prevTo = new Date(from);
    prevTo.setDate(from.getDate() - 1);
    var prevFrom = new Date(from);
    prevFrom.setDate(from.getDate() - days);
    return { from: iso(prevFrom), to: iso(prevTo) };
  }

  /** The chart's span: the period, but never under a fortnight, as on the web. */
  function seriesRange(range) {
    var to = new Date(range.to + "T00:00:00");
    var floor = new Date(to);
    floor.setDate(to.getDate() - 13);
    var from = new Date(range.from + "T00:00:00");
    return { from: iso(from < floor ? from : floor), to: range.to };
  }

  $("an-range").addEventListener("click", function (event) {
    var tab = event.target.closest("[data-range]");
    if (!tab) return;
    anRange = tab.dataset.range;
    Array.prototype.forEach.call($("an-range").querySelectorAll("[data-range]"), function (el) {
      var on = el === tab;
      el.classList.toggle("is-on", on);
      if (on) el.setAttribute("aria-current", "page");
      else el.removeAttribute("aria-current");
    });
    loadAnalytics();
  });

  /* ----------------------------------------------------------------------- sync */

  /** The last status the worker reported, so the badge and the Sync page agree. */
  var syncState = null;

  /** Stops the badge polling once signed out. */
  var syncTimer = null;

  /**
   * The badge's three readings. Colour alone does not tell a cashier whether anything is
   * waiting, so each one carries its words too.
   */
  function paintBadge(view) {
    var icon = $("conn-icon");
    var label = $("conn-label");
    var badge = $("conn-badge");

    // Written out rather than assembled, so Tailwind can see every class this can produce.
    var TONES = {
      ok: "text-pos",
      warn: "text-warn",
      bad: "text-neg",
      idle: "text-ink-3",
    };

    var tone;
    var text;
    var title;

    if (!view) {
      tone = "idle";
      text = "Checking…";
      title = "Reading sync status";
    } else if (view.token_rejected) {
      // The one state that needs somebody to do something. It is not "offline" — the
      // back office answered, and what it said was no.
      tone = "bad";
      text = "Sync disabled — invalid token";
      title = view.last_error || "The back office rejected this till's token";
    } else if (view.paused_by_office) {
      // Checked before anything that could read as a fault. Nothing is wrong here: the
      // back office answered, the credential is fine, and it asked this till to stop for
      // now. Red would send somebody looking for a problem that does not exist.
      tone = "warn";
      text = "Paused by the back office";
      title =
        "The back office has paused syncing for this till. It keeps billing, and " +
        "everything waiting goes as soon as somebody turns it back on there.";
    } else if (view.office_busy) {
      // A 429: this till asked more often than its share this minute and was told how
      // long to wait. Like a pause, nothing is wrong and nothing needs doing.
      tone = "warn";
      text = "Back office busy — retrying";
      title =
        "The back office asked this till to wait a moment. It tries again in " +
        view.retry_in_seconds +
        " s, and nothing waiting is lost.";
    } else if (view.configured && !view.token_set) {
      tone = "idle";
      text = "Not registered";
      title = "No token for this till yet — Settings › Sync";
    } else if (!view.configured) {
      // Not an error. A till nobody has pointed at a back office yet is waiting to be
      // set up, and a red badge on a fresh install would be a lie.
      tone = "idle";
      text = "Not linked";
      title = "No back office address set — Settings › Sync";
    } else if (view.healthy) {
      tone = "ok";
      text = "Connected";
      title = "Last sent " + (view.last_success || "just now");
    } else {
      tone = "warn";
      text = view.pending > 0 ? "Offline — " + view.pending + " pending" : "Offline";
      title = view.last_error || "Waiting to reach the back office";
    }

    icon.className = "hero-cloud size-4 shrink-0 " + TONES[tone];
    label.className = TONES[tone];
    label.textContent = text;
    badge.title = title;
  }

  /** Reads the worker's state and repaints the badge. Cheap, and never blocks billing. */
  function refreshSync() {
    if (!invoke || !user) return Promise.resolve(null);

    return invoke("sync_status")
      .then(function (view) {
        syncState = view;
        paintBadge(view);
        // Repaint the Sync page too, if that is what is open.
        if (document.getElementById("pane-sync").classList.contains("is-active")) {
          renderSyncPage(view);
        }
        return view;
      })
      .catch(function (err) {
        syncState = null;
        paintBadge(null);
        $("conn-badge").title = errText(err);
        return null;
      });
  }

  /** Polls the badge on the worker's own cadence, so the two never drift far apart. */
  function startSyncPolling() {
    stopSyncPolling();
    refreshSync().then(function (view) {
      var seconds = view && view.poll_seconds ? view.poll_seconds : 10;
      syncTimer = setInterval(refreshSync, seconds * 1000);
    });
  }

  function stopSyncPolling() {
    if (syncTimer) clearInterval(syncTimer);
    syncTimer = null;
  }

  /** `2026-09-13 11:32:04` → `11:32:04 today`, or the date when it is older. */
  function whenSynced(stamp) {
    if (!stamp) return "never";
    var parts = String(stamp).split(" ");
    if (parts.length !== 2) return stamp;
    var today = new Date();
    var iso =
      today.getFullYear() +
      "-" +
      String(today.getMonth() + 1).padStart(2, "0") +
      "-" +
      String(today.getDate()).padStart(2, "0");
    return parts[0] === iso ? parts[1] + " today" : parts[1] + " on " + dateOnly(parts[0]);
  }

  function renderSyncPage(view) {
    if (!view) {
      rowList($("sync-rows"), [["Status", "Could not read the sync worker"]]);
      return;
    }

    var state;
    if (view.token_rejected) {
      state = "Sync disabled — invalid token";
    } else if (view.paused_by_office) {
      state = "Paused by the back office";
    } else if (view.office_busy) {
      state = "Back office busy — trying again in " + view.retry_in_seconds + " s";
    } else if (!view.configured) {
      state = "Not linked — no address set";
    } else if (!view.token_set) {
      state = "Not registered — no token entered";
    } else if (view.healthy) {
      state = view.auto ? "Connected" : "Connected — syncing only when you ask";
    } else if (!view.auto) {
      // A till deliberately on manual looks exactly like a till that is silently broken,
      // and at a counter that difference matters.
      state = "Waiting — syncing only when you ask";
    } else {
      state = "Offline — retrying";
    }

    var rows = [
      ["Status", state],
      ["This till", view.node_id],
      ["Waiting to send", view.pending === 0 ? "Nothing — everything is up to date"
                                             : view.pending + " record(s)"],
      ["Last sent", whenSynced(view.last_success)],
    ];

    rows.push([
      "Token",
      view.token_rejected
        ? "Rejected by the back office " + (view.token_hint || "")
        : view.token_set
          ? "Set " + (view.token_hint || "")
          : "None entered yet",
    ]);

    rows.push([
      "Signing",
      view.signing_set ? "On — every request is signed" : "Off — requests are not signed",
    ]);

    if (view.last_batch > 0 && view.last_success) {
      rows.push(["Last batch", view.last_batch + " record(s)"]);
    }
    if (view.last_pulled > 0) {
      rows.push(["Last received", view.last_pulled + " record(s) from the back office"]);
    }
    if (view.pull_deferred > 0) {
      rows.push(["Waiting", view.pull_deferred +
        " record(s) waiting for a customer or item still on its way"]);
    }
    if (view.pull_refused > 0) {
      rows.push(["Not applied", view.pull_refused + " record(s) this till cannot take"]);
    }
    if (view.last_apply_error) {
      // Beside the count, because the count alone gives somebody no way to find the
      // record — and what goes wrong here is usually one field on one row.
      rows.push(["Record not stored", view.last_apply_error]);
    }
    if (view.last_error) {
      rows.push(["Last problem", view.last_error]);
    }
    if (view.office_busy) {
      rows.push([
        "Busy",
        "The back office asked this till to wait before sending again. Billing is " +
          "unaffected, and everything waiting goes when the wait is over.",
      ]);
    }
    if (view.paused_by_office) {
      rows.push([
        "Paused",
        "The back office has stopped this till sending for now. Billing is unaffected, " +
          "and everything waiting goes when it is turned back on there.",
      ]);
    }
    if (view.last_collision) {
      // The one sync outcome a person has to settle themselves, so it gets its own row
      // and the full message rather than a count.
      rows.push(["Needs attention", view.last_collision]);
    }
    if (view.token_rejected) {
      // Deliberately not "retrying": the worker has stopped, and saying otherwise would
      // leave somebody waiting for a recovery that is never coming on its own.
      rows.push(["Retrying", "Stopped — waiting for a working token"]);
    } else if (view.consecutive_failures > 0) {
      rows.push([
        "Retrying",
        "attempt " + (view.consecutive_failures + 1) + ", in about " +
          view.retry_in_seconds + "s",
      ]);
    }

    rowList($("sync-rows"), rows);

    // The switch shows the worker's own state, not what was last clicked: if a save
    // failed, or the setting was changed elsewhere, this is the honest answer.
    var auto = $("auto-sync");
    if (document.activeElement !== auto) auto.checked = view.auto !== false;
    renderNode(view.node_id);

    // Do not fight somebody who is mid-edit in the address box.
    var box = $("sync-endpoint");
    if (document.activeElement !== box) box.value = view.endpoint || "";

    // The token box stays empty: the stored value is never sent back to the screen, so
    // there is nothing to put in it. Typing replaces what is stored.
    var alert = $("token-alert");
    if (view.token_rejected) {
      alert.textContent =
        "The back office rejected this till's token. Nothing has been lost — every " +
        "invoice is still queued here and will be sent as soon as a working token is " +
        "entered below.";
      alert.classList.remove("hidden");
    } else {
      alert.classList.add("hidden");
    }
  }

  function syncNow() {
    if (!invoke) return bridgeMissing("sync_now");
    status("Sending…");
    invoke("sync_now")
      .then(function () {
        // The command returns as soon as the worker is nudged, deliberately: the button
        // must not hang the screen on a network round trip. Look again once it has had a
        // moment to try.
        setTimeout(refreshSync, 1200);
        setTimeout(refreshSync, 3000);
      })
      .catch(function (err) {
        status(errText(err));
      });
  }

  function saveEndpoint(event) {
    if (event) event.preventDefault();
    if (!invoke) return bridgeMissing("set_sync_endpoint");

    var button = $("endpoint-save");
    busy(button, "Saving…");
    setMsg("endpoint-msg", "Saving…", false);

    invoke("set_sync_endpoint", { endpoint: $("sync-endpoint").value })
      .then(function (saved) {
        idle(button);
        setMsg("endpoint-msg", saved ? "Saved." : "Cleared.", false);
        status(saved ? "Back office address saved." : "Back office address cleared.");
        setTimeout(refreshSync, 1200);
        setTimeout(refreshSync, 3000);
      })
      .catch(function (err) {
        idle(button);
        setMsg("endpoint-msg", errText(err), true);
      });
  }

  /* ------------------------------------------------- automatic or by hand */

  function saveAutoSync() {
    if (!invoke) return bridgeMissing("set_sync_auto");
    var box = $("auto-sync");
    var wanted = box.checked;
    box.disabled = true;

    invoke("set_sync_auto", { enabled: wanted })
      .then(function (view) {
        box.disabled = false;
        syncState = view;
        paintBadge(view);
        renderSyncPage(view);
        status(
          wanted
            ? "This till will sync on its own."
            : "This till will only sync when you press Sync Now."
        );
      })
      .catch(function (err) {
        box.disabled = false;
        // Put the switch back where it was: it has not taken effect, and a switch that
        // shows a state the till is not in is worse than one that refuses to move.
        box.checked = !wanted;
        status(errText(err));
      });
  }

  /* ----------------------------------------------------- this till's name */

  function renderNode(id) {
    var box = $("node-id");
    if (document.activeElement !== box) box.value = id || "";
  }

  function saveNode(event) {
    if (event) event.preventDefault();
    if (!invoke) return bridgeMissing("set_node_id");

    var button = $("node-save");
    busy(button, "Saving…");
    setMsg("node-msg", "Saving…", false);

    invoke("set_node_id", { id: $("node-id").value })
      .then(function (saved) {
        idle(button);
        renderNode(saved);
        setMsg("node-msg", "Saved. This till is now " + saved + ".", false);
        status("This till is now called " + saved + ".");
        refreshSync();
      })
      .catch(function (err) {
        idle(button);
        setMsg("node-msg", errText(err), true);
      });
  }

  /* ----------------------------------------------------- this till's series */

  /**
   * Draws the series block from what core reports.
   *
   * The sample number comes from core rather than being assembled here, for the same
   * reason no money is computed in JavaScript: there would then be two places that
   * decide what an invoice number looks like, and the screen would eventually promise a
   * shape the biller does not produce.
   */
  function renderSeries(view) {
    if (!view) return;
    var box = $("series-tag");
    // Do not fight somebody mid-edit.
    if (document.activeElement !== box) box.value = view.tag || "";
    box.maxLength = view.max_length;
    $("series-sample").textContent = view.sample;
    // How many this series can number before the sixteen-character limit closes it.
    $("series-capacity").textContent =
      "up to " + Number(view.capacity).toLocaleString("en-IN");
  }

  function refreshSeries() {
    if (!invoke) return;
    invoke("series_tag").then(renderSeries).catch(function () {
      // Silent: this is drawn as part of opening a screen, and a till that cannot read
      // its own setting has a louder problem that the status rows above already report.
    });
  }

  function saveSeries(event) {
    if (event) event.preventDefault();
    if (!invoke) return bridgeMissing("set_series_tag");

    var button = $("series-save");
    var wanted = $("series-tag").value.trim();
    var current = ($("series-sample").textContent || "").trim();

    // Changing a series does not renumber anything — it closes the old one and starts a
    // new count at 0001. That is legal and it is also the kind of thing somebody should
    // mean, so it is said plainly before it happens rather than explained afterwards.
    var changing = false;
    if (current && current !== "—") {
      var preview = wanted ? "RI-" + wanted.toUpperCase() + "-" : "RI-";
      changing = current.indexOf(preview) !== 0;
    }
    if (!changing) return runSaveSeries(button, wanted);
    askConfirm({
      title: "Change this till's invoice series?",
      message: "Invoices already issued keep their numbers — nothing is renumbered. The new " +
        "series starts again at 0001, and the old one is closed. Do this before the till " +
        "starts billing, not in the middle of a year, unless you mean to run two series.",
      ok: "Change series",
    }).then(function (yes) {
      if (yes) runSaveSeries(button, wanted);
    });
  }

  function runSaveSeries(button, wanted) {
    busy(button, "Saving…");
    setMsg("series-msg", "Saving…", false);

    invoke("set_series_tag", { tag: wanted })
      .then(function (view) {
        idle(button);
        renderSeries(view);
        setMsg(
          "series-msg",
          view.tag ? "Saved. This till now bills " + view.sample + "." : "Cleared.",
          false
        );
        status(view.tag ? "Invoice series set to " + view.tag + "." : "Invoice series cleared.");
      })
      .catch(function (err) {
        idle(button);
        setMsg("series-msg", errText(err), true);
      });
  }

  function saveToken(event) {
    if (event) event.preventDefault();
    if (!invoke) return bridgeMissing("set_sync_token");

    var box = $("sync-token");
    var button = $("token-save");
    busy(button, "Saving…");
    setMsg("token-msg", "Saving…", false);

    invoke("set_sync_token", { token: box.value })
      .then(function (view) {
        idle(button);
        // Cleared straight away. The value is stored; leaving it on screen only leaves a
        // credential sitting in a text box for whoever walks past the counter next.
        box.value = "";
        setMsg("token-msg", view.token_set ? "Saved." : "Cleared.", false);
        status(view.token_set ? "Token saved for this till." : "Token cleared.");
        syncState = view;
        paintBadge(view);
        renderSyncPage(view);
        setTimeout(refreshSync, 1500);
        setTimeout(refreshSync, 3500);
      })
      .catch(function (err) {
        idle(button);
        setMsg("token-msg", errText(err), true);
      });
  }

  function saveSigningSecret(event) {
    if (event) event.preventDefault();
    if (!invoke) return bridgeMissing("set_sync_signing_secret");

    var box = $("sync-signing-secret");
    var button = $("signing-save");
    busy(button, "Saving…");
    setMsg("signing-msg", "Saving…", false);

    invoke("set_sync_signing_secret", { secret: box.value })
      .then(function (view) {
        idle(button);
        // Cleared straight away, like the token: a secret left in a text box is a secret
        // anyone at the counter can read.
        box.value = "";
        setMsg("signing-msg", view.signing_set ? "Saved." : "Cleared.", false);
        status(view.signing_set ? "Signing secret saved for this till."
                                       : "Signing secret cleared.");
        syncState = view;
        paintBadge(view);
        renderSyncPage(view);
        setTimeout(refreshSync, 1500);
      })
      .catch(function (err) {
        idle(button);
        setMsg("signing-msg", errText(err), true);
      });
  }

  $("token-form").addEventListener("submit", saveToken);
  $("signing-form").addEventListener("submit", saveSigningSecret);
  $("sync-now").addEventListener("click", syncNow);
  $("endpoint-form").addEventListener("submit", saveEndpoint);
  $("series-form").addEventListener("submit", saveSeries);

  /* ---------------------------------------------------------------- company */

  var COMPANY_FIELDS = ["legal_name", "trade_name", "address", "phone", "email", "gstin",
    "pan", "state", "bank_name", "bank_account", "ifsc", "upi_id", "invoice_terms"];

  function refreshCompany() {
    if (!invoke || !user) return Promise.resolve(company);
    return invoke("company_profile")
      .then(function (view) {
        company = view;
        if (settingsPage === "company" && currentPane === "settings") renderCompany();
        return view;
      })
      .catch(function () {
        // Silent: a document drawn meanwhile names the till's last-known seller, and
        // the screen that needs this most — Settings › Company — says so when it loads.
        return company;
      });
  }

  /** Fills Settings › Company. Read-only for a cashier, and on a till the office runs. */
  function renderCompany() {
    var view = company || { profile: null, managed_by_office: false, home_state: "TN" };
    var p = view.profile || {};
    var select = $("co-state");
    if (!select.options.length) {
      select.innerHTML = '<option value="">Choose a state</option>' +
        Object.keys(GST_STATES)
          .sort(function (a, b) { return GST_STATES[a][0] < GST_STATES[b][0] ? -1 : 1; })
          .map(function (code) {
            return '<option value="' + code + '">' + escapeHtml(GST_STATES[code][0]) + "</option>";
          }).join("");
    }
    var form = $("company-form");
    var busy = form.contains(document.activeElement);
    COMPANY_FIELDS.forEach(function (key) {
      var el = $("co-" + key);
      // Do not fight somebody mid-edit.
      if (!busy) el.value = key === "state" ? canonicalState(p.state || (view.profile ? "" : view.home_state)) : p[key] || "";
    });
    var editable = isOwner() && !view.managed_by_office;
    Array.prototype.forEach.call(form.querySelectorAll("input, select, textarea"), function (el) {
      el.disabled = !editable;
    });
    $("company-save").hidden = !editable;
    $("co-office-note").hidden = !view.managed_by_office;
    $("co-empty-note").hidden = !!view.profile || view.managed_by_office;
    if (!busy) setMsg("company-msg", "", false);
  }

  function saveCompany(event) {
    if (event) event.preventDefault();
    if (!invoke) return bridgeMissing("save_company_profile");
    var profile = {};
    COMPANY_FIELDS.forEach(function (key) {
      var value = $("co-" + key).value.trim();
      profile[key] = value === "" ? null : value;
    });
    // Both are required by the command's shape; empty strings let core say which.
    profile.legal_name = profile.legal_name || "";
    profile.state = profile.state || "";
    var button = $("company-save");
    busy(button, "Saving…");
    setMsg("company-msg", "Saving…", false);
    invoke("save_company_profile", { profile: profile })
      .then(function (view) {
        idle(button);
        company = view;
        if (document.activeElement) document.activeElement.blur();
        renderCompany();
        setMsg("company-msg", "Saved. Every invoice from now on prints these details.", false);
        status("Company profile saved.");
      })
      .catch(function (err) {
        idle(button);
        setMsg("company-msg", errText(err), true);
      });
  }

  $("company-form").addEventListener("submit", saveCompany);

  $("node-form").addEventListener("submit", saveNode);
  $("auto-sync").addEventListener("change", saveAutoSync);
  // The badge is a shortcut to the page that explains it.
  $("conn-badge").addEventListener("click", function () {
    showPane("sync");
  });


  /* ----------------------------------------------------------------- credit notes */

  /** What is still creditable on the open invoice, as last loaded. */
  var creditable = [];

  /** Only an owner sees the action at all — and the command refuses anyone else. */
  function canIssueCredits() {
    return !!user && user.role === "owner";
  }

  /**
   * The credit notes already against the open invoice, and what they net it to.
   * Shown to everyone signed in: a cashier looking at a partly-returned invoice needs to
   * know, or the figure on their screen is wrong.
   */
  function loadCreditHistory(invoiceId) {
    if (!invoke) return;

    invoke("credit_history", { invoiceId: invoiceId })
      .then(function (history) {
        var notes = history.notes || [];
        $("credit-history").hidden = notes.length === 0;
        if (!notes.length) return;

        $("credit-list").innerHTML = notes
          .map(function (entry) {
            var note = entry.credit_note;
            var lines = entry.lines
              .map(function (line) {
                var source = lineLabel(line.item_id);
                return (
                  "<tr>" +
                  '<td class="sno-cell cell-id"></td>' +
                  "<td>" + escapeHtml(source.description) +
                  '<span class="block text-xs text-ink-3">' + escapeHtml(source.code) + "</span></td>" +
                  '<td class="num">' + countOf(line.qty) + "</td>" +
                  '<td class="num">' + rupees(line.rate) + "</td>" +
                  '<td class="num font-medium">' + rupees(line.line_total) + "</td>" +
                  "</tr>"
                );
              })
              .join("");
            return (
              '<div class="card">' +
              '<div class="card-head"><span>' + escapeHtml(note.credit_note_no) +
              ' <span class="font-normal text-ink-3">· ' + escapeHtml(shortDate(dateOnly(note.date))) +
              (entry.created_by ? " · " + escapeHtml(entry.created_by.display_name) : "") +
              '</span></span><span class="neg tnum">−' + rupees(note.grand_total) + "</span></div>" +
              '<p class="px-3 pt-2 text-ink-2">' + escapeHtml(note.reason) + "</p>" +
              '<div class="dt-wrap p-1"><table class="dt"><thead><tr>' +
              '<th class="sno-col cell-id"><span class="th">S.No</span></th>' +
              '<th><span class="th">Item</span></th><th class="num"><span class="th">Qty</span></th>' +
              '<th class="num"><span class="th">Rate</span></th>' +
              '<th class="num"><span class="th">Credited</span></th></tr></thead>' +
              "<tbody>" + lines + "</tbody></table></div></div>"
            );
          })
          .join("");

        // The figure that actually matters once corrections exist. Same collapsible
        // strip as every other totals block, so "Net after credits" reads where a grand
        // total reads everywhere else.
        var net = history.net;
        renderSummary($("credit-net"), "Net after credits", net.net_total, [
          ["Invoice total", rupees(openDetail.invoice.grand_total), false],
          ["Credited", "−" + rupees(net.credited_total), true],
        ]);
      })
      .catch(function (err) {
        status("credit_history failed: " + errText(err));
      });
  }

  /**
   * A collapsible summary of already-formatted figures.
   *
   * [`renderTotals`] is for an invoice's GST breakdown, which knows its own field names.
   * This is the same strip for anything else that ends in one headline number — the
   * credit-note net today, a statement total tomorrow — so every page collapses the same
   * way rather than each growing its own.
   */
  function renderSummary(el, label, headline, rows) {
    // The web's summary list, as on the bill: each figure, then the headline last.
    el.innerHTML =
      '<dl class="divide-y divide-line border-y border-line tnum">' +
      rows
        .map(function (entry) {
          return '<div class="flex items-baseline justify-between gap-6 py-3"><dt class="text-ink-2">' +
            escapeHtml(entry[0]) + "</dt><dd" + (entry[2] ? ' class="neg"' : "") + ">" +
            escapeHtml(entry[1]) + "</dd></div>";
        })
        .join("") +
      '<div class="flex items-baseline justify-between gap-6 py-3"><dt class="font-medium">' +
      escapeHtml(label) + '</dt><dd class="text-base font-semibold">' + rupees(headline) +
      "</dd></div></dl>";
  }

  /** Item code and description for a credited line, from the invoice on screen. */
  function lineLabel(itemId) {
    var entries = openDetail && openDetail.lines ? openDetail.lines : [];
    for (var i = 0; i < entries.length; i += 1) {
      if (entries[i].line && entries[i].line.item_id === itemId) {
        return { code: entries[i].item_code, description: entries[i].description };
      }
    }
    return { code: "#" + itemId, description: "" };
  }

  /** Draws the form from what is still creditable. */
  function openCreditForm() {
    if (!invoke || !openDetail) return;

    invoke("creditable_lines", { invoiceId: openDetail.invoice.id })
      .then(function (lines) {
        creditable = lines;

        var anyLeft = lines.some(function (l) {
          return l.creditable_qty > 0;
        });
        if (!anyLeft) {
          status("Every line on this invoice has already been credited in full.");
          return;
        }

        $("credit-lines").innerHTML = lines
          .map(function (line, index) {
            var spent = line.creditable_qty <= 0;
            return (
              "<tr>" +
              '<td class="whitespace-nowrap font-medium">' + escapeHtml(line.item_code) + "</td>" +
              "<td>" + escapeHtml(line.description) + "</td>" +
              '<td class="num">' + countOf(line.billed_qty) + "</td>" +
              '<td class="num text-ink-2">' + countOf(line.credited_qty) + "</td>" +
              "<td>" +
              '<input type="number" min="0" step="any" value="0" data-credit="' + index +
              '" max="' + line.creditable_qty + '"' + (spent ? " disabled" : "") +
              ' aria-label="Quantity to credit for ' + escapeHtml(line.item_code) + '"' +
              ' class="input input-sm w-full text-right tnum" />' +
              "</td></tr>"
            );
          })
          .join("");

        $("credit-reason").value = "";
        setMsg("credit-msg", "", false);
        $("credit-form").hidden = false;
        $("d-credit").hidden = true;
        $("credit-reason").focus();
      })
      .catch(function (err) {
        status(errText(err));
      });
  }

  function closeCreditForm() {
    $("credit-form").hidden = true;
    $("d-credit").hidden = !canIssueCredits();
  }

  function submitCreditNote(event) {
    if (event) event.preventDefault();
    if (!invoke || !openDetail) return bridgeMissing("create_credit_note");

    var reason = $("credit-reason").value.trim();
    if (!reason) return setMsg("credit-msg", "Enter a reason for the credit.", true);

    var lines = [];
    var bad = null;
    Array.prototype.forEach.call(
      $("credit-lines").querySelectorAll("input[data-credit]"),
      function (input) {
        var source = creditable[Number(input.dataset.credit)];
        var qty = parseFloat(input.value);
        if (!isFinite(qty) || qty <= 0) return;
        if (qty > source.creditable_qty) {
          bad =
            "Cannot credit " + money(qty) + " of " + source.item_code + " — only " +
            money(source.creditable_qty) + " remain.";
          return;
        }
        lines.push({ invoice_line_id: source.invoice_line_id, qty: qty });
      }
    );

    if (bad) return setMsg("credit-msg", bad, true);
    if (!lines.length) {
      return setMsg("credit-msg", "Enter a quantity to credit on at least one line.", true);
    }

    var button = $("credit-save");
    busy(button, "Issuing…");
    setMsg("credit-msg", "Issuing…", false);

    invoke("create_credit_note", {
      note: {
        original_invoice_id: openDetail.invoice.id,
        reason: reason,
        lines: lines,
      },
    })
      .then(function (note) {
        idle(button);
        closeCreditForm();
        loadCreditHistory(openDetail.invoice.id);
        // The invoice itself has not changed, so only the credits need redrawing.
        status("Issued " + note.credit_note_no + " for " + rupees(note.grand_total) + ".");
      })
      .catch(function (err) {
        idle(button);
        setMsg("credit-msg", errText(err), true);
      });
  }

  $("d-credit").addEventListener("click", openCreditForm);
  $("credit-cancel").addEventListener("click", closeCreditForm);
  $("credit-form").addEventListener("submit", submitCreditNote);

  /* ----------------------------------------------------------------- wiring */

  $("search-btn").addEventListener("click", searchCustomer);
  $("mobile-input").addEventListener("keydown", function (event) {
    if (event.key === "Enter") searchCustomer();
  });

  $("customer-detach").addEventListener("click", detachCustomer);
  $("nc-open").addEventListener("click", function () {
    showNewCustomer($("mobile-input").value.trim());
  });
  $("nc-save").addEventListener("click", createCustomer);
  $("nc-cancel").addEventListener("click", function () {
    hideNewCustomer();
    // Back to the search, not to an empty section: they still have a sale to bill.
    renderCustomer();
    $("mobile-input").focus();
    status("New customer cancelled.");
  });

  $("print-lock").addEventListener("click", printAndLock);
  $("new-txn").addEventListener("click", newTransaction);
  document.addEventListener("keydown", function (event) {
    if (event.key === "F5") {
      event.preventDefault(); // never let F5 reload the shell mid-transaction
      if ($("login-screen").hidden) printAndLock();
    }
  });

  renderCustomer();
  renderRows();
  loadTheme();
  // Every password field in the app gets a show/hide eye from here — the login screen,
  // first-run setup and Add User alike. A future one gets it by existing.
  UI.enhancePasswordFields();
  bootstrap();
})();
