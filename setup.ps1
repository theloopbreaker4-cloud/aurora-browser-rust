# Aurora Browser - one-shot setup after cloning. Safe to re-run.
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
$ok = $true

function Test-Tool($name, $hint, [switch]$Optional) {
    if (Get-Command $name -ErrorAction SilentlyContinue) {
        Write-Host "[ok]      $name"
    } elseif ($Optional) {
        Write-Host "[missing] $name (Servo engine only) - $hint" -ForegroundColor Yellow
    } else {
        Write-Host "[MISSING] $name - $hint" -ForegroundColor Red
        $script:ok = $false
    }
}

Test-Tool git    'winget install Git.Git'
Test-Tool cargo  'winget install Rustlang.Rustup'
Test-Tool clang  'winget install LLVM.LLVM  (then reopen the terminal)' -Optional
Test-Tool python 'winget install Python.Python.3.12' -Optional

$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$vc = if (Test-Path $vswhere) {
    & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
}
if ($vc) { Write-Host "[ok]      MSVC C++ tools" }
else {
    Write-Host "[MISSING] MSVC C++ tools - winget install Microsoft.VisualStudio.2022.BuildTools (add 'Desktop development with C++')" -ForegroundColor Red
    $ok = $false
}

if (-not $ok) { Write-Host "`nInstall the missing tools above, then re-run setup.ps1." -ForegroundColor Red; exit 1 }

Write-Host "`nFetching submodules (vendor/servo, vendor/stylo)..."
git submodule update --init --recursive --depth 1
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host "`nReady:"
Write-Host "  cargo build --release                          # WebView2 engine"
Write-Host "  cargo build --release --features servo-engine  # + Servo engine"
