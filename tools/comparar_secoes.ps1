#requires -Version 7.4
<#
Read-only comparison of two Windows x64 PE images. A section match does not
cover the PE headers, the certificate table, any overlay or the MSI itself.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Compilado,
    [Parameter(Mandatory)][string]$Instalado
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Get-VectraSections([string]$Path) {
    $file = Get-Item -LiteralPath $Path
    if ($file.PSIsContainer -or $file.Length -gt 128MB) { throw 'Arquivo inválido ou maior que 128 MiB.' }
    $inputStream = $file.OpenRead()
    try {
        $reader = [System.Reflection.PortableExecutable.PEReader]::new($inputStream)
        try {
            $headers = $reader.PEHeaders
            if ($headers.CoffHeader.Machine -ne 'Amd64' -or !$headers.PEHeader) { throw 'Esperado PE x64.' }
            $sections = [ordered]@{}
            foreach ($section in $headers.SectionHeaders) {
                $offset = [long]$section.PointerToRawData
                $size = $section.SizeOfRawData
                if ($sections.Contains($section.Name) -or $offset -lt 0 -or $size -lt 0 -or
                    $offset + $size -gt $inputStream.Length) { throw 'Seção inválida ou repetida.' }
                $buffer = [byte[]]::new($size)
                $inputStream.Position = $offset
                $inputStream.ReadExactly($buffer, 0, $size)
                $sections[$section.Name] = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($buffer))
            }
            if (!$sections.Contains('.text')) { throw 'Seção de código ausente.' }
            return $sections
        } finally { $reader.Dispose() }
    } finally { $inputStream.Dispose() }
}

$local = Get-VectraSections $Compilado
$installed = Get-VectraSections $Instalado
foreach ($name in (@($local.Keys) + @($installed.Keys) | Sort-Object -Unique)) {
    [pscustomobject]@{
        Secao = $name
        Igual = $local[$name] -ceq $installed[$name]
        Compilado = $local[$name]
        Instalado = $installed[$name]
    }
}
