$ErrorActionPreference = 'Stop'

if ($env:GITHUB_ACTIONS -cne 'true' -or $env:RUNNER_ENVIRONMENT -cne 'github-hosted') {
    throw 'Run this installer test only on a disposable GitHub-hosted runner.'
}

$installers = @(Get-ChildItem 'app/src-tauri/target/release/bundle/nsis/*-setup.exe')
if ($installers.Count -ne 1) {
    throw 'Expected exactly one installer.'
}
$installer = $installers[0].FullName
$installDir = Join-Path $env:RUNNER_TEMP 'Mesa Light installer test'
$bin = Join-Path $installDir 'bin'
$seek = Join-Path $bin 'seek.exe'
$uninstaller = Join-Path $installDir 'uninstall.exe'

function Invoke-Setup($executable, $options) {
    $process = Start-Process -FilePath $executable -ArgumentList $options -Wait -PassThru
    if ($process.ExitCode -ne 0) {
        throw "$(Split-Path -Leaf $executable) failed with exit code $($process.ExitCode)."
    }
}

function Assert-Seek {
    if (-not (Test-Path -LiteralPath $seek -PathType Leaf)) {
        throw 'The installer did not place seek.exe in bin.'
    }
    $version = & $seek -version
    if ($LASTEXITCODE -ne 0 -or -not ($version -join '').Trim()) {
        throw 'seek -version failed or returned no version.'
    }
    Write-Host "Installed CLI: $version"
}

function Assert-UserPath($expected) {
    $actual = $environment.GetValue('Path', $null, 'DoNotExpandEnvironmentNames')
    if ($actual -cne $expected -or $environment.GetValueKind('Path') -ne 'ExpandString') {
        throw 'The raw user PATH or its registry type differed from the expected value.'
    }
}

$environment = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
$previous = $environment.GetValue('Path', $null, 'DoNotExpandEnvironmentNames')
$previousKind = if ($null -ne $previous) { $environment.GetValueKind('Path') }

# Include a long, unexpanded value so the test catches truncation and expansion.
$markers = (1..40 | ForEach-Object { "%LOCALAPPDATA%\Mesa test path $_" }) -join ';'
$baseline = if ($previous) { "$previous;$markers" } else { $markers }
$expected = "$baseline;$bin"

try {
    $environment.SetValue('Path', $baseline, 'ExpandString')
    Invoke-Setup $installer "/S /NS /D=$installDir"
    Assert-Seek
    Assert-UserPath $expected

    # Keep the old file open with rename sharing but deny writes during update.
    $oldSeek = [IO.File]::Open($seek, 'Open', 'Read', [IO.FileShare]::Read -bor [IO.FileShare]::Delete)
    try {
        Invoke-Setup $installer "/S /NS /UPDATE /D=$installDir"
        Assert-Seek
        Assert-UserPath $expected
    }
    finally {
        $oldSeek.Dispose()
    }

    Invoke-Setup $uninstaller "/S /UPDATE _?=$installDir"
    Assert-UserPath $expected

    Invoke-Setup $installer "/S /NS /D=$installDir"
    Assert-Seek
    Assert-UserPath $expected
    Invoke-Setup $uninstaller "/S _?=$installDir"
    Assert-UserPath $baseline
    if (Test-Path -LiteralPath $seek) {
        throw 'Uninstall left seek.exe installed.'
    }
    Write-Host 'Silent install, update and uninstall preserved the user PATH.'
}
finally {
    if ($null -eq $previous) {
        $environment.DeleteValue('Path', $false)
    } else {
        $environment.SetValue('Path', $previous, $previousKind)
    }
    $environment.Dispose()
}
