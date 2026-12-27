# 长跑模拟：每 1s 打一行进度，共 30 行
foreach ($i in 1..30) {
    Write-Output "[download] $i% of ~  100.00MiB at  512.00KiB/s ETA 00:30"
    Start-Sleep -Seconds 1
}
exit 0
