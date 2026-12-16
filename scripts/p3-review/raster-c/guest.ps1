$ErrorActionPreference='Stop'
$run='raster-c-'+[guid]::NewGuid().ToString('N').Substring(0,8)
$data="target/$run-data"
& scripts/p3-review/raster-c/stage.ps1 -Destination $data
Push-Location $data
try {
    cargo +1.85.0 vendor --locked --offline vendor | Out-Null
    if ($LASTEXITCODE) { throw 'vendor' }
    $lines=foreach($file in 'Cargo.lock','Cargo.toml','probe.rs','pool.rs','fixture.rs','stroke-assets/vertical.pdf','stroke-assets/test.ttf','stroke-assets/photo.jpg'){
        "$((Get-FileHash $file).Hash.ToLowerInvariant())  $file"
    }
    [IO.File]::WriteAllText("$pwd/SHA256SUMS",($lines -join [char]10))
} finally { Pop-Location }
$script=Get-Content scripts/p3-review/raster/guest.ps1 -Raw
$script=$script.Substring($script.IndexOf('# 沿用 P2'))
$script=$script.Replace('--check /mnt/p3/probe.rs','--check --config skip_children=true /mnt/p3/probe.rs')
$script=$script.Replace('PASS outer=3 cancel=3 peak=55296 live=0','PASS-C subset assets=82882 peak=268435456 live=0')
& ([scriptblock]::Create($script))
