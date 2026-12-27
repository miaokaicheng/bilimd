# Fake yt-dlp success WITH artifact (video): parses the -o output template to locate
# the album dir, writes 001-fake.mp4 there, prints a 100% line. Pure ASCII.
$out = ''
for ($i = 0; $i -lt $args.Count; $i++) {
    if ($args[$i] -eq '-o') { $out = $args[$i + 1] }
}
if ($out -ne '') {
    $parts = $out -split '\\'
    $dir = ($parts[0..($parts.Count - 2)]) -join '\'
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    New-Item -ItemType File -Force -Path (Join-Path $dir '001-fake.mp4') | Out-Null
}
Write-Output "[download] 100.0% of ~  10.00MiB at  512.00KiB/s ETA 00:00"
exit 0
