# PowerShell 7 on Windows and Node.js 18+. Keep the DPAPI-protected key private.
param([switch]$Initialize,[string]$Exe,[string]$Tag)
$ErrorActionPreference='Stop'
$root=Split-Path $PSScriptRoot
$keyFile=Join-Path $root '.signing/update-key.dpapi'
$pubFile=Join-Path $root 'assets/update-key.bin'
$scope=[Security.Cryptography.DataProtectionScope]::CurrentUser
if($Initialize){
 if((Test-Path $keyFile) -or (Test-Path $pubFile)){throw 'Signing key already exists'}
 $json=node -e "const c=require('node:crypto'),k=c.generateKeyPairSync('ed25519'); console.log(JSON.stringify({pub:k.publicKey.export({type:'spki',format:'der'}).subarray(-32).toString('base64'),priv:k.privateKey.export({type:'pkcs8',format:'der'}).toString('base64')}))"
 if($LASTEXITCODE){throw 'Key generation failed'}
 $pair=$json|ConvertFrom-Json
 $sealed=[Security.Cryptography.ProtectedData]::Protect([Convert]::FromBase64String($pair.priv),$null,$scope)
 New-Item -ItemType Directory -Force (Split-Path $keyFile)|Out-Null
 [IO.File]::WriteAllBytes($keyFile,$sealed)
 [IO.File]::WriteAllBytes($pubFile,[Convert]::FromBase64String($pair.pub))
 return
}
if($Tag -cnotmatch '^v[0-9]+\.[0-9]+\.[0-9]+$' -or !$Exe){throw 'Specify -Tag vX.Y.Z -Exe path'}
$private=[Security.Cryptography.ProtectedData]::Unprotect([IO.File]::ReadAllBytes($keyFile),$null,$scope)
try{
 [Convert]::ToBase64String($private)|node "$PSScriptRoot/sign.cjs" (Resolve-Path $Exe).Path $Tag $pubFile
 if($LASTEXITCODE){throw 'Signing failed'}
}finally{[Array]::Clear($private,0,$private.Length)}
