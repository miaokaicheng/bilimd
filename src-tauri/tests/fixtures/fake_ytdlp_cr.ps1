# Fake yt-dlp emitting one CR-separated progress blob like the real tool:
# item line + destination line end with LF; three percent segments separated by CR;
# first segment speed token is the two-word "Unknown B/s". Ends with LF, exit 0.
# Pure ASCII + CRLF (PS 5.1 pitfall).
$stdout = [Console]::OpenStandardOutput()
function Write-Raw([string]$text, [byte[]]$tail) {
    $bytes = [System.Text.Encoding]::ASCII.GetBytes($text)
    $stdout.Write($bytes, 0, $bytes.Length)
    $stdout.Write($tail, 0, $tail.Length)
    $stdout.Flush()
}
$cr = [byte[]](13)
$lf = [byte[]](10)
Write-Raw '[download] Downloading item 1 of 1' $lf
Write-Raw '[download] Destination: C:\fake\x.m4a' $lf
Write-Raw '[download]   0.0% of    3.45MiB at  Unknown B/s ETA Unknown' $cr
Write-Raw '[download]  50.0% of    3.45MiB at    2.47MiB/s ETA 00:01' $cr
Write-Raw '[download] 100.0% of    3.45MiB at    2.47MiB/s ETA 00:00' $lf
exit 0
