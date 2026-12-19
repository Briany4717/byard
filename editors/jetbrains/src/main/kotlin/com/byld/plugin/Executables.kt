package com.byld.plugin

import java.io.File

/**
 * Where the plugin's executables are: the setting when it names one (never
 * second-guessed), else on `PATH`, else in cargo's `bin` folder, where
 * `cargo install` puts them and where an IDE started from a desktop often has
 * no `PATH` to.
 */
object Executables {
    private val windows = System.getProperty("os.name").lowercase().startsWith("windows")

    /** `name` with the platform's suffix. */
    fun fileName(name: String): String = if (windows) "$name.exe" else name

    /** Where `name` is, by `configured` or a search; null when nowhere. */
    fun find(
        name: String,
        configured: String,
        env: Map<String, String> = System.getenv(),
        home: String = System.getProperty("user.home"),
        isFile: (File) -> Boolean = File::isFile,
    ): File? {
        val wanted = configured.trim()
        if (wanted.isNotEmpty()) {
            return File(wanted).takeIf(isFile)
        }
        val file = fileName(name)
        val onPath = (env["PATH"] ?: "")
            .split(File.pathSeparatorChar)
            .filter { it.isNotEmpty() }
            .map { File(it, file) }
        val cargoHome = env["CARGO_HOME"]?.let(::File) ?: File(home, ".cargo")
        return (onPath + File(File(cargoHome, "bin"), file)).firstOrNull(isFile)
    }

    /** The one command that installs the Glowjar of byld-lsp's `version`. */
    fun installGlowjar(version: String?): String =
        if (version.isNullOrBlank()) "cargo install glowjar" else "cargo install glowjar --version $version"
}
