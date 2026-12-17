$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot
$cargo = Join-Path $PSScriptRoot "scripts\cargo-msvc.bat"

$isccCommand = Get-Command "ISCC.exe" -ErrorAction SilentlyContinue
$iscc = if ($isccCommand) { $isccCommand.Source } else { $null }
if (-not $iscc) {
    $innoRoots = @(
        (Join-Path ${env:ProgramFiles(x86)} "Inno Setup 7\ISCC.exe"),
        (Join-Path $env:ProgramFiles "Inno Setup 7\ISCC.exe"),
        (Join-Path ${env:ProgramFiles(x86)} "Inno Setup 6\ISCC.exe"),
        (Join-Path $env:ProgramFiles "Inno Setup 6\ISCC.exe")
    )
    $iscc = $innoRoots | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
}
if (-not $iscc) {
    throw "Inno Setup 6 or 7 was not found. Install it from https://jrsoftware.org/isdl.php, then rerun build.ps1."
}

cmd /c "`"$cargo`" test"
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

cmd /c "`"$cargo`" build --release --features gui --bin LocalBot"
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$dist = Join-Path $PSScriptRoot "dist"
New-Item -ItemType Directory -Force -Path $dist | Out-Null
Copy-Item -Force (Join-Path $PSScriptRoot "target\release\LocalBot.exe") (Join-Path $dist "LocalBot.exe")

$versionLine = Select-String -Path (Join-Path $PSScriptRoot "Cargo.toml") -Pattern '^version\s*=\s*"([^\"]+)"' | Select-Object -First 1
if (-not $versionLine -or $versionLine.Line -notmatch '^version\s*=\s*"([^\"]+)"') {
    throw "Could not read package version from Cargo.toml."
}
$version = $Matches[1]

& $iscc "/DMyAppVersion=$version" (Join-Path $PSScriptRoot "installer\LocalBot.iss")
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
Write-Host "已生成 dist\LocalBot-$version-Setup.exe"
