# Выпуск новой версии: номер, тесты, сборка, коммит, тег и релиз на GitHub.
# После публикации установленные копии Rimora обновятся сами.
#
# Запуск: powershell -ExecutionPolicy Bypass -File release.ps1 -Version 1.2.0 -Notes "Что нового"
param(
    [Parameter(Mandatory)][ValidatePattern('^\d{1,5}\.\d{1,5}\.\d{1,5}$')][string]$Version,
    [Parameter(Mandatory)][string]$Notes
)
$ErrorActionPreference = 'Stop'
$repo = 'Spamerovith/Rimora'
$src = $PSScriptRoot
$root = Split-Path $src -Parent
$utf8 = New-Object Text.UTF8Encoding $false

function Step([string]$what) { if ($LASTEXITCODE) { throw "Не удалось: $what" } }
function Edit([string]$file, [string]$pattern, [string]$value) {
    $path = Join-Path $src $file
    $text = [IO.File]::ReadAllText($path)
    if ($text -notmatch $pattern) { throw "В $file не найден номер версии" }
    [IO.File]::WriteAllText($path, ($text -replace $pattern, $value), $utf8)
}

Push-Location $root
try {
    gh auth status | Out-Null; Step 'вход в GitHub (gh auth login)'
    if ((git branch --show-current) -ne 'main') { throw 'Релизы выпускаются из ветки main' }
    git fetch --quiet --tags origin; Step 'получение тегов'
    if (git tag --list "v$Version") { throw "Версия $Version уже выпущена" }
    if ([int](git rev-list --count 'HEAD..origin/main')) { throw 'На GitHub есть новые коммиты, сначала git pull' }

    $comma = $Version -replace '\.', ','
    Edit 'Cargo.toml' '(?s)\A(\[package\].*?\nversion = )"[\d.]+"' "`$1`"$Version`""
    Edit 'assets\rimora.rc' '(FILEVERSION|PRODUCTVERSION) [\d,]+' "`$1 $comma,0"
    Edit 'assets\rimora.rc' '"(FileVersion|ProductVersion)", "[\d.]+"' "`"`$1`", `"$Version`""

    & (Join-Path $src 'build.ps1')

    $exe = Join-Path $root 'Rimora\Rimora.exe'
    $tmp = Join-Path ([IO.Path]::GetTempPath()) "rimora-$Version"
    New-Item -ItemType Directory -Force $tmp | Out-Null
    # Описание релиза, по которому программа находит и проверяет обновление.
    $info = Join-Path $tmp 'update.txt'
    $hash = (Get-FileHash $exe -Algorithm SHA256).Hash.ToLower()
    [IO.File]::WriteAllText($info, "version=$Version`nsize=$((Get-Item $exe).Length)`nsha256=$hash`n", $utf8)
    $text = Join-Path $tmp 'notes.md'
    [IO.File]::WriteAllText($text, $Notes, $utf8)

    git add -A; Step 'git add'
    git diff --cached --quiet
    if ($LASTEXITCODE) { git commit --quiet -m "Rimora $Version"; Step 'коммит' }
    git tag "v$Version"; Step 'тег'
    git push --quiet origin main "v$Version"; Step 'отправка на GitHub'
    # gh сначала загружает файлы в черновик и публикует релиз, только когда всё на месте.
    gh release create "v$Version" $exe $info --repo $repo --verify-tag --latest --title "Rimora $Version" --notes-file $text
    Step 'публикация релиза'
    Remove-Item $tmp -Recurse -Force
    Write-Host "Релиз опубликован: https://github.com/$repo/releases/tag/v$Version"
} finally { Pop-Location }
