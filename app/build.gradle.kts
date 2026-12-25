plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "au.pureview.appliance"
    compileSdk = 34

    defaultConfig {
        applicationId = "au.pureview.appliance"
        // Nokia 9 PureView shipped on Android 9 (API 28) and ended official support on Android 10 (API 29).
        // Targeting API 29 with requestLegacyExternalStorage=true allows direct zero-overhead FileObserver
        // hot-folder monitoring of /sdcard/DCIM/Camera for background Light ASIC 5-camera DNG writes.
        minSdk = 28
        targetSdk = 29
        versionCode = 1
        versionName = "1.0.0-aop"
    }

    buildTypes {
        release {
            isMinifyEnabled = false
        }
        debug {
            applicationIdSuffix = ""
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }

    testOptions {
        unitTests.isReturnDefaultValues = true
    }
}

dependencies {
    // Pure Android framework + Kotlin stdlib only:
    // Zero Google Play Services, zero bloated UI frameworks, ~1.5 MB APK footprint,
    // preserving maximum RAM on Snapdragon 845 for 240MP Light ASIC fusion buffers.
    testImplementation("junit:junit:4.13.2")
    testImplementation("org.json:json:20240303")
}
