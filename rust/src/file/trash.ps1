$ErrorActionPreference = 'Stop'
$target = $env:AFDATA_TRASH_TARGET

# stdout carries the one line a caller turns into an AFDATA error; the exit code
# says which error it is.
function Deny([int]$code, [string]$reason) {
  [Console]::Out.Write($reason)
  exit $code
}

# `guard` prints what canonicalization produces, and on Windows that carries the
# `\\?\` extended-length prefix. It is a genuine path — the shell's file tests,
# `rm` and .NET all accept it — but its leading backslashes read as UNC, and the
# shell's own item API does not take the prefixed form. So it is unwrapped here,
# before anything looks at the root. `\\?\UNC\server\share` is the real UNC
# spelling wearing the same prefix, and stays refused.
if ($target.StartsWith('\\?\')) {
  if ($target.StartsWith('\\?\UNC\')) {
    Deny 10 "a UNC path has no Recycle Bin: $target"
  }
  $target = $target.Substring(4)
}

$root = [System.IO.Path]::GetPathRoot($target)
if (-not $root -or $root.StartsWith('\\')) {
  Deny 10 "a UNC path has no Recycle Bin: $target"
}
$drive = New-Object System.IO.DriveInfo $root
if ($drive.DriveType -ne [System.IO.DriveType]::Fixed) {
  Deny 10 "$root is a $($drive.DriveType) drive, and only a fixed drive recycles"
}
foreach ($hive in 'HKCU:', 'HKLM:') {
  $policy = Get-ItemProperty -ErrorAction SilentlyContinue -Name NoRecycleFiles `
    -Path "$hive\Software\Microsoft\Windows\CurrentVersion\Policies\Explorer"
  if ($policy -and $policy.NoRecycleFiles -eq 1) {
    Deny 10 'the NoRecycleFiles policy switches the Recycle Bin off on this host'
  }
}

# The per-volume settings are keyed by the volume's GUID, so a GUID that will
# not resolve means they cannot be read — and a guarantee that cannot be checked
# is refused rather than assumed.
$volumeId = $null
try { $volumeId = (Get-Volume -DriveLetter $root.Substring(0, 1)).UniqueId } catch {
  try {
    $volumeId = (Get-CimInstance -ErrorAction Stop -ClassName Win32_Volume `
      -Filter ("DriveLetter='{0}:'" -f $root.Substring(0, 1))).DeviceID
  } catch {}
}
if (-not ($volumeId -match '(\{[0-9a-fA-F-]+\})')) {
  Deny 10 "cannot identify the volume behind $root, so its Recycle Bin settings cannot be read"
}
$settings = Get-ItemProperty -ErrorAction SilentlyContinue `
  -Path ('HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket\Volume\' + $Matches[1])
if ($settings -and $settings.NukeOnDelete -eq 1) {
  Deny 10 "the Recycle Bin is switched off for $root (NukeOnDelete)"
}

# An entry bigger than the bin's quota is deleted outright, so it is measured
# first. The walk stops the moment the limit is passed, and a subtree that
# cannot be read is left for the operation itself to fail on.
if ($settings -and $null -ne $settings.MaxCapacity) {
  $limit = [int64]$settings.MaxCapacity * 1MB
  $size = 0
  try {
    if (Test-Path -LiteralPath $target -PathType Container) {
      foreach ($file in [System.IO.Directory]::EnumerateFiles($target, '*', [System.IO.SearchOption]::AllDirectories)) {
        $size += (New-Object System.IO.FileInfo $file).Length
        if ($size -gt $limit) { break }
      }
    } else {
      $size = (New-Object System.IO.FileInfo $target).Length
    }
  } catch {}
  if ($size -gt $limit) {
    # A quota of zero is a real setting and means the bin holds nothing at all —
    # measured deleting outright rather than recycling — so it is refused like
    # any other oversize entry, but saying "0MB against a 0MB limit" would read
    # as a bug in this check rather than as the volume's configuration.
    if ($limit -eq 0) {
      Deny 10 "the Recycle Bin on $root is set to hold nothing (MaxCapacity is 0)"
    }
    Deny 10 ("$target is larger than the Recycle Bin on $root will hold (" +
      [int64]($size / 1MB) + "MB against a " + $settings.MaxCapacity + "MB limit)")
  }
}

try {
  Add-Type -Language CSharp -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

namespace Afdata
{
    [ComImport, Guid("43826D1E-E718-42EE-BC55-A1E261C37BFE"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    public interface IShellItem
    {
        void BindToHandler(IntPtr pbc, ref Guid bhid, ref Guid riid, out IntPtr ppv);
        void GetParent(out IShellItem ppsi);
        void GetDisplayName(uint sigdnName, out IntPtr ppszName);
        void GetAttributes(uint sfgaoMask, out uint psfgaoAttribs);
        void Compare(IShellItem psi, uint hint, out int piOrder);
    }

    // Every method ahead of DeleteItem is declared even though none is called:
    // the declaration order is the vtable, and a shorter interface would call
    // whatever happens to sit in DeleteItem's slot.
    [ComImport, Guid("947aab5f-0a5c-4c13-b4d6-4bf7836fc9f8"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    public interface IFileOperation
    {
        void Advise(IntPtr sink, out uint cookie);
        void Unadvise(uint cookie);
        void SetOperationFlags(uint flags);
        void SetProgressMessage([MarshalAs(UnmanagedType.LPWStr)] string message);
        void SetProgressDialog(IntPtr popd);
        void SetProperties(IntPtr array);
        void SetOwnerWindow(IntPtr owner);
        void ApplyPropertiesToItem(IShellItem item);
        void ApplyPropertiesToItems(object items);
        void RenameItem(IShellItem item, [MarshalAs(UnmanagedType.LPWStr)] string newName, IntPtr sink);
        void RenameItems(object items, [MarshalAs(UnmanagedType.LPWStr)] string newName);
        void MoveItem(IShellItem item, IShellItem destination, [MarshalAs(UnmanagedType.LPWStr)] string newName, IntPtr sink);
        void MoveItems(object items, IShellItem destination);
        void CopyItem(IShellItem item, IShellItem destination, [MarshalAs(UnmanagedType.LPWStr)] string copyName, IntPtr sink);
        void CopyItems(object items, IShellItem destination);
        void DeleteItem(IShellItem item, IntPtr sink);
        void DeleteItems(object items);
        void NewItem(IShellItem destination, uint attributes, [MarshalAs(UnmanagedType.LPWStr)] string name, [MarshalAs(UnmanagedType.LPWStr)] string templateName, IntPtr sink);
        void PerformOperations();
        void GetAnyOperationsAborted([MarshalAs(UnmanagedType.Bool)] out bool aborted);
    }

    public static class Trash
    {
        [DllImport("shell32.dll", CharSet = CharSet.Unicode, PreserveSig = false)]
        private static extern void SHCreateItemFromParsingName(
            [MarshalAs(UnmanagedType.LPWStr)] string path, IntPtr bindContext, ref Guid riid,
            [MarshalAs(UnmanagedType.Interface)] out IShellItem item);

        public static bool Recycle(string path, uint flags)
        {
            IFileOperation operation = (IFileOperation)Activator.CreateInstance(
                Type.GetTypeFromCLSID(new Guid("3ad05575-8857-4850-9277-11b85bdb8e09")));
            operation.SetOperationFlags(flags);
            Guid itemId = new Guid("43826D1E-E718-42EE-BC55-A1E261C37BFE");
            IShellItem item;
            SHCreateItemFromParsingName(path, IntPtr.Zero, ref itemId, out item);
            operation.DeleteItem(item, IntPtr.Zero);
            operation.PerformOperations();
            bool aborted;
            operation.GetAnyOperationsAborted(out aborted);
            return !aborted;
        }
    }
}
'@
} catch {
  Deny 10 'this PowerShell cannot compile the shell interop, so it cannot reach the Recycle Bin'
}

# Whether the entry really went to the bin is settled by the bin's own directory
# on this volume gaining something — the same evidence a person restoring the
# entry would go by, and independent of anything the API chooses to report.
$sid = ([System.Security.Principal.WindowsIdentity]::GetCurrent()).User.Value
$binDir = Join-Path (Join-Path $root '$Recycle.Bin') $sid
function Get-BinEntryCount {
  if (Test-Path -LiteralPath $binDir) {
    return @(Get-ChildItem -LiteralPath $binDir -Force -ErrorAction SilentlyContinue).Count
  }
  return 0
}
$before = Get-BinEntryCount

# FOF_NO_UI keeps a dialog from ever being drawn, which matters most where there
# is no desktop to draw one on; FOF_ALLOWUNDO is what asks for the bin.
if (-not [Afdata.Trash]::Recycle($target, (0x0614 -bor 0x0040))) {
  [Console]::Error.Write("the shell aborted trashing $target, which has been left alone")
  exit 11
}
if (Test-Path -LiteralPath $target) {
  [Console]::Error.Write("the shell reported no error, but $target is still on disk")
  exit 11
}
if ((Get-BinEntryCount) -le $before) {
  Deny 12 "$target was deleted, but nothing arrived in the Recycle Bin on $root"
}
# Printed as the last act of the script, so a caller can tell "ran to the end"
# from "stopped somewhere and exited 0".
[Console]::Out.Write('AFDATA-TRASH-OK')
