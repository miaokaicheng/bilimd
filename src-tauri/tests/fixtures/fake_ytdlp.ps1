# 模拟 yt-dlp：打印进度行，成功退出；被 kill 时退出码非 0
foreach ($i in 1..4) {
    $pct = $i * 25.0
    Write-Output "[download] $pct% of ~  10.00MiB at  512.00KiB/s ETA 00:0$((5 - $i))"
    Start-Sleep -Milliseconds 400
}
exit 0
