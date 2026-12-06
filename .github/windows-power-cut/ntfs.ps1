# What NTFS says of the files a cut left, before the server opens them
# (vm.sh's `take_ntfs`): each file's id, size and times in C:\d, the change
# journal's state and every record of it naming the database's files. The
# journal survives the cut as NTFS brought the volume back, and the renames
# in it say which file the name names after the cut: the image the last
# compact answered renamed in, by its file id, or the file before it (run
# 45255618401, docs/design/windows.md#the-power-cut). Its times are the
# guest's, to the second. Nothing here writes to C:\d.
$ErrorActionPreference = 'Continue'
"NOW guest $([DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()) ms"
Get-ChildItem C:\d -Force | ForEach-Object {
    $id = (fsutil file queryFileID $_.FullName) -join ' '
    "FILE $($_.Name) $($_.Length) bytes, created $($_.CreationTimeUtc.ToString('o')), written $($_.LastWriteTimeUtc.ToString('o')), $id"
}
fsutil usn queryjournal C: | ForEach-Object { "JOURNAL $_" }
fsutil usn readjournal C: csv | Select-Object -First 1 | ForEach-Object { "USNHEAD $_" }
fsutil usn readjournal C: csv | Select-String -SimpleMatch 't.fennec' | ForEach-Object { "USN $($_.Line)" }
# The journal's last records of every file: what else the volume kept
# after the database's last record, and when.
fsutil usn readjournal C: csv | Select-Object -Last 300 | ForEach-Object { "TAIL $_" }
