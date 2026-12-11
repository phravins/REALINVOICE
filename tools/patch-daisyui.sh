#!/usr/bin/env bash
# Renames daisyUI's border-WIDTH variable from --border to --dz-border.
#
#   bash tools/patch-daisyui.sh
#
# daisyUI and RealInvoice Web both define --border, and mean different things by it:
# daisyUI a border width (1px), the web — whose CSS the desktop now wears verbatim — a
# border colour (#e5e0d6). Only one value can sit on :root, so whichever loaded last won
# and the other broke: lines rendered as "1px", an invalid colour, or daisyUI's controls
# took a colour where a width belonged.
#
# The web's CSS is copied verbatim and must stay so, and daisyUI is the legacy layer the
# desktop is migrating off. So daisyUI is the one renamed.
#
# Whole-token only: --border-color and similar longer names are untouched. Idempotent:
# --dz-border does not contain "--border" (one dash before "border", not two), so a
# second run changes nothing. Re-run after updating the vendored daisyUI.
set -euo pipefail
cd "$(dirname "$0")/.."

vendor=desktop/assets/vendor/daisyui
# `|| true`: under pipefail, grep finding nothing — the clean, already-patched case —
# would otherwise fail the whole script.
count() { { grep -rhoP -- '--border(?![\w-])' "$vendor" || true; } | wc -l; }
before=$(count)
find "$vendor" -type f \( -name '*.js' -o -name '*.css' -o -name '*.ts' \) -print0 \
  | xargs -0 perl -pi -e 's/--border(?![\w-])/--dz-border/g'
after=$(count)
echo "daisyUI: renamed $before use(s) of --border to --dz-border ($after left)"
