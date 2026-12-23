$ErrorActionPreference='Stop'
$c='scripts/p3-review/raster-c'
$d='target/raster-c'
$env:CARGO_TARGET_DIR="$pwd/target"
& "$c/stage.ps1"
# 僅在暫存的模組入口開放文件池，其他模組直接指回產品原始碼。
$src=(Resolve-Path crates/stardust-sea-pdf-engine/src).Path.Replace('\','/')
$root=Get-Content "$src/lib.rs" -Raw
$root=$root -replace '(?m)^(pub )?mod (buffers|content|filters|image);',('#[path="'+$src+'/$2.rs"] $1mod $2;')
foreach($m in 'syntax','jpeg','font'){
    $module=(Get-Content "$src/$m.rs" -Raw) -replace '(?m)^(pub\(crate\) )?mod (\w+);',('#[path="'+$src+'/'+$m+'/$2.rs"] $1mod $2;')
    [IO.File]::WriteAllText("$pwd/$d/$m.rs",$module)
}
$doc=Get-Content "$src/document.rs" -Raw
$doc+='
impl PdfDocument<''_> {
    pub(crate) fn probe_pool(&self)->Rc<crate::buffers::BufferPool>{self.resolver.pool()}
}'
[IO.File]::WriteAllText("$pwd/$d/document.rs",$doc)
$trial=Get-Content "$d/probe.rs" -Raw
$trial=$trial.Substring(0,$trial.IndexOf('fn main()'))
$trial=$trial.Remove($trial.IndexOf('#[derive'),$trial.IndexOf('include!')-$trial.IndexOf('#[derive')).Replace('Error::Cancel','Error::Cancelled').Replace('Error::Inject','Error::Allocation("trial")')
$root+='
#[allow(dead_code, unused_imports)]
mod render_trial {
'+$trial+'
use crate::{Error, Result, buffers::{BufferPool,ManagedVec}};
include!("measure.rs");
}
'
Copy-Item "$c/measure.rs" $d
$root=$root.Replace('struct Job {','struct Job { peak:usize,').Replace('out.resize(n, v)?;', 'out.resize(n, v)?; self.peak=self.peak.max(self.pool.usage().live);')
if (!$root.Contains('#![forbid(unsafe_code)]') -or !$root.Contains('self.peak=self.peak.max')){throw '原型入口與量測位置不符'}
$root+=Get-Content "$c/live.rs" -Raw
[IO.File]::WriteAllText("$pwd/$d/live.rs",$root)
$flags=@()
foreach($manifest in 'crates/stardust-sea-pdf-engine/Cargo.toml',"$d/Cargo.toml"){
    $artifacts=cargo +1.85.0 build --release --locked --offline --manifest-path $manifest --message-format=json | ConvertFrom-Json
    if ($LASTEXITCODE) { throw 'build' }
    foreach($a in $artifacts){
        if ($a.reason -ne 'compiler-artifact'){ continue }
        $name=$a.target.name
        if (($manifest.StartsWith('crates') -and $name -in 'jpeg_decoder','flate2','skrifa') -or
            ($name -eq 'tiny_skia') -or ($name -eq 'zeno' -and $a.package_id.EndsWith('@0.3.3'))){
            $flags+='--extern',"$name=$($a.filenames[0])"
        }
    }
}
rustc +1.85.0 --edition 2024 -C opt-level=3 -L dependency=target/release/deps @flags -o "$d/live.exe" "$d/live.rs"
if ($LASTEXITCODE){throw 'rustc'}
$files=Get-ChildItem D:/projects/pdfword/pdf-test -File -Filter '*.pdf' | Sort-Object Name
if ($files.Count -ne 6){throw '實檔基準數目不符'}
& "$d/live.exe" @($files.FullName)
if ($LASTEXITCODE){throw 'trial'}
