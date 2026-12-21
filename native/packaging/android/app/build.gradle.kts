plugins {
    id("com.android.application")
}

val finkasVersion: String = (project.findProperty("finkasVersion") as String?)?.takeIf { it.isNotBlank() } ?: "2.1.2"

val computedVersionCode: Int = run {
    val parts = finkasVersion.substringBefore("-").split(".")
    val major = parts.getOrNull(0)?.toIntOrNull()
    val minor = parts.getOrNull(1)?.toIntOrNull()
    val patch = parts.getOrNull(2)?.toIntOrNull()
    if (major != null && minor != null && patch != null) {
        major * 10000 + minor * 100 + patch
    } else {
        20000
    }
}

android {
    namespace = "id.finkas.app"
    compileSdk = 35

    defaultConfig {
        applicationId = "id.finkas.app"
        minSdk = 26
        targetSdk = 35
        versionCode = computedVersionCode
        versionName = finkasVersion
    }

    sourceSets {
        getByName("main") {
            jniLibs.srcDirs("src/main/jniLibs")
        }
    }

    buildTypes {
        getByName("debug") {
            isDebuggable = true
        }
        getByName("release") {
            isMinifyEnabled = false
            isShrinkResources = false
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}
