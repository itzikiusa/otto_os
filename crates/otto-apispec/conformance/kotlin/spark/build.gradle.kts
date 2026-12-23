plugins {
    kotlin("jvm") version "2.4.10"
    application
}

repositories { mavenCentral() }

dependencies {
    implementation("com.sparkjava:spark-core:2.9.4")
    implementation("com.google.code.gson:gson:2.13.2")
    implementation("org.slf4j:slf4j-nop:1.7.36")
}

application { mainClass.set("test.kiosk.MainKt") }

tasks.register<JavaExec>("truth") {
    classpath = sourceSets["test"].runtimeClasspath
    mainClass.set("test.kiosk.TruthKt")
}
