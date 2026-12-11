#!/usr/bin/env bash
# Copies RealInvoice Web's design CSS into the desktop, verbatim.
#
#   bash tools/sync-web-css.sh /path/to/REALINVOICE-WEB
#
# The desktop wears the web's design, so the web's CSS is the source and these are
# copies. Never edit the files under desktop/assets/css/web/ by hand: change them in
# REALINVOICE-WEB and run this again. Each file is stamped with the commit it came from,
# so "which version is the desktop on" is a question with an answer.
#
# An earlier attempt kept a separate design-system/ folder and re-typed the values into
# it. It drifted within a week — a cool grey canvas where the web is cream, and a palette
# the desktop never actually rendered because daisyUI's .btn overrode it. Copying, not
# re-typing, is the fix for that.
set -euo pipefail

web="${1:?usage: sync-web-css.sh /path/to/REALINVOICE-WEB}"
out="$(cd "$(dirname "$0")/.." && pwd)/desktop/assets/css/web"
mkdir -p "$out"

commit="$(git -C "$web" rev-parse --short HEAD 2>/dev/null || echo unknown)"
stamp() {
  printf '/* Copied verbatim from REALINVOICE-WEB %s at %s.\n   Do not edit: change it there and run tools/sync-web-css.sh. */\n\n' "$1" "$commit"
}

{ stamp assets/css/transacct-ui.css; cat "$web/assets/css/transacct-ui.css"; } > "$out/transacct-ui.css"
{ stamp assets/css/realinvoice-bridge.css; cat "$web/assets/css/realinvoice-bridge.css"; } > "$out/realinvoice-bridge.css"
# The invoice as a document: the screen preview, the print view and the PDF all use it.
{ stamp assets/css/invoice.css; cat "$web/assets/css/invoice.css"; } > "$out/invoice.css"

# The palette is not its own file on the web: it is two blocks inside app.css. Pulled out
# by what they contain rather than by line number, so an edit above them does not
# silently shift the cut.
python3 - "$web/assets/css/app.css" > "$out/palette.body.css" <<'PY'
import sys
src = open(sys.argv[1]).read()

def block_at(start):
    depth, i = 0, src.index("{", start)
    while True:
        depth += {"{": 1, "}": -1}.get(src[i], 0)
        i += 1
        if depth == 0:
            return src[start:i]

palette = src.rfind("@layer base {", 0, src.index("--invoice-paper"))
theme = src.index("@theme inline {")
sys.stdout.write(block_at(palette) + "\n\n" + block_at(theme) + "\n")
PY
{ stamp "assets/css/app.css (palette and @theme inline)"; cat "$out/palette.body.css"; } > "$out/palette.css"
rm -f "$out/palette.body.css"

# The type scale (`text-sm` is 13px body text, `text-base` 16px, `text-xl` 24px) and the
# rules app.css keeps after its tokens: serial-number counters, chart hover, the confirm
# dialog. Cut by content, like the palette.
python3 - "$web/assets/css/app.css" > "$out/app-rules.body.css" <<'PY'
import sys
src = open(sys.argv[1]).read()

def block_at(start):
    depth, i = 0, src.index("{", start)
    while True:
        depth += {"{": 1, "}": -1}.get(src[i], 0)
        i += 1
        if depth == 0:
            return src[start:i]

scale = src.rfind("@theme {", 0, src.index("--text-2xs"))
tail = src.index("/* Live indicator")
sys.stdout.write(block_at(scale) + "\n\n" + src[tail:])
PY
{ stamp "assets/css/app.css (type scale and trailing rules)"; cat "$out/app-rules.body.css"; } > "$out/app-rules.css"
rm -f "$out/app-rules.body.css"

echo "copied from REALINVOICE-WEB $commit into $out:"
wc -l "$out"/*.css | sed 's|'"$out"'/||'
