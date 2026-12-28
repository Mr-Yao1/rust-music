$ErrorActionPreference='Stop'
function Assert-Build { if($LASTEXITCODE -ne 0){throw "build error $LASTEXITCODE"} }
foreach($dir in 'build/gen','build/beta3classes','build/dex','signing'){New-Item -Type Directory -Force $dir|Out-Null}
aapt2.exe compile --dir res -o build/res.zip
Assert-Build
aapt2.exe link -I $jar --manifest AndroidManifest.xml --java build/gen -A assets -o build/base.apk build/res.zip
Assert-Build
$files=(Get-ChildItem java,build/gen -Recurse -Filter *.java).FullName
javac -encoding UTF-8 -source 8 -target 8 -bootclasspath "$jar;$bt\core-lambda-stubs.jar" -d build/beta3classes @files
Assert-Build
jar.exe cf build/beta3classes.jar -C build/beta3classes .
Assert-Build
java -cp "$bt\lib\d8.jar" com.android.tools.r8.D8 --lib $jar --min-api 26 --output build/dex build/beta3classes.jar
Assert-Build
$z=[IO.Compression.ZipFile]::Open("$pwd\build\base.apk",'Update')
try{
[IO.Compression.ZipFileExtensions]::CreateEntryFromFile($z,"$pwd\build\dex\classes.dex",'classes.dex')|Out-Null
[IO.Compression.ZipFileExtensions]::CreateEntryFromFile($z,"$pwd\target\$target\release\librustmusic.so","lib/$Abi/librustmusic.so")|Out-Null
}finally{$z.Dispose()}
zipalign.exe -f -P 16 4 build/base.apk build/aligned.apk
Assert-Build
if(!(Test-Path signing/password.dpapi)){
 if(Test-Path signing/beta.p12){throw 'existing keystore'}
 $secret=[Convert]::ToBase64String([Security.Cryptography.RandomNumberGenerator]::GetBytes(32))
 ConvertTo-SecureString $secret -AsPlainText -Force | ConvertFrom-SecureString | Set-Content signing/password.dpapi
}
$env:BETA_PASS=[Net.NetworkCredential]::new('',(Get-Content signing/password.dpapi|ConvertTo-SecureString)).Password
try{
 if(!(Test-Path signing/beta.p12)){
 keytool -genkeypair -keystore signing/beta.p12 -storetype PKCS12 -keyalg RSA -keysize 3072 -validity 10000 -alias beta -dname 'CN=Rust Music Internal' -storepass:env BETA_PASS
 Assert-Build
 }
 java -jar "$bt\lib\apksigner.jar" sign --ks signing/beta.p12 --ks-pass env:BETA_PASS --out "build/$Abi.apk" build/aligned.apk
 Assert-Build
}finally{$env:BETA_PASS=$null}
java -jar "$bt\lib\apksigner.jar" verify --verbose "build/$Abi.apk"
Assert-Build
zipalign.exe -c -P 16 4 "build/$Abi.apk"
Assert-Build
aapt.exe dump badging "build/$Abi.apk"|Select-String 'package:|sdkVersion|native-code|launchable'
