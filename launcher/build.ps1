# Builds VIX-PC.exe (the VIX-PC launcher) next to "Start VIX-PC.cmd",
# with the C# compiler of the .NET Framework that ships with Windows. Nothing is downloaded.
$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$csc = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
if (-not (Test-Path $csc)) { throw "No C# compiler at $csc" }
$out = Join-Path (Split-Path -Parent $here) 'VIX-PC.exe'
& $csc /nologo /target:winexe /optimize+ /out:$out /r:System.Windows.Forms.dll /r:System.Drawing.dll /r:System.Management.dll (Join-Path $here 'VixPc.cs')
if ($LASTEXITCODE -ne 0) { throw "csc failed: $LASTEXITCODE" }
"built $out"
