package com.byld.plugin

import com.intellij.execution.configurations.GeneralCommandLine
import com.intellij.openapi.project.Project
import com.intellij.openapi.vfs.VirtualFile
import com.intellij.platform.lsp.api.Lsp4jClient
import com.intellij.platform.lsp.api.LspServerNotificationsHandler
import com.intellij.platform.lsp.api.LspServerSupportProvider
import com.intellij.platform.lsp.api.ProjectWideLspServerDescriptor
import java.io.File
import org.eclipse.lsp4j.jsonrpc.services.JsonNotification
import org.eclipse.lsp4j.services.LanguageServer

class ByldLspServerSupportProvider : LspServerSupportProvider {
    override fun fileOpened(project: Project, file: VirtualFile, serverStarter: LspServerSupportProvider.LspServerStarter) {
        if (file.extension == "byd") {
            serverStarter.ensureServerStarted(ByldLspServerDescriptor(project))
        }
    }
}

/** The language server's methods the plugin calls beyond the standard ones. */
interface ByldLanguageServer : LanguageServer {
    /** Where the cursor is, for Glowjar (RFC-0077 §8). */
    @JsonNotification("byld/cursor")
    fun cursor(params: CursorParams)
}

/** The client side: the notification the server sends for Glowjar's selection. */
class ByldClient(private val project: Project, handler: LspServerNotificationsHandler) : Lsp4jClient(handler) {
    @JsonNotification("byld/reveal")
    fun reveal(params: RevealParams) {
        Glowjar.reveal(project, params)
    }
}

class ByldLspServerDescriptor(project: Project) : ProjectWideLspServerDescriptor(project, "Byld") {
    override fun isSupportedFile(file: VirtualFile): Boolean {
        return file.extension == "byd"
    }

    override fun createCommandLine(): GeneralCommandLine {
        val configured = ByldSettings.get().state.serverPath
        Executables.find("byld-lsp", configured)?.let { return GeneralCommandLine(it.absolutePath) }
        val baseDir = project.basePath
        if (configured.isBlank() && baseDir != null) {
            for (build in listOf("release", "debug")) {
                val built = File(baseDir, "target/$build/${Executables.fileName("byld-lsp")}")
                if (built.isFile) {
                    return GeneralCommandLine(built.absolutePath)
                }
            }
        }
        return GeneralCommandLine(configured.ifBlank { "byld-lsp" })
    }

    /** Glowjar's path, and that this plugin sends the cursor and takes reveals. */
    override fun createInitializationOptions(): Any = mapOf(
        "glowjar" to mapOf(
            "path" to (Executables.find("glowjar", ByldSettings.get().state.glowjarPath)?.absolutePath ?: ""),
            "cursor" to true,
            "reveal" to true,
        ),
    )

    override val lsp4jServerClass: Class<out LanguageServer> = ByldLanguageServer::class.java

    override fun createLsp4jClient(handler: LspServerNotificationsHandler): Lsp4jClient = ByldClient(project, handler)
}
