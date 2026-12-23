plugins {
    kotlin("jvm") version "2.4.10"
    kotlin("plugin.spring") version "2.4.10"
    id("org.springframework.boot") version "4.2.1"
    id("io.spring.dependency-management") version "1.1.7"
    application
}

repositories { mavenCentral() }

dependencies {
    implementation("org.springframework.boot:spring-boot-starter-webmvc")
    implementation("org.springframework.boot:spring-boot-starter-validation")
    implementation("org.springframework.boot:spring-boot-starter-security")
    implementation("tools.jackson.module:jackson-module-kotlin")
    implementation("org.jetbrains.kotlin:kotlin-reflect")
    implementation("org.springdoc:springdoc-openapi-starter-webmvc-api:3.3.0")
}

application { mainClass.set("test.camp.MainKt") }

tasks.register<JavaExec>("truth") {
    classpath = sourceSets["test"].runtimeClasspath
    mainClass.set("test.camp.TruthKt")
}

kotlin { compilerOptions { freeCompilerArgs.add("-Xjsr305=strict") } }
