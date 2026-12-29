#!/bin/sh
# Reproducible local comparison: Cinder vs 7-Zip vs WinRAR/RAR.
#
# Usage: ./benchmarks/compare.sh /path/to/corpus [output-dir]
#
# Environment overrides: CINDER_BIN, SEVENZIP_BIN, RAR_BIN, CINDER_PROFILE.
# Only tools found on PATH (or configured) are measured. Every compression is
# followed by an extraction and a byte-for-byte tree comparison.
set -eu

if [ "$#" -lt 1 ]; then
  echo "Usage: $0 /path/to/corpus [output-dir]" >&2
  exit 2
fi

CORPUS=$(cd "$1" && pwd)
CORPUS_NAME=$(basename "$CORPUS")
CORPUS_PARENT=$(cd "$CORPUS/.." && pwd)
OUT_DIR=${2:-"./benchmark-results-$(date +%Y%m%d-%H%M%S)"}
mkdir -p "$OUT_DIR"
OUT_DIR=$(cd "$OUT_DIR" && pwd)

CINDER_BIN=${CINDER_BIN:-cinder}
CINDER_PROFILE=${CINDER_PROFILE:-balanced}
SEVENZIP_BIN=${SEVENZIP_BIN:-}
if [ -z "$SEVENZIP_BIN" ]; then
  for candidate in 7zz 7z 7za; do
    if command -v "$candidate" >/dev/null 2>&1; then
      SEVENZIP_BIN=$candidate
      break
    fi
  done
fi
RAR_BIN=${RAR_BIN:-}
if [ -z "$RAR_BIN" ]; then
  for candidate in rar WinRAR; do
    if command -v "$candidate" >/dev/null 2>&1; then
      RAR_BIN=$candidate
      break
    fi
  done
fi

now_ms() {
  # GNU date supports nanoseconds; fall back to seconds on minimal systems.
  value=$(date +%s%N 2>/dev/null || true)
  case "$value" in
    *N|"") echo $(( $(date +%s) * 1000 )) ;;
    *) echo $(( value / 1000000 )) ;;
  esac
}

file_size() {
  wc -c < "$1" | tr -d ' '
}

MD="$OUT_DIR/report.md"
JSON="$OUT_DIR/report.json"
INPUT_BYTES=$(find "$CORPUS" -type f -exec cat {} + 2>/dev/null | wc -c | tr -d ' ')

cat > "$MD" <<EOF
# Cinder local comparison

- Corpus: \`$CORPUS\`
- Logical bytes: \`$INPUT_BYTES\`
- Cinder profile: \`$CINDER_PROFILE\`
- Host: \`$(uname -srm 2>/dev/null || echo unknown)\`
- Date (UTC): \`$(date -u +%Y-%m-%dT%H:%M:%SZ)\`

| Tool | Archive bytes | Ratio | Compress ms | Extract ms | Verified |
|---|---:|---:|---:|---:|:---:|
EOF

printf '{"corpus":"%s","input_bytes":%s,"cinder_profile":"%s","results":[' "$CORPUS" "$INPUT_BYTES" "$CINDER_PROFILE" > "$JSON"
FIRST=1

append_row() {
  tool="$1"; size="$2"; cms="$3"; ems="$4"; verified="$5"
  if [ "$INPUT_BYTES" -gt 0 ]; then
    ratio=$(awk -v a="$size" -v b="$INPUT_BYTES" 'BEGIN { printf "%.2f%%", (a*100.0)/b }')
  else
    ratio="n/a"
  fi
  printf '| %s | %s | %s | %s | %s | %s |\n' "$tool" "$size" "$ratio" "$cms" "$ems" "$verified" >> "$MD"
  if [ "$FIRST" -eq 0 ]; then printf ',' >> "$JSON"; fi
  FIRST=0
  printf '{"tool":"%s","archive_bytes":%s,"compress_ms":%s,"extract_ms":%s,"verified":%s}' \
    "$tool" "$size" "$cms" "$ems" "$verified" >> "$JSON"
}

# ---- Cinder ----------------------------------------------------------------
if command -v "$CINDER_BIN" >/dev/null 2>&1 || [ -x "$CINDER_BIN" ]; then
  ARCHIVE="$OUT_DIR/cinder.cnd"
  EXTRACT="$OUT_DIR/cinder-extract"
  rm -rf "$ARCHIVE" "$EXTRACT"
  mkdir -p "$EXTRACT"
  t0=$(now_ms)
  (cd "$CORPUS_PARENT" && "$CINDER_BIN" compress "$CORPUS_NAME" --output "$ARCHIVE" --profile "$CINDER_PROFILE" >/dev/null)
  t1=$(now_ms)
  (cd "$CORPUS_PARENT" && "$CINDER_BIN" extract "$ARCHIVE" --output "$EXTRACT" >/dev/null)
  t2=$(now_ms)
  if diff -r "$CORPUS" "$EXTRACT" >/dev/null 2>&1; then VER=true; else VER=false; fi
  append_row "cinder($CINDER_PROFILE)" "$(file_size "$ARCHIVE")" "$((t1 - t0))" "$((t2 - t1))" "$VER"
  rm -rf "$EXTRACT"
else
  echo "- Cinder not found (\`$CINDER_BIN\`); skipped." >> "$MD"
fi

# ---- 7-Zip -----------------------------------------------------------------
if [ -n "$SEVENZIP_BIN" ]; then
  ARCHIVE="$OUT_DIR/sevenzip.7z"
  EXTRACT="$OUT_DIR/sevenzip-extract"
  rm -rf "$ARCHIVE" "$EXTRACT"
  mkdir -p "$EXTRACT"
  t0=$(now_ms)
  "$SEVENZIP_BIN" a -t7z -mx=5 "$ARCHIVE" "$CORPUS" >/dev/null
  t1=$(now_ms)
  "$SEVENZIP_BIN" x -y "-o$EXTRACT" "$ARCHIVE" >/dev/null
  t2=$(now_ms)
  if diff -r "$CORPUS" "$EXTRACT/$CORPUS_NAME" >/dev/null 2>&1; then VER=true; else VER=false; fi
  append_row "7zip(-mx=5)" "$(file_size "$ARCHIVE")" "$((t1 - t0))" "$((t2 - t1))" "$VER"
  rm -rf "$EXTRACT"
else
  echo "- 7-Zip not found; skipped." >> "$MD"
fi

# ---- RAR / WinRAR ----------------------------------------------------------
if [ -n "$RAR_BIN" ]; then
  ARCHIVE="$OUT_DIR/winrar.rar"
  EXTRACT="$OUT_DIR/winrar-extract"
  rm -rf "$ARCHIVE" "$EXTRACT"
  mkdir -p "$EXTRACT"
  t0=$(now_ms)
  "$RAR_BIN" a -m3 -inul "$ARCHIVE" "$CORPUS" >/dev/null
  t1=$(now_ms)
  "$RAR_BIN" x -o+ -inul "$ARCHIVE" "$EXTRACT/" >/dev/null
  t2=$(now_ms)
  if diff -r "$CORPUS" "$EXTRACT/$CORPUS_NAME" >/dev/null 2>&1; then VER=true; else VER=false; fi
  append_row "winrar(-m3)" "$(file_size "$ARCHIVE")" "$((t1 - t0))" "$((t2 - t1))" "$VER"
  rm -rf "$EXTRACT"
else
  echo "- WinRAR/RAR not found; skipped." >> "$MD"
fi

printf ']}\n' >> "$JSON"
echo "Wrote $MD"
echo "Wrote $JSON"
cat "$MD"
