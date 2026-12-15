import groovy.json.JsonSlurper
import java.io.File
import java.util.zip.ZipOutputStream
import java.net.URI
import java.net.URL

plugins {
    id("com.github.johnrengelman.shadow") version "8.1.1"
    id("java")
    id("maven-publish")
}

val vitaVersion by extra("4")
val runeliteVersion by extra("1.13.10")

group = "com.tonic"
version = runeliteVersion + "_" + vitaVersion

if (JavaVersion.current() != JavaVersion.VERSION_11) {
    throw GradleException("""
        
        Java 11 Required (Current: ${JavaVersion.current()})
        
        Fix in IntelliJ:
        1. Ctrl+Alt+S -> Build, Execution, Deployment -> Build Tools -> Gradle
        2. Gradle JVM -> Select JDK 11
        3. Apply -> OK
        4. File -> Reload Gradle Project
        
    """.trimIndent())
}

repositories {
    mavenCentral()
    maven {
        url = URI("https://repo.runelite.net")
    }
    maven {
        url = uri("https://maven.google.com")
    }
}

publishing {
    publications {
        create<MavenPublication>("maven") {
            from(components["java"])
            artifactId = "vitalite"
        }
    }
}

// Apply maven-publish to all subprojects
subprojects {
    apply(plugin = "java")
    apply(plugin = "maven-publish")

    group = "com.tonic"
    version = rootProject.version

    publishing {
        publications {
            create<MavenPublication>("maven") {
                from(components["java"])
            }
        }
    }
}

// Custom task to clean and publish everything
tasks.register("buildAndPublishAll") {
    description = "Cleans and publishes all projects to Maven Local"

    dependsOn(tasks.named("publishToMavenLocal"))
    subprojects.forEach {
        dependsOn(it.tasks.named("publishToMavenLocal"))
    }
}

tasks.register<Copy>("copySubmoduleJar") {
    dependsOn(":api:jar")
    from(project(":api").tasks.named<Jar>("jar").flatMap { it.archiveFile })
    into("src/main/resources/com/tonic")
    duplicatesStrategy = DuplicatesStrategy.INCLUDE
    rename {
        "api.jarData"
    }

    outputs.upToDateWhen { false }
}

tasks.register<Copy>("copySubmoduleJar2") {
    dependsOn(":plugins:jar")
    from(project(":plugins").tasks.named<Jar>("jar").flatMap { it.archiveFile })
    into("src/main/resources/com/tonic")
    duplicatesStrategy = DuplicatesStrategy.INCLUDE
    rename {
        "plugins.jarData"
    }

    outputs.upToDateWhen { false }
}

tasks.processResources {
    dependsOn("copySubmoduleJar")
    dependsOn("copySubmoduleJar2")
}

// Phase 7: compile rust/bytecode (rustc_codegen_jvm helpers) and extract
// only the generated classes plus the Intrinsics runtime into
// rust/bytecode/target/selective-classes for the shaded jars.
//
// The emission is OPT-IN: it runs only with -Pvitalite.bytecode=true
// (or VITALITE_BYTECODE=true). A default build never looks for
// cargo-jvm at all and its jar contains no bytecode_spike classes.
// When opted in, any cargo-jvm failure (absent binary, missing
// backend setup, missing Python, failed toolchain download, non-zero
// exit) skips the emission with a loud warning, leaves the
// selective-classes directory empty and verified-clean, and the
// build still succeeds on the Java originals: a half state is never
// packaged. The one failure that does stop the build is a selective
// directory that cannot be cleaned, because stale classes must never
// ship under a SKIPPED log line. After a successful emission the
// bytecodeScan task fails the opt-in build on a non-zero
// constant-pool scan (rust/tools/bytecode-refs.py).
val bytecodeEnabled: Boolean =
    (findProperty("vitalite.bytecode") as? String)?.toBooleanStrictOrNull()
        ?: System.getenv("VITALITE_BYTECODE")?.toBooleanStrictOrNull()
        ?: false
val bytecodeManifestFile = layout.projectDirectory.file("rust/bytecode/Cargo.toml").asFile
val bytecodePackageJar = layout.projectDirectory.file("rust/bytecode/target/bytecode.jar").asFile
val bytecodeSelectiveDir = layout.projectDirectory.dir("rust/bytecode/target/selective-classes").asFile

fun locateCargoJvm(): File? {
    System.getenv("CARGO_JVM_EXE")?.let {
        val f = File(it)
        if (f.isFile) return f
    }
    System.getenv("CARGO_HOME")?.let { home ->
        val exe = File(home, "bin/cargo-jvm.exe")
        if (exe.isFile) return exe
        val plain = File(home, "bin/cargo-jvm")
        if (plain.isFile) return plain
    }
    val path = System.getenv("PATH") ?: return null
    for (dir in path.split(File.pathSeparator)) {
        val exe = File(dir, "cargo-jvm.exe")
        if (exe.isFile) return exe
        val plain = File(dir, "cargo-jvm")
        if (plain.isFile) return plain
    }
    return null
}

val cargoJvmExe: File? by lazy { locateCargoJvm() }

fun clearBytecodeSelectiveDir() {
    val cleared = bytecodeSelectiveDir.deleteRecursively()
    bytecodeSelectiveDir.mkdirs()
    val remaining = bytecodeSelectiveDir.listFiles()?.toList().orEmpty()
    if (remaining.isNotEmpty()) {
        throw GradleException(
            "vitalite-bytecode: cannot clean stale selective classes in ${bytecodeSelectiveDir.path} " +
                "(deleteRecursively=$cleared, remaining=${remaining.map { it.name }}); " +
                "refusing to package a possibly stale set of helper classes"
        )
    }
    logger.warn("vitalite-bytecode: selective classes directory cleaned (deleteRecursively=$cleared)")
}

fun writeEmptyBytecodeJar() {
    bytecodePackageJar.parentFile.mkdirs()
    ZipOutputStream(bytecodePackageJar.outputStream()).use { }
}

fun skipBytecode(reason: String) {
    logger.warn(
        "vitalite-bytecode: SKIPPED - $reason; the shaded jar will be built without the " +
            "bytecode helpers and every Phase 7 facade falls back to its Java original"
    )
    bytecodePackageJar.delete()
    writeEmptyBytecodeJar()
}

tasks.register("cargoJvmPackage") {
    group = "bytecode"
    description = "Compiles rust/bytecode to JVM bytecode via cargo jvm package (opt-in; skipped with a warning on any cargo-jvm failure)"
    outputs.file(bytecodePackageJar)
    outputs.upToDateWhen { false }
    doLast {
        // Unconditional and verified, before anything else: no stale
        // class from a previous build can be packaged whatever happens
        // next. This task always runs (the downstream Copy is NO-SOURCE
        // on an empty package jar and its doFirst would not run), and
        // clearing before packaging also keeps class bytes reproducible
        // between clean and incremental builds. A directory that cannot
        // be cleaned stops the build loudly instead of packaging.
        clearBytecodeSelectiveDir()
        bytecodePackageJar.delete()
        if (!bytecodeEnabled) {
            logger.warn(
                "vitalite-bytecode: emission is opt-in and off by default; " +
                    "pass -Pvitalite.bytecode=true to compile rust/bytecode with cargo-jvm"
            )
            writeEmptyBytecodeJar()
            return@doLast
        }
        val exe = cargoJvmExe
        if (exe == null || !bytecodeManifestFile.isFile) {
            skipBytecode(
                "cargo-jvm not found (set CARGO_JVM_EXE or install cargo-jvm from the " +
                    "pinned rustc_codegen_jvm checkout; see rust/bytecode/BACKEND.md) or " +
                    "rust/bytecode/Cargo.toml is missing"
            )
            return@doLast
        }
        val isWindows = System.getProperty("os.name").lowercase().contains("win")
        val javaExe = File(
            System.getProperty("java.home"),
            "bin/java" + if (isWindows) ".exe" else ""
        ).absolutePath
        bytecodePackageJar.parentFile.mkdirs()
        val logFile = bytecodePackageJar.parentFile.resolve("cargo-jvm-package.log")
        val exitCode = try {
            val builder = ProcessBuilder(
                exe.absolutePath, "package", "--release", "--lib",
                "--manifest-path", bytecodeManifestFile.absolutePath,
                "--output", bytecodePackageJar.absolutePath
            ).redirectErrorStream(true).redirectOutput(logFile)
            builder.environment()["JAVA"] = javaExe
            val javaBin = File(System.getProperty("java.home"), "bin").absolutePath
            builder.environment()["PATH"] =
                javaBin + File.pathSeparator + (System.getenv("PATH") ?: "")
            builder.start().waitFor()
        } catch (e: Exception) {
            skipBytecode("cargo-jvm could not be run (${e.message}); see ${logFile.path}")
            return@doLast
        }
        if (exitCode != 0 || !bytecodePackageJar.isFile || bytecodePackageJar.length() <= 22L) {
            val tail = if (logFile.isFile) {
                logFile.readLines().takeLast(5).joinToString("\n  ")
            } else {
                "(no log)"
            }
            skipBytecode("cargo-jvm package failed (exit=$exitCode, log=${logFile.path}); last output:\n  $tail")
            return@doLast
        }
        logger.lifecycle(
            "vitalite-bytecode: cargo-jvm package produced ${bytecodePackageJar.path} " +
                "(${bytecodePackageJar.length()} bytes)"
        )
    }
}

tasks.register<Copy>("bytecodeSelectiveClasses") {
    group = "bytecode"
    description = "Extracts the generated helper classes and Intrinsics runtime from the cargo-jvm package into rust/bytecode/target/selective-classes"
    dependsOn("cargoJvmPackage")
    from(zipTree(bytecodePackageJar)) {
        include("bytecode_spike/**")
        include("org/rustlang/runtime/Intrinsics*.class")
    }
    into(bytecodeSelectiveDir)
    outputs.upToDateWhen { false }
    doFirst {
        // Always refresh from the current package jar into a verified
        // clean directory: a skipped package step (empty jar) must not
        // leave stale classes behind.
        clearBytecodeSelectiveDir()
        if (!bytecodePackageJar.isFile) {
            logger.warn(
                "vitalite-bytecode: no packaged jar at ${bytecodePackageJar.path}; selective classes stay empty " +
                    "and the Java originals are used"
            )
        }
    }
}

tasks.register<Exec>("bytecodeScan") {
    group = "bytecode"
    description = "Strict constant-pool scan of the selective classes (opt-in path only; fails the build on a non-zero scan)"
    dependsOn("bytecodeSelectiveClasses")
    onlyIf("bytecode emission opted in (-Pvitalite.bytecode=true)") { bytecodeEnabled }
    val pythonExe = System.getenv("PYTHON")
        ?: if (System.getProperty("os.name").lowercase().contains("win")) "python" else "python3"
    commandLine(
        pythonExe,
        layout.projectDirectory.file("rust/tools/bytecode-refs.py").asFile.absolutePath,
        bytecodeSelectiveDir.absolutePath
    )
    outputs.upToDateWhen { false }
}

tasks {
    build {
        finalizedBy("shadowJar")
    }

    jar {
        manifest {
            attributes(mutableMapOf("Main-Class" to "com.tonic.VitaLite"))
        }
    }

    shadowJar {
        archiveClassifier.set("shaded")
        isZip64 = true

        dependsOn("bytecodeSelectiveClasses", "bytecodeScan")
        from(bytecodeSelectiveDir)

        manifest {
            attributes(
                "Main-Class" to "com.tonic.VitaLite",
                "Implementation-Version" to project.version,
                "Implementation-Title" to "VitaLite",
                "Implementation-Vendor" to "Tonic",
                "Multi-Release" to "true"
            )
        }

        mergeServiceFiles()

        exclude("META-INF/*.SF")
        exclude("META-INF/*.DSA")
        exclude("META-INF/*.RSA")
        exclude("module-info.class")
        exclude("com/tonic/seams/**")

        // Dynamically exclude all constant classes in net/runelite/api and subpackages
        // These are compile-time constants that get inlined, so runtime doesn't need them
        exclude {
            val path = it.path

            // Check if it's anywhere in net/runelite/api/ or its subpackages
            val isInApiPackage = path.startsWith("net/runelite/api/") && path.endsWith(".class")

            // Whitelist: Classes that ARE needed at runtime (not just compile-time constants)
            val whitelist = setOf(
                "net/runelite/api/gameval/ItemID.class",
                "net/runelite/api/gameval/InterfaceID.class",
                "net/runelite/api/gameval/ObjectID.class",
                "net/runelite/api/gameval/ObjectID1.class"
            )

            // Exclude if it's in api package (any level) but NOT in whitelist
            isInApiPackage && path !in whitelist
        }

        transform(com.github.jengelman.gradle.plugins.shadow.transformers.AppendingTransformer::class.java) {
            resource = "META-INF/services/javax.swing.LookAndFeel"
        }

        transform(com.github.jengelman.gradle.plugins.shadow.transformers.AppendingTransformer::class.java) {
            resource = "META-INF/services/java.nio.file.spi.FileSystemProvider"
        }
    }
}

fun getRuneLiteArtifacts(): Map<String, String> {
    val json = URL("https://static.runelite.net/bootstrap.json").readText()
    val jsonSlurper = JsonSlurper()
    val bootstrap = jsonSlurper.parseText(json) as Map<*, *>
    val artifacts = bootstrap["artifacts"] as List<Map<*, *>>

    val versions = mutableMapOf<String, String>()

    artifacts.forEach { artifact ->
        val name = artifact["name"] as String

        when {
            name.startsWith("guava-") -> {
                val version = name.removePrefix("guava-").removeSuffix(".jar")
                versions["guava"] = version
            }
            name.startsWith("guice-") -> {
                val version = name.removePrefix("guice-").removeSuffix("-no_aop.jar")
                versions["guice"] = version
            }
            name.startsWith("javax.inject-") -> {
                versions["javax.inject"] = "1"
            }
            name.startsWith("slf4j-api-") -> {
                val version = name.removePrefix("slf4j-api-").removeSuffix(".jar")
                versions["slf4j"] = version
            }
            name.startsWith("logback-core-") -> {
                val version = name.removePrefix("logback-core-").removeSuffix(".jar")
                versions["logback.core"] = version
            }
            name.startsWith("logback-classic-") -> {
                val version = name.removePrefix("logback-classic-").removeSuffix(".jar")
                versions["logback.classic"] = version
            }
        }
    }

    return versions
}

val runeliteVersions by lazy { getRuneLiteArtifacts() }

dependencies {
    compileOnly("net.runelite:runelite-api:$runeliteVersion")

    compileOnly("org.projectlombok:lombok:1.18.24")
    annotationProcessor("org.projectlombok:lombok:1.18.24")
    compileOnly("org.jetbrains:annotations:24.1.0")
    implementation("org.slf4j:slf4j-api:2.0.13")
    runtimeOnly("org.slf4j:slf4j-simple:2.0.13")

    implementation("org.ow2.asm:asm:9.2")
    implementation("org.ow2.asm:asm-util:9.2")
    implementation("org.ow2.asm:asm-commons:9.2")

    implementation("com.google.code.gson:gson:2.8.9")

    implementation(project(":base-api"))

    implementation("net.sf.trove4j:trove4j:3.0.3")
    implementation("it.unimi.dsi:fastutil:8.5.11")

    implementation("com.google.guava:guava:${runeliteVersions["guava"]}")
    implementation("com.google.inject:guice:${runeliteVersions["guice"]}:no_aop")
    implementation("javax.inject:javax.inject:1")

    implementation("org.slf4j:slf4j-api:${runeliteVersions["slf4j"]}")
    implementation("ch.qos.logback:logback-core:${runeliteVersions["logback.core"]}")
    implementation("ch.qos.logback:logback-classic:${runeliteVersions["logback.classic"]}")
    implementation("org.apache.commons:commons-collections4:4.1")

    implementation("org.jboss.aerogear:aerogear-otp-java:1.0.0")
    implementation("com.apple:AppleJavaExtensions:1.4")

    implementation(group = "com.fifesoft", name = "rsyntaxtextarea", version = "3.1.2")
    implementation(group = "com.fifesoft", name = "autocomplete", version = "3.1.1")
    implementation("io.sigpipe:jbsdiff:1.0")

    implementation("com.github.javaparser:javaparser-symbol-solver-core:3.25.5")
}

tasks.test {
    useJUnitPlatform()
}

// Release-specific shadow jar with additional exclusions
tasks.register<com.github.jengelman.gradle.plugins.shadow.tasks.ShadowJar>("shadowJarRelease") {
    group = "release-pipeline"
    dependsOn("copySubmoduleJar", "copySubmoduleJar2")

    from(sourceSets.main.get().output)
    configurations = listOf(project.configurations.runtimeClasspath.get())

    archiveBaseName.set("VitaLite")
    archiveClassifier.set("release-shaded")
    isZip64 = true

    dependsOn("bytecodeSelectiveClasses", "bytecodeScan")
    from(bytecodeSelectiveDir)

    manifest {
        attributes(
            "Main-Class" to "com.tonic.VitaLite",
            "Implementation-Version" to project.version,
            "Implementation-Title" to "VitaLite",
            "Implementation-Vendor" to "Tonic",
            "Multi-Release" to "true"
        )
    }

    mergeServiceFiles()

    exclude("META-INF/*.SF")
    exclude("META-INF/*.DSA")
    exclude("META-INF/*.RSA")
    exclude("module-info.class")
    exclude("com/tonic/seams/**")

    // Existing API package exclusions
    exclude {
        val path = it.path
        val isInApiPackage = path.startsWith("net/runelite/api/") && path.endsWith(".class")
        val whitelist = setOf(
            "net/runelite/api/gameval/ItemID.class",
            "net/runelite/api/gameval/InterfaceID.class",
            "net/runelite/api/gameval/ObjectID.class",
            "net/runelite/api/gameval/ObjectID1.class"
        )
        isInApiPackage && path !in whitelist
    }

    //exclude("com/tonic/services/profiler/**")
    exclude("com/tonic/services/pathfinder/ui/**")
    exclude("com/tonic/injector/**")
    exclude("com/tonic/mixin/**")
    exclude("com/tonic/rlmixin/**")
    exclude("**/mappings.json")

    transform(com.github.jengelman.gradle.plugins.shadow.transformers.AppendingTransformer::class.java) {
        resource = "META-INF/services/javax.swing.LookAndFeel"
    }

    transform(com.github.jengelman.gradle.plugins.shadow.transformers.AppendingTransformer::class.java) {
        resource = "META-INF/services/java.nio.file.spi.FileSystemProvider"
    }
}

abstract class RunHostedTask : Exec() {
    @get:org.gradle.api.tasks.options.Option(
        option = "args",
        description = "Space-separated arguments forwarded to the vitalite executable"
    )
    @get:org.gradle.api.tasks.Input
    @get:org.gradle.api.tasks.Optional
    abstract val hostedArgs: Property<String>
}

tasks.register<RunHostedTask>("runHosted") {
    group = "application"
    description = "Runs the local release vitalite native host with the shaded jar"
    dependsOn("shadowJar")

    val shadowJarTask = tasks.named<com.github.jengelman.gradle.plugins.shadow.tasks.ShadowJar>("shadowJar")
    val isWindows = System.getProperty("os.name").lowercase().contains("win")
    val exeFile = layout.projectDirectory.file(
        if (isWindows) "rust/host/target/release/vitalite.exe" else "rust/host/target/release/vitalite"
    ).asFile

    doFirst {
        if (!exeFile.isFile) {
            throw GradleException("missing ${exeFile.path}: run cargo build --release --manifest-path rust/host/Cargo.toml")
        }
        val jarFile = shadowJarTask.get().archiveFile.get().asFile
        environment("VITALITE_JAR", jarFile.absolutePath)
        val cmd = mutableListOf(exeFile.absolutePath)
        val extra = hostedArgs.orNull
        if (!extra.isNullOrBlank()) {
            cmd.addAll(org.apache.tools.ant.types.Commandline.translateCommandline(extra))
        }
        commandLine(cmd)
    }
}

// Package release using the release shadow jar
tasks.register<Zip>("packageRelease") {
    group = "release-pipeline"
    dependsOn("shadowJarRelease")

    val shadowJarTask = tasks.named<com.github.jengelman.gradle.plugins.shadow.tasks.ShadowJar>("shadowJarRelease")
    val distExecutables = listOf(
        Triple("windows-x64", "vitalite.exe", "vitalite-windows-x64.exe"),
        Triple("linux-x64", "vitalite", "vitalite-linux-x64"),
        Triple("macos-x64", "vitalite", "vitalite-macos-x64"),
        Triple("macos-arm64", "vitalite", "vitalite-macos-arm64")
    )

    doFirst {
        for ((platform, srcName, _) in distExecutables) {
            val f = file("rust/dist/$platform/$srcName")
            if (!f.isFile) {
                throw GradleException("missing rust/dist/$platform/$srcName: run rust/tools/fetch-dist.py")
            }
        }
    }

    archiveBaseName.set("VitaLite")
    archiveVersion.set(project.version.toString())
    archiveClassifier.set("")
    destinationDirectory.set(layout.buildDirectory.dir("libs"))

    from(shadowJarTask.flatMap { it.archiveFile }) {
        rename { "VitaLite.jar" }
    }

    for ((platform, srcName, dstName) in distExecutables) {
        from("rust/dist/$platform/$srcName") {
            rename { dstName }
            if (platform != "windows-x64") {
                filePermissions {
                    unix(0b111101101)
                }
            }
        }
    }

    // Unix shell scripts - convert to LF line endings for Linux/Mac compatibility
    from("scripts") {
        include("run-linux.sh")
        include("run-mac.sh")
        filter(mapOf("eol" to org.apache.tools.ant.filters.FixCrLfFilter.CrLf.newInstance("lf")),
            org.apache.tools.ant.filters.FixCrLfFilter::class.java)
        filePermissions {
            unix(0b111101101)
        }
    }

    // Windows batch file - keep as-is (CRLF is fine for Windows)
    from("scripts") {
        include("run-windows.bat")
    }
}
// Build release: publish all + package release
tasks.register("buildRelease") {
    group = "release-pipeline"
    description = "Builds and publishes all projects, then creates release package"

    dependsOn(tasks.named("publishToMavenLocal"))
    subprojects.forEach {
        dependsOn(it.tasks.named("publishToMavenLocal"))
    }

    finalizedBy("packageRelease")
}

tasks.register<Exec>("publishRelease") {
    group = "release-pipeline"
    description = "Creates a GitHub release with the packaged zip"
    dependsOn("buildRelease")

    val tag = "${runeliteVersion}_${vitaVersion}"
    val title = "${tag}-bugfix"
    val body = "# ${tag}\n" +
            "- API bug fixes (tasks, bank, queries, items, shop)\n" +
            "- Walker and sailing fixes\n" +
            "- Fix mouse movement packets and string dialogue input\n" +
            "- Security hardening (hub, IPC, proxy, streamer mode)\n" +
            "- Client starts when update checks fail\n" +
            "- Launch option fixes; -noMusic works on release builds\n" +
            "- Injector diagnostics\n" +
            "- Updated docs"
    val zipFile = layout.buildDirectory.file("libs/VitaLite-${project.version}.zip").get().asFile

    doFirst {
        if (!zipFile.exists()) {
            throw GradleException("Release zip not found: ${zipFile.absolutePath}")
        }
    }

    commandLine(
        "C:\\Program Files\\GitHub CLI\\gh.exe", "release", "create", tag,
        zipFile.absolutePath,
        "--title", title,
        "--notes", body
    )
}