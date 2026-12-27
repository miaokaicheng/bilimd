# fake ffmpeg -i: canned stderr with a video stream, non-zero exit like the real thing
[Console]::Error.WriteLine("Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 'probe-input':")
[Console]::Error.WriteLine("  Duration: 00:03:20.00, start: 0.000000, bitrate: 1200 kb/s")
[Console]::Error.WriteLine("  Stream #0:0(und): Video: hevc (Main) (HEVC / 0x43564548), yuv420p(tv, bt709), 1280x720 [SAR 1:1 DAR 16:9], 30 fps")
[Console]::Error.WriteLine("At least one output file must be specified")
exit 1
