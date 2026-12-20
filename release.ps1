# 서명된 Play 업로드용 AAB와 직접 설치용 APK를 만든다.
# 업로드 키는 이 PC에만 있다 (기본: %USERPROFILE%\.android-keys\stackview-upload.p12).
# 없으면 지금 만든다: keytool이 비밀번호를 직접 묻는다. 이 비밀번호와 키 파일은 따로 백업해 둘 것.
param(
    [string]$Keystore = (Join-Path $env:USERPROFILE ".android-keys\stackview-upload.p12")
)
$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot

if (-not (Test-Path $Keystore)) {
    Write-Host "업로드 키가 없어 새로 만듭니다: $Keystore"
    New-Item -ItemType Directory -Force (Split-Path $Keystore) | Out-Null
    & keytool -genkeypair -keystore $Keystore -storetype pkcs12 -alias upload `
        -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=stackview"
    if ($LASTEXITCODE -ne 0) { throw "keytool 실패" }
}

$secure = Read-Host "업로드 키 비밀번호" -AsSecureString
$bstr = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($secure)
try {
    $env:STACKVIEW_KS_PASS = [Runtime.InteropServices.Marshal]::PtrToStringBSTR($bstr)
    & .\gradlew.bat --no-daemon "-Pstackview.keystore=$Keystore" clean test bundleRelease assembleRelease
    if ($LASTEXITCODE -ne 0) { throw "빌드 실패" }
} finally {
    Remove-Item Env:STACKVIEW_KS_PASS -ErrorAction SilentlyContinue
    [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($bstr)
}

$aab = "app\build\outputs\bundle\release\app-release.aab"
$cert = & keytool -printcert -jarfile $aab | Out-String
if ($cert -notmatch "CN=stackview") { throw "AAB가 업로드 키로 서명되지 않았습니다" }

Write-Host ""
Write-Host "Play Console 업로드용: $PSScriptRoot\app\build\outputs\bundle\release\app-release.aab"
Write-Host "직접 설치용:           $PSScriptRoot\app\build\outputs\apk\release\app-release.apk"
