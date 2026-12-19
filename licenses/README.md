# Bundled-asset notices

`scripts/third-party-licenses.sh` appends these to the crate licenses that
cargo-about collects, to build the `THIRD-PARTY-LICENSES` file shipped in every
release archive. They cover files compiled into the binary that aren't crates,
so cargo-about can't find them:

- `textmate-grammars-themes/`: the grammars and themes giallo bundles in its
  `builtin.zst`. giallo builds it from
  [shikijs/textmate-grammars-themes](https://github.com/shikijs/textmate-grammars-themes),
  and these are the `LICENSE` and `NOTICE` files of its `tm-grammars` and
  `tm-themes` packages at the commit giallo pins as a submodule.
- `giallo-version`: the giallo version those files belong to. The script fails
  when `Cargo.lock` has a different one.

egui's default fonts are read from the `epaint_default_fonts` crate, and
approbo's own Geist and Lucide fonts from `src/ui/gui/fonts/`, so they need no
copy here.

## After upgrading giallo

1. Find the commit giallo pins for the new version (replace `vX.Y.Z`):

   ```sh
   gh api 'repos/getzola/giallo/contents/grammars-themes?ref=vX.Y.Z' --jq .sha
   ```

2. Download the four files at that commit (replace `COMMIT`):

   ```sh
   for p in tm-grammars tm-themes; do for f in LICENSE NOTICE; do
     curl -fsSL "https://raw.githubusercontent.com/shikijs/textmate-grammars-themes/COMMIT/packages/$p/$f" \
       -o "licenses/textmate-grammars-themes/$p-$f"
   done; done
   ```

3. Write the new version into `giallo-version` and update the commit below.

Current: giallo 0.6.0, textmate-grammars-themes
`8f1828ebccc57930cf0adde9b35ae929584fe191`.
