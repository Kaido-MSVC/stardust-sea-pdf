param([string]$Destination='target/raster-c')
$ErrorActionPreference='Stop'
$dir='scripts/p3-review/raster-c'
$b='scripts/p3-review/raster-b'
New-Item -ItemType Directory -Force $Destination | Out-Null
Copy-Item "$dir/Cargo.*","$dir/probe.rs" $Destination
$pool=Get-Content crates/stardust-sea-pdf-engine/src/buffers.rs -Raw
$pool=$pool.Substring(0,$pool.IndexOf('#[cfg(test)]'))
[IO.File]::WriteAllText("$pwd/$Destination/pool.rs",$pool.Replace("`r",''))
function Get-Fragment($s,$from,$to) {
    $start=$s.IndexOf($from)
    if ($start -lt 0) { throw $from }
    $s.Substring($start,$s.IndexOf($to,$start)-$start)
}
$p=Get-Content "$b/probe.rs" -Raw
$t=Get-Content "$b/stroke-probe.rs" -Raw
$fixture=(Get-Fragment $p 'const W:' 'const ASSETS')+(Get-Fragment $p 'const IMAGE:' 'struct Document')+(Get-Fragment $p '#[derive(Clone, Copy)]' 'fn bounded_path')+(Get-Fragment $p 'fn intersect' 'fn render(')+(Get-Fragment $t 'const CURVES:' 'fn charge_assets')
[IO.File]::WriteAllText("$pwd/$Destination/fixture.rs",$fixture.Replace("`r",''))
$assets=New-Item -ItemType Directory -Force "$Destination/stroke-assets"
Copy-Item 'crates/stardust-sea-pdf-engine/tests/fixtures/p3-font/vertical.pdf','crates/stardust-sea-pdf-engine/tests/fixtures/p3-font/test.ttf','crates/stardust-sea-pdf-engine/tests/fixtures/p3-image/photo.jpg' $assets
