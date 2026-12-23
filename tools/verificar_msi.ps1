#requires -Version 7.4
<#
.SYNOPSIS
Confere o Authenticode de um MSI e compara o certificado com uma referência independente.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $Arquivo,
    [Parameter(Mandatory)][ValidatePattern('^[a-fA-F0-9]{64}$')][string] $CertificadoSha256,
    [ValidatePattern('^[a-fA-F0-9]{64}$')][string] $ArquivoSha256,
    [switch] $AceitarLocal
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$msi = Get-Item -LiteralPath $Arquivo
if (-not $IsWindows -or $msi.PSIsContainer -or $msi.Extension -ne '.msi') {throw 'Informe um MSI no Windows.'}

# Get-AuthenticodeSignature collapses several failures to UnknownError. Only the
# explicit untrusted-root result is eligible for the pinned, local-only path.
if (-not ('VectraSetup.Trust' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

namespace VectraSetup {
    public static class Trust {
        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        struct FileInfo {
            public uint size;
            [MarshalAs(UnmanagedType.LPWStr)] public string path;
            public IntPtr file, subject;
        }
        [StructLayout(LayoutKind.Sequential)]
        struct Data {
            public uint size;
            public IntPtr policy, sip;
            public uint ui, revocation, choice;
            public IntPtr info;
            public uint action;
            public IntPtr state, url;
            public uint flags, context;
            public IntPtr settings;
        }
        [DllImport("wintrust.dll", ExactSpelling = true)]
        [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
        static extern int WinVerifyTrust(IntPtr window, ref Guid policy, ref Data data);

        public static int Verify(string path) {
            var policy = new Guid("00AAC56B-CD44-11D0-8CC2-00C04FC295EE");
            var file = new FileInfo { size = (uint)Marshal.SizeOf<FileInfo>(), path = path };
            var data = new Data {
                size = (uint)Marshal.SizeOf<Data>(), ui = 2, choice = 1,
                flags = 0x1000, // WTD_CACHE_ONLY_URL_RETRIEVAL
                info = Marshal.AllocHGlobal((int)file.size)
            };
            try {
                Marshal.StructureToPtr(file, data.info, false);
                try { return WinVerifyTrust(new IntPtr(-1), ref policy, ref data); }
                finally { Marshal.DestroyStructure<FileInfo>(data.info); }
            } finally { Marshal.FreeHGlobal(data.info); }
        }
    }
}
'@
}
$reader = $msi.OpenRead()
try {
    $status = [VectraSetup.Trust]::Verify($msi.FullName)
    if ($status -ne 0 -and -not ($AceitarLocal -and $status -eq 0x800B0109)) {
        throw ('Falha no Authenticode do MSI (0x{0:X8}).' -f $status)
    }
    $signature = Get-AuthenticodeSignature -LiteralPath $msi.FullName
    $signer = $signature.SignerCertificate
    if ($signature.SignatureType -ne 'Authenticode' -or $null -eq $signer -or
        $signer.GetCertHashString('SHA256') -ne $CertificadoSha256) {
        throw 'O certificado do instalador difere do esperado.'
    }
    if ($status -ne 0 -and ($signer.Subject -ne $signer.Issuer -or
        $signer.NotBefore -gt (Get-Date) -or $signer.NotAfter -lt (Get-Date))) {
        throw 'O certificado local precisa ser autoassinado e estar no prazo de validade.'
    }
    $digest = (Get-FileHash -InputStream $reader -Algorithm SHA256).Hash
    if ($ArquivoSha256 -and $digest -ne $ArquivoSha256) {throw 'O SHA-256 do instalador difere do esperado.'}
    [pscustomobject]@{
        MSI=$msi.FullName; SHA256=$digest; CertificadoSha256=$CertificadoSha256
        Editor=$signer.Subject; ConfiavelNoWindows=($status -eq 0); Validade=$signer.NotAfter
    }
} finally { $reader.Dispose() }
