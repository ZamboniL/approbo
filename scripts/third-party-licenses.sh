#!/usr/bin/env bash
# Writes THIRD-PARTY-LICENSES: the license of every crate compiled into approbo
# (collected by cargo-about with about.toml and about.hbs), followed by the
# notices for the fonts, icons, grammars and themes bundled into the binary.
#
#   scripts/third-party-licenses.sh [OUTPUT]   # default: THIRD-PARTY-LICENSES
#
# Needs cargo-about (`cargo install --locked cargo-about`) and jq. The release
# workflow runs it before packaging each archive.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
out=${1:-THIRD-PARTY-LICENSES}

metadata=$(cargo metadata --format-version 1 --locked)
crate_dir() {
	local dir
	dir=$(jq -r --arg n "$1" '.packages[] | select(.name == $n) | .manifest_path' <<<"$metadata" | head -n1)
	if [ -z "$dir" ]; then
		echo "error: $1 isn't in Cargo.lock; update scripts/third-party-licenses.sh" >&2
		exit 1
	fi
	dirname "$dir"
}

# The grammar notices are copied by hand for one giallo version (see
# licenses/README.md), so a giallo upgrade must refresh them.
giallo=$(jq -r '.packages[] | select(.name == "giallo") | .version' <<<"$metadata")
want=$(tr -d '[:space:]' <licenses/giallo-version)
if [ "$giallo" != "$want" ]; then
	echo "error: Cargo.lock has giallo $giallo, but licenses/textmate-grammars-themes is for $want." >&2
	echo "Refresh it as licenses/README.md describes." >&2
	exit 1
fi
fonts=$(crate_dir epaint_default_fonts)/fonts

tmp=$(mktemp)
trap 'rm -f "$tmp"' EXIT

cargo about generate --locked about.hbs -o "$tmp"

rule() { printf '\n%s\n' "================================================================================"; }
section() {
	rule
	printf '%s\n' "$1"
	printf '%s\n\n' "--------------------------------------------------------------------------------"
}

{
	rule
	echo "PART 2: BUNDLED FONTS, ICONS, GRAMMARS AND THEMES"
	echo "================================================================================"

	section "Geist and Geist Mono fonts (bundled by approbo)"
	cat src/ui/gui/fonts/OFL.txt

	section "Lucide icons (bundled by approbo as lucide.ttf)"
	cat src/ui/gui/fonts/LUCIDE-LICENSE.txt

	section "Ubuntu Light font (bundled by egui, epaint_default_fonts)"
	cat "$fonts/UFL.txt"

	section "Noto Emoji font (bundled by egui, epaint_default_fonts)"
	cat "$fonts/OFL.txt"

	section "Hack font (bundled by egui, epaint_default_fonts)"
	cat "$fonts/Hack-Regular.txt"

	section "emoji-icon-font and egui-icons (bundled by egui, epaint_default_fonts)"
	cat "$fonts/egui-icons.txt"
	echo
	cat "$fonts/emoji-icon-font-mit-license.txt"

	section "TextMate grammars (bundled by giallo $giallo, from tm-grammars)"
	cat licenses/textmate-grammars-themes/tm-grammars-LICENSE
	echo
	cat licenses/textmate-grammars-themes/tm-grammars-NOTICE

	section "Color themes (bundled by giallo $giallo, from tm-themes)"
	cat licenses/textmate-grammars-themes/tm-themes-LICENSE
	echo
	cat licenses/textmate-grammars-themes/tm-themes-NOTICE
} >>"$tmp"

mv "$tmp" "$out"
trap - EXIT
echo "wrote $out ($(wc -c <"$out") bytes)"
