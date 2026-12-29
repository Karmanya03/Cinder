# Reproducible comparison benchmarks

These scripts compare Cinder, 7-Zip, and WinRAR/RAR on public corpora such as
Silesia and Canterbury. They are deliberately honest: every tool runs on the
same corpus, on the same machine, with documented settings. Every archive is
extracted and the restored tree is compared byte-for-byte with the input.

## Quick start

```bash
# 1. Download the public corpora (Silesia and Canterbury)
./benchmarks/fetch-corpora.sh ./corpora

# 2. Run the comparison (only installed tools are measured)
./benchmarks/compare.sh ./corpora/silesia ./benchmark-results
```

On Windows:

```powershell
.\benchmarks\compare.ps1 -Corpus .\corpora\silesia -OutputDir .\benchmark-results
```

The scripts write `report.md` and `report.json` into the output directory.

## Settings used

| Tool | Command | Settings |
| --- | --- | --- |
| Cinder | `cinder compress <corpus> --profile balanced` | zstd 15 default, `--threads` default |
| 7-Zip | `7z a -t7z -mx=5` | LZMA2 level 5, default dictionary |
| WinRAR | `rar a -m3` | normal compression method |

Override tool paths with environment variables (`CINDER_BIN`, `SEVENZIP_BIN`,
`RAR_BIN`, `CINDER_PROFILE`) or PowerShell parameters (`-CinderBin`,
`-SevenZipBin`, `-RarBin`, `-CinderProfile`).

## What to report

Include the corpus name, tool versions, settings, CPU, OS, archive size,
compression time, extraction time, and the verified flag. Do not claim a
universal winner: results depend on the corpus. Keep the raw `report.json`
with any published table so others can verify or supersede the numbers.
