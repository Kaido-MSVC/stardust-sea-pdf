$ErrorActionPreference='Stop'
$dir='scripts/p3-review/raster-c'
$rows=foreach($target in 'x86_64-pc-windows-msvc','x86_64-unknown-linux-gnu'){
    $metadata=cargo +1.85.0 metadata --manifest-path "$dir/Cargo.toml" --format-version 1 --locked --offline --filter-platform $target | ConvertFrom-Json
    if ($LASTEXITCODE){throw 'metadata'}
    foreach($node in $metadata.resolve.nodes){
        $pkg=$metadata.packages | Where-Object id -eq $node.id
        if (!$pkg.source){continue}
        $path=Split-Path $pkg.manifest_path
        $licenses=Get-ChildItem $path -File | Where-Object Name -match '^(LICENSE|COPYING|NOTICE)'
        $marks=foreach($f in $licenses){
            $line=Select-String -LiteralPath $f.FullName -Pattern '^\s*Copyright (\(c\)|\d|©)' | Select-Object -First 1
            if ($line){$line.Line.Trim()}
        }
        if (!$marks){
            $marks=(Select-String -LiteralPath "$path/src/lib.rs" -Pattern '^// Copyright \d'|Select-Object -First 1).Line -replace '^// ',''
        }
        if (!$marks){
            $marks=$pkg.authors -join ' / '
        }
        $rs=Get-ChildItem "$path/src" -Recurse -Filter '*.rs'
        $hits=@($rs|Select-String -Pattern '\bunsafe\s+(fn|impl|trait|extern)|\bunsafe\s*\{').Count
        $native=@(Get-ChildItem $path -Recurse -File -Include *.cpp,*.c,*.a,*.lib,*.dll,*.so,*.s).Count
        [pscustomobject]@{
            target=$target; package="$($pkg.name)@$($pkg.version)"; features=$node.features -join '+'
            dependencies=($node.dependencies|ForEach-Object {$_ -replace '^.*#',''}) -join ' '
            license=$pkg.license; files=$licenses.Name -join ' '; noticeOrAuthors=$marks -join ' / '
            links=$pkg.links; build=($pkg.targets.kind -contains 'custom-build')
            nativeFiles=$native; unsafeLines=$hits
        }
    }
}
$rows | Export-Csv "$dir/inventory.csv"
