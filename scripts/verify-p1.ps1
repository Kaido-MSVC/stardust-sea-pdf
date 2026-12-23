param(
    [Parameter(Mandatory)]
    [string]$FixtureRoot,

    [string]$Cli = (Join-Path $PSScriptRoot '../target/debug/stardust-sea-pdf.exe')
)

$ErrorActionPreference = 'Stop'
$cliPath = (Resolve-Path -LiteralPath $Cli).Path
$fixturePath = (Resolve-Path -LiteralPath $FixtureRoot).Path
$baseline = @(
    @{ Name = '填表範例(贈與稅).pdf'; Pages = 1; Version = '1.6'; Offset = 52298; Hash = '147e140b5ec346b29c44f54c60c6e1abf737b4e61543181d6d22be65096b803d' }
    @{ Name = '減免房屋稅申報書(填寫範例).pdf'; Pages = 2; Version = '1.7'; Offset = 122218; Hash = '78524863243fbb977b2db94927bb8b6412de2f09bfe01688ba10e8facd17d7a2' }
    @{ Name = '減免房屋稅申報書(空白書表).pdf'; Pages = 2; Version = '1.7'; Offset = 128670; Hash = '0b3350ef52de22eebcbf52506f3a761a7ec2c6d3bdb9adbc7600ec0d01d764ac' }
    @{ Name = '空白書表(中英並列).pdf'; Pages = 1; Version = '1.6'; Offset = 92490; Hash = 'f39dace8b48cdf0685d207d064e03e2cd44241717c63c1a80dbc88dfb7385618' }
    @{ Name = '遺產稅延期申報申請書(中英文併列).pdf'; Pages = 3; Version = '1.7'; Offset = 13788344; Hash = 'f6a0cc9d98d563f6eed54cf3326cffb60b40af7712df80248a161e0e07e74d9e' }
    @{ Name = '遺產稅案件委任書(中英併列).pdf'; Pages = 1; Version = '1.7'; Offset = 237799; Hash = 'be7811f15eb523abfebae1973c301d3ee8a6414c0a6dcdaa244d3528d67264b2' }
)

$passed = 0
$totalPages = 0
foreach ($fixture in $baseline) {
    $file = Join-Path $fixturePath $fixture.Name
    $actualHash = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash
    if ($actualHash -ne $fixture.Hash) {
        throw "基準輸入 SHA-256 不符：$($fixture.Name)"
    }
    $lines = @(& $cliPath --inspect $file)
    $code = $LASTEXITCODE
    $head = "PDF $($fixture.Version)，startxref 位移 $($fixture.Offset)"
    $pages = "頁數 $($fixture.Pages)"
    if ($code -ne 0 -or $lines.Count -ne 2 -or $lines[0] -ne $head -or $lines[1] -ne $pages) {
        throw "CLI 驗收失敗：$($fixture.Name)（離開碼 $code，輸出 $($lines -join ' / ')）"
    }
    $passed++
    $totalPages += $fixture.Pages
    Write-Output "$($fixture.Name) | $head | $pages | SHA-256 相符 | 離開碼 $code"
}
Write-Output "通過 $passed/$($baseline.Count) 份，共 $totalPages 頁"
