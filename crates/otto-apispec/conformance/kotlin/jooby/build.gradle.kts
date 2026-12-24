plugins {
    kotlin("jvm") version "2.4.10"
    kotlin("kapt") version "2.4.10"
    application
}

repositories { mavenCentral() }

dependencies {
    implementation("io.jooby:jooby-netty:4.7.0")
    implementation("io.jooby:jooby-kotlin:4.7.0")
    implementation("io.jooby:jooby-jackson:4.7.0")
    implementation("com.fasterxml.jackson.module:jackson-module-kotlin:2.20.1")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-core:1.10.2")
    kapt("io.jooby:jooby-apt:4.7.0")
    implementation("org.slf4j:slf4j-nop:2.0.17")
}

application { mainClass.set("test.cinema.MainKt") }

tasks.register<JavaExec>("truth") {
    classpath = sourceSets["test"].runtimeClasspath
    mainClass.set("test.cinema.TruthKt")
}

kotlin { compilerOptions { javaParameters = true } }
