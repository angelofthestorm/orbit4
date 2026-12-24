param([string]$Out = "release")
$ErrorActionPreference = "Stop"
$src = Split-Path -Parent $PSScriptRoot
Set-Location $src

$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
$env:CARGO_ENCODED_RUSTFLAGS = "--remap-path-prefix=$src=orbit4", "--remap-path-prefix=$env:USERPROFILE=home", "-Clink-arg=/PDBALTPATH:%_PDB%" -join [char]0x1f
cargo build --release
if ($LASTEXITCODE -ne 0) { throw "the build failed" }

$name = "Orbit4-$version-windows-x64"
$dest = Join-Path (New-Item -ItemType Directory -Force $Out).FullName $name
if (Test-Path $dest) { throw "$dest already exists" }
foreach ($d in "bin", "tools", "factory", "games", "docs") { New-Item -ItemType Directory -Force "$dest\$d" | Out-Null }
Copy-Item target\release\orbit4-ui.exe "$dest\Orbit4.exe"
Copy-Item target\release\orbit4.exe "$dest\bin\orbit4.exe"
Copy-Item tools\make_appdb.py "$dest\tools\"
Copy-Item factory\README.txt "$dest\factory\"
Copy-Item games\README.txt "$dest\games\"
Copy-Item docs\home-menu.png "$dest\docs\"
Copy-Item README.md "$dest\README.md"
Copy-Item LICENSE "$dest\LICENSE.txt"
& "$env:SystemRoot\System32\tar.exe" -a -c -f "$dest.zip" -C (Split-Path -Parent $dest) $name
if ($LASTEXITCODE -ne 0) { throw "the zip failed" }
$p = Start-Process target\release\orbit4-setup.exe -ArgumentList "--pack", "`"$dest`"", "`"$dest.exe`"" -Wait -PassThru
if ($p.ExitCode -ne 0) { throw "the single-file program failed" }
Write-Host "$dest.zip"
Write-Host "$dest.exe"
