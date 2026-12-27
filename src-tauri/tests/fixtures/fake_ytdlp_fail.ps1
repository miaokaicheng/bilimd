# Fake yt-dlp failure: one progress line, no artifact, exit 1. Pure ASCII.
Write-Output "[download]  40.0% of ~  10.00MiB at  512.00KiB/s ETA 00:05"
[Console]::Error.WriteLine("ERROR: simulated download failure")
exit 1
