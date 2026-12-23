plugins {
    kotlin("jvm") version "2.4.10"
    application
}

repositories { mavenCentral() }

dependencies {
    implementation("io.javalin:javalin:7.3.0")
    implementation("com.fasterxml.jackson.module:jackson-module-kotlin:2.20.1")
    implementation("org.slf4j:slf4j-nop:2.0.17")
}

application { mainClass.set("test.clinic.MainKt") }

tasks.register<JavaExec>("truth") {
    classpath = sourceSets["test"].runtimeClasspath
    mainClass.set("test.clinic.TruthKt")
}
