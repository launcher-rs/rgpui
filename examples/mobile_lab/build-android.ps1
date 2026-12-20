param(
    [ValidateSet("arm64-v8a", "x86_64")]
    [string]$Abi = "arm64-v8a",
    [switch]$Install,
    [switch]$Release
)

$ErrorActionPreference = "Stop"

# 构建 mobile_lab Android .so 并打包 APK（需要 cargo-ndk、Android NDK、JDK 17）。
$profile = if ($Release) { "release" } else { "debug" }
$gradleTask = if ($Release) { "assembleRelease" } else { "assembleDebug" }
$apk = if ($Release) { "app/build/outputs/apk/release/app-release.apk" } else { "app/build/outputs/apk/debug/app-debug.apk" }
$target = if ($Abi -eq "x86_64") { "x86_64-linux-android" } else { "aarch64-linux-android" }

Write-Host "==> cargo ndk build ($Abi, $profile)"
$ndkArgs = @("-t", $Abi, "-P", "31", "-o", "android/app/src/main/jniLibs", "build", "-p", "mobile_lab", "--target", $target)
if ($Release) { $ndkArgs += "--release" }
cargo ndk @ndkArgs
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Push-Location android
try {
    Write-Host "==> gradlew $gradleTask"
    if ($IsWindows) {
        .\gradlew.bat $gradleTask
    } else {
        ./gradlew $gradleTask
    }
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
} finally {
    Pop-Location
}

if ($Install) {
    Write-Host "==> adb install -r $apk"
    adb install -r "android/$apk"
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

Write-Host "完成: android/$apk"
