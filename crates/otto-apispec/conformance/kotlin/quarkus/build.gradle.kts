plugins {
    kotlin("jvm") version "2.4.10"
    kotlin("plugin.allopen") version "2.4.10"
    id("io.quarkus") version "4.0.2"
}

repositories { mavenCentral() }

dependencies {
    implementation(enforcedPlatform("io.quarkus.platform:quarkus-bom:4.0.2"))
    implementation("io.quarkus:quarkus-kotlin")
    implementation("io.quarkus:quarkus-rest-jackson")
    implementation("io.quarkus:quarkus-smallrye-openapi")
    implementation("io.quarkus:quarkus-elytron-security-properties-file")
    implementation("com.fasterxml.jackson.module:jackson-module-kotlin")
}

allOpen { annotation("jakarta.ws.rs.Path") }

kotlin { compilerOptions { javaParameters = true } }
