import com.android.build.api.variant.FilterConfiguration.FilterType.ABI

plugins {
    id("com.android.application")
}

val finkasVersion: String = (project.findProperty("finkasVersion") as String?)?.takeIf { it.isNotBlank() } ?: "2.1.5"

val enableAbiSplits: Boolean = (project.findProperty("finkasAbiSplits") as String?)
    ?.trim()
    ?.takeIf { it.isNotEmpty() }
    ?.let {
        when (it.lowercase()) {
            "true" -> true
            "false" -> false
            else -> error("Invalid finkasAbiSplits '$it': expected true or false")
        }
    } ?: true

val computedVersionBase: Long = run {
    val coreVersion = finkasVersion.substringBefore("-")
    val parts = coreVersion.split(".")
    if (parts.size != 3 || parts.any { it.isEmpty() || !it.all { ch -> ch.isDigit() } }) {
        error("Invalid finkasVersion '$finkasVersion': expected semver major.minor.patch (e.g. 2.1.5)")
    }
    val major = parts[0].toLong()
    val minor = parts[1].toLong()
    val patch = parts[2].toLong()
    if (major < 0L || minor !in 0L..99L || patch !in 0L..99L) {
        error("Invalid finkasVersion '$finkasVersion': major must be >= 0 and minor/patch must be in 0..99")
    }
    val base = major * 10000L + minor * 100L + patch
    if (base <= 0L) {
        error("Invalid finkasVersion '$finkasVersion': computed version base must be > 0")
    }
    if (base * 10L + 2L > 2_100_000_000L) {
        error("Invalid finkasVersion '$finkasVersion': computed ABI versionCode exceeds Play Store limit (2,100,000,000)")
    }
    base
}

android {
    namespace = "id.finkas.app"
    compileSdk = 35

    defaultConfig {
        applicationId = "id.finkas.app"
        minSdk = 26
        targetSdk = 35
        versionCode = (computedVersionBase * 10L).toInt()
        versionName = finkasVersion
    }

    splits {
        abi {
            isEnable = enableAbiSplits
            reset()
            include("arm64-v8a", "x86_64")
            isUniversalApk = false
        }
    }

    packaging {
        jniLibs {
            useLegacyPackaging = true
        }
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

androidComponents {
    onVariants { variant ->
        if (enableAbiSplits) {
            variant.outputs.forEach { output ->
                val abiFilter = output.filters.find { it.filterType == ABI }?.identifier
                if (abiFilter != null) {
                    val abiOffset = when (abiFilter) {
                        "arm64-v8a" -> 1L
                        "x86_64" -> 2L
                        else -> error("Unexpected ABI filter in Android variant output: $abiFilter")
                    }
                    output.versionCode.set((computedVersionBase * 10L + abiOffset).toInt())
                }
            }
        }
    }
}
