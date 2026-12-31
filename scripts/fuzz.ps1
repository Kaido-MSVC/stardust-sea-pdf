param(
    [Parameter(Mandatory)]
    [ValidateSet('open_document', 'open_encrypted', 'decrypt', 'decode_stream', 'jbig2', 'jpx', 'cmap', 'render_font', 'render_type1', 'render_page', 'generated', 'convert', 'reader', 'edit')]
    [string]$Target,

    [int]$Seconds = 300,

    [string]$AsanDir
)

# Windows MSVC 不在 cargo-fuzz 官方支援範圍，需要 VS 隨附的 ASan 執行環境。
# 只修改本程序的 PATH，不變更使用者或系統設定。
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
if (-not $AsanDir) {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    $vs = & $vswhere -latest -property installationPath
    $dll = Get-ChildItem -LiteralPath (Join-Path $vs 'VC\Tools\MSVC') -Directory |
        Sort-Object Name -Descending |
        ForEach-Object { Join-Path $_.FullName 'bin\Hostx64\x64\clang_rt.asan_dynamic-x86_64.dll' } |
        Where-Object { Test-Path -LiteralPath $_ } |
        Select-Object -First 1
    if (-not $dll) {
        throw '找不到 clang_rt.asan_dynamic-x86_64.dll，請以 -AsanDir 指定'
    }
    $AsanDir = Split-Path -Parent $dll
}
$env:PATH = "$AsanDir;$env:PATH"

Push-Location $root
try {
    $corpus = Join-Path 'fuzz/corpus' $Target
    New-Item -ItemType Directory -Force $corpus | Out-Null
    $seeds = @(Join-Path 'fuzz/seeds' $Target)
    # 這些目標直接讀取 PDF，瑕疵檔也是種子。
    if ($Target -in 'open_document', 'convert', 'reader', 'edit') {
        $seeds += 'tests/fixtures/damaged'
    }
    if ($Target -eq 'jbig2') {
        $seeds = @('crates/stardust-sea-pdf-engine/tests/fixtures/jbig2')
    }
    if ($Target -eq 'jpx') {
        $seeds = @('crates/stardust-sea-pdf-engine/tests/fixtures/jpx')
    }
    # 接近工作量上限的頁面在發布版約需數百毫秒，加上 AddressSanitizer 會慢數十倍。
    $timeout = if ($Target -in 'render_page', 'generated', 'jbig2', 'jpx') { 60 } else { 10 }
    & cargo +nightly fuzz run --target-dir target/fuzz $Target $corpus @seeds -- `
        '-dict=fuzz/pdf.dict' "-max_total_time=$Seconds" -rss_limit_mb=2048 "-timeout=$timeout" -print_final_stats=1
    if ($LASTEXITCODE -ne 0) {
        throw "模糊測試回報問題，離開碼 $LASTEXITCODE；重現檔在 fuzz/artifacts/$Target"
    }
}
finally {
    Pop-Location
}
