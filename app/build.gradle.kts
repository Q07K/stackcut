plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

// The upload key lives only on this PC, outside the repo. release.ps1 asks for
// its password and passes it in STACKVIEW_KS_PASS; without it, release builds
// fall back to the debug key (installable, but not for Play).
val keystore = file(
    (project.findProperty("stackview.keystore") as String?)
        ?: "${System.getProperty("user.home")}/.android-keys/stackview-upload.p12"
)
val keystorePass: String? = System.getenv("STACKVIEW_KS_PASS")?.takeIf { it.isNotBlank() }

android {
    namespace = "com.q07k.stackview"
    compileSdk = 36

    defaultConfig {
        applicationId = "com.q07k.stackview"
        minSdk = 26
        targetSdk = 36
        versionCode = 4
        versionName = "0.4.0"
    }

    signingConfigs {
        create("upload") {
            storeFile = keystore
            storeType = "pkcs12"
            storePassword = keystorePass
            keyAlias = "upload"
            keyPassword = keystorePass
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            signingConfig = if (keystorePass != null && keystore.exists())
                signingConfigs.getByName("upload")
            else
                signingConfigs.getByName("debug")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions {
        jvmTarget = "17"
    }
}

dependencies {
    testImplementation("junit:junit:4.13.2")
}
