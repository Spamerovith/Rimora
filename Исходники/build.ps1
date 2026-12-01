# Сборка Rimora: шейдер, тесты, exe и раскладка в папку результата.
# Запуск: powershell -ExecutionPolicy Bypass -File build.ps1
$ErrorActionPreference = 'Stop'
$src = $PSScriptRoot
$out = Join-Path (Split-Path $src -Parent) 'Rimora'
New-Item -ItemType Directory -Force $out | Out-Null
Push-Location $src
try {
    # Готовые .cso лежат рядом, поэтому без Windows SDK шейдер просто не пересобирается.
    $fxc = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\fxc.exe" -ErrorAction SilentlyContinue |
        Sort-Object FullName | Select-Object -Last 1
    if ($fxc) {
        foreach ($s in 'vs', 'ps') {
            & $fxc.FullName /nologo /O3 /T "${s}_5_0" /E $s /Fo "assets\$s.cso" 'assets\shader.hlsl' | Out-Null
            if ($LASTEXITCODE) { throw "Ошибка шейдера $s" }
        }
    }
    cargo test --quiet
    if ($LASTEXITCODE) { throw 'Тесты не прошли' }
    cargo build --release
    if ($LASTEXITCODE) { throw 'Сборка не удалась' }
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $src 'target' }
    $exe = Join-Path $target 'release\rimora.exe'
    # Запущенную программу удалить нельзя, но можно переместить в пределах диска: она продолжит работать.
    $old = Join-Path $out 'Rimora.exe'
    Remove-Item (Join-Path $target 'release\Rimora-prev-*.exe') -Force -ErrorAction SilentlyContinue
    if (Test-Path -LiteralPath $old) {
        try { [IO.File]::Delete($old) }
        catch {
            $aside = Join-Path $target "release\Rimora-prev-$([DateTime]::Now.Ticks).exe"
            try { [IO.File]::Move($old, $aside) } catch { throw 'Файл Rimora.exe занят. Закройте программу и повторите.' }
        }
    }
    Get-ChildItem -LiteralPath $out -Force | Remove-Item -Recurse -Force
    Copy-Item $exe (Join-Path $out 'Rimora.exe')
    Write-Host "Готово: $(Join-Path $out 'Rimora.exe')"
} finally { Pop-Location }
