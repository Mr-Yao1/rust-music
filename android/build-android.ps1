param(
    [Parameter(Mandatory)] [string]$Sdk,
    [Parameter(Mandatory)] [string]$Ndk,
    [string]$BuildTools='35.0.0',
    [ValidateSet('arm64-v8a','armeabi-v7a','x86_64')] [string]$Abi='arm64-v8a'
)
$ErrorActionPreference='Stop'
Set-Location $PSScriptRoot
$bt=Join-Path $Sdk "build-tools\$BuildTools"
$jar=Join-Path $Sdk 'platforms\android-35\android.jar'
$ndkBin=Join-Path $Ndk 'toolchains\llvm\prebuilt\windows-x86_64\bin'
$env:Path="$env:JAVA_HOME\bin;$ndkBin;$bt;$env:Path"
$target=@{'arm64-v8a'='aarch64-linux-android';'armeabi-v7a'='armv7-linux-androideabi';'x86_64'='x86_64-linux-android'}[$Abi]
$arch=$target.Replace('-','_')
$upper=$arch.ToUpperInvariant()
$cc=if($Abi -eq 'armeabi-v7a'){'armv7a-linux-androideabi'}else{$target}
$compiler=Join-Path $ndkBin "${cc}26-clang.cmd"
Set-Item "env:CC_$arch" $compiler
Set-Item "env:AR_$arch" "$ndkBin\llvm-ar.exe"
Set-Item "env:CARGO_TARGET_${upper}_LINKER" $compiler
Set-Item "env:CARGO_TARGET_${upper}_RUSTFLAGS" '-C link-arg=-Wl,-z,max-page-size=16384'
cargo build --release --locked --target $target
if($LASTEXITCODE){throw 'Rust build failed'}
& .\package.ps1
