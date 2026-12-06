@echo off
rem Builds "VIX-PC Setup.exe" from VixSetup.cs with the C# compiler that comes with Windows (.NET Framework 4).
setlocal
set "CSC=%WINDIR%\Microsoft.NET\Framework64\v4.0.30319\csc.exe"
if not exist "%CSC%" (echo The .NET Framework 4 C# compiler is not on this PC. & pause & exit /b 1)
pushd "%~dp0"
"%CSC%" -nologo -target:winexe -r:System.Windows.Forms.dll -r:System.Drawing.dll -r:System.Management.dll -r:Microsoft.CSharp.dll -r:System.Core.dll "-out:VIX-PC Setup.exe" VixSetup.cs
set "RC=%ERRORLEVEL%"
popd
if "%RC%"=="0" (echo Built: "%~dp0VIX-PC Setup.exe") else (pause)
exit /b %RC%
