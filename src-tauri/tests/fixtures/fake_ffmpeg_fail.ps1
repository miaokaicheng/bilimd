# fake ffmpeg failure: one stderr line, no output file, exit 1
[Console]::Error.WriteLine("fake ffmpeg: encoding failed")
exit 1
