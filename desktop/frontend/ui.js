/*
 * The console's ports of RealInvoice Web's components (core_components.ex and the
 * dashboard's charts): the same markup, built from the same kit classes, so a chart or a
 * toast here is the web's chart or toast. Plain JS has no function components; these are
 * the nearest honest equivalent — functions returning HTML.
 *
 * Tailwind can only emit classes it can literally see, and it scans this file. So every
 * class name here must appear as a complete literal string: never "bg-chart-" + n.
 */
var UI = (function () {
  "use strict";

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

  /**
   * The web's owner-summary card: a question, its figure, and a hint, opening where the
   * figure comes from. `{id, icon, label, value, hint, link: {attr, value}, tone}` with
   * `tone` "primary" or "attention" as the web marks them.
   */
  function question(q) {
    var tone = q.tone === "primary" ? " border-brand/40 bg-brand-soft"
      : q.tone === "attention" ? " border-warn/50" : "";
    var tag = q.link ? "button" : "div";
    return (
      "<" + tag + ' id="' + esc(q.id) + '" class="stat block w-full text-left transition-colors' +
      (q.link ? " hover:bg-subtle" : "") + tone + '"' +
      (q.link ? ' type="button" ' + esc(q.link.attr) + '="' + esc(q.link.value) + '"' : "") + ">" +
      '<p class="stat-label">' + (q.icon ? '<span class="' + esc(q.icon) + '" aria-hidden="true"></span>' : "") +
      esc(q.label) + "</p>" +
      '<p class="stat-value text-base">' + esc(q.value) + "</p>" +
      (q.hint ? '<p class="text-xs text-ink-3">' + esc(q.hint) + "</p>" : "") +
      "</" + tag + ">"
    );
  }

  /**
   * The web's KPI card: label with its trend tag against the previous period, the figure,
   * a hint, and a sparkline. `delta` is `{dir, text}` or null.
   */
  function kpi(k) {
    var d = k.delta;
    var tag = d
      ? '<span class="tag ' + (d.dir === "up" ? "tag-green" : d.dir === "down" ? "tag-red" : "tag-gray") +
        '" title="Against the previous period of the same length">' +
        (d.dir === "up" ? '<span class="hero-arrow-up-right size-3" aria-hidden="true"></span>'
          : d.dir === "down" ? '<span class="hero-arrow-down-right size-3" aria-hidden="true"></span>' : "") +
        esc(d.text) + "</span>"
      : "";
    return (
      '<div id="' + esc(k.id) + '" class="stat flex flex-col">' +
      '<div class="flex items-start justify-between gap-2"><p class="stat-label">' + esc(k.label) + "</p>" +
      tag + "</div>" +
      '<p class="stat-value">' + esc(k.value) + "</p>" +
      (k.hint ? '<p class="mt-0.5 text-xs text-ink-3">' + esc(k.hint) + "</p>" : "") +
      (k.spark || "") +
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
   * the day's figures in a tooltip on hover. `days` is `[{label, date, value, display, sub}]`,
   * with `gross`/`grossDisplay`/`creditedDisplay` for a day that had credit notes: as on
   * the web, a pale column behind the bar shows what was billed before them.
   */
  function barChart(days) {
    if (!days.length) return "";
    // A signed scale: a day whose credit notes outweigh its invoices nets negative, and
    // that is true and worth seeing, so it is drawn below a zero line rather than clamped
    // to nothing. With no negative day the chart is exactly the all-positive one.
    var peak = days.reduce(function (acc, d) { return Math.max(acc, d.value, d.gross || 0); }, 0);
    var trough = days.reduce(function (acc, d) { return Math.min(acc, d.value); }, 0);
    var top = peak > 0 || trough >= 0 ? niceMax(peak) : 0;
    var bottom = trough < 0 ? -niceMax(-trough) : 0;
    var range = top - bottom;
    var zero = (-bottom / range) * 100;
    var ticks = [0, 25, 50, 75, 100];

    var axis = ticks
      .map(function (pct) {
        return '<span class="absolute right-0 -translate-y-1/2" style="bottom: ' + pct + '%">' +
          esc(compact(bottom + (range * pct) / 100)) + "</span>";
      })
      .join("");
    var grid = ticks
      .map(function (pct) {
        return '<div class="absolute inset-x-0 border-t ' +
          (pct === 0 ? "border-line" : "border-line/50 border-dashed") +
          '" style="bottom: ' + pct + '%"></div>';
      })
      .join("") +
      (bottom < 0
        ? '<div class="absolute inset-x-0 border-t border-line" style="bottom: ' + zero.toFixed(1) + '%"></div>'
        : "");
    var bars = days
      .map(function (d, i) {
        var size = Math.abs(d.value) / range * 100;
        var h = d.value !== 0 ? Math.max(size, 0.5) : 0;
        var below = d.value < 0;
        var place = below
          ? "bottom: " + (zero - h).toFixed(1) + "%; height: " + h.toFixed(1) + "%"
          : "bottom: " + zero.toFixed(1) + "%; height: " + h.toFixed(1) + "%";
        var side = i < days.length / 2 ? "left-0" : "right-0";
        var credited = d.gross != null && d.gross > d.value;
        var pale = credited && d.gross > 0
          ? '<div class="chart-gross absolute inset-x-0 mx-auto w-full max-w-7 rounded-t-[4px] bg-chart-1/20" ' +
            'style="bottom: ' + zero.toFixed(1) + "%; height: " + (d.gross / range * 100).toFixed(1) + '%"></div>'
          : "";
        return (
          '<div class="chart-mark group relative flex h-full min-w-0 flex-1 items-end justify-center">' +
          pale +
          '<div class="absolute inset-x-0 mx-auto w-full max-w-7 ' +
          (below ? "rounded-b-[4px] bg-destructive/60" : "rounded-t-[4px] bg-chart-1") +
          '" style="' + place + '"></div>' +
          '<div class="pointer-events-none absolute bottom-full z-10 mb-1 hidden w-max rounded-[var(--ta-radius-md)] ' +
          "border border-line bg-surface px-2.5 py-1.5 text-xs text-ink shadow-[var(--shadow-pop)] " +
          "group-hover:block " + side + '">' +
          '<p class="font-medium">' + esc(d.date) + "</p>" +
          '<p class="tnum">Net ' + esc(d.display) + "</p>" +
          (credited
            ? '<p class="text-ink-2 tnum">Billed ' + esc(d.grossDisplay) + " · credited " +
              esc(d.creditedDisplay) + "</p>"
            : "") +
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
  function barList(rows, empty) {
    if (!rows.length && empty) return '<ul class="space-y-3"><li class="text-sm text-ink-3">' + esc(empty) + "</li></ul>";
    var peak = rows.reduce(function (acc, r) { return Math.max(acc, r.value); }, 0);
    return (
      '<ul class="space-y-3">' +
      rows
        .map(function (r) {
          var w = peak > 0 ? (Math.max(r.value, 0) / peak) * 100 : 0;
          // `link` is `{attr, value}`: the row's name opens what it names, as the web's does.
          var name = r.link
            ? '<button type="button" class="hover:underline" ' + esc(r.link.attr) + '="' +
              esc(r.link.value) + '">' + esc(r.label) + "</button>"
            : esc(r.label);
          return (
            '<li class="space-y-1"><div class="flex items-baseline justify-between gap-3 text-sm">' +
            '<span class="min-w-0 truncate">' + name +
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
      '<ul class="flex flex-wrap gap-x-6 gap-y-1.5 text-sm">' +
      parts
        .map(function (p, i) {
          return '<li class="flex items-center gap-2"><span class="size-2.5 shrink-0 rounded-[3px] ' +
            FILL[i % 5] + '"></span><span class="whitespace-nowrap text-ink-2">' + esc(p.label) + "</span>" +
            '<span class="ml-1 font-medium tnum">' + esc(p.display) + "</span></li>";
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

    // The kit's toast, as the web's flash: an icon, the message, dismissed by a click.
    var icon = tone === "success" ? "hero-check-circle" : tone === "error" ? "hero-exclamation-circle"
      : "hero-information-circle";
    var note = document.createElement("div");
    note.className = "toast toast-" + (tone === "error" ? "error" : "info") +
      " transition-opacity duration-300";
    note.setAttribute("role", "status");
    note.innerHTML = '<span class="toast-icon ' + icon + '" aria-hidden="true"></span>' +
      '<p class="min-w-0 flex-1 text-ink">' + esc(message) + "</p>";
    note.addEventListener("click", function () {
      if (note.parentNode) note.parentNode.removeChild(note);
    });
    host.appendChild(note);

    window.setTimeout(function () {
      note.classList.add("opacity-0");
      window.setTimeout(function () {
        if (note.parentNode) note.parentNode.removeChild(note);
      }, 300);
    }, 4000);
  }

  return {
    esc: esc,
    toast: toast,
    enhancePasswordFields: enhancePasswordFields,
    barChart: barChart,
    donutChart: donutChart,
    statCard: statCard,
    question: question,
    kpi: kpi,
    sparkline: sparkline,
    card: card,
    barList: barList,
    stackBar: stackBar,
    compact: compact,
  };
})();
