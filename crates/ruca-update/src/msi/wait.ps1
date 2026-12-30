# This fixed script is compiled into Ruca. No code comes from the release,
# destination, environment or command line. All inputs are data.
$ErrorActionPreference = 'Stop'
$PSModuleAutoLoadingPreference = 'None'
$program = $env:RUCA_MSI_PROGRAM
$folder = [IO.Path]::GetDirectoryName($program)
$package = $env:RUCA_MSI_FILE
$engine = $env:RUCA_MSI_ENGINE
$owned = $false
$closed = $false
$started = $false

function Get-RucaMsiHash([IO.Stream]$stream) {
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        $stream.Position = 0
        return [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-', '')
    } finally {
        $sha.Dispose()
    }
}

function Test-RucaMsiProduct([string]$code, [string]$version) {
    $get = [Reflection.BindingFlags]::GetProperty
    $type = $registry.GetType()
    $state = $type.InvokeMember('ProductState', $get, $null, $registry, @($code))
    if ($state -ne 5) { return $false }
    $registered = $type.InvokeMember('ProductInfo', $get, $null, $registry, @($code, 'VersionString'))
    $path = $type.InvokeMember('ComponentPath', $get, $null, $registry, @($code, $env:RUCA_MSI_DESKTOP))
    if ($registered -ne $version -or $path -ne $program) { return $false }
    foreach ($item in @($program, $folder, [IO.Path]::GetDirectoryName($folder))) {
        if ([IO.File]::GetAttributes($item) -band [IO.FileAttributes]::ReparsePoint) { return $false }
    }
    return $true
}

function Test-RucaMsiPrevious {
    if (-not (Test-RucaMsiProduct $env:RUCA_MSI_CURRENT $env:RUCA_MSI_OLD_VERSION)) { return $false }
    $original = [IO.File]::OpenRead($program)
    try {
        return (Get-RucaMsiHash $original) -eq $env:RUCA_MSI_PREVIOUS
    } finally {
        $original.Dispose()
    }
}

function New-RucaMsiProcess([string]$path) {
    $process = [Diagnostics.Process]::new()
    $process.StartInfo.FileName = $path
    $process.StartInfo.WorkingDirectory = [IO.Path]::GetDirectoryName($path)
    $process.StartInfo.UseShellExecute = $false
    $variables = $process.StartInfo.EnvironmentVariables
    foreach ($key in @($variables.Keys)) {
        if ($key -like 'RUCA_MSI_*') { $variables.Remove($key) }
    }
    return $process
}

function Start-RucaMsiDesktop {
    $desktop = New-RucaMsiProcess $program
    foreach ($key in @('RUCA_HOME', 'ORCA_RUST_HOME', 'PATH')) {
        $value = [Environment]::GetEnvironmentVariable('RUCA_MSI_REOPEN_' + $key)
        if ($value) { $desktop.StartInfo.EnvironmentVariables[$key] = $value }
    }
    $desktop.StartInfo.EnvironmentVariables.Remove('PSModulePath')
    if (-not $desktop.Start()) { throw 'Reopen Ruca manually.' }
}

function Show-RucaMsiNotice([string]$text) {
    $window = [Activator]::CreateInstance([Type]::GetTypeFromProgID('WScript.Shell'))
    [void]$window.Popup($text, 0, 'Ruca update', 48)
}

try {
    $parent = [Diagnostics.Process]::GetProcessById([int]$env:RUCA_MSI_PARENT)
    if ($parent.MainModule.FileName -ne $program) { throw 'Window changed.' }
    $registry = [Activator]::CreateInstance([Type]::GetTypeFromProgID('WindowsInstaller.Installer'))
    $held = [IO.File]::Open($package, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
    $system = [IO.File]::OpenRead($engine)
    if ($held.Length -ne [long]$env:RUCA_MSI_SIZE -or -not (Test-RucaMsiPrevious)) { throw 'Installation changed.' }
    $ready = [Console]::OpenStandardOutput()
    $ready.WriteByte(1)
    $ready.Flush()
    if ([Console]::OpenStandardInput().ReadByte() -ne 1) { throw 'Handoff cancelled.' }
    $owned = $true
    if (-not $parent.WaitForExit(120000)) { throw 'Ruca is still open.' }
    $closed = $true
    if (-not (Test-RucaMsiPrevious)) { throw 'Installation changed.' }

    # A session worker may be keeping a Ruca file in use. Never terminate
    # the worker, a second desktop, or any unrelated application.
    foreach ($name in @('ruca-desktop.exe', 'ruca.exe', 'ruca-host.exe', 'ruca-remote.exe',
                        'ruca-update.exe', 'ruca-session.exe', 'WebView2Loader.dll')) {
        $file = [IO.Path]::Combine($folder, $name)
        if ([IO.File]::GetAttributes($file) -band [IO.FileAttributes]::ReparsePoint) { throw 'File moved.' }
        $test = [IO.File]::Open($file, [IO.FileMode]::Open, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
        $test.Dispose()
    }

    $install = New-RucaMsiProcess $engine
    $quote = [char]34
    $install.StartInfo.Arguments = '/i ' + $quote + $package + $quote + ' /norestart MSIRESTARTMANAGERCONTROL=Disable MSIDISABLERMRESTART=1'
    if ($held.Length -ne [long]$env:RUCA_MSI_SIZE -or (Get-RucaMsiHash $held) -ne $env:RUCA_MSI_HASH) {
        throw 'Installer changed.'
    }
    if (-not $install.Start()) { throw 'Installer unavailable.' }
    $install.WaitForExit()
    if ($install.ExitCode -eq 3010) {
        Show-RucaMsiNotice 'Windows needs a restart to finish the update. Restart when ready.'
    } elseif ($install.ExitCode -eq 0 -and (Test-RucaMsiProduct $env:RUCA_MSI_PRODUCT $env:RUCA_MSI_VERSION)) {
        Start-RucaMsiDesktop
        $started = $true
    } else {
        throw 'Installation was not confirmed.'
    }
} catch {
    if ($closed -and -not $started) {
        try {
            if (Test-RucaMsiPrevious) {
                Start-RucaMsiDesktop
                $started = $true
            }
        } catch {}
        if ($started) {
            Show-RucaMsiNotice 'The update did not complete. Ruca reopened the previous version. Close running sessions and try again.'
        } else {
            Show-RucaMsiNotice 'Windows did not confirm the installation. Check Ruca in Installed apps before reopening.'
        }
    }
} finally {
    if ($held) { $held.Dispose() }
    if ($system) { $system.Dispose() }
    if ($owned) {
        [IO.File]::Delete($package)
        [IO.Directory]::Delete([IO.Path]::GetDirectoryName($package), $false)
    }
}
