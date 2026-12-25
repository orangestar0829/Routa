# Run as an ordinary Windows user. Both processes use an isolated pipe and temp data.
# CI can pass the staged, pre-built binaries, with no access to the build workspace.
param([string]$PreparedBinaries)

$ErrorActionPreference = 'Stop'
$runDir = Join-Path $env:TEMP ('routa-desktop-host-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $runDir
$buildLog = Join-Path $runDir 'build.jsonl'
$serviceOut = Join-Path $runDir 'service.out'
$serviceErr = Join-Path $runDir 'service.err'
$previousDir = $env:ROUTA_TEST_DESKTOP_DIR
$previousCore = $env:ROUTA_TEST_MIHOMO

Push-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
try {
    $env:ROUTA_TEST_DESKTOP_DIR = $runDir
    if ($PreparedBinaries) {
        $env:ROUTA_TEST_MIHOMO = Join-Path $PreparedBinaries 'mihomo.exe'
        $service = Join-Path $PreparedBinaries 'service-test.exe'
        $desktop = Join-Path $PreparedBinaries 'desktop-test.exe'
        foreach ($file in $env:ROUTA_TEST_MIHOMO, $service, $desktop) {
            if (!(Test-Path -LiteralPath $file -PathType Leaf)) {
                throw "Missing staged integration binary: $file"
            }
        }
    } else {
        $env:ROUTA_TEST_MIHOMO = (Resolve-Path 'src-tauri/binaries/mihomo-x86_64-pc-windows-msvc.exe').Path
        cargo test --manifest-path src-tauri/Cargo.toml --workspace --locked --no-run --message-format=json > $buildLog
        if ($LASTEXITCODE) {
            Get-Content -LiteralPath $buildLog | ConvertFrom-Json |
                Where-Object reason -eq 'compiler-message' | ForEach-Object { $_.message.rendered }
            throw 'Could not build the integration tests.'
        }
        $bins = Get-Content -LiteralPath $buildLog | ConvertFrom-Json |
            Where-Object { $_.reason -eq 'compiler-artifact' -and $_.profile.test -and $_.executable }
        $service = ($bins | Where-Object { $_.target.name -eq 'routa-procsvc' }).executable
        $desktop = ($bins | Where-Object { $_.target.name -eq 'routa_lib' }).executable
    }
    $fixture = 'server::tests::pipe::managed_core_test::desktop_service_fixture'
    $options = @{
        FilePath = $service
        ArgumentList = @('--exact', $fixture, '--ignored', '--nocapture')
        WorkingDirectory = (Get-Location).Path
        RedirectStandardOutput = $serviceOut
        RedirectStandardError = $serviceErr
        WindowStyle = 'Hidden'
        PassThru = $true
    }
    $child = Start-Process @options
    try {
        $pipeFile = Join-Path $runDir 'pipe'
        $deadline = [DateTime]::UtcNow.AddSeconds(12)
        while (!(Test-Path -LiteralPath $pipeFile) -and !$child.HasExited -and [DateTime]::UtcNow -lt $deadline) {
            Start-Sleep -Milliseconds 100
        }
        if (!(Test-Path -LiteralPath $pipeFile)) { throw 'The service fixture did not start.' }
        $output = & $desktop --exact runtime::tests::desktop_service_lifecycle --ignored --nocapture
        $code = $LASTEXITCODE
        $output
        if ($code -ne 0 -or ($output -join ' ') -notmatch '1 passed; 0 failed') {
            throw "Desktop test failed ($code)."
        }
    } finally {
        Set-Content -LiteralPath (Join-Path $runDir 'done') -Value 'finished'
        if (!$child.WaitForExit(12000)) {
            $child.Kill()
            throw 'Service fixture timed out.'
        }
        Get-Content -LiteralPath $serviceOut
        Get-Content -LiteralPath $serviceErr
    }
    if ($child.ExitCode -ne 0 -or (Get-Content -LiteralPath $serviceOut -Raw) -notmatch '1 passed; 0 failed') {
        throw 'Service fixture failed.'
    }
    foreach ($file in 'done', 'pipe', 'build.jsonl', 'service.out', 'service.err') {
        $path = Join-Path $runDir $file
        if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path }
    }
    Remove-Item -LiteralPath $runDir
} catch {
    throw "$($_.Exception.Message) Logs: $runDir"
} finally {
    $env:ROUTA_TEST_DESKTOP_DIR = $previousDir
    $env:ROUTA_TEST_MIHOMO = $previousCore
    Pop-Location
}
