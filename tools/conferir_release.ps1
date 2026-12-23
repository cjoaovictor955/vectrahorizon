#requires -Version 7.4
[CmdletBinding()]
param([Parameter(Mandatory)][string] $Arquivo)
$ErrorActionPreference = 'Stop'
$manifest = Join-Path $PSScriptRoot '../distribuicao/1.7.2.vhu'
$check = & (Join-Path $PSScriptRoot 'verificar_canal.ps1') -Manifesto $manifest -Arquivo $Arquivo `
    -CertificadoSha256 '24A5109461D971A27BF78A24920EE5D8FCED186A2A032EE8543B9847D5742967' -AceitarLocal
if ($check.Versao -ne '1.7.2' -or $check.SHA256 -cne 'E61E997C3EDE8DF9F086DAC43E8AA97FB5FAAB1BC8D3878E7127D466A13EDEEA') {
    throw 'A cópia não corresponde à publicação original da 1.7.2.'
}
$check | Select-Object Versao, SHA256, ConfiavelNoWindows
