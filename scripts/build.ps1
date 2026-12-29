# Полная сборка Стрижа на Windows: тесты -> релиз -> установщик.
# Запуск из корня проекта:  .\scripts\build.ps1
$ErrorActionPreference = "Stop"
Set-Location (Split-Path $PSScriptRoot -Parent)

Write-Host "== Тесты" -ForegroundColor Cyan
cargo test
if ($LASTEXITCODE -ne 0) { throw "Тесты не прошли" }

Write-Host "== Релизная сборка" -ForegroundColor Cyan
cargo build --release
if ($LASTEXITCODE -ne 0) { throw "Сборка не удалась" }

New-Item -ItemType Directory -Force dist | Out-Null
Copy-Item target\release\strizh.exe dist\Strizh.exe -Force

$nsis = @("${env:ProgramFiles(x86)}\NSIS\makensis.exe", "$env:ProgramFiles\NSIS\makensis.exe") | Where-Object { Test-Path $_ } | Select-Object -First 1
if ($nsis) {
    Write-Host "== Установщик" -ForegroundColor Cyan
    & $nsis /V2 /INPUTCHARSET UTF8 installer\strizh.nsi
    if ($LASTEXITCODE -ne 0) { throw "makensis завершился с ошибкой" }
    $versionLine = Select-String -Path installer/strizh.nsi -Pattern '^!define APP_VERSION "([^"]+)"'
    $version = $versionLine.Matches[0].Groups[1].Value
    $setup = Get-Item "dist/Strizh-Setup-$version.exe"
    if ($setup.VersionInfo.ProductName -cne "Стриж") { throw "Неверная кодировка установщика" }
    Get-ChildItem dist\Strizh-Setup-*.exe | ForEach-Object { Write-Host "Готово: $($_.FullName)" -ForegroundColor Green }
} else {
    Write-Host "NSIS не найден — установщик не собран (winget install NSIS.NSIS)." -ForegroundColor Yellow
    Write-Host "Готово: dist\Strizh.exe" -ForegroundColor Green
}
