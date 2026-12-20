# Prepare an isolated Servo checkout with Ferrite's source files.
$ErrorActionPreference = 'Stop'
$base = '98c8334283d8a81cffaa389633641b0ea645ff78'
$dest = Join-Path $PSScriptRoot 'build-ferrite'
if (Test-Path -LiteralPath $dest) { throw 'build-ferrite already exists. Choose a fresh checkout to avoid overwriting edits.' }
$files = @(
    'Ferrite-Sandbox-Test.cmd'
    'Ferrite-Sandbox.cmd'
    'Ferrite.cmd'
    'README.md'
    'components/net/cookie_storage.rs'
    'components/net/http_loader.rs'
    'components/servo/lib.rs'
    'ports/servoshell/build.rs'
    'ports/servoshell/desktop/FERRITE-ACCOUNTS.md'
    'ports/servoshell/desktop/app.rs'
    'ports/servoshell/desktop/apps.rs'
    'ports/servoshell/desktop/desk.rs'
    'ports/servoshell/desktop/grove.rs'
    'ports/servoshell/desktop/gui.rs'
    'ports/servoshell/desktop/headed_window.rs'
    'ports/servoshell/desktop/mail.py'
    'ports/servoshell/desktop/mail.rs'
    'ports/servoshell/desktop/mod.rs'
    'ports/servoshell/desktop/preview.py'
    'ports/servoshell/desktop/safety.rs'
    'ports/servoshell/desktop/sidebar.rs'
    'ports/servoshell/desktop/test_cloud.py'
    'ports/servoshell/desktop/test_preview.py'
    'ports/servoshell/desktop/test_vault.py'
    'ports/servoshell/desktop/vault.py'
    'ports/servoshell/lib.rs'
    'ports/servoshell/parser.rs'
    'ports/servoshell/prefs.rs'
    'ports/servoshell/protocols/servo.rs'
    'ports/servoshell/running_app_state.rs'
    'ports/servoshell/window.rs'
    'resources/ferrite.ico'
    'resources/ferrite.png'
    'resources/resource_protocol/newtab.css'
    'resources/resource_protocol/newtab.html'
    'resources/resource_protocol/roadster.png'
    'support/windows/grove/build.cmd'
    'support/windows/grove/launcher.cpp'
)
foreach ($file in $files) {
    if (!(Test-Path -LiteralPath (Join-Path $PSScriptRoot $file) -PathType Leaf)) { throw "Missing $file" }
}
git init --quiet $dest
if ($LASTEXITCODE) { throw 'Git initialisation failed' }
git -C $dest fetch --depth=1 --no-tags https://github.com/servo/servo.git $base
if ($LASTEXITCODE) { throw 'Servo fetch failed' }
git -C $dest -c core.longpaths=true checkout --detach $base
if ($LASTEXITCODE) { throw 'Servo checkout failed' }
foreach ($file in $files) {
    $target = Join-Path $dest $file
    [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($target))
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot $file) -Destination $target -Force
}
Write-Output 'Ready. Change into build-ferrite and run .\mach build --dev'
