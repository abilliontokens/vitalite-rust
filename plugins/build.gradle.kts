plugins {
    id("java")
}

group = "com.tonic.plugins"
version = "1.11.19.1"

repositories {
    mavenLocal()
    maven {
        url = uri("https://repo.runelite.net")
        content {
            includeGroupByRegex("net\\.runelite.*")
        }
    }
    mavenCentral()
}

val apiVersion = "latest.release"

dependencies {
    compileOnly(project(":api"))
    compileOnly(project(":base-api"))
    compileOnly("net.runelite:client:$apiVersion")
    compileOnly("org.projectlombok:lombok:1.18.24")
    annotationProcessor("org.projectlombok:lombok:1.18.24")
    compileOnly("org.jboss.aerogear:aerogear-otp-java:1.0.0")
    implementation(group = "com.fifesoft", name = "rsyntaxtextarea", version = "3.1.2")
    implementation(group = "com.fifesoft", name = "autocomplete", version = "3.1.1")
    compileOnly("com.github.javaparser:javaparser-symbol-solver-core:3.25.5")
    testImplementation(platform("org.junit:junit-bom:5.9.1"))
    testImplementation("org.junit.jupiter:junit-jupiter")
    testImplementation(project(":api"))
    testImplementation(project(":base-api"))
    testImplementation("com.google.code.gson:gson:2.8.9")
}

// The units with a seam in this module replay their recording through the natives in `test`
// (ADR-019): one test class per unit under src/test, with the facade replay's own harness.
sourceSets.named("test") { java.srcDir("../rust/tools/facade-replay") }
val replayHarness = setOf("FacadeReplay.java", "NativeReplayTest.java")
tasks.compileTestJava {
    // Only the replay harness and the test base come from that folder: its benchmarks stay out.
    exclude { it.file.parentFile == rootProject.file("rust/tools/facade-replay") && it.file.name !in replayHarness }
}
// A seam runs with what main compiles against, as the facade replay does on the full classpath.
configurations.testRuntimeClasspath.get().extendsFrom(configurations.compileClasspath.get())
tasks.test {
    useJUnitPlatform()
    workingDir = rootProject.projectDir
    systemProperty("vitalite.rust.dir", rootProject.file("rust").absolutePath)
    // -Dvitalite.native.lib=<library> on the Gradle command line replays through the natives;
    // without it those tests are skipped, with a message.
    System.getProperty("vitalite.native.lib")?.let { systemProperty("vitalite.native.lib", it) }
}

tasks.jar {
    exclude("com/tonic/seams/**")
}