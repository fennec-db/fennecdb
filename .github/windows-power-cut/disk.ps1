# hunt-windows-torn (never a pull request): what Windows believes of its
# disk, which decides whether a write NTFS asks to be durable by itself
# goes to the disk with FUA. classpnp sets FUA on a write-through write when
# the disk's write cache is on, it is not power protected and FUA was never
# found unsupported (ADJUST_FUA_FLAG; Windows-driver-samples, classpnp's
# xferpkt.c); storahci sets the bit on a queued write wherever NCQ is on
# (its common.c: FuaSupported with NCQ_Activated), and says DPOFUA to the
# class driver, which reports it as WriteThroughSupported. Nothing here
# writes to the disk.
$ErrorActionPreference = 'Continue'
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;
public static class FennecDisk {
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    static extern SafeFileHandle CreateFile(string name, uint access, uint share, IntPtr sa, uint disposition, uint flags, IntPtr template);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool DeviceIoControl(SafeFileHandle h, uint code, byte[] input, int inputLength, byte[] output, int outputLength, out int returned, IntPtr overlapped);
    public static byte[] Ioctl(string device, uint code, byte[] input, int outputLength) {
        // GENERIC_READ | GENERIC_WRITE, shared, OPEN_EXISTING.
        using (SafeFileHandle h = CreateFile(device, 0xC0000000, 3, IntPtr.Zero, 3, 0, IntPtr.Zero)) {
            if (h.IsInvalid) throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
            byte[] output = new byte[outputLength];
            int returned;
            if (!DeviceIoControl(h, code, input, input == null ? 0 : input.Length, output, outputLength, out returned, IntPtr.Zero))
                throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
            Array.Resize(ref output, returned);
            return output;
        }
    }
}
'@
$dev = '\\.\PhysicalDrive0'
function Show($name, [scriptblock]$what) {
    try { & $what } catch { "$name failed: $($_.Exception.Message)" }
}
"OS $((Get-CimInstance Win32_OperatingSystem).Caption) $((Get-CimInstance Win32_OperatingSystem).Version)"
Show 'CONTROLLER' { Get-CimInstance Win32_SCSIController | ForEach-Object { "CONTROLLER $($_.Name), driver $($_.DriverName)" } }
Show 'ADVANCED' { Get-PhysicalDisk | Get-StorageAdvancedProperty | ForEach-Object { "ADVANCED $($_.FriendlyName): IsDeviceCacheEnabled $($_.IsDeviceCacheEnabled), IsPowerProtected $($_.IsPowerProtected), PhysicalSectorSize $($_.PhysicalSectorSize), LogicalSectorSize $($_.LogicalSectorSize)" } }
# IOCTL_STORAGE_QUERY_PROPERTY, StorageDeviceWriteCacheProperty (4): what
# the class driver read of the disk's caching mode page and its DPOFUA bit.
Show 'WRITECACHE' {
    $q = New-Object byte[] 12
    [BitConverter]::GetBytes([int]4).CopyTo($q, 0)
    $o = [FennecDisk]::Ioctl($dev, 0x2D1400, $q, 64)
    $type = @('Unknown', 'None', 'WriteBack', 'WriteThrough')[[BitConverter]::ToInt32($o, 8)]
    $enabled = @('Unknown', 'Disabled', 'Enabled')[[BitConverter]::ToInt32($o, 12)]
    $changeable = @('Unknown', 'NotChangeable', 'Changeable')[[BitConverter]::ToInt32($o, 16)]
    $through = @('Unknown', 'NotSupported', 'Supported')[[BitConverter]::ToInt32($o, 20)]
    "WRITECACHE type $type, enabled $enabled, changeable $changeable, WriteThroughSupported (FUA) $through, FlushCacheSupported $($o[24]), UserDefinedPowerProtection $($o[25]), NVCacheEnabled $($o[26])"
}
# IOCTL_DISK_GET_CACHE_SETTING: whether the class driver marked FUA unsupported.
Show 'CACHESETTING' {
    $o = [FennecDisk]::Ioctl($dev, 0x740E0, $null, 12)
    $state = @('Normal', 'WriteThroughNotSupported', 'ModifyUnsuccessful')[[BitConverter]::ToInt32($o, 4)]
    "CACHESETTING state $state, IsPowerProtected $($o[8])"
}
# IOCTL_DISK_GET_CACHE_INFORMATION.
Show 'CACHEINFO' {
    $o = [FennecDisk]::Ioctl($dev, 0x740D4, $null, 24)
    "CACHEINFO ParametersSavable $($o[0]), ReadCacheEnabled $($o[1]), WriteCacheEnabled $($o[2])"
}
# IDENTIFY DEVICE through IOCTL_ATA_PASS_THROUGH: what the disk says of
# itself -- word 75 the queue depth, 76 bit 8 NCQ, 82/85 bit 5 the write
# cache supported/enabled, 83/86 bits 12-13 the flushes, 84/87 bit 6 the
# FUA write commands (WRITE DMA FUA EXT).
Show 'IDENTIFY' {
    $len = 48
    $b = New-Object byte[] ($len + 512)
    [BitConverter]::GetBytes([uint16]$len).CopyTo($b, 0)
    [BitConverter]::GetBytes([uint16]3).CopyTo($b, 2)        # DRDY_REQUIRED | DATA_IN
    [BitConverter]::GetBytes([uint32]512).CopyTo($b, 8)      # DataTransferLength
    [BitConverter]::GetBytes([uint32]10).CopyTo($b, 12)      # TimeOutValue
    [BitConverter]::GetBytes([uint64]$len).CopyTo($b, 24)    # DataBufferOffset
    $b[46] = 0xEC                                            # CurrentTaskFile[6]: IDENTIFY DEVICE
    $o = [FennecDisk]::Ioctl($dev, 0x4D02C, $b, $b.Length)
    $w = { param($i) [BitConverter]::ToUInt16($o, $len + 2 * $i) }
    $words = (75, 76, 80, 82, 83, 84, 85, 86, 87) | ForEach-Object { "w$($_)=0x{0:x4}" -f (& $w $_) }
    "IDENTIFY $($words -join ' '): NCQ $([bool]((& $w 76) -band 0x100)) depth $(((& $w 75) -band 31) + 1), write cache supported $([bool]((& $w 82) -band 0x20)) enabled $([bool]((& $w 85) -band 0x20)), FUA commands supported $([bool]((& $w 84) -band 0x40)) enabled $([bool]((& $w 87) -band 0x40))"
}
Show 'REGISTRY' {
    Get-ChildItem 'HKLM:\SYSTEM\CurrentControlSet\Enum\SCSI' -Recurse -ErrorAction SilentlyContinue |
        Where-Object { $_.PSChildName -eq 'Disk' } | ForEach-Object {
            $p = Get-ItemProperty $_.PSPath
            "REGISTRY $($_.Name): UserWriteCacheSetting $($p.UserWriteCacheSetting), CacheIsPowerProtected $($p.CacheIsPowerProtected)"
        }
}
Show 'PARTITION' { $p = Get-Partition -DriveLetter C; "PARTITION C offset $($p.Offset) bytes ($($p.Offset / 512) sectors), size $($p.Size) bytes" }
fsutil fsinfo ntfsinfo C: | ForEach-Object { "NTFSINFO $_" }
fsutil fsinfo sectorinfo C: | ForEach-Object { "SECTORINFO $_" }
fsutil file layout C:\`$LogFile 2>$null | Select-String -Pattern 'Extent|Size|Lcn' | Select-Object -First 12 | ForEach-Object { "LOGFILE $($_.Line.Trim())" }
