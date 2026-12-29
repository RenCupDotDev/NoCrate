# Adds a folder to the current user's PATH, or removes it, leaving every other
# entry (including unexpanded ones such as %USERPROFILE%\bin) exactly as it was.
param(
    [Parameter(Mandatory)] [ValidateSet('add', 'remove')] [string] $Action,
    [Parameter(Mandatory)] [string] $Folder,
    [string] $Key = 'Environment'
)
$ErrorActionPreference = 'Stop'

$registry = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($Key)
try {
    $old = [string] $registry.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
    $kind = if ($registry.GetValueNames() -contains 'Path') { $registry.GetValueKind('Path') } else { 'ExpandString' }

    $entries = @($old -split ';')
    $present = @($entries | Where-Object { $_.TrimEnd('\') -eq $Folder.TrimEnd('\') }).Count -gt 0

    if ($Action -eq 'add' -and -not $present) {
        $new = if ($old -eq '') { $Folder } elseif ($old.EndsWith(';')) { "$old$Folder;" } else { "$old;$Folder" }
        $registry.SetValue('Path', $new, $kind)
    }
    elseif ($Action -eq 'remove' -and $present) {
        $new = @($entries | Where-Object { $_.TrimEnd('\') -ne $Folder.TrimEnd('\') }) -join ';'
        $registry.SetValue('Path', $new, $kind)
    }
}
finally {
    $registry.Close()
}
