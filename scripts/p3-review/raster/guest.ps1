$run = "raster-" + [guid]::NewGuid().ToString("N").Substring(0,8)
$ErrorActionPreference='Stop'
$dir='scripts/p3-review/raster'
$data=New-Item -ItemType Directory "target/$run-data"
Copy-Item "$dir/Cargo.*","$dir/probe.rs" $data
$vendor=New-Item -ItemType Directory "$data/vendor"
foreach($dep in 'tiny-skia','tiny-skia-path','arrayref','arrayvec','cfg-if','log','strict-num','bytemuck'){
 Copy-Item -Recurse "target/p3-preflight/guest-data/vendor/$dep" $vendor
}
Push-Location $data
(Get-FileHash Cargo.lock,Cargo.toml,probe.rs | ForEach-Object {"$($_.Hash.ToLower())  $(Split-Path $_.Path -Leaf)"}) -join "`n" | Set-Content -NoNewline SHA256SUMS
Pop-Location

# 沿用 P2 的離線客體、工具鏈及 P3 的 cloud-init 範本。
$ErrorActionPreference = 'Stop'
$validation = (Resolve-Path 'target/p2-local-validation').Path
$target = (Resolve-Path 'target').Path
$log = Join-Path $target "$run-ubuntu.log"
if (Test-Path -LiteralPath $log) { throw '請先保留既有客體紀錄並選擇新的輸出位置' }
$seed = New-Item -ItemType Directory -Path "target/$run-seed"
$body = [IO.File]::ReadAllText((Resolve-Path 'target/p3-preflight/adr-seed/user-data'))
$body = $body.Replace('for crate in review', 'for crate in raster')
$body = $body.Replace('run --locked --offline', 'run --release --locked --offline')
$body = $body.Replace('      expected=0', "      (cd /mnt/p3 && sha256sum -c SHA256SUMS)`n      expected=0")
if (!$body.Contains('for crate in raster') -or !$body.Contains('sha256sum -c SHA256SUMS') -or
    !$body.Contains('run --release --locked --offline')) { throw '既有 P3 客體腳本不符' }
$body=$body.Replace('linux-gnu --disable','linux-gnu,clippy-preview,rustfmt-preview --disable')
$body=$body.Replace('run --release --locked --offline || st=$?', 'clippy --release --locked --offline -- -D warnings
      /opt/p3-rust/bin/rustfmt --edition 2024 --check /mnt/p3/probe.rs
      echo PASS-lint
      st=0
      '+$body.Substring($body.IndexOf('systemd-run --quiet'),$body.IndexOf('run --release')-$body.IndexOf('systemd-run --quiet'))+'run --release --locked --offline || st=$?')
$body=$body.Replace('    chown nobody:nogroup /var/tmp/p3', '    mkdir -p /var/tmp/p3/cargo
    cat >/var/tmp/p3/cargo/config.toml <<EOF
    [source.crates-io]
    replace-with = "vendor"
    [source.vendor]
    directory = "/mnt/p3/vendor"
    EOF
    chown -R nobody:nogroup /var/tmp/p3')
$body=$body.Replace('clippy --release --locked --offline -- -D warnings','clippy --release --locked --offline -- -D warnings || st=$?').Replace('--check /mnt/p3/probe.rs','--check /mnt/p3/probe.rs || st=$?').Replace('echo PASS-lint','if [ "$st" = 0 ]; then echo PASS-lint; else echo FAIL-lint; fi')
Write-Output $log
[IO.File]::WriteAllText("$seed/user-data", $body.Replace("`r", ""))
[IO.File]::WriteAllText("$seed/meta-data", "instance-id: $run-lifecycle-82aeaf4`n")
foreach ($kind in 'data', 'seed') {
    $label = if ($kind -eq 'data') { 'P3DATA' } else { 'cidata' }
    pwsh -NoProfile -File "$validation/make-iso.ps1" "target/$run-$kind" "$target/$run-$kind.iso" $label
    if ($LASTEXITCODE) { throw "ISO 建立失敗 $kind" }
}
Push-Location $validation
try {
    ./qemu/qemu-system-x86_64.exe -L qemu/share -accel tcg,thread=multi -cpu max -smp 4 -m 4096 `
        -display none -nic none -monitor none -serial "file:../$run-ubuntu.log" -no-reboot `
        -drive file=guest-runtime.qcow2,if=virtio,format=qcow2,snapshot=on `
        -drive "file=../$run-seed.iso,if=virtio,format=raw,readonly=on" `
        -drive file=deps.iso,if=virtio,format=raw,readonly=on `
        -drive file=order-data.iso,if=virtio,format=raw,readonly=on `
        -drive "file=../$run-data.iso,if=virtio,format=raw,readonly=on"
    if ($LASTEXITCODE) { throw 'QEMU 執行失敗' }
} finally {
    Pop-Location
}
foreach ($marker in 'PASS-lint', 'PASS outer=3 cancel=3 peak=55296 live=0',
                     'P3_PROBE_RESULT=raster:0', 'P3_PROBE_EXIT=0', 'reboot: Power down') {
    if (!(Select-String -LiteralPath $log -SimpleMatch $marker -Quiet)) { throw "缺少客體紀錄 $marker" }
}
