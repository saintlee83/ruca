plugins { id("com.android.application") }

android {
    namespace = "dev.ruca.mobile"
    compileSdk = 35
    ndkVersion = providers.gradleProperty("rucaNdkVersion").orElse(providers.gradleProperty("orcaNdkVersion")).orElse("27.2.12479018").get()
    defaultConfig {
        applicationId = "dev.ruca.mobile"
        minSdk = 26
        targetSdk = 35
        versionCode = 1
        versionName = "0.1.0"
        ndk { abiFilters += listOf("arm64-v8a", "x86_64") }
    }
}

val workspace = rootProject.projectDir.resolve("../../..").canonicalFile
val ndkDirectory = androidComponents.sdkComponents.ndkDirectory
for (kind in listOf("debug", "release")) {
    val variant = kind.replaceFirstChar { it.uppercase() }
    val libs = layout.buildDirectory.dir("rust-libs/$kind/ruca-mobile")
    android.sourceSets[kind].jniLibs.srcDir(libs)
    val compileRust = tasks.register<Exec>("compileRust$variant") {
        workingDir(workspace)
        doFirst { environment("ANDROID_NDK_HOME", ndkDirectory.get().asFile.absolutePath) }
        // NDK r27 supports Android devices with 16 KiB memory pages.
        for (target in listOf("AARCH64", "X86_64")) {
            val variable = "CARGO_TARGET_${target}_LINUX_ANDROID_RUSTFLAGS"
            environment(variable, listOfNotNull(System.getenv(variable), "-C link-arg=-Wl,-z,max-page-size=16384").joinToString(" "))
        }
        val build = listOf("cargo", "ndk", "--platform", "26", "-t", "arm64-v8a", "-t", "x86_64", "-o", libs.get().asFile.absolutePath, "build", "-p", "ruca-mobile", "--lib", "--locked")
        commandLine(if (kind == "release") build + "--release" else build)
    }
    tasks.matching { it.name == "pre${variant}Build" }.configureEach { dependsOn(compileRust) }
}
