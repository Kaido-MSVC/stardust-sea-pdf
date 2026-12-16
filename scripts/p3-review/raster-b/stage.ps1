param([string]$Destination = 'target/raster-b-validation')
$ErrorActionPreference = 'Stop'
$dir = 'scripts/p3-review/raster-b'
python "$dir/prepare.py" $Destination
if ($LASTEXITCODE) { throw '固定版補丁重建失敗' }
Copy-Item "$dir/Cargo.toml.in" "$Destination/Cargo.toml"
Copy-Item "$dir/Cargo.lock","$dir/probe.rs" $Destination
$pool = [IO.File]::ReadAllText((Resolve-Path 'crates/pdfword-engine/src/buffers.rs'))
$pool = $pool.Substring(0, $pool.IndexOf('#[cfg(test)]')).Replace([string][char]13, '')
$adapter = @'
impl BufferPool {
    pub(super) fn probe_acquire(&self, bytes: usize) -> Result<()> {
        self.acquire(bytes)
    }
    pub(super) fn probe_release(&self, bytes: usize) {
        self.release(bytes);
    }
}
'@
[IO.File]::WriteAllText((Join-Path (Resolve-Path $Destination) 'product-buffers.rs'), "$pool$adapter" + [char]10)
