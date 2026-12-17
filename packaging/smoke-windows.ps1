# Requires PowerShell 7. Run against each installed ruca desktop executable.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$DesktopPath,
    [ValidateRange(1, 180)][int]$TimeoutSeconds = 45
)

$ErrorActionPreference = 'Stop'
$exe = (Get-Item -LiteralPath $DesktopPath).FullName
foreach ($file in 'Geist-OFL.txt', 'JetBrainsMono-OFL.txt', 'SymbolsNerdFontMono-OFL.txt', 'FONT-NOTICES.txt') {
    $notice = Get-Item -LiteralPath (Join-Path (Split-Path -Parent $exe) $file)
    if ($notice.Length -eq 0) { throw "Empty font notice $file" }
}
$id = [Guid]::NewGuid().ToString('N')
$profile = Join-Path ([IO.Path]::GetTempPath()) "ruca-webview-$id"
$server = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
$browser = $null

try {
    $server.Start()
    $origin = "http://127.0.0.1:$($server.LocalEndpoint.Port)"
    $page = "/$id/index.html"
    $marker = "/$id/rendered"
    $html = "<!doctype html><meta charset=utf-8><title>ruca test</title><script>fetch('$marker')</script>"
    $info = [Diagnostics.ProcessStartInfo]::new($exe, '--workspace-browser')
    $info.UseShellExecute = $false
    $info.RedirectStandardInput = $true
    $info.StandardInputEncoding = [Text.UTF8Encoding]::new($false)
    $info.RedirectStandardError = $true
    $info.Environment['WEBVIEW2_USER_DATA_FOLDER'] = $profile
    $info.Environment['WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS'] = "--disable-background-networking --disable-component-update --disable-sync --proxy-server=$origin --proxy-bypass-list=127.0.0.1"
    $browser = [Diagnostics.Process]::Start($info)
    $stderr = $browser.StandardError.ReadToEndAsync()
    $browser.StandardInput.WriteLine("$origin$page")
    $browser.StandardInput.Close()

    $served = $false
    $rendered = $false
    $clock = [Diagnostics.Stopwatch]::StartNew()
    while (!$rendered -and $clock.Elapsed.TotalSeconds -lt $TimeoutSeconds) {
        if ($browser.HasExited) {
            $detail = if ($stderr.Wait(1000)) { $stderr.Result } else { '' }
            throw "Workspace browser exited with code $($browser.ExitCode) before rendering. $detail"
        }
        if (!$server.Pending()) {
            Start-Sleep -Milliseconds 50
            continue
        }
        $client = $server.AcceptTcpClient()
        try {
            $stream = $client.GetStream()
            $stream.ReadTimeout = 1000
            $stream.WriteTimeout = 1000
            $reader = [IO.StreamReader]::new($stream, [Text.Encoding]::ASCII)
            $request = $reader.ReadLine()
            for ($i = 0; $i -lt 128 -and $clock.Elapsed.TotalSeconds -lt $TimeoutSeconds; $i++) {
                if ([string]::IsNullOrEmpty($reader.ReadLine())) { break }
            }
            $status = '404 Not Found'
            $body = ''
            if ($request -eq "GET $page HTTP/1.1") {
                $status = '200 OK'
                $body = $html
                $served = $true
            } elseif ($served -and $request -eq "GET $marker HTTP/1.1") {
                $status = '204 No Content'
                $rendered = $true
            }
            $headers = "HTTP/1.1 $status`r`nContent-Type: text/html`r`nContent-Length: $($body.Length)`r`nConnection: close`r`n`r`n"
            $bytes = [Text.Encoding]::ASCII.GetBytes($headers + $body)
            $stream.Write($bytes, 0, $bytes.Length)
        } catch [IO.IOException] {
            # Chromium can open a speculative connection and leave it idle.
        } finally {
            $client.Dispose()
        }
    }
    if (!$rendered) { throw "Timed out after $TimeoutSeconds s waiting for browser JavaScript at $marker (served page: $served)." }
    Write-Output "The installed workspace browser fetched the loopback page and ran its JavaScript ($exe)."
} finally {
    $server.Stop()
    if ($browser) {
        if (!$browser.HasExited) { $browser.Kill($true) }
        if (!$browser.WaitForExit(5000)) { throw 'The workspace browser did not exit during cleanup.' }
        $browser.Dispose()
    }
    for ($i = 0; $i -lt 30 -and (Test-Path -LiteralPath $profile); $i++) {
        try { Remove-Item -LiteralPath $profile -Recurse -Force } catch { Start-Sleep -Milliseconds 100 }
    }
    if (Test-Path -LiteralPath $profile) { throw "Could not clean up the temporary WebView2 profile at $profile." }
}
