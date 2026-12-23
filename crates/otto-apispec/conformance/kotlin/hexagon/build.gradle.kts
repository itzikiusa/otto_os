plugins {
    kotlin("jvm") version "2.4.10"
    application
}

repositories { mavenCentral() }

dependencies {
    implementation("com.hexagontk.http:http_server_jetty:4.3.4")
    implementation("com.fasterxml.jackson.module:jackson-module-kotlin:2.20.1")
    implementation("org.slf4j:slf4j-nop:2.0.17")
}

application { mainClass.set("test.canal.MainKt") }

tasks.register<JavaExec>("truth") {
    classpath = sourceSets["test"].runtimeClasspath
    mainClass.set("test.canal.TruthKt")
}
