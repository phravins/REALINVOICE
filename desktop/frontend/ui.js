/*
 * The console's shared component layer — the counterpart to the Back-Office Web's
 * shared_components.ex, and the reason every table, badge and form control in this app
 * looks the same as every other one.
 *
 * HEEx has function components; plain JS does not, so this is the nearest honest
 * equivalent: the class strings live in one place as named constants, and the handful of
 * markup shapes used on more than one screen are functions returning HTML. A pane that
 * wants a table asks for `UI.tableHead()`, not for a remembered pile of utility classes.
 *
 * The constants are copied from QuantumBilling's shared_components.ex deliberately. When
 * one changes there it should change here — that is the whole point of porting them by
 * name rather than by eye.
 *
 * Tailwind can only emit classes it can literally see, and it scans this file. So every
 * class name here must appear as a complete literal string: never "badge-" + kind.
 */
var UI = (function () {
  "use strict";

  /* ------------------------------------------------------------------ controls */

  var FORM_CONTROL_BASE =
    "w-full rounded-field border border-line bg-surface px-3 text-sm " +
    "text-ink placeholder:text-ink-4 focus:outline-none " +
    "focus:border-base-content/30 focus:ring-2 focus:ring-base-content/10 " +
    "disabled:bg-base-200 disabled:text-ink-2";

  var C = {
    /** The solid call-to-action in a page header. */
    actionButton:
      "inline-flex h-9 items-center gap-2 rounded-field bg-primary px-3.5 text-sm " +
      "font-medium text-primary-content transition-colors hover:bg-primary/90",

    /** Its outlined companion, for toolbar controls. */
    secondaryButton:
      "inline-flex h-9 items-center gap-2 rounded-field border border-line " +
      "bg-surface px-3 text-sm text-ink-2 transition-colors " +
      "hover:bg-base-200 hover:text-ink",

    /** A size down from the header buttons: these repeat above every list. */
    filterButton:
      "inline-flex h-8 items-center gap-1.5 rounded-field border border-line " +
      "bg-surface px-2.5 text-xs text-ink-2 transition-colors " +
      "hover:bg-base-200 hover:text-ink",

    /** The search field beside it; leaves room for a leading icon. */
    filterInput:
      "h-8 w-full rounded-field border border-line bg-surface pl-8 pr-3 text-xs " +
      "placeholder:text-ink-3 focus:outline-none focus:ring-2 " +
      "focus:ring-base-content/10",

    /** The small icon-only button used inside table rows. */
    rowAction:
      "flex size-7 items-center justify-center rounded-field text-ink-3 " +
      "transition-colors hover:bg-base-200 hover:text-ink",

    formInput: "h-9 " + FORM_CONTROL_BASE,
    formSelect: "h-9 appearance-none pr-8 " + FORM_CONTROL_BASE,
    formError: "border-error focus:border-error focus:ring-error/15",

    /** A panel: bordered, faintly shadowed, on the page's own darker ground. */
    card: "rounded-box border border-line bg-surface shadow-sm p-4",

    /** A page title and the line under it. */
    pageTitle: "text-xl font-semibold tracking-tight",
    pageSubtitle: "mt-1 text-sm text-ink-2",

    /** The uppercase micro label: sidebar sections, table headers, field captions. */
    microLabel: "text-2xs font-medium uppercase tracking-wider text-ink-4",

    /** The circular initials chip. */
    avatar: "flex size-7 items-center justify-center rounded-full text-2xs font-semibold",

    /* `[&>th]:py-1.5` sets the header's height from here rather than cell by cell:
       daisyUI's own padding is most of the row's height on a row of 10px labels, and the
       arbitrary variant outranks it because daisyUI wraps its rules in `:where()`. */
    tableHead:
      "border-b border-line text-xs font-semibold uppercase tracking-wider " +
      "text-ink-2 [&>th]:py-1.5",

    tableRow: "border-b border-line text-sm last:border-0 hover:bg-base-200/60",
  };

  /* -------------------------------------------------------------------- escaping */

  /** Everything below interpolates through this. Customer names are user input. */
  function esc(value) {
    return String(value === null || value === undefined ? "" : value).replace(
      /[&<>"']/g,
      function (ch) {
        return {
          "&": "&amp;",
          "<": "&lt;",
          ">": "&gt;",
          '"': "&quot;",
          "'": "&#39;",
        }[ch];
      }
    );
  }

  /* ------------------------------------------------------------------- fragments */

  /**
   * A status pill. `tone` picks from a fixed set rather than being interpolated into a
   * class name, so Tailwind can see every variant this app can produce.
   */
  function badge(text, tone) {
    var tones = {
      neutral: "bg-base-200 text-ink-2",
      success: "bg-success/15 text-success",
      warning: "bg-warning/15 text-warning",
      error: "bg-error/15 text-error",
      info: "bg-info/15 text-info",
    };
    var cls = tones[tone] || tones.neutral;
    return (
      '<span class="inline-flex items-center gap-1 rounded-field px-2 py-0.5 ' +
      'text-2xs font-medium ' +
      cls +
      '">' +
      esc(text) +
      "</span>"
    );
  }

  /**
   * A label/value row pair, as used by About and Users. Returns the `<dt><dd>` for one
   * row; the caller supplies the surrounding `<dl>` so a list of them is one string.
   * `valueHtml` is inserted raw, for the rare row that carries a badge — callers passing
   * user data must escape it themselves.
   */
  function row(label, value, valueHtml) {
    return (
      '<dt class="border-t border-line py-3 text-sm text-ink-2">' +
      esc(label) +
      '</dt><dd class="border-t border-line py-3 text-sm text-ink ' +
      'break-words">' +
      (valueHtml ? valueHtml : esc(value)) +
      "</dd>"
    );
  }

  /** The `<dl>` wrapper for `row()`. First row's border is suppressed by the caller. */
  function rows(inner, extraClass) {
    return (
      '<dl class="grid grid-cols-[minmax(140px,220px)_1fr] ' +
      '[&>dt:first-of-type]:border-t-0 [&>dt:first-of-type+dd]:border-t-0 ' +
      (extraClass || "") +
      '">' +
      inner +
      "</dl>"
    );
  }

  /**
   * The friendly empty state: an icon, a line saying what is missing, and a line saying
   * what to do about it. Never a bare "No results".
   */
  function emptyState(icon, title, hint) {
    return (
      '<div class="flex flex-1 flex-col items-center justify-center gap-2 px-4 py-12 ' +
      'text-center">' +
      '<span class="' +
      esc(icon) +
      ' size-8 text-ink-4"></span>' +
      '<p class="text-sm font-medium text-ink">' +
      esc(title) +
      "</p>" +
      (hint ? '<p class="text-xs text-ink-2">' + hint + "</p>" : "") +
      "</div>"
    );
  }


  /* ---------------------------------------------------------------------- charts

     Ported from the Back-Office Web's dashboard_components.ex. Hand-written SVG and
     divs, no charting library: these inherit the app's own tokens, which is why they do
     not look bolted on, and it is one fewer dependency on a machine that must keep
     billing with no network.

     Every tone below is written out in full for the same reason the Elixir version does
     it: Tailwind scans source text, so a class built as "stroke-" + tone is never
     emitted and the ring renders blank. */

  // The web's chart palette (chart-1 … chart-5 in its app.css), written out in full:
  // Tailwind only emits a class it can read whole in the source.
  var FILL = ["bg-chart-1", "bg-chart-2", "bg-chart-3", "bg-chart-4", "bg-chart-5"];
  var STROKE = ["stroke-chart-1", "stroke-chart-2", "stroke-chart-3", "stroke-chart-4", "stroke-chart-5"];

  /** "₹3,540.00" -> "₹3.54K", the web's compact money for chart axes and donut centres. */
  function compact(value) {
    var n = Number(value) || 0;
    var abs = Math.abs(n);
    if (abs >= 1e7) return "₹" + (n / 1e7).toFixed(2).replace(/\.?0+$/, "") + "Cr";
    if (abs >= 1e5) return "₹" + (n / 1e5).toFixed(2).replace(/\.?0+$/, "") + "L";
    if (abs >= 1e3) return "₹" + (n / 1e3).toFixed(2).replace(/\.?0+$/, "") + "K";
    return "₹" + Math.round(n);
  }

  /** A round number at or above `value`, so gridlines land on readable figures. */
  function niceMax(value) {
    if (!(value > 0)) return 100;
    var magnitude = Math.pow(10, Math.floor(Math.log10(value)));
    var steps = [1, 2, 2.5, 4, 5, 10];
    for (var i = 0; i < steps.length; i += 1) {
      if (steps[i] * magnitude >= value) return steps[i] * magnitude;
    }
    return 10 * magnitude;
  }

  /** The web's KPI sparkline: one polyline across the card's foot. */
  function sparkline(values) {
    if (!values || values.length < 2) return "";
    var max = Math.max.apply(null, values.concat([0]));
    var step = 100 / (values.length - 1);
    var points = values
      .map(function (v, i) {
        var y = max > 0 ? 28 - (v / max) * 26 : 28;
        return (i * step).toFixed(2) + "," + y.toFixed(1);
      })
      .join(" ");
    return (
      '<div class="mt-3"><svg viewBox="0 0 100 30" preserveAspectRatio="none" class="h-8 w-full" ' +
      'aria-hidden="true"><polyline points="' + points + '" fill="none" class="stroke-chart-1" ' +
      'stroke-width="2" stroke-linecap="round" stroke-linejoin="round" ' +
      'vector-effect="non-scaling-stroke"></polyline></svg></div>'
    );
  }

  /** `<.stat>`: a label, a figure, a line under it, and optionally a sparkline. */
  function statCard(icon, label, value, note, spark) {
    return (
      '<div class="stat flex flex-col">' +
      '<p class="stat-label">' + (icon ? '<span class="' + esc(icon) + '" aria-hidden="true"></span>' : "") +
      esc(label) + "</p>" +
      '<p class="stat-value">' + esc(value) + "</p>" +
      (note ? '<p class="mt-0.5 text-xs text-ink-3">' + esc(note) + "</p>" : "") +
      (spark || "") +
      "</div>"
    );
  }

  /** A dashboard card: `.card` with the web's two-line head. */
  function card(title, sub, body, id) {
    return (
      '<section class="card min-w-0"' + (id ? ' id="' + esc(id) + '"' : "") + ">" +
      '<header class="card-head flex-col items-start justify-center gap-0 py-2">' +
      "<h2>" + esc(title) + "</h2>" +
      (sub ? '<p class="text-xs font-normal text-ink-3">' + esc(sub) + "</p>" : "") +
      "</header>" +
      '<div class="overflow-x-clip p-3 sm:p-4">' + body + "</div></section>"
    );
  }

  /**
   * The web's daily revenue chart: y-axis labels, dashed gridlines, one bar a day, and
   * the day's figures in a tooltip on hover. `days` is `[{label, date, value, sub}]`.
   */
  function barChart(days) {
    if (!days.length) return "";
    var peak = days.reduce(function (acc, d) { return Math.max(acc, d.value); }, 0);
    var max = niceMax(peak);
    var ticks = [0, 25, 50, 75, 100];

    var axis = ticks
      .map(function (pct) {
        return '<span class="absolute right-0 -translate-y-1/2" style="bottom: ' + pct + '%">' +
          esc(compact((max * pct) / 100)) + "</span>";
      })
      .join("");
    var grid = ticks
      .map(function (pct) {
        return '<div class="absolute inset-x-0 border-t ' +
          (pct === 0 ? "border-line" : "border-line/50 border-dashed") +
          '" style="bottom: ' + pct + '%"></div>';
      })
      .join("");
    var bars = days
      .map(function (d, i) {
        var h = max > 0 ? Math.max((d.value / max) * 100, d.value > 0 ? 0.5 : 0) : 0;
        var side = i < days.length / 2 ? "left-0" : "right-0";
        return (
          '<div class="chart-mark group relative flex h-full min-w-0 flex-1 items-end justify-center">' +
          '<div class="relative w-full max-w-7 rounded-t-[4px] bg-chart-1" style="height: ' + h.toFixed(1) + '%"></div>' +
          '<div class="pointer-events-none absolute bottom-full z-10 mb-1 hidden w-max rounded-[var(--ta-radius-md)] ' +
          "border border-line bg-surface px-2.5 py-1.5 text-xs text-ink shadow-[var(--shadow-pop)] " +
          "group-hover:block " + side + '">' +
          '<p class="font-medium">' + esc(d.date) + "</p>" +
          '<p class="tnum">Net ' + esc(d.display) + "</p>" +
          '<p class="text-ink-2">' + esc(d.sub) + "</p></div></div>"
        );
      })
      .join("");
    // At most eight labels under the bars, evenly spaced, so they never collide.
    var every = Math.max(1, Math.ceil(days.length / 8));
    var labels = days
      .map(function (d, i) {
        // The last day is always labelled; a regular label too close to it is dropped
        // rather than printed on top of it.
        var last = days.length - 1;
        var show = i === last || (i % every === 0 && last - i >= every);
        return '<span class="min-w-0 flex-1 overflow-visible whitespace-nowrap text-center">' +
          (show ? esc(d.label) : "") + "</span>";
      })
      .join("");

    return (
      '<div class="w-full" role="img" aria-label="Daily net revenue">' +
      '<div class="flex gap-2">' +
      '<div class="relative w-12 shrink-0 text-right text-2xs text-ink-4 tnum" style="height: 200px">' + axis + "</div>" +
      '<div class="relative min-w-0 flex-1" style="height: 200px">' + grid +
      '<div class="chart-marks absolute inset-0 flex items-end gap-[2px]">' + bars + "</div></div></div>" +
      '<div class="ml-14 mt-2 flex gap-[2px] text-2xs text-ink-4">' + labels + "</div></div>"
    );
  }

  /** The web's donut: a ring of `[{label, value, display}]`, the total in the middle. */
  function donutChart(segments, centreValue, centreLabel) {
    var total = segments.reduce(function (acc, seg) { return acc + seg.value; }, 0);
    if (total <= 0) return "";
    var offset = 0;
    var rings = '<circle cx="21" cy="21" r="15.9155" fill="none" class="stroke-muted" stroke-width="5"></circle>';
    var legend = "";
    segments.forEach(function (seg, i) {
      var pct = (seg.value / total) * 100;
      rings +=
        '<circle cx="21" cy="21" r="15.9155" fill="none" class="chart-mark ' + STROKE[i % 5] +
        '" stroke-width="5" stroke-dasharray="' + pct.toFixed(3) + " " + (100 - pct).toFixed(3) +
        '" stroke-dashoffset="' + (-offset).toFixed(3) + '"><title>' + esc(seg.label) + ": " +
        esc(seg.display) + " (" + Math.round(pct) + "%)</title></circle>";
      legend +=
        '<li class="flex items-center gap-2">' +
        '<span class="size-2.5 shrink-0 rounded-[3px] ' + FILL[i % 5] + '"></span>' +
        '<span class="min-w-0 flex-1 truncate">' + esc(seg.label) + "</span>" +
        '<span class="tnum text-ink-2">' + Math.round(pct) + "%</span>" +
        '<span class="w-24 text-right font-medium tnum">' + esc(compact(seg.value)) + "</span></li>";
      offset += pct;
    });
    return (
      '<div class="flex flex-col items-center gap-5 sm:flex-row sm:items-center">' +
      '<div class="relative size-36 shrink-0">' +
      '<svg viewBox="0 0 42 42" class="size-full -rotate-90">' + rings + "</svg>" +
      '<div class="absolute inset-0 flex flex-col items-center justify-center text-center">' +
      '<span class="text-sm font-semibold tnum">' + esc(centreValue) + "</span>" +
      '<span class="text-2xs text-ink-3">' + esc(centreLabel) + "</span></div></div>" +
      '<ul class="w-full min-w-0 flex-1 space-y-1.5 text-sm">' + legend + "</ul></div>"
    );
  }

  /** The web's ranked list with a bar under each row (top customers, revenue by desk). */
  function barList(rows) {
    var peak = rows.reduce(function (acc, r) { return Math.max(acc, r.value); }, 0);
    return (
      '<ul class="space-y-3">' +
      rows
        .map(function (r) {
          var w = peak > 0 ? (r.value / peak) * 100 : 0;
          return (
            '<li class="space-y-1"><div class="flex items-baseline justify-between gap-3 text-sm">' +
            '<span class="min-w-0 truncate">' + esc(r.label) +
            (r.sub ? '<span class="ml-1.5 text-xs text-ink-3">' + esc(r.sub) + "</span>" : "") +
            "</span>" +
            '<span class="shrink-0 font-medium tnum">' + esc(r.display) + "</span></div>" +
            '<div class="h-1.5 w-full overflow-hidden rounded-full bg-muted">' +
            '<div class="h-full rounded-full bg-chart-1" style="width: ' + w.toFixed(1) + '%"></div>' +
            "</div></li>"
          );
        })
        .join("") +
      "</ul>"
    );
  }

  /** The web's Output GST: one stacked bar of `[{label, value, display}]` and a key. */
  function stackBar(parts) {
    var total = parts.reduce(function (acc, p) { return acc + p.value; }, 0);
    return (
      '<div class="space-y-3">' +
      '<div class="chart-marks flex h-3 w-full gap-[2px] overflow-hidden rounded-[4px] bg-muted">' +
      parts
        .map(function (p, i) {
          var w = total > 0 ? (p.value / total) * 100 : 0;
          return w > 0
            ? '<div class="chart-mark h-full first:rounded-l-[4px] last:rounded-r-[4px] ' + FILL[i % 5] +
              '" style="width: ' + w.toFixed(1) + '%" title="' + esc(p.label + ": " + p.display) + '"></div>'
            : "";
        })
        .join("") +
      "</div>" +
      '<ul class="grid gap-1.5 text-sm sm:grid-cols-3">' +
      parts
        .map(function (p, i) {
          return '<li class="flex items-center gap-2"><span class="size-2.5 shrink-0 rounded-[3px] ' +
            FILL[i % 5] + '"></span><span class="whitespace-nowrap text-ink-2">' + esc(p.label) + "</span>" +
            '<span class="ml-auto font-medium tnum sm:ml-1">' + esc(p.display) + "</span></li>";
        })
        .join("") +
      "</ul></div>"
    );
  }

  /* ------------------------------------------------------------ password fields

     One implementation, applied to every password input in the app by walking the DOM.
     Deliberately not a snippet to paste per screen: a future password field should get
     this by existing, not by somebody remembering. */

  /**
   * Gives every `input[type=password]` on the page a show/hide eye, once.
   *
   * Safe to call repeatedly — already-wrapped inputs are skipped — so a screen that
   * renders its fields later can simply call it again.
   */
  function enhancePasswordFields(root) {
    var scope = root || document;
    var inputs = scope.querySelectorAll('input[type="password"]:not([data-eye])');

    Array.prototype.forEach.call(inputs, function (input) {
      input.dataset.eye = "on";

      // The input keeps its own classes; the wrapper only positions the button, so a
      // field styled differently on one screen still looks like itself.
      var wrap = document.createElement("div");
      wrap.className = "relative w-full";
      input.parentNode.insertBefore(wrap, input);
      wrap.appendChild(input);

      // Room for the button, so a long password does not run underneath it.
      input.classList.add("pr-10");

      var button = document.createElement("button");
      button.type = "button";
      button.tabIndex = -1; // Tab should go from the password to the submit, not here.
      button.className =
        "absolute inset-y-0 right-0 flex w-10 items-center justify-center " +
        "rounded-r-field text-ink-3 transition-colors " +
        "hover:text-ink focus-visible:text-ink";

      var icon = document.createElement("span");
      icon.className = "hero-eye size-4";
      icon.setAttribute("aria-hidden", "true");
      button.appendChild(icon);

      function paint(shown) {
        // Hidden is the default, and the icon shows what clicking will do next.
        icon.className = shown ? "hero-eye-slash size-4" : "hero-eye size-4";
        button.setAttribute("aria-label", shown ? "Hide password" : "Show password");
        button.title = shown ? "Hide password" : "Show password";
        button.setAttribute("aria-pressed", shown ? "true" : "false");
      }

      paint(false);

      button.addEventListener("click", function () {
        var shown = input.type === "text";
        input.type = shown ? "password" : "text";
        paint(!shown);
        // Put the caret back where it was: revealing a password to check a typo and
        // landing at the start of the field is worse than not revealing it.
        var at = input.value.length;
        input.focus();
        try {
          input.setSelectionRange(at, at);
        } catch (err) {
          // Some input types refuse setSelectionRange; focus alone is fine.
        }
      });

      wrap.appendChild(button);
    });
  }

  /** A keyboard key, as shown in the shortcut bar and the empty states. */
  function kbd(key) {
    return (
      '<kbd class="rounded-field border border-line bg-base-200 px-1.5 py-0.5 ' +
      'font-mono text-2xs text-ink-2">' +
      esc(key) +
      "</kbd>"
    );
  }

  /* ---------------------------------------------------------------------- toast */

  /**
   * A transient note in the corner.
   *
   * For things that happened *to* the screen rather than because somebody pressed a
   * button — the rates on a half-built bill changing when a customer is attached, say.
   * A total that changes silently is how a counter argues with a customer about a
   * printed bill, so the change announces itself and then gets out of the way.
   */
  function toast(message, tone) {
    var host = document.getElementById("toast-host");
    if (!host) return;

    var tones = {
      neutral: "border-line bg-surface text-ink",
      info: "border-info/40 bg-info/10 text-ink",
      success: "border-success/40 bg-success/10 text-ink",
    };

    var note = document.createElement("div");
    note.className =
      "pointer-events-auto flex items-center gap-2 rounded-box border px-3 py-2 " +
      "text-sm shadow-sm transition-opacity duration-300 " +
      (tones[tone] || tones.neutral);
    note.setAttribute("role", "status");
    note.textContent = message;
    host.appendChild(note);

    window.setTimeout(function () {
      note.classList.add("opacity-0");
      window.setTimeout(function () {
        if (note.parentNode) note.parentNode.removeChild(note);
      }, 300);
    }, 4000);
  }

  return {
    c: C,
    esc: esc,
    toast: toast,
    badge: badge,
    row: row,
    rows: rows,
    emptyState: emptyState,
    kbd: kbd,
    enhancePasswordFields: enhancePasswordFields,
    barChart: barChart,
    donutChart: donutChart,
    statCard: statCard,
    sparkline: sparkline,
    card: card,
    barList: barList,
    stackBar: stackBar,
    compact: compact,
  };
})();
