#requires -Version 7.4
<#
.SYNOPSIS
Confere o par local MSI e manifesto usando a chave pública do atualizador.
Não executa o instalador nem altera a confiança do Windows.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $Manifesto,
    [Parameter(Mandatory)][string] $Arquivo,
    [Parameter(Mandatory)][ValidatePattern('^[0-9A-Fa-f]{64}$')][string] $CertificadoSha256,
    [switch] $AceitarLocal
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$descriptor = Get-Item -LiteralPath $Manifesto
$package = Get-Item -LiteralPath $Arquivo
if (-not $IsWindows -or $descriptor.PSIsContainer -or $package.PSIsContainer) {
    throw 'Informe dois arquivos locais no Windows.'
}
$stream = $descriptor.OpenRead()
try {
    if ($stream.Length -le 384 -or $stream.Length -gt 1024) { throw 'Tamanho de manifesto inválido.' }
    $signature = [byte[]]::new(384)
    $message = [byte[]]::new($stream.Length - $signature.Length)
    $stream.ReadExactly($signature, 0, $signature.Length)
    $stream.ReadExactly($message, 0, $message.Length)
} finally { $stream.Dispose() }
$public = [IO.File]::ReadAllBytes((Join-Path $PSScriptRoot '../src/update-key.blob'))
$key = [Security.Cryptography.CngKey]::Import($public, [Security.Cryptography.CngKeyBlobFormat]::new('RSAPUBLICBLOB'))
try {
    $rsa = [Security.Cryptography.RSACng]::new($key)
    try {
        if (-not $rsa.VerifyData($message, $signature, [Security.Cryptography.HashAlgorithmName]::SHA256,
                [Security.Cryptography.RSASignaturePadding]::Pss)) {
            throw 'Assinatura de atualização inválida.'
        }
    } finally { $rsa.Dispose() }
} finally { $key.Dispose() }

$fields = [Text.Encoding]::ASCII.GetString($message).Split('|')
if ($fields.Count -ne 4 -or $fields[0] -cne 'VectraHorizon/win-x64/v1' -or
    $fields[1] -cnotmatch '^(0|[1-9][0-9]{0,4})(\.(0|[1-9][0-9]{0,4})){2}$' -or
    $fields[2] -cne [string]$package.Length -or $package.Length -lt 1024 -or $package.Length -gt 16MB -or
    $fields[3] -cnotmatch '^[A-F0-9]{64}$') {
    throw 'Plataforma, versão, tamanho ou resumo inválido.'
}
foreach ($number in $fields[1].Split('.')) {
    if ([int]$number -gt [uint16]::MaxValue) { throw 'Versão fora do intervalo.' }
}
if ($package.Name -cne "VectraHorizon-$($fields[1])-x64.msi") { throw 'Nome do MSI incorreto.' }
$checked = & (Join-Path $PSScriptRoot 'verificar_msi.ps1') -Arquivo $package.FullName `
    -ArquivoSha256 $fields[3] -CertificadoSha256 $CertificadoSha256 -AceitarLocal:$AceitarLocal
[pscustomobject]@{
    Versao = $fields[1]
    MSI = $checked.MSI
    SHA256 = $checked.SHA256
    ConfiavelNoWindows = $checked.ConfiavelNoWindows
    Manifesto = $descriptor.FullName
}
