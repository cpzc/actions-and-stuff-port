#!/bin/sh
# Assembles the build page into <out>: the page (index.html, packcheck.js, worker.js,
# images, versions.json, pack_rules.json) and payload.zip, the part of this repository the
# in-browser build needs (build tools and the mod's source).
# Never add pack content here: the site is public.
set -eu
mkdir -p "${1:-_site}"
out="$(cd "${1:-_site}" && pwd)"
root="$(cd "$(dirname "$0")/.." && pwd)"
stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT

cp "$root/site/index.html" "$root/site/packcheck.js" "$root/site/worker.js" "$root/site/versions.json" "$out/"
cp "$root/tools/pack_rules.json" "$out/"
cp -r "$root/site/img" "$out/"
cp "$root"/docs/images/install-*.jpg "$out/img/"
cp "$root/docs/images/sunset-valley.jpg" "$root/docs/images/rider-valley.jpg" "$root/docs/images/animals-meadow.jpg" "$root/docs/images/animals.webp" "$root/docs/images/social-preview.jpg" "$out/img/"

mkdir -p "$stage/tools" "$stage/horizon-mod" "$stage/engine"
for f in build_from_mcpack.py build_resource_pack.py bundle_pack.py bundle_sounds.py package_mod.py pack_rules.json; do
  cp "$root/tools/$f" "$stage/tools/"
done
cp -r "$root/tools/vanilla" "$stage/tools/"
cp "$root/horizon-mod/horizon-mod.toml" "$root/horizon-mod/Cargo.toml" "$stage/horizon-mod/"
cp -r "$root/horizon-mod/src" "$stage/horizon-mod/"
rm -rf "$stage/horizon-mod/src/engine"   # package_mod.py copies it fresh from engine/src
cp -r "$root/engine/src" "$stage/engine/"
rm -rf "$stage/engine/src/bin"
rm -f "$out/payload.zip"
(cd "$stage" && zip -qr -X "$out/payload.zip" .)
ls -l "$out"
