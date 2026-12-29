# Reproducible local comparison: Cinder vs 7-Zip vs WinRAR/RAR.
# Usage: pwsh ./benchmarks/compare.ps1 -Corpus C:\corpus\silesia [-OutputDir results]
param(
    [Parameter(Mandatory = $true)][string]$Corpus,
    [string]$OutputDir = "benchmark-results",
    [string]$CinderBin = "cinder",
    [string]$CinderProfile = "balanced",
    [string]$SevenZipBin = "",
    [string]$RarBin = ""
)
$ErrorActionPreference = "Stop"
$corpusPath = (Resolve-Path -LiteralPath $Corpus).Path
$corpusName = Split-Path $corpusPath -Leaf
$corpusParent = Split-Path $corpusPath -Parent
New-Item -ItemType Directory -Force -Path $OutputDir | Out-Null
$outPath = (Resolve-Path -LiteralPath $OutputDir).Path

if (-not $SevenZipBin) {
    foreach ($candidate in @("7z", "7zz", "7za")) {
        $cmd = Get-Command $candidate -ErrorAction SilentlyContinue
        if ($cmd) { $SevenZipBin = $cmd.Source; break }
    }
}
if (-not $RarBin) {
    foreach ($candidate in @("rar", "WinRAR", "$env:ProgramFiles\WinRAR\Rar.exe")) {
        $cmd = Get-Command $candidate -ErrorAction SilentlyContinue
        if ($cmd) { $RarBin = $cmd.Source; break }
        if (Test-Path -LiteralPath $candidate) { $RarBin = $candidate; break }
    }
}

function Get-TreeDigest([string]$Root) {
    $rootFull = (Resolve-Path -LiteralPath $Root).Path
    $lines = Get-ChildItem -LiteralPath $rootFull -Recurse -File | Sort-Object FullName | ForEach-Object {
        $rel = $_.FullName.Substring($rootFull.Length).TrimStart('\', '/').Replace('\', '/')
        $hash = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash
        "$rel|$($_.Length)|$hash"
    }
    return ($lines -join "`n")
}

$inputBytes = (Get-ChildItem -LiteralPath $corpusPath -Recurse -File | Measure-Object Length -Sum).Sum
if (-not $inputBytes) { $inputBytes = 0 }
$rows = @()

function Add-Row([string]$Tool, [string]$Archive, [double]$CompressMs, [double]$ExtractMs, [bool]$Verified) {
    $size = if (Test-Path -LiteralPath $Archive) { (Get-Item -LiteralPath $Archive).Length } else { 0 }
    $script:rows += [pscustomobject]@{
        Tool = $Tool; ArchiveBytes = $size; CompressMs = [math]::Round($CompressMs);
        ExtractMs = [math]::Round($ExtractMs); Verified = $Verified
    }
}

# Cinder
$cinderCmd = Get-Command $CinderBin -ErrorAction SilentlyContinue
if ($cinderCmd) {
    $archive = Join-Path $outPath "cinder.cnd"
    $extract = Join-Path $outPath "cinder-extract"
    Remove-Item -Force -Recurse -ErrorAction SilentlyContinue $archive, $extract
    New-Item -ItemType Directory -Force -Path $extract | Out-Null
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    Push-Location $corpusParent
    & $cinderCmd.Source compress $corpusName --output $archive --profile $CinderProfile | Out-Null
    $sw.Stop(); $cTime = $sw.Elapsed.TotalMilliseconds
    $sw.Restart()
    & $cinderCmd.Source extract $archive --output $extract | Out-Null
    $sw.Stop(); $eTime = $sw.Elapsed.TotalMilliseconds
    Pop-Location
    $verified = (Get-TreeDigest $corpusPath) -eq (Get-TreeDigest $extract)
    Add-Row "cinder($CinderProfile)" $archive $cTime $eTime $verified
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $extract
}

# 7-Zip
if ($SevenZipBin) {
    $archive = Join-Path $outPath "sevenzip.7z"
    $extract = Join-Path $outPath "sevenzip-extract"
    Remove-Item -Force -Recurse -ErrorAction SilentlyContinue $archive, $extract
    New-Item -ItemType Directory -Force -Path $extract | Out-Null
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    & $SevenZipBin a -t7z -mx=5 $archive $corpusPath | Out-Null
    $sw.Stop(); $cTime = $sw.Elapsed.TotalMilliseconds
    $sw.Restart()
    & $SevenZipBin x -y "-o$extract" $archive | Out-Null
    $sw.Stop(); $eTime = $sw.Elapsed.TotalMilliseconds
    $verified = (Get-TreeDigest $corpusPath) -eq (Get-TreeDigest (Join-Path $extract $corpusName))
    Add-Row "7zip(-mx=5)" $archive $cTime $eTime $verified
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $extract
}

# RAR / WinRAR
if ($RarBin) {
    $archive = Join-Path $outPath "winrar.rar"
    $extract = Join-Path $outPath "winrar-extract"
    Remove-Item -Force -Recurse -ErrorAction SilentlyContinue $archive, $extract
    New-Item -ItemType Directory -Force -Path $extract | Out-Null
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    & $RarBin a -m3 -inul $archive $corpusPath | Out-Null
    $sw.Stop(); $cTime = $sw.Elapsed.TotalMilliseconds
    $sw.Restart()
    & $RarBin x -o+ -inul $archive "$extract\" | Out-Null
    $sw.Stop(); $eTime = $sw.Elapsed.TotalMilliseconds
    $verified = (Get-TreeDigest $corpusPath) -eq (Get-TreeDigest (Join-Path $extract $corpusName))
    Add-Row "winrar(-m3)" $archive $cTime $eTime $verified
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $extract
}

$generated = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
$md = Join-Path $outPath "report.md"
$lines = @(
    "# Cinder local comparison", "",
    "- Corpus: ``$corpusPath``",
    "- Logical bytes: ``$inputBytes``",
    "- Cinder profile: ``$CinderProfile``",
    "- Date (UTC): ``$generated``", "",
    "| Tool | Archive bytes | Ratio | Compress ms | Extract ms | Verified |",
    "|---|---:|---:|---:|---:|:---:|"
)
foreach ($row in $rows) {
    $ratio = if ($inputBytes -gt 0) { "{0:P2}" -f ($row.ArchiveBytes / $inputBytes) } else { "n/a" }
    $lines += "| $($row.Tool) | $($row.ArchiveBytes) | $ratio | $($row.CompressMs) | $($row.ExtractMs) | $($row.Verified) |"
}
$lines | Set-Content -LiteralPath $md -Encoding UTF8
$json = [pscustomobject]@{
    corpus = $corpusPath; input_bytes = $inputBytes; cinder_profile = $CinderProfile;
    generated_utc = $generated; results = $rows
}
$json | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $outPath "report.json") -Encoding UTF8
Get-Content -LiteralPath $md
