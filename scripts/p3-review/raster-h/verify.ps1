param(
    [string]$WindowsLog="$PSScriptRoot/windows.txt",
    [string]$GuestLog="$PSScriptRoot/ubuntu.txt"
)
$ErrorActionPreference='Stop'
$win=Get-Content -LiteralPath $WindowsLog
$linux=Get-Content -LiteralPath $GuestLog
foreach ($marker in 'Ubuntu 24.04.5 LTS','host: x86_64-unknown-linux-gnu','PASS-lint',
    'P3_PROBE_RESULT=raster:0','P3_PROBE_EXIT=0','reboot: Power down') {
    if (!($linux -cmatch ([regex]::Escape($marker)))) {throw $marker}
}
if (!($win -ceq 'host: x86_64-pc-windows-msvc')) {throw 'Windows'}
foreach ($name in 'Cargo.toml','Cargo.lock','probe.rs','pool.rs') {
    if ($name -eq 'pool.rs') {
        $pool=Get-Content crates/stardust-sea-pdf-engine/src/buffers.rs -Raw
        $inputBytes=[Text.Encoding]::UTF8.GetBytes($pool.Substring(0,$pool.IndexOf('#[cfg(test)]')).Replace("`r",''))
        $hash=[Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($inputBytes))
    } else {
        $src=if ($name -eq 'Cargo.toml') {'Cargo.toml.in'} else {$name}
        $hash=(Get-FileHash "$PSScriptRoot/$src").Hash
    }
    $record="$($hash.ToLowerInvariant())  $name"
    if ($win -cnotcontains $record -or $linux -cnotcontains $record -or $linux -cnotcontains "$name`: OK") {throw $name}
}
# 獨立按解析面積、半階量化與幾何計算檢查，不能只比兩平台相同。
$half=[Math]::Floor(255/2+0.5)
$expected=@(
    'dash reject=3 cancel=26 base=4096 peak=5320'
    "on=128/16 extension=0/16 area=16 alpha=$(8*2*255)"
    "on=32/16 extension=0/16 area=8 alpha=$(4*2*255)"
    "on=8/16 extension=0/16 area=8 alpha=$(16*$half)"
    "on=128/16 extension=16/16 area=20 alpha=$((8+2)*2*255)"
    "PASS-H quad=8 cusp=8 miter=12 bevel=$(11*64+7*8/2)/64 winding=16 parity=12 live=0"
)
foreach ($path in $WindowsLog,$GuestLog) {
    $lines=Get-Content -LiteralPath $path
    if (!($lines -cmatch '^rustc 1\.85\.0 ')) {throw $path}
    if ((($lines -cmatch '^(dash |on=|PASS-H )') -join "`n") -cne ($expected -join "`n")) {throw $path}
}
'雙平台輸入與六列測值相符。削角面積仍少 1/16 px²，正式重放 NO-GO。'
