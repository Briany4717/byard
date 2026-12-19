// The LSP API the plugin is built on is in IntelliJ IDEA Ultimate (and the
// other commercial IDEs) from 2023.2; `createLsp4jClient` and
// `lsp4jServerClass`, which carry Glowjar's notifications, from 2024.2. So the
// plugin builds against Ultimate 2024.2 with the IntelliJ Platform Gradle
// Plugin 2.x, which that version needs.
plugins {
    id("java")
    kotlin("jvm") version "1.9.25"
    id("org.jetbrains.intellij.platform") version "2.1.0"
}

group = "com.byld"
version = "0.2.0"

repositories {
    mavenCentral()
    intellijPlatform {
        defaultRepositories()
    }
}

dependencies {
    intellijPlatform {
        intellijIdeaUltimate("2024.2.4")
        instrumentationTools()
        testFramework(org.jetbrains.intellij.platform.gradle.TestFrameworkType.Platform)
    }
    testImplementation("junit:junit:4.13.2")
}

kotlin {
    jvmToolchain(21)
}

intellijPlatform {
    pluginConfiguration {
        ideaVersion {
            sinceBuild = "242"
            untilBuild = provider { null }
        }
    }
}
