# Authenticode-signs one file with Azure Artifact Signing.
# Tauri calls this during the Windows bundle, before the updater .sig is made.
param(
    [Parameter(Mandatory = $true)]
    [string]$File
)

$ErrorActionPreference = "Stop"

if (-not (Test-Path -LiteralPath $File)) {
    throw "File to sign was not found: $File"
}

if (-not (Get-Module -ListAvailable -Name ArtifactSigning)) {
    Install-Module -Name ArtifactSigning -Force -Scope CurrentUser -Repository PSGallery
}

Import-Module ArtifactSigning

Invoke-ArtifactSigning `
    -Endpoint "https://eus.codesigning.azure.net/" `
    -CodeSigningAccountName "arcane-signing" `
    -CertificateProfileName "arcane-public-signing" `
    -FileDigest SHA256 `
    -TimestampRfc3161 "http://timestamp.acs.microsoft.com" `
    -TimestampDigest SHA256 `
    -Files $File `
    -ExcludeEnvironmentCredential `
    -ExcludeWorkloadIdentityCredential `
    -ExcludeManagedIdentityCredential `
    -ExcludeSharedTokenCacheCredential `
    -ExcludeVisualStudioCredential `
    -ExcludeVisualStudioCodeCredential `
    -ExcludeAzurePowerShellCredential `
    -ExcludeAzureDeveloperCliCredential `
    -ExcludeInteractiveBrowserCredential
