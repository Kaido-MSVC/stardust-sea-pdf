param([switch]$Ubuntu)
$ErrorActionPreference='Stop'
$run='raster-h-'+[guid]::NewGuid().ToString('N').Substring(0,8)
$data="target/$run-data"
if (!$Ubuntu) { $data='target/raster-h' }
New-Item -ItemType Directory -Force $data | Out-Null
Copy-Item "$PSScriptRoot/Cargo.toml.in" "$data/Cargo.toml"
Copy-Item "$PSScriptRoot/Cargo.lock","$PSScriptRoot/probe.rs" $data
$pool=Get-Content crates/stardust-sea-pdf-engine/src/buffers.rs -Raw
[IO.File]::WriteAllText("$pwd/$data/pool.rs",$pool.Substring(0,$pool.IndexOf('#[cfg(test)]')).Replace("`r",''))
Push-Location $data
try {
    $lines=foreach($file in 'Cargo.lock','Cargo.toml','probe.rs','pool.rs'){
        "$((Get-FileHash $file).Hash.ToLowerInvariant())  $file"
    }
    [IO.File]::WriteAllText("$pwd/SHA256SUMS",($lines -join [char]10))
    if (!$Ubuntu){
        $lines
        rustc +1.85.0 -Vv
        rustfmt --edition 2024 --check --config skip_children=true probe.rs
        if ($LASTEXITCODE){throw 'fmt'}
        cargo clippy --release --locked --offline --all-targets --all-features -- -D warnings
        if ($LASTEXITCODE){throw 'clippy'}
        cargo +1.85.0 test --locked --offline --release
        if ($LASTEXITCODE){throw 'test'}
        cargo +1.85.0 run --release --locked --offline
        if ($LASTEXITCODE){throw 'run'}
    }
} finally {Pop-Location}
if ($Ubuntu){
    $script=Get-Content scripts/p3-review/raster/guest.ps1 -Raw
    $script=$script.Substring($script.IndexOf('# 沿用 P2'))
    $script=$script.Replace('--check /mnt/p3/probe.rs','--check --config skip_children=true /mnt/p3/probe.rs')
    $script=$script.Replace('PASS outer=3 cancel=3 peak=55296 live=0','PASS-H quad=8')
    $script=$script.Replace('sha256sum -c SHA256SUMS','cat SHA256SUMS && echo && sha256sum -c SHA256SUMS')
    & ([scriptblock]::Create($script))
}
