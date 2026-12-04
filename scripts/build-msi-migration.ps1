param(
    [Parameter(Mandatory)][string]$Msi,
    [Parameter(Mandatory)][string]$Output,
    [string]$ExpectedUpgradeCode = '{87A2F50B-9315-5DCA-99DC-2D9413B69730}'
)
$ErrorActionPreference = 'Stop'
$package = Get-Item -LiteralPath $Msi
if ($package.Name -notmatch '^[a-zA-Z0-9_.-]+\.msi$') { throw 'Expected a release MSI media name' }
$w = New-Object -ComObject WindowsInstaller.Installer
function Read-Field($db, [string]$sql) {
    $v = $db.OpenView($sql)
    try {
        [void]$v.Execute()
        $row = $v.Fetch()
        if (-not $row) { throw "Missing MSI field for $sql" }
        try { $row.StringData(1) } finally { [void][Runtime.InteropServices.Marshal]::ReleaseComObject($row) }
    } finally {
        [void]$v.Close()
        [void][Runtime.InteropServices.Marshal]::ReleaseComObject($v)
    }
}
try {
    $db = $w.OpenDatabase($package.FullName, 0)
    $version = Read-Field $db "SELECT Value FROM Property WHERE Property = 'ProductVersion'"
    $product = Read-Field $db "SELECT Value FROM Property WHERE Property = 'ProductCode'"
    $upgrade = Read-Field $db "SELECT Value FROM Property WHERE Property = 'UpgradeCode'"
    $component = Read-Field $db "SELECT ComponentId FROM Component WHERE Component = 'Path'"
    $keyPath = Read-Field $db "SELECT KeyPath FROM Component WHERE Component = 'Path'"
    $owner = Read-Field $db "SELECT Component_ FROM File WHERE File = 'Path'"
    $fileName = (Read-Field $db "SELECT FileName FROM File WHERE File = 'Path'").Split('|')[-1]
    if ($upgrade -ne $ExpectedUpgradeCode -or $fileName -ne 'llama-server-manager.exe' -or $keyPath -ne 'Path' -or $owner -ne 'Path' -or
        $version -notmatch '^\d+\.\d+\.\d+$' -or $product -ne ('{' + ([guid]$product).ToString() + '}') -or
        $component -ne ('{' + ([guid]$component).ToString() + '}')) { throw 'Unexpected MSI identity' }
} finally {
    if ($db) { [void][Runtime.InteropServices.Marshal]::ReleaseComObject($db) }
    [void][Runtime.InteropServices.Marshal]::ReleaseComObject($w)
}
$nsis = Join-Path $env:LOCALAPPDATA 'tauri/NSIS'
$plugins = Join-Path $nsis 'Plugins/x86-unicode/additional'
if (-not (Test-Path -LiteralPath (Join-Path $plugins 'nsis_tauri_utils.dll'))) { throw 'Missing Tauri NSIS utility plugin' }
$out = [IO.Path]::GetFullPath($Output)
[void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($out))
& (Join-Path $nsis 'makensis.exe') /INPUTCHARSET UTF8 /V2 "/DMSI_SOURCE=$($package.FullName)" "/DMSI_MEDIA_NAME=$($package.Name)" "/DOUTPUT_PATH=$out" "/DTAURI_PLUGIN_DIR=$plugins" "/DPRODUCT_CODE=$product" "/DDESKTOP_COMPONENT=$component" "/DPACKAGE_VERSION=$version" (Join-Path $PSScriptRoot '../src-tauri/windows/msi-migration.nsi')
if ($LASTEXITCODE -or -not (Test-Path -LiteralPath $out -PathType Leaf)) { throw 'Building MSI migration updater failed' }
