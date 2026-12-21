param(
    [Parameter(Mandatory)][string]$Executable,
    [string]$FixtureRoot,
    [ValidateSet('Setup','Ordinary','Denied','Elevated')][string]$Mode = 'Setup'
)
$ErrorActionPreference = 'Stop'
function Require([bool]$ok, [string]$why) { if (-not $ok) { throw $why } }

function Current-Role {
    $id = [Security.Principal.WindowsIdentity]::GetCurrent()
    @{
        sid = $id.User.Value
        administrator = [Security.Principal.WindowsPrincipal]::new($id).IsInRole(
            [Security.Principal.WindowsBuiltInRole]::Administrator)
    }
}

function Set-DirAcl([string]$path, [string]$serviceRights) {
    $aclArgs = @($path, '/inheritance:r','/grant:r','*S-1-5-18:(OI)(CI)F','*S-1-5-32-544:(OI)(CI)F')
    if ($serviceRights) { $aclArgs += "*S-1-5-19:(OI)(CI)$serviceRights" }
    & icacls.exe @aclArgs | Out-Null
    Require ($LASTEXITCODE -eq 0) "Could not set private fixture ACL: $path"
}

function Invoke-KernelCase {
    $role = Current-Role
    $elevated = $Mode -eq 'Elevated'
    Require ($role.administrator -eq $elevated -and ($elevated -or $role.sid -eq 'S-1-5-19')) 'Actual Windows token did not match the fixture role'
    $case = if ($Mode -eq 'Ordinary') { 'ordinary' } else { 'protected' }
    $caseDir = Join-Path $FixtureRoot $case
    $records = Join-Path $FixtureRoot 'records'
    $log = Join-Path $records "$Mode.stdout"
    $err = Join-Path $records "$Mode.stderr"
    $boot = Join-Path $caseDir 'boot.json'
    $ledger = Join-Path $caseDir 'db\kernel.db'
    $launch = @{
        FilePath = $Executable; ArgumentList = @('--config', ('"{0}"' -f $boot), '--headless')
        WorkingDirectory = $caseDir; RedirectStandardOutput = $log; RedirectStandardError = $err
        WindowStyle = 'Hidden'; PassThru = $true
    }
    $proc = Start-Process @launch
    try {
        $clock = [Diagnostics.Stopwatch]::StartNew()
        $ready = $false
        while ($clock.Elapsed.TotalSeconds -lt 18) {
            $proc.Refresh()
            $contents = ''
            if (Test-Path -LiteralPath $log) {
                $fs = [IO.File]::Open($log, 'Open', 'Read', 'ReadWrite')
                try {
                    $reader = [IO.StreamReader]::new($fs)
                    try { $contents = $reader.ReadToEnd() } finally { $reader.Dispose() }
                } finally { $fs.Dispose() }
            }
            if ($contents.Contains('Microkernel runtime active')) { $ready = $true; break }
            if ($proc.HasExited) { break }
            Start-Sleep -Milliseconds 40
        }
        if ($Mode -ne 'Denied') {
            Require ($ready -and -not $proc.HasExited -and (Test-Path -LiteralPath $ledger -PathType Leaf)) 'Expected readiness and a database'
        } else {
            Require ($proc.HasExited -and $proc.ExitCode -ne 0 -and -not $ready) 'Protected database was not rejected before readiness'
            $prefix = '[KernelPreflight] '
            $rows = @(Get-Content -LiteralPath $err | Where-Object { $_.StartsWith($prefix) } |
                ForEach-Object { $_.Substring($prefix.Length) | ConvertFrom-Json } |
                Where-Object { $_.check_id -eq 'E02' -and $_.status -eq 'failed' -and
                    $_.reason -eq 'required_directory_not_writable' -and $_.path -eq (Join-Path $caseDir 'db') })
            Require ($rows.Count -eq 1) 'Missing E02 for the actual protected database directory'
        }
    } finally {
        $proc.Refresh()
        if (-not $proc.HasExited) { $proc.Kill(); $proc.WaitForExit() }
        $proc.Dispose()
    }
    $stage = Join-Path $records "$Mode.pending"
    @{ mode = $Mode; ready = $ready; sid = $role.sid; administrator = $role.administrator } |
        ConvertTo-Json -Compress | Set-Content -LiteralPath $stage -Encoding ascii
    Move-Item -LiteralPath $stage -Destination (Join-Path $records "$Mode.done")
}

if ($Mode -ne 'Setup') {
    try { Invoke-KernelCase } catch {
        $_.ToString() | Set-Content -LiteralPath (Join-Path $FixtureRoot "records\$Mode.failure") -Encoding utf8
        exit 1
    }
    exit 0
}

Require ((Current-Role).administrator) 'This check needs an elevated disposable Windows runner'
$name = "Atelier-CI52-$(New-Guid)"
$publicDocs = (Resolve-Path -LiteralPath (Join-Path $env:PUBLIC 'Documents')).Path
$root = (New-Item -ItemType Directory -Path (Join-Path $publicDocs $name)).FullName
$records = Join-Path $root 'records'
try {
    Set-DirAcl $root 'RX'
    $binary = Join-Path $root 'atelier-kernel.exe'
    $worker = Join-Path $root 'roles.ps1'
    Copy-Item -LiteralPath (Resolve-Path -LiteralPath $Executable).Path -Destination $binary
    Copy-Item -LiteralPath $PSCommandPath -Destination $worker
    New-Item -ItemType Directory -Path $records | Out-Null
    Set-DirAcl $records 'M'
    foreach ($case in @('ordinary','protected')) {
        $caseDir = Join-Path $root $case
        New-Item -ItemType Directory -Path $caseDir | Out-Null
        foreach ($resource in @('db','files')) {
            $dir = Join-Path $caseDir $resource
            New-Item -ItemType Directory -Path $dir | Out-Null
            $rights = if ($case -eq 'ordinary' -or $resource -eq 'files') { 'M' } else { '' }
            Set-DirAcl $dir $rights
        }
        '{"db_path":"./db/kernel.db","project_root":"./files","domains":[]}' |
            Set-Content -LiteralPath (Join-Path $caseDir 'boot.json') -Encoding ascii
    }

    # Use a built-in non-admin account, not a mocked role or a new user.
    $service = [Security.Principal.SecurityIdentifier]::new('S-1-5-19').Translate([Security.Principal.NTAccount]).Value
    $principal = New-ScheduledTaskPrincipal -UserId $service -LogonType ServiceAccount -RunLevel Limited
    $shell = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
    foreach ($case in @('Ordinary','Denied','Elevated')) {
        if ($case -eq 'Elevated') {
            & $shell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $worker -Executable $binary -FixtureRoot $root -Mode $case
        } else {
            $task = "$name-$case"
            $registered = $false
            try {
                $taskArgs = '-NoProfile -NonInteractive -ExecutionPolicy Bypass -File "{0}" -Executable "{1}" -FixtureRoot "{2}" -Mode {3}' -f $worker,$binary,$root,$case
                $action = New-ScheduledTaskAction -Execute $shell -Argument $taskArgs
                $settings = New-ScheduledTaskSettingsSet -ExecutionTimeLimit (New-TimeSpan -Seconds 35)
                Register-ScheduledTask -TaskName $task -Action $action -Principal $principal -Settings $settings | Out-Null
                $registered = $true
                Start-ScheduledTask -TaskName $task
                $clock = [Diagnostics.Stopwatch]::StartNew()
                while ($clock.Elapsed.TotalSeconds -lt 25 -and
                        -not (Test-Path -LiteralPath (Join-Path $records "$case.done")) -and
                        -not (Test-Path -LiteralPath (Join-Path $records "$case.failure"))) {
                    Start-Sleep -Milliseconds 80
                }
            } finally {
                if ($registered) {
                    Stop-ScheduledTask -TaskName $task -ErrorAction SilentlyContinue
                    Unregister-ScheduledTask -TaskName $task -Confirm:$false
                }
            }
        }
        $done = Join-Path $records "$case.done"
        $failure = Join-Path $records "$case.failure"
        foreach ($stream in @('stdout','stderr','failure')) {
            $path = Join-Path $records "$case.$stream"
            if (Test-Path -LiteralPath $path) { Get-Content -LiteralPath $path }
        }
        Require ((Test-Path -LiteralPath $done) -and -not (Test-Path -LiteralPath $failure)) "Windows role $case did not produce a completion witness"
        $witness = Get-Content -LiteralPath $done -Raw | ConvertFrom-Json
        Require ($witness.mode -eq $case -and $witness.ready -eq ($case -ne 'Denied')) "Unexpected role result for $case"
        Get-Content -LiteralPath $done
        if ($case -eq 'Denied') {
            Require (-not (Get-ChildItem -LiteralPath (Join-Path $root 'protected\db') -Force)) 'Denied kernel left resources in the protected DB directory'
        }
    }
} finally {
    $verified = (Resolve-Path -LiteralPath $root).Path
    Require ($verified -eq (Join-Path $publicDocs $name)) 'Refusing cleanup outside the exact fixture'
    Remove-Item -LiteralPath $verified -Recurse -Force
}
