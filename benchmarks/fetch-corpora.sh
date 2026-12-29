#!/bin/sh
# Download the public Silesia and Canterbury benchmark corpora.
# Usage: ./benchmarks/fetch-corpora.sh [destination-directory]
set -eu

DEST=${1:-"./corpora"}
mkdir -p "$DEST"
DEST=$(cd "$DEST" && pwd)

fetch() {
  url="$1"
  name="$2"
  if [ -e "$DEST/$name" ]; then
    echo "Already present: $DEST/$name"
    return
  fi
  echo "Downloading $url"
  if command -v curl >/dev/null 2>&1; then
    curl -fL --retry 3 -o "$DEST/$name" "$url"
  elif command -v wget >/dev/null 2>&1; then
    wget -O "$DEST/$name" "$url"
  else
    echo "curl or wget is required" >&2
    exit 1
  fi
}

fetch "https://sun.aei.polsl.pl/~sdeor/corpus/silesia.zip" "silesia.zip"
if [ ! -d "$DEST/silesia" ]; then
  mkdir -p "$DEST/silesia"
  if command -v unzip >/dev/null 2>&1; then
    unzip -q -o "$DEST/silesia.zip" -d "$DEST/silesia"
  elif command -v powershell.exe >/dev/null 2>&1; then
    powershell.exe -NoProfile -Command "Expand-Archive -LiteralPath '$DEST/silesia.zip' -DestinationPath '$DEST/silesia' -Force"
  else
    echo "Extract $DEST/silesia.zip into $DEST/silesia manually." >&2
  fi
fi

fetch "https://corpus.canterbury.ac.nz/resources/cantrbry.tar.gz" "canterbury.tar.gz"
if [ ! -d "$DEST/canterbury" ]; then
  mkdir -p "$DEST/canterbury"
  tar -xzf "$DEST/canterbury.tar.gz" -C "$DEST/canterbury"
fi

echo "Corpora ready in $DEST"
echo "Run: ./benchmarks/compare.sh \"$DEST/silesia\" ./benchmark-results"
