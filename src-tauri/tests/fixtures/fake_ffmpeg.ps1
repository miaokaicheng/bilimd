# fake ffmpeg: silent, creates dummy output file from last arg, exit 0
$out = $args[$args.Count - 1]
New-Item -ItemType File -Path $out -Force | Out-Null
exit 0
