param([string]$GuestLog,[string]$WindowsLog='scripts/p3-review/raster-c/windows.txt')
$ErrorActionPreference='Stop'
$dir='scripts/p3-review/raster-c'
$expected=@(Get-Content "$dir/windows.txt" | Where-Object { $_ -match '^(aa=|outer |PASS-C )' })
if ($expected.Count -ne 5) {throw '基準不完整'}
foreach ($file in $WindowsLog,$GuestLog){
    $values=@(Get-Content -LiteralPath $file | Where-Object { $_ -match '^(aa=|outer |PASS-C )' })
    if (($expected -join "`n") -cne ($values -join "`n")) {throw "診斷數據與存檔不同 $file"}
}
foreach ($marker in 'Ubuntu 24.04.5 LTS','rustc 1.85.0','host: x86_64-unknown-linux-gnu',
    'PASS-lint','P3_PROBE_RESULT=raster:0','P3_PROBE_EXIT=0','reboot: Power down') {
    if (!(Select-String -LiteralPath $GuestLog -SimpleMatch $marker -Quiet)) {throw "缺少客體紀錄 $marker"}
}
$lock=(Get-FileHash "$dir/Cargo.lock").Hash
if (!(Select-String -LiteralPath $GuestLog -SimpleMatch $lock -Quiet)) {throw '鎖定檔不同'}
'已重現原型差異與外層回收行為，像素驗收仍為 NO-GO'
