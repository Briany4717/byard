package com.byld.plugin

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class ExecutablesTest {
    private val name = Executables.fileName("glowjar")

    @Test
    fun aSettingIsTakenOnlyWhenItIsAFile() {
        val files = setOf(File("/opt/glowjar"))
        assertEquals(File("/opt/glowjar"), Executables.find("glowjar", " /opt/glowjar ", emptyMap(), "/home/ana") { it in files })
        assertNull(Executables.find("glowjar", "/nowhere/glowjar", mapOf("PATH" to "/opt"), "/home/ana") { it in files })
    }

    @Test
    fun withoutASettingPathIsSearchedThenCargosBinFolder() {
        val cargo = File(File(File("/home/ana", ".cargo"), "bin"), name)
        assertEquals(cargo, Executables.find("glowjar", "", mapOf("PATH" to "/usr/bin"), "/home/ana") { it == cargo })
        val onPath = File("/usr/bin", name)
        assertEquals(onPath, Executables.find("glowjar", "", mapOf("PATH" to "/usr/bin"), "/home/ana") { it == onPath || it == cargo })
        assertNull(Executables.find("glowjar", "", emptyMap(), "/home/ana") { false })
    }

    @Test
    fun theInstallCommandNamesTheServersVersion() {
        assertEquals("cargo install glowjar --version 0.2.0", Executables.installGlowjar("0.2.0"))
        assertEquals("cargo install glowjar", Executables.installGlowjar(null))
    }
}
