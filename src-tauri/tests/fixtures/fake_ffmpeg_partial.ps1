# fake ffmpeg partial: creates truncated mp3 output then exits 1
$out = $args[$args.Count - 1]
Set-Content -Path $out -Value "partial-mpeg" -NoNewline -Force
[Console]::Error.WriteLine("fake ffmpeg: interrupted mid-write")
exit 1
