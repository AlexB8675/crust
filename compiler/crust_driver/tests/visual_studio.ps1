# Runs a program in a hidden Visual Studio, stops at a few lines, and prints what its windows would show.
#
#   visual_studio.ps1 -Exe PROGRAM -Stops "FILE:LINE,FILE:LINE"
#
# For each stop: `stop FUNCTION`, then `NAME: TYPE = VALUE` for every variable and `NAME.PART = VALUE` for what is
# inside it. First of all, it says where stepping into the program leads.
param([string]$Exe, [string]$Stops)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$Exe = (Resolve-Path $Exe).Path

# Visual Studio refuses calls while it is busy. PowerShell turns that into an error for a method, and into nothing for a
# property.
$watch = [Diagnostics.Stopwatch]::StartNew()
function Invoke-Patiently([scriptblock]$Action, [switch]$IsProperty) {
    while ($true) {
        try {
            $result = & $Action
            # The comma keeps a list in one piece.
            if (-not $IsProperty -or $null -ne $result) { return , $result }
            $problem = "no answer from {$Action}"
        } catch { $problem = $_ }
        if ($watch.Elapsed.TotalSeconds -gt 50) { throw $problem }
        Start-Sleep -Milliseconds 50
    }
}
function Get-Patiently([scriptblock]$Property) { Invoke-Patiently $Property -IsProperty }

function Show-Stop($Debugger) {
    $frame = Get-Patiently { $Debugger.CurrentStackFrame }
    "stop $(Get-Patiently { $frame.FunctionName })"
    foreach ($local in (Get-Patiently { , $frame.Locals })) {
        "$($local.Name): $($local.Type) = $($local.Value)"
        foreach ($part in $local.DataMembers) { "$($local.Name).$($part.Name) = $($part.Value)" }
    }
}

# Only a process that was started here may be stopped at the end. One that somebody has opened to work with it doesn't
# have this option.
function Get-Hidden { @(Get-CimInstance Win32_Process -Filter "Name = 'devenv.exe' AND CommandLine LIKE '%-Embedding%'") }
$before = Get-Hidden | ForEach-Object ProcessId
$newest = 40..16 | Where-Object { [Type]::GetTypeFromProgID("VisualStudio.DTE.$_.0") } | Select-Object -First 1
if (-not $newest) { throw 'Visual Studio was not found' }
$studio = New-Object -ComObject "VisualStudio.DTE.$newest.0"
$own = Get-Hidden | Where-Object { $before -notcontains $_.ProcessId } | ForEach-Object { Get-Process -Id $_.ProcessId }
try {
    Invoke-Patiently { $studio.SuppressUI = $true }
    Invoke-Patiently { $studio.ExecuteCommand('File.OpenProject', "`"$Exe`"") }
    $debugger = Get-Patiently { $studio.Debugger }
    Invoke-Patiently { $debugger.StepInto($true) }
    Show-Stop $debugger
    foreach ($stop in $Stops -split ',') {
        $file, $line = $stop -split ':(?=\d+$)'
        Invoke-Patiently { $debugger.Breakpoints.Add('', $file, [int]$line) } | Out-Null
    }
    foreach ($stop in $Stops -split ',') {
        Invoke-Patiently { $debugger.Go($true) }
        Show-Stop $debugger
    }
    Invoke-Patiently { $debugger.Stop($true) }
    Invoke-Patiently { $studio.Solution.Close($false) }
} finally {
    try { $studio.Quit() } catch { "can't close Visual Studio: $_" }
    foreach ($process in $own) {
        if (-not $process.WaitForExit(10000)) { $process.Kill() }
    }
}
