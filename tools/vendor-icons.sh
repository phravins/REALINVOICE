#!/usr/bin/env bash
# Copies every Heroicon the console's markup names into desktop/assets/vendor/heroicons.
#
#   bash tools/vendor-icons.sh /path/to/heroicons/optimized
#
# The console vendors only the icons it uses (see assets/vendor/heroicons.js). This
# finds each `hero-<name>[-solid|-mini|-micro]` in the frontend's authored files and
# copies the matching SVG from a heroicons checkout — RealInvoice Web's
# deps/heroicons/optimized is one — so a screen rebuilt from the web's markup never
# renders an empty square for an icon nobody remembered to copy.
set -euo pipefail

src="${1:?usage: vendor-icons.sh /path/to/heroicons/optimized}"
root="$(cd "$(dirname "$0")/.." && pwd)"
dest="$root/desktop/assets/vendor/heroicons"
front="$root/desktop/frontend"

copied=0
missing=0
for name in $(grep -ohE 'hero-[a-z0-9]+(-[a-z0-9]+)*' "$front/index.html" "$front/app.js" "$front/ui.js" | sort -u); do
  icon="${name#hero-}"
  case "$icon" in
    *-solid) dir=24/solid; icon="${icon%-solid}" ;;
    *-mini) dir=20/solid; icon="${icon%-mini}" ;;
    *-micro) dir=16/solid; icon="${icon%-micro}" ;;
    *) dir=24/outline ;;
  esac
  [ -f "$dest/$dir/$icon.svg" ] && continue
  if [ -f "$src/$dir/$icon.svg" ]; then
    mkdir -p "$dest/$dir"
    cp "$src/$dir/$icon.svg" "$dest/$dir/$icon.svg"
    copied=$((copied + 1))
    echo "copied $dir/$icon.svg"
  else
    # Not every match is an icon: a comment can say `hero-*`, and a class can be built
    # from a prefix. Reported, not fatal.
    missing=$((missing + 1))
    echo "no such icon: $name" >&2
  fi
done
echo "$copied copied, $missing names with no icon"
