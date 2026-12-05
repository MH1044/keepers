#!/bin/sh
# Downloads the models of one registry group and the ONNX Runtime library for this platform into
# the models folder, checking every SHA-256 against crates/keepers-core/registry/models.toml
# (docs/modules/03-faces-and-eyes.md). Usage:
#
#   sh scripts/fetch-models.sh [--group faces|similarity|all]      (default: faces)
#
# The models folder is ${KEEPERS_MODELS_DIR:-models}, relative to the repository root when it is
# not absolute; nothing is written outside it. A model already present with the right checksum is
# kept, so a restored cache costs nothing. The runtime library is taken out of the wheel named in
# the registry with unzip, and a small `<file>.sha256` beside it records which wheel it came from.
set -eu
cd "$(dirname "$0")/.."

registry=crates/keepers-core/registry/models.toml
group=faces
while [ $# -gt 0 ]; do
  case "$1" in
    --group)
      [ $# -ge 2 ] || { echo "fetch-models: --group needs a value" >&2; exit 1; }
      group=$2
      shift 2
      ;;
    --group=*)
      group=${1#--group=}
      shift
      ;;
    *)
      echo "fetch-models: unknown argument '$1' (use --group faces|similarity|all)" >&2
      exit 1
      ;;
  esac
done
case "$group" in
  faces | similarity | all) ;;
  *)
    echo "fetch-models: --group must be faces, similarity or all, not '$group'" >&2
    exit 1
    ;;
esac

models=${KEEPERS_MODELS_DIR:-models}

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | cut -d ' ' -f 1
  else
    shasum -a 256 "$1" | cut -d ' ' -f 1
  fi
}

# A registry value must be a plain name: no path, no leading dot.
plain_name() {
  case "$1" in
    "" | .* | */* | *\\* | *:*) return 1 ;;
  esac
  return 0
}

# Downloads $1 to $2 (through $2.part) and checks it against the SHA-256 $3. Returns 1 on failure.
fetch() {
  url=$1
  target=$2
  sha=$3
  case "$url" in
    https://*) ;;
    *)
      echo "fetch-models: $target: the url must start with https://" >&2
      return 1
      ;;
  esac
  if ! printf '%s' "$sha" | grep -Eq '^[0-9a-f]{64}$'; then
    echo "fetch-models: $target: sha256 must be 64 lowercase hex digits" >&2
    return 1
  fi
  partial="$target.part"
  if ! curl --fail --location --silent --show-error --output "$partial" "$url"; then
    echo "fetch-models: $target: download failed" >&2
    rm -f "$partial"
    return 1
  fi
  actual=$(sha256_of "$partial")
  if [ "$actual" != "$sha" ]; then
    echo "fetch-models: $target: checksum mismatch (expected $sha, got $actual)" >&2
    rm -f "$partial"
    return 1
  fi
  mv "$partial" "$target"
}

# One line per row: kind, then the row's fields separated by tabs.
#   model    id  file  url  sha256  group
#   runtime  platform  member  file  url  sha256
rows=$(awk '
  function value(line) { sub(/^[^=]*=[ \t]*"/, "", line); sub(/".*$/, "", line); return line }
  function flush() {
    if (kind == "model") { printf "model\t%s\t%s\t%s\t%s\t%s\n", id, file, url, sha, grp }
    if (kind == "runtime") { printf "runtime\t%s\t%s\t%s\t%s\t%s\n", platform, member, file, url, sha }
    kind = ""; id = ""; file = ""; url = ""; sha = ""; grp = ""; platform = ""; member = ""
  }
  /^[ \t]*#/ { next }
  /^[ \t]*\[\[model\]\][ \t]*$/ { flush(); kind = "model"; next }
  /^[ \t]*\[\[runtime\]\][ \t]*$/ { flush(); kind = "runtime"; next }
  /^[ \t]*\[model\.input\][ \t]*$/ { next }
  /^[ \t]*\[/ { flush(); next }
  kind != "" && /^[ \t]*id[ \t]*=/ { id = value($0) }
  kind != "" && /^[ \t]*file[ \t]*=/ { file = value($0) }
  kind != "" && /^[ \t]*url[ \t]*=/ { url = value($0) }
  kind != "" && /^[ \t]*sha256[ \t]*=/ { sha = value($0) }
  kind != "" && /^[ \t]*group[ \t]*=/ { grp = value($0) }
  kind != "" && /^[ \t]*platform[ \t]*=/ { platform = value($0) }
  kind != "" && /^[ \t]*member[ \t]*=/ { member = value($0) }
  END { flush() }
' "$registry")

case "$(uname -s)" in
  Linux) os=linux ;;
  Darwin) os=macos ;;
  MINGW* | MSYS* | CYGWIN* | Windows_NT) os=windows ;;
  *) os=unknown ;;
esac
case "$(uname -m)" in
  x86_64 | amd64) arch=x86_64 ;;
  aarch64 | arm64) arch=aarch64 ;;
  *) arch=$(uname -m) ;;
esac
platform="$os-$arch"

tab=$(printf '\t')
failed=0
fetched=0
kept=0
runtime_row=""
while IFS="$tab" read -r kind a b c d e; do
  case "$kind" in
    runtime)
      if [ "$a" = "$platform" ]; then
        runtime_row="$b$tab$c$tab$d$tab$e"
      fi
      continue
      ;;
    model) ;;
    *) continue ;;
  esac
  id=$a file=$b url=$c sha=$d row_group=$e
  if [ "$group" != all ] && [ "$row_group" != "$group" ]; then
    continue
  fi
  if ! plain_name "$id" || ! plain_name "$file"; then
    echo "fetch-models: refusing model '$id' with file '$file'" >&2
    failed=1
    continue
  fi
  target="$models/$id/$file"
  if [ -f "$target" ] && [ "$(sha256_of "$target")" = "$sha" ]; then
    kept=$((kept + 1))
    continue
  fi
  mkdir -p "$models/$id"
  if fetch "$url" "$target" "$sha"; then
    fetched=$((fetched + 1))
  else
    failed=1
  fi
done <<EOF
$rows
EOF

if [ -z "$runtime_row" ]; then
  echo "fetch-models: the registry has no ONNX Runtime for $platform; put the library in $models/onnxruntime/ yourself." >&2
else
  IFS="$tab" read -r member file url sha <<EOF
$runtime_row
EOF
  library="$models/onnxruntime/$file"
  marker="$library.sha256"
  if ! plain_name "$file"; then
    echo "fetch-models: refusing runtime file '$file'" >&2
    failed=1
  elif [ -f "$library" ] && [ -f "$marker" ] && [ "$(cat "$marker")" = "$sha" ]; then
    kept=$((kept + 1))
  else
    mkdir -p "$models/onnxruntime"
    wheel="$models/onnxruntime/runtime.whl"
    if fetch "$url" "$wheel" "$sha"; then
      if unzip -p "$wheel" "$member" >"$library.part" && [ -s "$library.part" ]; then
        mv "$library.part" "$library"
        printf '%s\n' "$sha" >"$marker"
        fetched=$((fetched + 1))
      else
        echo "fetch-models: $member could not be taken out of the wheel" >&2
        rm -f "$library.part"
        failed=1
      fi
      rm -f "$wheel"
    else
      failed=1
    fi
  fi
fi

echo "fetch-models: $fetched downloaded, $kept already present (group $group, $platform)."
exit "$failed"
