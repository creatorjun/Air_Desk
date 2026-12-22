#Requires -Version 5.1
# Run after the release builds with x64 Windows PowerShell -STA.
[CmdletBinding()]
param([ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version = '0.3.0')
$ErrorActionPreference = 'Stop'
if (-not [Environment]::Is64BitProcess -or [Threading.Thread]::CurrentThread.GetApartmentState() -ne 'STA') {
    throw 'Use x64 powershell.exe -STA -File tests\Test-Icons.ps1'
}
$root = Split-Path -Parent $PSScriptRoot
$ico = Join-Path $root 'assets\AirDesk.ico'
$setup = Join-Path $root "dist\AirDesk-Setup-$Version.exe"
$files = Join-Path $root 'dist\AirDesk-Files.exe'
$wake = Join-Path $root 'dist\AirDesk-Skill.exe'
$binaries = @($setup, $files, $wake, (Join-Path $root 'target\release\air-desk.exe'),
    (Join-Path $root 'target\wake\AirDeskAI.exe'))

Add-Type -AssemblyName System.Windows.Forms
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Drawing;
using System.IO;
using System.Runtime.InteropServices;

public static class AirDeskIconCheck {
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern uint PrivateExtractIcons(string path, int index, int width, int height,
        out IntPtr icon, out uint id, uint count, uint flags);
    [DllImport("user32.dll")] static extern bool DestroyIcon(IntPtr icon);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern IntPtr SendMessage(IntPtr window, int message, IntPtr kind, IntPtr data);

    static string Pixels(IntPtr handle) {
        if (handle == IntPtr.Zero) throw new InvalidOperationException("Missing icon");
        using (var icon = Icon.FromHandle(handle))
        using (var bitmap = icon.ToBitmap())
        using (var bytes = new MemoryStream()) {
            bitmap.Save(bytes, System.Drawing.Imaging.ImageFormat.Png);
            return Convert.ToBase64String(bytes.ToArray());
        }
    }
    public static string Extract(string path, int size) {
        IntPtr handle;
        uint id;
        if (PrivateExtractIcons(path, 0, size, size, out handle, out id, 1, 0) != 1)
            throw new InvalidOperationException("Cannot extract icon from " + path);
        try { return Pixels(handle); } finally { DestroyIcon(handle); }
    }
    public static string Window(IntPtr window, int kind) {
        // WM_GETICON returns a borrowed handle. ICON_SMALL = 0, ICON_BIG = 1.
        return Pixels(SendMessage(window, 0x7f, new IntPtr(kind), IntPtr.Zero));
    }
}
'@

# Check the first shell icon at every size in the ICO directory (zero means 256).
$bytes = [IO.File]::ReadAllBytes($ico)
$sizes = for ($i = 0; $i -lt [BitConverter]::ToUInt16($bytes, 4); $i++) {
    $size = $bytes[6 + 16 * $i]
    if ($size) { $size } else { 256 }
}
foreach ($size in 16,32,48,256) {
    if ($size -notin $sizes) { throw "Missing $size px source icon" }
}
foreach ($size in $sizes) {
    $expected = [AirDeskIconCheck]::Extract($ico, $size)
    foreach ($path in $binaries) {
        if ([AirDeskIconCheck]::Extract($path, $size) -cne $expected) { throw "$path differs at $size px" }
    }
}
Write-Output "PASS $($binaries.Count) executables at $($sizes -join ', ') px"

# Creating HWNDs without Show() avoids Main, Shown, service access and polling.
$reference = [Windows.Forms.Form]::new()
$reference.Icon = [Drawing.Icon]::new($ico)
function Assert-AirDeskFormIcon([string]$Path, [string]$Name, [object[]]$Arguments = @()) {
    $type = [Reflection.Assembly]::Load([IO.File]::ReadAllBytes($Path)).GetType($Name, $true)
    $flags = [Reflection.BindingFlags]'Public, NonPublic, Instance'
    $form = [Activator]::CreateInstance($type, $flags, $null, $Arguments, $null)
    try {
        if (-not $form.ShowIcon -or -not $form.ControlBox) { throw "Icon hidden on $Name" }
        foreach ($kind in 0,1) {
            $expected = [AirDeskIconCheck]::Window($reference.Handle, $kind)
            if ([AirDeskIconCheck]::Window($form.Handle, $kind) -cne $expected) {
                throw "WM_GETICON($kind) mismatch on $Name"
            }
        }
        Write-Output "PASS $Name small and large window icons"
        if ($Name -eq 'AirDesk.Wake.Window') {
            # Exercise the .NET Framework drawing path for both BMP and PNG frames.
            $paint = $type.GetMethod('DrawMark', $flags)
            $panel = [Windows.Forms.Panel]::new()
            try {
                foreach ($width in 58,87,116,174,232,290) {
                    $panel.ClientSize = [Drawing.Size]::new($width, $width)
                    $bmp = [Drawing.Bitmap]::new($width, $width)
                    $graphics = [Drawing.Graphics]::FromImage($bmp)
                    $eventArgs = [Windows.Forms.PaintEventArgs]::new($graphics, $panel.ClientRectangle)
                    try {
                        $paint.Invoke($form, @($panel, $eventArgs))
                        $x = [int]($width * 22 / 58)
                        $y = [int]($width * 21 / 58)
                        if ($bmp.GetPixel($x, $y).A -lt 200 -or $bmp.GetPixel($x, ($width - $y)).A -lt 200) {
                            throw "Missing Wake header arrows at width $width"
                        }
                    } finally { $eventArgs.Dispose(); $graphics.Dispose(); $bmp.Dispose() }
                }
                Write-Output 'PASS Wake header at 100%, 150%, 200%, 300%, 400% and 500%'
            } finally { $panel.Dispose() }
        }
    } finally { $form.Dispose() }
}
try {
    Assert-AirDeskFormIcon $setup Launcher
    Assert-AirDeskFormIcon $setup SetupWindow
    Assert-AirDeskFormIcon $files AirDesk.Files.Window
    Assert-AirDeskFormIcon $wake AirDesk.Wake.Window @($false)
} finally {
    $reference.Icon.Dispose()
    $reference.Dispose()
}
