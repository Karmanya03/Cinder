# Cinder architecture

Cinder is split into a format-independent archive engine, foreign-format
adapters, and thin interfaces. The boundaries are intentional: the CLI and
GUI should never duplicate archive safety rules, and mobile shells should be
able to reuse the same lossless core without inheriting desktop filesystem
assumptions.

## System map

```mermaid
flowchart TB
    subgraph interfaces["User interfaces"]
        CLI["cinder CLI\nclap + indicatif"]
        GUI["cinder GUI\neframe / egui"]
        MOBILE["Mobile shells\nAndroid SAF/JNI + iOS Files/SwiftUI"]
    end

    subgraph adapters["Format adapters"]
        FORMATS["cinder-formats\nZIP / TAR / Gzip / XZ / Zstd"]
    end

    subgraph core["cinder-core"]
        WALK["Deterministic walker\nno symlink following"]
        CHUNK["FastCDC chunker"]
        HASH["BLAKE3 fingerprint + dedup index"]
        PACK["Bounded frame packer"]
        CODEC["Codec strategy\nZstd fast/balanced, XZ max"]
        CRYPTO["Argon2id + XChaCha20-Poly1305"]
        WRITER["Frame writer + manifest + footer"]
        READER["Reader + frame cache + seek table"]
        SAFE["Path confinement + decompression budgets"]
        INDEX["Persistent .cidx metadata index"]
        DELTA["Delta descriptor + changed-file archive"]
        SIGN["Detached Ed25519 manifest signature"]
        RECOVERY["Reed-Solomon .crec recovery record + repair"]
        SFX["SFX trailer + embedded extraction"]
        SCAN["External scanner pre-write hook"]
        BACKUP["Backup jobs: snapshots, deltas, retention"]
        I18N["Gettext .po localization loader"]
    end

    CLI --> WALK
    GUI --> WALK
    MOBILE --> WALK
    CLI --> FORMATS
    GUI --> FORMATS
    FORMATS --> SAFE
    WALK --> CHUNK --> HASH --> PACK --> CODEC --> CRYPTO --> WRITER
    WRITER --> READER
    READER --> SAFE
    READER --> INDEX
    READER --> SIGN
    WRITER --> RECOVERY
    RECOVERY --> READER
    READER --> SCAN
    SCAN --> SAFE
    WRITER --> SFX
    BACKUP --> WRITER
    BACKUP --> DELTA
    GUI --> I18N
    CLI --> I18N
    WALK --> DELTA
    DELTA --> WRITER
    SAFE --> CLI
    SAFE --> GUI
    SAFE --> MOBILE
```

## Compression pipeline

```mermaid
sequenceDiagram
    participant P as Producer
    participant W as Worker pool
    participant O as Ordered writer
    participant A as Archive

    P->>P: Walk and sort entries
    P->>P: Read / mmap source stream
    P->>P: FastCDC + BLAKE3
    P->>P: Drop duplicate chunks
    P->>W: Bounded frame jobs
    W->>W: Stored-frame probe
    W->>W: Zstd or XZ compression
    W->>W: Optional AEAD sealing
    W->>O: Completed frame with sequence number
    O->>O: Reorder out-of-order worker results
    O->>A: Append frame and update seek table
    O->>P: Release stream barrier
    P->>A: Write manifest and authenticated footer
```

The producer and writer use bounded channels. A slow disk therefore applies
backpressure instead of allowing worker output to grow without limit. Worker
count is host-aware by default and can be fixed with `--threads` for stable
benchmarks or constrained machines.

## Snapshot reuse and trust artifacts

```mermaid
flowchart LR
    BASE[Base .cnd archive] --> COMPARE[Manifest + chunk comparison]
    LIVE[Current filesystem tree] --> COMPARE
    COMPARE --> DELTA[Changed-file .cnd delta]
    COMPARE --> DESC[.delta.json\nbase digest + deletions]
    BASE --> APPLY[Validated delta apply]
    DELTA --> APPLY
    DESC --> APPLY
    ARCHIVE[Complete archive] --> MANIFEST[Deterministic manifest bytes]
    MANIFEST --> SIG[Ed25519 detached signature]
    ARCHIVE --> SIG
```

The `.cidx` index contains chunk hashes, lengths, archive provenance, and
last-seen metadata; it never stores plaintext chunk bytes. It is versioned,
atomically replaced, and guarded by a same-directory lock file. A delta archive
contains only added/modified entries. Its descriptor authenticates the base
archive digest, delta digest, deletion set, and resulting snapshot digest before
the apply operation commits its logical result.

Signatures are detached to preserve CINDERv1 compatibility. The signed message
is domain-separated and covers both the full archive BLAKE3 digest and the
canonical serialized manifest BLAKE3 digest.

## Native archive layout

```text
┌──────────────────────────────┐
│ 32-byte CINDERv1 header      │ flags, version, average chunk size
├──────────────────────────────┤
│ frame 0                       │ codec, encryption bit, lengths, payload
├──────────────────────────────┤
│ frame 1                       │ ...
├──────────────────────────────┤
│ ...                           │ seekable, independently authenticated
├──────────────────────────────┤
│ manifest region               │ files, dirs, streams, chunk locations
├──────────────────────────────┤
│ 48-byte footer                │ offsets, checksum, salt, footer magic
└──────────────────────────────┘
```

The manifest maps each logical file to a stream byte range. A stream maps to
ordered chunk hashes, and the chunk pool maps each unique hash to a physical
frame plus an in-frame slice. This indirection is what enables both solid
small-file compression and cross-file deduplication without duplicating the
underlying bytes.

## Read and extraction path

1. The reader validates the header and bounded footer offsets.
2. The manifest is decoded only after its size is checked against limits.
3. A requested file resolves to stream ranges and chunk locations.
4. Only the required frames are read; a one-frame cache serves repeated reads.
5. Encrypted payloads are authenticated before decompression.
6. Decompression is streamed through a hard `Take` limit.
7. Each returned chunk is checked against its BLAKE3 identity.
8. The destination is validated beneath the extraction root before writing.

## Foreign formats

`cinder-formats` shares the extraction safety primitives but does not pretend
foreign containers have Cinder's seek table or encryption model. ZIP uses CRC
and entry metadata; TAR-family streams are walked; single compressed streams
are exposed as one logical payload. Detection uses extension first and magic
bytes as a fallback, so renamed archives still work with `x`.

## Security boundaries

```mermaid
flowchart LR
    BYTES[Untrusted archive bytes] --> HEADER[Header/footer bounds]
    HEADER --> MANIFEST[Manifest size + parse limits]
    MANIFEST --> FRAME[Frame length + codec validation]
    FRAME --> AUTH[AEAD authentication when encrypted]
    AUTH --> DECODE[Streaming decode ceiling]
    DECODE --> HASHCHECK[BLAKE3 chunk identity]
    HASHCHECK --> PATH[Safe destination validation]
    PATH --> DISK[Filesystem write]
```

No interface may bypass this chain for native extraction. Foreign adapters
enter through the same path-confinement and cumulative decompression-budget
guards.

## Performance model

- **CPU:** parallel frame compression; user-selectable worker cap.
- **Memory:** bounded work/done queues, mmap for large files, capped solid groups.
- **Disk:** sequential archive writes; random access reads only touched frames.
- **Compression:** zstd for fast/balanced, XZ for max, raw storage when a frame
  is already compressed or would expand.
- **Reuse:** FastCDC makes small shifts less destructive to deduplication.

There is no mathematically universal smallest archive. The correct release
claim is corpus-specific: publish input corpus, tool versions, settings,
archive size, compression time, extraction time, and byte-for-byte validation.

## Platform strategy

```mermaid
flowchart TB
    CORE["cinder-core + cinder-formats"]
    DESKTOP["Desktop shell\nfree filesystem navigation"]
    ANDROID["Android shell\nSAF / content URIs / JNI / share intents"]
    IOS["iOS shell\nFiles importer/exporter / security-scoped URLs / share sheet"]
    CORE --> DESKTOP
    CORE --> ANDROID
    CORE --> IOS
```

The desktop GUI is not directly reused as a mobile app because mobile file
access is permission- and provider-based rather than a free-form current
directory. The Android source shell and Rust JNI bridge are in `mobile/android`
and `mobile/native`; the SwiftUI iOS source shell is in `mobile/ios`. Signing
stays outside the source tree and is activated only by protected CI credentials.

## Reliability and safety additions (v2.0)

```mermaid
flowchart LR
    ARCHIVE[.cnd archive] --> RECORD[.crec sidecar\nBLAKE3 block hashes + RS parity]
    DAMAGED[Damaged archive] --> REPAIR[repair: verify blocks, solve erased shards\nper group, check full-archive digest]
    REPAIR --> FIXED[Restored .cnd]
    RECORD --> REPAIR
    STUB[CLI executable] --> SFX[appended archive + 24-byte trailer]
    SFX --> SELFEXTRACT[no-arg start extracts into CWD]
    BACKUPJOB[backup job JSON] --> SNAPSHOT[timestamped full/delta snapshots]
    SNAPSHOT --> RETENTION[keep-last / keep-days pruning + delta rebase]
    EXTRACT[extracted data] --> STAGE[temp file] --> SCANNER[external scanner] --> FINAL[final destination]
```

### Recovery record

The sidecar `<archive>.crec` stores the archive length, full BLAKE3 digest,
block shard size, per-block BLAKE3 hashes, and Cauchy Reed-Solomon parity
blocks over GF(256). Blocks are grouped: 64 data shards and 6 parity shards
per group, so any 6 damaged or missing blocks per group can be reconstructed.
The `.cnd` container itself is unchanged, preserving CINDERv1 compatibility.
`cinder repair` detects damaged blocks from the stored hashes, solves the
erased shards from surviving data and parity, and writes the archive only
after the full-archive digest matches.

### Self-extracting archives

`cinder sfx <archive> --output <file>` copies the CLI executable, appends the
archive bytes, and writes a 24-byte trailer with the payload offset, length,
and `CNDSFX01` magic. When the executable starts with no arguments it finds
the trailer, copies the embedded archive to a temporary file, and runs the
normal extraction path. Existing CINDERv1 safety limits still apply.

### Backup jobs

`cinder-core::backup` defines a JSON job (source, destination, profile, delta
mode, `keep_last`, `keep_days`). The first run writes a full snapshot; later
runs write delta snapshots against the latest full base. Retention deletes
unneeded versions; if a base snapshot is dropped while surviving deltas still
reference it, those deltas are first materialized into full snapshots. The
GUI exposes a Backup job dialog and `cinder backup-schedule` runs once or on
an interval.

### Password store and scanner hook

`cinder passwd set|remove` stores passphrases in the OS keychain (Windows
DPAPI, macOS Keychain, Linux Secret Service via `secret-tool`).
`CINDER_KEYCHAIN_ENTRY` selects a stored entry when `CINDER_PASSPHRASE` is
unset. `CINDER_SCANNER` or `--scanner` configures an external scanner: native
extraction writes staged files and scans them before the final move, while
foreign formats extract to a sibling staging directory, scan every file, and
move the accepted tree into place. A non-zero scanner status aborts the run
and removes staged data.

### Localization and OS integration

UI strings are gettext `.po` files in `locales/` loaded by `cinder-core::i18n`.
Missing keys fall back to the English source string. Windows uses the existing
Explorer registry menus; `scripts/install-macos-services.sh` installs Finder
Quick Actions and `scripts/install-linux-menu.sh` installs Nautilus scripts
and a Dolphin service menu.

### Comparison benchmarks

`benchmarks/compare.sh` and `benchmarks/compare.ps1` run Cinder, 7-Zip, and
WinRAR/RAR on one corpus, record size and timing, extract each archive, and
verify the restored tree byte-for-byte. `benchmarks/fetch-corpora.sh` fetches
Silesia and Canterbury. Results are written as Markdown and JSON with tool
settings recorded.

## Extension points

- Add a codec by implementing `Codec`, assigning a stable `CodecId`, and
  extending bounded decode tests.
- Add a profile by extending `Profile` and the CLI `ValueEnum`.
- Add a foreign format inside `cinder-formats` without copying native archive
  parsing or safety logic.
- Add a mobile shell against core APIs; keep provider and permission code out
  of `cinder-core`.
- Add recovery-record formats or stronger parity by extending `recovery.rs`
  while keeping the `.crec` version field explicit.
- Add scanner presets without changing extraction by extending `scan.rs`.
- Add a translation by copying `locales/en.po` to `locales/<lang>.po`.
- The persistent index and delta modules preserve manifest semantics while
  enabling snapshot-family reuse without changing CINDERv1 readers.
- Release artifacts are checksumed and attested by GitHub Actions; mobile
  signing remains a protected, platform-specific handoff.
