# Fake yt-dlp emitting a raw non-UTF-8 line: bytes below are the cp936 (GBK) encoding of
# "[download] Downloading playlist: <Chinese album title>".
# Written as byte literals so the script stays pure ASCII regardless of the console ANSI codepage,
# then one valid progress line, exit 0.
$gbk = [byte[]](91, 100, 111, 119, 110, 108, 111, 97, 100, 93, 32, 68, 111, 119, 110, 108,
                111, 97, 100, 105, 110, 103, 32, 112, 108, 97, 121, 108, 105, 115, 116, 58,
                32, 161, 182, 211, 192, 210, 185, 208, 199, 186, 211, 161, 183, 211, 176,
                202, 211, 212, 173, 201, 249, 180, 248)
$stdout = [Console]::OpenStandardOutput()
$stdout.Write($gbk, 0, $gbk.Length); $stdout.Write([byte[]](13, 10), 0, 2)
Write-Output "[download] 100.0% of ~  10.00MiB at  512.00KiB/s ETA 00:00"
exit 0
