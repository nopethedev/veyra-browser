plugins {
    id("com.android.application")
}

android {
    namespace = "org.veyra.browser"
    compileSdk = 34

    defaultConfig {
        applicationId = "org.veyra.browser"
        minSdk = 24
        targetSdk = 34
        versionCode = 2
        versionName = "0.1.0-android.2"
    }

    signingConfigs {
        create("release") {
            storeFile = rootProject.file("veyra-release.keystore")
            storePassword = "veyraandroid"
            keyAlias = "veyra"
            keyPassword = "veyraandroid"
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            signingConfig = signingConfigs.getByName("release")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    packaging {
        jniLibs {
            // GameActivity loads the app's native library with System.loadLibrary.
            useLegacyPackaging = true
        }
    }
}

dependencies {
    implementation("androidx.appcompat:appcompat:1.6.1")
    // 4.4.0 is the version android-activity 0.6.1's bundled native glue targets.
    implementation("androidx.games:games-activity:4.4.0")
}
