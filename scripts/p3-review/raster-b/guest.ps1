$ErrorActionPreference = 'Stop'
$dir = 'scripts/p3-review/raster-b'
$run = 'raster-b-' + [guid]::NewGuid().ToString('N').Substring(0,8)
$data = "target/$run-data"
& "$dir/stage.ps1" -Destination $data
$vendor = New-Item -ItemType Directory "$data/vendor"
foreach ($dep in 'tiny-skia','tiny-skia-path','arrayref','arrayvec','cfg-if','log','strict-num','bytemuck') {
    Copy-Item -Recurse "target/p3-preflight/guest-data/vendor/$dep" $vendor
}
Push-Location $data
try {
    $files = 'Cargo.lock','Cargo.toml','probe.rs','product-buffers.rs','stroke-probe.rs',
        'stroke-assets/vertical.pdf','stroke-assets/test.ttf','stroke-assets/photo.jpg'
    $lines = @(foreach ($file in $files) {
        "$((Get-FileHash -LiteralPath $file).Hash.ToLowerInvariant())  $file"
    })
    $tree = Get-Content "../../$dir/patched-sha256.json" -Raw | ConvertFrom-Json -AsHashtable
    $dash = Get-Content "../../$dir/dash-sha256.json" -Raw | ConvertFrom-Json -AsHashtable
    foreach ($entry in $dash.GetEnumerator()) { $tree[$entry.Key] = $entry.Value }
    foreach ($entry in $tree.GetEnumerator()) {
        $lines += "$($entry.Value)  $($entry.Key)"
    }
    [IO.File]::WriteAllText((Join-Path (Get-Location).Path 'SHA256SUMS'), ($lines -join [char]10))
} finally {
    Pop-Location
}
$script = Get-Content scripts/p3-review/raster/guest.ps1 -Raw
$script = $script.Substring($script.IndexOf('# 沿用 P2'))
$script = $script.Replace("+'run --release --locked --offline || st=", "+''run --release --locked --offline -- --stroke || st=".Replace("''", "'"))
$script = $script.Replace('Write-Output $log', 'if (!$body.Contains("offline -- --stroke") -or !$body.Contains("PASS-lint")) { throw "客體驗證命令未展開" }
Write-Output $log')
$script = $script.Replace('--check /mnt/p3/probe.rs','--check --config skip_children=true /mnt/p3/probe.rs /mnt/p3/stroke-probe.rs')
$script = $script.Replace('PASS outer=3 cancel=3 peak=55296 live=0','STROKE_ORACLE cases=192 diff=0'', ''PASS dash allocations=21 checkpoints=222 assets=82882 peak=256701')
& ([scriptblock]::Create($script))
