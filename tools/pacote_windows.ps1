#requires -Version 7.4
# Shared checks for the MSI and the Store staging directory.
function Get-VectraSdkTool {
    param([ValidateSet('signtool','makeappx')][string] $Name)
    $sdk = Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'Windows Kits\10\bin'
    $tool = Get-ChildItem -LiteralPath $sdk -Directory |
        Where-Object { $_.Name -match '^10\.0\.\d+\.\d+$' } |
        Sort-Object { [version]$_.Name } -Descending |
        ForEach-Object { Join-Path $_.FullName "x64\$Name.exe" } |
        Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
    if (!$tool) {throw "Instale $Name x64 do Windows SDK."}
    $sdkSignature = Get-AuthenticodeSignature -LiteralPath $tool
    if ($sdkSignature.Status -ne 'Valid' -or $sdkSignature.SignerCertificate.Subject -notmatch '(^|, )O=Microsoft Corporation(,|$)') {
        throw "Assinatura da ferramenta $Name inválida."
    }
    $tool
}

function Get-VectraDesktopBinary {
    param([Parameter(Mandatory)][string] $Path)
    $binary = Get-Item -LiteralPath $Path -Force
    if ($binary.PSProvider.Name -ne 'FileSystem' -or $binary.PSIsContainer -or
        ($binary.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
        $binary.Name -ne 'VectraHorizon.exe' -or $binary.VersionInfo.ProductName -ne 'VectraHorizon' -or
        $binary.VersionInfo.FileVersion -notmatch '^\d+\.\d+\.\d+$' -or $binary.Length -lt 1024 -or $binary.Length -gt 128MB) {
        throw 'O instalador exige um VectraHorizon.exe de produção com versão.'
    }
    # Reject stale builds even when the PE identity and architecture are correct.
    $manifest = [IO.File]::ReadAllText((Join-Path $PSScriptRoot '..\Cargo.toml'))
    $section = [regex]::Match($manifest, '(?ms)^\[package\]\s*$(.*?)(?=^\[|\z)')
    $expected = [regex]::Match($section.Value, '(?m)^version\s*=\s*"(\d+\.\d+\.\d+)"\s*$')
    if (!$expected.Success) {throw 'Versão do pacote ausente ou inválida em Cargo.toml.'}
    if ($binary.VersionInfo.FileVersion -ne $expected.Groups[1].Value) {
        throw "Versão incompatível. O EXE é $($binary.VersionInfo.FileVersion) e o projeto exige $($expected.Groups[1].Value)."
    }
    # The MCP target uses the console subsystem. Never ship it in a desktop package.
    $stream = [IO.BinaryReader]::new($binary.OpenRead())
    try {
        $stream.BaseStream.Position = 60
        $pe = $stream.ReadUInt32()
        $stream.BaseStream.Position = $pe
        if ($stream.ReadUInt32() -ne 0x4550 -or $stream.ReadUInt16() -ne 0x8664) {throw 'PE x64 inválido.'}
        $stream.BaseStream.Position = $pe + 24 + 68
        if ($stream.ReadUInt16() -ne 2) {throw 'Use a versão gráfica sem dev-mcp.'}
    } finally { $stream.Dispose() }
    $binary
}
