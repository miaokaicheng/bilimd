# Fake yt-dlp success WITH artifact (audio): parses the -o output template to locate
# the album dir, writes 001-fake.m4a there like the real downloader, prints a 100% line.
# Mirrors real yt-dlp piped output (CR-separated percent rewrites, final LF). Pure ASCII.
$out = ''
for ($i = 0; $i -lt $args.Count; $i++) {
    if ($args[$i] -eq '-o') { $out = $args[$i + 1] }
}
if ($out -ne '') {
    $parts = $out -split '\\'
    $dir = ($parts[0..($parts.Count - 2)]) -join '\'
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    New-Item -ItemType File -Force -Path (Join-Path $dir '001-fake.m4a') | Out-Null
}
$stdout = [Console]::OpenStandardOutput()
$cr = [byte[]](13)
$lf = [byte[]](10)
foreach ($line in @(
    '[download]  50.0% of ~  10.00MiB at  512.00KiB/s ETA 00:01',
    '[download] 100.0% of ~  10.00MiB at  512.00KiB/s ETA 00:00'
)) {
    $bytes = [System.Text.Encoding]::ASCII.GetBytes($line)
    $stdout.Write($bytes, 0, $bytes.Length)
    $tail = if ($line.EndsWith('00:00')) { $lf } else { $cr }
    $stdout.Write($tail, 0, $tail.Length)
    $stdout.Flush()
}
exit 0
