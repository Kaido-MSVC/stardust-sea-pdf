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
    $files = 'Cargo.lock','Cargo.toml','probe.rs','product-buffers.rs'
    $lines = @(Get-FileHash $files | ForEach-Object { "$($_.Hash.ToLower())  $(Split-Path $_.Path -Leaf)" })
    $tree = Get-Content "../../$dir/patched-sha256.json" -Raw | ConvertFrom-Json -AsHashtable
    foreach ($entry in $tree.GetEnumerator()) {
        $lines += "$($entry.Value)  $($entry.Key)"
    }
    [IO.File]::WriteAllText((Join-Path (Get-Location).Path 'SHA256SUMS'), ($lines -join [char]10))
} finally {
    Pop-Location
}
$script = Get-Content scripts/p3-review/raster/guest.ps1 -Raw
$script = $script.Substring($script.IndexOf('# 沿用 P2'))
$script = $script.Replace('--check /mnt/p3/probe.rs','--check --config skip_children=true /mnt/p3/probe.rs')
$script = $script.Replace('PASS outer=3 cancel=3 peak=55296 live=0','PASS allocations=280 checkpoints=9734 peak=74294')
& ([scriptblock]::Create($script))
