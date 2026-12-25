# Only use this provisioning wrapper on disposable GitHub-hosted Windows runners.
# Ordinary user developer sessions should run test-managed-core.ps1 directly.
$ErrorActionPreference = 'Stop'
if (!$IsWindows -or $env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'This wrapper is only intended for GitHub-hosted Windows CI.'
}
$stage = Join-Path $env:ProgramData ('routa-ci-' + [guid]::NewGuid().ToString('N'))
$bin = Join-Path $stage 'bin'
$run = Join-Path $stage 'run'
$account = 'routa_' + [guid]::NewGuid().ToString('N').Substring(0, 10)
$identity = "$env:COMPUTERNAME\$account"
$user = $null
$child = $null

Push-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
try {
    $null = New-Item -ItemType Directory -Path $stage
    # Keep the build stage private. The test account gets no permission on the workspace.
    $runnerSid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    & icacls.exe $stage /inheritance:r /grant:r '*S-1-5-18:(OI)(CI)F' '*S-1-5-32-544:(OI)(CI)F' "*${runnerSid}:(OI)(CI)F" | Out-Null
    if ($LASTEXITCODE) { throw 'Could not restrict the private test stage.' }
    $null = New-Item -ItemType Directory -Path $bin,$run

    # Compile as the build user from the exact checked-out source.
    $build = Join-Path $stage 'build.jsonl'
    cargo test --manifest-path src-tauri/Cargo.toml --workspace --locked --no-run --message-format=json > $build
    if ($LASTEXITCODE) {
        Get-Content -LiteralPath $build | ConvertFrom-Json |
            Where-Object reason -eq 'compiler-message' | ForEach-Object { $_.message.rendered }
        throw 'Could not build the integration tests.'
    }
    $bins = Get-Content -LiteralPath $build | ConvertFrom-Json |
        Where-Object { $_.reason -eq 'compiler-artifact' -and $_.profile.test -and $_.executable }
    $service = @($bins | Where-Object { $_.target.name -eq 'routa-procsvc' })
    $desktop = @($bins | Where-Object { $_.target.name -eq 'routa_lib' })
    if ($service.Count -ne 1 -or $desktop.Count -ne 1) { throw 'Integration binaries not uniquely identified.' }
    Copy-Item -LiteralPath $service[0].executable (Join-Path $bin 'service-test.exe')
    Copy-Item -LiteralPath $desktop[0].executable (Join-Path $bin 'desktop-test.exe')
    Copy-Item -LiteralPath 'src-tauri/binaries/mihomo-x86_64-pc-windows-msvc.exe' (Join-Path $bin 'mihomo.exe')
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'test-managed-core.ps1') $bin

    # An ephemeral ordinary account, not an administrator and not LocalSystem.
    $password = ConvertTo-SecureString ('A!4a' + [guid]::NewGuid().ToString('N')) -AsPlainText -Force
    $user = New-LocalUser -Name $account -Password $password -AccountNeverExpires
    $users = Get-LocalGroup -SID 'S-1-5-32-545'
    if (!(Get-LocalGroupMember -Group $users | Where-Object SID -eq $user.SID)) {
        Add-LocalGroupMember -Group $users -Member $user
    }
    $sid = $user.SID.Value
    # The user can traverse the stage, read/execute the staged fixtures, and modify
    # only its run directory (TEMP/TMP, control files, and transcript).
    & icacls.exe $stage /grant:r "*${sid}:RX" | Out-Null
    if ($LASTEXITCODE) { throw 'Could not grant access to the test stage.' }
    & icacls.exe $bin /grant:r "*${sid}:(OI)(CI)RX" | Out-Null
    if ($LASTEXITCODE) { throw 'Could not grant read/execute access to the test binaries.' }
    & icacls.exe $run /grant:r "*${sid}:(OI)(CI)M" | Out-Null
    if ($LASTEXITCODE) { throw 'Could not grant write access to the private run directory.' }

    $entry = Join-Path $bin 'test-as-user.ps1'
    @'
$ErrorActionPreference = 'Stop'
$run = Join-Path (Split-Path -Parent $PSScriptRoot) 'run'
# Start-Process -Credential can inherit the runner's inaccessible TEMP/TMP.
$env:TEMP = $run
$env:TMP = $run
Start-Transcript -Path (Join-Path $run 'test-transcript.txt')
try {
    & (Join-Path $PSScriptRoot 'test-managed-core.ps1') -PreparedBinaries $PSScriptRoot
    Set-Content -LiteralPath (Join-Path $run 'completed') -Value 'finished'
} finally {
    Stop-Transcript
}
'@ | Set-Content -LiteralPath $entry

    # Do not echo either the password or the credentials object.
    $creds = [pscredential]::new($identity, $password)
    $child = Start-Process -FilePath (Join-Path $PSHOME 'pwsh.exe') -Credential $creds -LoadUserProfile -WorkingDirectory $run -ArgumentList @('-NoProfile', '-NonInteractive', '-File', ('"' + $entry + '"')) -PassThru
    if (!$child.WaitForExit(150000)) { throw 'Ordinary-user desktop test timed out.' }
    if ($child.ExitCode -ne 0 -or !(Test-Path -LiteralPath (Join-Path $run 'completed'))) {
        throw 'Ordinary-user desktop test did not complete successfully.'
    }
} finally {
    try {
        if ($child -and !$child.HasExited) {
            $child.Kill($true)
            if (!$child.WaitForExit(10000)) { throw 'Could not stop the test process tree.' }
        }
        $transcript = Join-Path $run 'test-transcript.txt'
        if (Test-Path -LiteralPath $transcript) { Get-Content -LiteralPath $transcript }
    } finally {
        try {
            if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
        } finally {
            if ($user) { Remove-LocalUser -InputObject $user }
            Pop-Location
        }
    }
}
