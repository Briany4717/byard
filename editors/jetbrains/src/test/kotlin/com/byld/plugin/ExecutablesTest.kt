package com.byld.plugin

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class ExecutablesTest {
    private val name = Executables.fileName("iris")

    @Test
    fun aSettingIsTakenOnlyWhenItIsAFile() {
        val files = setOf(File("/opt/iris"))
        assertEquals(File("/opt/iris"), Executables.find("iris", " /opt/iris ", emptyMap(), "/home/ana") { it in files })
        assertNull(Executables.find("iris", "/nowhere/iris", mapOf("PATH" to "/opt"), "/home/ana") { it in files })
    }

    @Test
    fun withoutASettingPathIsSearchedThenCargosBinFolder() {
        val cargo = File(File(File("/home/ana", ".cargo"), "bin"), name)
        assertEquals(cargo, Executables.find("iris", "", mapOf("PATH" to "/usr/bin"), "/home/ana") { it == cargo })
        val onPath = File("/usr/bin", name)
        assertEquals(onPath, Executables.find("iris", "", mapOf("PATH" to "/usr/bin"), "/home/ana") { it == onPath || it == cargo })
        assertNull(Executables.find("iris", "", emptyMap(), "/home/ana") { false })
    }

    @Test
    fun theInstallCommandNamesTheServersVersion() {
        assertEquals("cargo install iris --version 0.2.0", Executables.installIris("0.2.0"))
        assertEquals("cargo install iris", Executables.installIris(null))
    }
}
