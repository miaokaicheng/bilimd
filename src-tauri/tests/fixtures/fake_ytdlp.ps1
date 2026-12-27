# Fake yt-dlp: percent updates arrive CR-separated in ONE stdout blob with a final LF,
# mirroring real yt-dlp piped output. Pure ASCII + CRLF (PS 5.1 pitfall).
$lines = @(
    '[download]  25.0% of ~  10.00MiB at  512.00KiB/s ETA 00:04',
    '[download]  50.0% of ~  10.00MiB at  512.00KiB/s ETA 00:03',
    '[download]  75.0% of ~  10.00MiB at  512.00KiB/s ETA 00:02',
    '[download] 100.0% of ~  10.00MiB at  512.00KiB/s ETA 00:00'
)
$stdout = [Console]::OpenStandardOutput()
for ($i = 0; $i -lt $lines.Count; $i++) {
    $bytes = [System.Text.Encoding]::ASCII.GetBytes($lines[$i])
    $stdout.Write($bytes, 0, $bytes.Length)
    $tail = if ($i -lt $lines.Count - 1) { [byte[]](13) } else { [byte[]](10) }
    $stdout.Write($tail, 0, $tail.Length)
    $stdout.Flush()
    Start-Sleep -Milliseconds 200
}
exit 0
