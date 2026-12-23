plugins {
    kotlin("jvm") version "2.4.10"
    application
}

repositories { mavenCentral() }

dependencies {
    implementation("org.http4k:http4k-core:6.61.0.0")
    implementation("org.http4k:http4k-api-openapi:6.61.0.0")
    implementation("org.http4k:http4k-format-jackson:6.61.0.0")
    implementation("org.http4k:http4k-multipart:6.61.0.0")
    implementation("org.http4k:http4k-server-undertow:6.61.0.0")
    implementation("org.slf4j:slf4j-nop:2.0.17")
}

application { mainClass.set("test.bakehouse.MainKt") }

tasks.register<JavaExec>("truth") {
    classpath = sourceSets["test"].runtimeClasspath
    mainClass.set("test.bakehouse.TruthKt")
}
