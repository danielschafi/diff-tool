& {
  $ErrorActionPreference = 'Stop'
  if ($env:PROCESSOR_ARCHITECTURE -ne 'AMD64') { throw 'The Windows alpha requires x64 PowerShell.' }
  if (!(Get-Command gh -ErrorAction SilentlyContinue)) { throw 'Install GitHub CLI from https://cli.github.com/ and run gh auth login.' }
  gh auth status --hostname github.com | Out-Null
  if ($LASTEXITCODE) { throw 'Run gh auth login and retry.' }
  if (!(Get-Command git -ErrorAction SilentlyContinue)) {
    if (!(Get-Command winget -ErrorAction SilentlyContinue) -or (Read-Host 'Install Git using winget? [y/N]') -notmatch '^(y|yes)$') { throw 'Install Git first.' }
    winget install --id Git.Git -e
    if ($LASTEXITCODE) { throw 'Git installation failed.' }
  }
  $repo = 'danielschafi/diff-tool'
  $releases = gh release list -R $repo --json tagName,isDraft | ConvertFrom-Json
  if ($LASTEXITCODE) { throw 'Check gh auth login and repository access.' }
  $tag = ($releases | Where-Object { !$_.isDraft -and $_.tagName -match '^v\d+\.\d+\.\d+-alpha\.\d+$' } | Select-Object -First 1).tagName
  if (!$tag) { throw 'No published Diff Tool alpha found.' }
  $root = Join-Path $env:LOCALAPPDATA 'DiffTool'
  $app = Join-Path $root 'app'
  $bin = Join-Path $root 'bin'
  if ((Test-Path $root) -and !(Test-Path "$root\.alpha-install")) { throw "Refusing to replace $root" }
  $work = Join-Path $env:LOCALAPPDATA ([guid]::NewGuid().ToString())
  $file = 'diff-tool-win32-x64.tar.gz'
  New-Item -ItemType Directory -Path "$work\new" -Force | Out-Null
  try {
    gh release download $tag -R $repo -D $work -p $file -p "$file.sha256"
    if ($LASTEXITCODE) { throw 'Download failed.' }
    if ((Get-FileHash "$work\$file" -Algorithm SHA256).Hash -ne (Get-Content "$work\$file.sha256" -Raw).Trim()) { throw 'Checksum mismatch.' }
    tar -xzf "$work\$file" -C "$work\new"
    if ($LASTEXITCODE) { throw 'Extraction failed.' }
    & "$work\new\node.exe" "$work\new\dist\bin\diff-tool.js" --help | Out-Null
    if ($LASTEXITCODE) { throw 'Diff Tool startup failed.' }
    New-Item -ItemType Directory -Path $bin -Force | Out-Null
    New-Item -ItemType File -Path "$root\.alpha-install" -Force | Out-Null
    if (Test-Path $app) { Move-Item $app "$work\old" }
    Move-Item "$work\new" $app
    Set-Content -Encoding Ascii "$bin\diff-tool.cmd" '@"%~dp0..\app\node.exe" "%~dp0..\app\dist\bin\diff-tool.js" %*'
    $path = [Environment]::GetEnvironmentVariable('Path', 'User')
    if ($bin -notin ($path -split ';')) { [Environment]::SetEnvironmentVariable('Path', "$bin;$path", 'User') }
    $env:Path = "$bin;$env:Path"
    Write-Host "Installed Diff Tool $tag. Run diff-tool in a Git repository."
  } finally {
    if ((Test-Path "$work\old") -and !(Test-Path $app)) {
      try { Move-Item "$work\old" $app } catch { throw "Previous install saved at $work\old" }
    }
    Remove-Item $work -Recurse -Force
  }
}
