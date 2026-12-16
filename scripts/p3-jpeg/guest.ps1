# 在專案根目錄執行，先依建置矩陣建立 target/jpeg-data。
$ErrorActionPreference = 'Stop'
$validation = (Resolve-Path 'target/p2-local-validation').Path
$target = (Resolve-Path 'target').Path
$log = Join-Path $target 'jpeg-ubuntu.log'
if (Test-Path -LiteralPath $log) { throw '請先保留既有客體紀錄並選擇新的輸出位置' }
$seed = New-Item -ItemType Directory -Path 'target/jpeg-seed'
$body = [IO.File]::ReadAllText((Resolve-Path 'target/p3-preflight/adr-seed/user-data'))
$body = $body.Replace('for crate in review', 'for crate in jpeg')
$body = $body.Replace('run --locked --offline', 'run --release --locked --offline')
$body = $body.Replace('      expected=0', "      (cd /mnt/p3 && sha256sum -c SHA256SUMS)`n      expected=0")
if (!$body.Contains('for crate in jpeg') -or !$body.Contains('sha256sum -c SHA256SUMS') -or
    !$body.Contains('run --release --locked --offline')) { throw '既有 P3 客體腳本不符' }
[IO.File]::WriteAllText("$seed/user-data", $body.Replace("`r", ""))
[IO.File]::WriteAllText("$seed/meta-data", "instance-id: jpeg-lifecycle-999d996`n")
foreach ($kind in 'data', 'seed') {
    $label = if ($kind -eq 'data') { 'P3DATA' } else { 'cidata' }
    pwsh -NoProfile -File "$validation/make-iso.ps1" "target/jpeg-$kind" "$target/jpeg-$kind.iso" $label
    if ($LASTEXITCODE) { throw "ISO 建立失敗 $kind" }
}
Push-Location $validation
try {
    ./qemu/qemu-system-x86_64.exe -L qemu/share -accel tcg,thread=multi -cpu max -smp 4 -m 4096 `
        -display none -nic none -monitor none -serial file:../jpeg-ubuntu.log -no-reboot `
        -drive file=guest-runtime.qcow2,if=virtio,format=qcow2,snapshot=on `
        -drive file=../jpeg-seed.iso,if=virtio,format=raw,readonly=on `
        -drive file=deps.iso,if=virtio,format=raw,readonly=on `
        -drive file=order-data.iso,if=virtio,format=raw,readonly=on `
        -drive file=../jpeg-data.iso,if=virtio,format=raw,readonly=on
    if ($LASTEXITCODE) { throw 'QEMU 執行失敗' }
} finally {
    Pop-Location
}
foreach ($marker in 'PASS decoder/worker/rows/max_row_bytes=[0, 0, 4343, 192000]',
                     'P3_PROBE_RESULT=jpeg:0', 'P3_PROBE_EXIT=0', 'reboot: Power down') {
    if (!(Select-String -LiteralPath $log -SimpleMatch $marker -Quiet)) { throw "缺少客體紀錄 $marker" }
}
