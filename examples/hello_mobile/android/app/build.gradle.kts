import java.util.Properties

plugins {
    id("com.android.application")
}

val keystorePropsFile = rootProject.file("keystore.properties")
val keystoreProps = Properties()
if (keystorePropsFile.exists()) {
    keystorePropsFile.inputStream().use { keystoreProps.load(it) }
}
val hasReleaseKey = keystoreProps.containsKey("storeFile")

android {
    namespace = "com.example.hellomobile"
    compileSdk = 34

    defaultConfig {
        applicationId = "com.example.hellomobile"
        // 与 rgpui-android 最低要求对齐：API 26+（Android 8.0）。
        minSdk = 26
        targetSdk = 34
        versionCode = 1
        versionName = "1.4.0"

        // 默认只打 arm64-v8a（真机）；本地模拟器调试用 -Pemulator 临时加 x86_64。
        ndk {
            abiFilters += listOf("arm64-v8a")
            if (project.hasProperty("emulator")) {
                abiFilters += "x86_64"
            }
        }
    }

    signingConfigs {
        // release 签名读 android/keystore.properties（见同名 .example 文件），
        // 不存在则回退 debug 签名，保证 assembleRelease 在 CI 也能出包。
        create("release") {
            if (hasReleaseKey) {
                storeFile = rootProject.file(keystoreProps.getProperty("storeFile"))
                storePassword = keystoreProps.getProperty("storePassword")
                keyAlias = keystoreProps.getProperty("keyAlias")
                keyPassword = keystoreProps.getProperty("keyPassword")
            }
        }
    }

    buildTypes {
        debug {
            applicationIdSuffix = ".debug"
        }
        release {
            signingConfig = signingConfigs.getByName(
                if (hasReleaseKey) "release" else "debug"
            )
            isMinifyEnabled = false
            isShrinkResources = false
        }
    }

    // cargo-ndk 把 .so 写到 app/src/main/jniLibs/<abi>/，AGP 自动打包。
    sourceSets {
        getByName("main") {
            jniLibs.srcDirs("src/main/jniLibs")
        }
    }
}

configurations.all {
    resolutionStrategy {
        // androidx 传递依赖会拉入旧版 kotlin-stdlib-jdk7/8，与 kotlin-stdlib 1.8+ 冲突。
        force("org.jetbrains.kotlin:kotlin-stdlib:1.8.22")
        force("org.jetbrains.kotlin:kotlin-stdlib-jdk7:1.8.22")
        force("org.jetbrains.kotlin:kotlin-stdlib-jdk8:1.8.22")
    }
}

dependencies {
    implementation("androidx.core:core:1.13.1")
    implementation("androidx.appcompat:appcompat:1.7.0")
    implementation("androidx.biometric:biometric:1.1.0")
    implementation("androidx.media:media:1.7.0")
}
