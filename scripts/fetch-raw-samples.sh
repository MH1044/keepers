#!/bin/sh
# Downloads the real RAW samples listed in tests/fixtures/raw-samples.toml into
# tests/fixtures/raw/ and checks each file's SHA-256 (docs/TESTING.md §4). A file already present
# with the right checksum is kept, so a restored cache costs nothing. With no samples listed it
# says so and exits 0. Each [[sample]] table needs `file`, `url` and `sha256`.
set -eu
cd "$(dirname "$0")/.."

list=tests/fixtures/raw-samples.toml
dest=tests/fixtures/raw

if [ ! -f "$list" ]; then
  echo "fetch-raw-samples: $list not found" >&2
  exit 1
fi

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | cut -d ' ' -f 1
  else
    shasum -a 256 "$1" | cut -d ' ' -f 1
  fi
}

# One line per sample: file, url and sha256, separated by tabs.
entries=$(awk '
  function value(line) { sub(/^[^=]*=[ \t]*"/, "", line); sub(/".*$/, "", line); return line }
  function flush() {
    if (in_sample) { printf "%s\t%s\t%s\n", file, url, sha }
    file = ""; url = ""; sha = ""
  }
  /^[ \t]*#/ { next }
  /^[ \t]*\[\[sample\]\][ \t]*$/ { flush(); in_sample = 1; next }
  /^[ \t]*\[/ { flush(); in_sample = 0; next }
  in_sample && /^[ \t]*file[ \t]*=/ { file = value($0) }
  in_sample && /^[ \t]*url[ \t]*=/ { url = value($0) }
  in_sample && /^[ \t]*sha256[ \t]*=/ { sha = value($0) }
  END { flush() }
' "$list")

if [ -z "$entries" ]; then
  echo "fetch-raw-samples: $list lists no samples; nothing to fetch."
  exit 0
fi

tab=$(printf '\t')
failed=0
fetched=0
kept=0
while IFS="$tab" read -r file url sha; do
  case "$file" in
    "" | /* | *..*)
      echo "fetch-raw-samples: refusing sample file name '$file'" >&2
      failed=1
      continue
      ;;
  esac
  case "$url" in
    https://*) ;;
    *)
      echo "fetch-raw-samples: $file: the url must start with https://" >&2
      failed=1
      continue
      ;;
  esac
  if ! printf '%s' "$sha" | grep -Eq '^[0-9a-f]{64}$'; then
    echo "fetch-raw-samples: $file: sha256 must be 64 lowercase hex digits" >&2
    failed=1
    continue
  fi
  target="$dest/$file"
  if [ -f "$target" ] && [ "$(sha256_of "$target")" = "$sha" ]; then
    kept=$((kept + 1))
    continue
  fi
  mkdir -p "$(dirname "$target")"
  partial="$target.part"
  if ! curl --fail --location --silent --show-error --output "$partial" "$url"; then
    echo "fetch-raw-samples: $file: download failed" >&2
    rm -f "$partial"
    failed=1
    continue
  fi
  actual=$(sha256_of "$partial")
  if [ "$actual" != "$sha" ]; then
    echo "fetch-raw-samples: $file: checksum mismatch (expected $sha, got $actual)" >&2
    rm -f "$partial"
    failed=1
    continue
  fi
  mv "$partial" "$target"
  fetched=$((fetched + 1))
done <<EOF
$entries
EOF

echo "fetch-raw-samples: $fetched downloaded, $kept already present."
exit "$failed"
