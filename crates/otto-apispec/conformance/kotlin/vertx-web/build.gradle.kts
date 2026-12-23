plugins {
    kotlin("jvm") version "2.4.10"
    application
}

repositories { mavenCentral() }

dependencies {
    implementation(platform("io.vertx:vertx-stack-depchain:5.2.5"))
    implementation("io.vertx:vertx-web")
    implementation("io.vertx:vertx-lang-kotlin")
    implementation("io.vertx:vertx-lang-kotlin-coroutines")
    implementation("com.fasterxml.jackson.module:jackson-module-kotlin:2.20.1")
}

application { mainClass.set("test.quarry.MainKt") }

tasks.register<JavaExec>("truth") {
    classpath = sourceSets["test"].runtimeClasspath
    mainClass.set("test.quarry.TruthKt")
}
