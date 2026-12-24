// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.
plugins {
    java
    id("org.jetbrains.intellij.platform") version "2.20.1"
}

version = "0.1.0"

repositories {
    mavenCentral()
    intellijPlatform { defaultRepositories() }
}

java { toolchain { languageVersion = JavaLanguageVersion.of(21) } }

/** A plugin that only the tests load. It presses keys in the editor (see tests/run.py). */
val driver: SourceSet by sourceSets.creating {
    java.srcDir("tests/driver/java")
    compileClasspath += sourceSets.main.get().compileClasspath
}

dependencies {
    intellijPlatform {
        // Build against the oldest version the plugin supports. An installed
        // IntelliJ IDEA can be used instead of a download: -PidePath=/path/to/idea
        val idePath = providers.gradleProperty("idePath")
        if (idePath.isPresent) local(idePath) else intellijIdeaCommunity("2024.2.5")
    }
    testImplementation("org.junit.jupiter:junit-jupiter:5.13.4")
    testRuntimeOnly("org.junit.platform:junit-platform-launcher")
}

intellijPlatform {
    instrumentCode = false
    buildSearchableOptions = false
    pluginConfiguration {
        ideaVersion {
            sinceBuild = "242"
            // No upper limit: a new version of the editor shouldn't stop the counting.
            untilBuild = provider { null }
        }
    }
}

tasks.test { useJUnitPlatform() }

tasks.register<Jar>("driverJar") {
    description = "Builds the test driver plugin for tests/run.py."
    // The IntelliJ plugin puts this plugin's own plugin.xml in every output.
    from(driver.output) { exclude("META-INF/plugin.xml") }
    from("tests/driver/plugin.xml") { into("META-INF") }
    archiveBaseName = "ember-test-driver"
    destinationDirectory = layout.buildDirectory.dir("driver")
}
