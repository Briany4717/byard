package com.byld.plugin

import com.intellij.notification.NotificationAction
import com.intellij.notification.NotificationGroupManager
import com.intellij.notification.NotificationType
import com.intellij.openapi.Disposable
import com.intellij.openapi.actionSystem.ActionUpdateThread
import com.intellij.openapi.actionSystem.AnAction
import com.intellij.openapi.actionSystem.AnActionEvent
import com.intellij.openapi.actionSystem.CommonDataKeys
import com.intellij.openapi.application.ApplicationManager
import com.intellij.openapi.components.Service
import com.intellij.openapi.components.service
import com.intellij.openapi.editor.event.CaretEvent
import com.intellij.openapi.editor.event.CaretListener
import com.intellij.openapi.editor.EditorFactory
import com.intellij.openapi.fileEditor.FileDocumentManager
import com.intellij.openapi.fileEditor.OpenFileDescriptor
import com.intellij.openapi.options.ShowSettingsUtil
import com.intellij.openapi.project.Project
import com.intellij.openapi.startup.ProjectActivity
import com.intellij.openapi.vfs.VirtualFileManager
import com.intellij.platform.lsp.api.LspServer
import com.intellij.platform.lsp.api.LspServerManager
import com.intellij.util.Alarm
import java.net.URI
import org.eclipse.lsp4j.ExecuteCommandParams
import org.eclipse.lsp4j.Position
import org.eclipse.lsp4j.Range
import org.eclipse.lsp4j.TextDocumentIdentifier
import org.eclipse.lsp4j.jsonrpc.ResponseErrorException

/** What `byld/cursor` carries. */
data class CursorParams(val textDocument: TextDocumentIdentifier, val position: Position)

/** What `byld/reveal` carries. */
data class RevealParams(val uri: String, val range: Range, val takeFocus: Boolean)

/** Glowjar beside the IDE (RFC-0077 §8). */
object Glowjar {
    /** The command byld-lsp serves to show a file in Glowjar. */
    const val SHOW_COMMAND = "byld.glowjar.show"

    /** byld-lsp's answer when it finds no Glowjar. */
    const val MISSING = -32102

    /** How often, at most, the cursor is sent. */
    const val CURSOR_INTERVAL_MS = 50

    /** The language server serving `project`, when it runs. */
    fun server(project: Project): LspServer? =
        LspServerManager.getInstance(project)
            .getServersForProvider(ByldLspServerSupportProvider::class.java)
            .firstOrNull()

    /** Shows the place Glowjar selected; takes the focus only when asked. */
    fun reveal(project: Project, params: RevealParams) {
        val file = VirtualFileManager.getInstance().findFileByUrl(params.uri) ?: return
        ApplicationManager.getApplication().invokeLater {
            val document = FileDocumentManager.getInstance().getDocument(file) ?: return@invokeLater
            val line = params.range.start.line.coerceIn(0, maxOf(0, document.lineCount - 1))
            val offset = document.getLineStartOffset(line) + params.range.start.character
            OpenFileDescriptor(project, file, offset.coerceAtMost(document.textLength))
                .navigate(params.takeFocus)
        }
    }

    /** Asks byld-lsp to show `uri` at `line` (from 0) in Glowjar, starting it when needed. */
    fun show(project: Project, uri: String, line: Int) {
        val server = server(project)
        if (server == null) {
            notify(project, "The Byld language server is not running, so Glowjar cannot be opened from here.", NotificationType.WARNING)
            return
        }
        ApplicationManager.getApplication().executeOnPooledThread {
            try {
                val argument = mapOf("uri" to uri, "line" to line)
                server.sendRequestSync { it.workspaceService.executeCommand(ExecuteCommandParams(SHOW_COMMAND, listOf(argument))) }
            } catch (e: ResponseErrorException) {
                if (e.responseError.code == MISSING) {
                    missing(project, server)
                } else {
                    notify(project, "Glowjar could not be opened: ${e.responseError.message}", NotificationType.ERROR)
                }
            }
        }
    }

    private fun missing(project: Project, server: LspServer) {
        val command = Executables.installGlowjar(server.initializeResult?.serverInfo?.version)
        NotificationGroupManager.getInstance()
            .getNotificationGroup("Byld")
            .createNotification("Glowjar was not found. Install it with: $command", NotificationType.WARNING)
            .addAction(NotificationAction.createSimple("Set path") {
                ShowSettingsUtil.getInstance().showSettingsDialog(project, ByldConfigurable::class.java)
            })
            .notify(project)
    }

    private fun notify(project: Project, text: String, type: NotificationType) {
        NotificationGroupManager.getInstance().getNotificationGroup("Byld").createNotification(text, type).notify(project)
    }
}

/** Tools | Open in Glowjar, and the editor's menu: the file at the caret, or the project. */
class OpenInGlowjarAction : AnAction() {
    override fun getActionUpdateThread() = ActionUpdateThread.BGT

    override fun update(e: AnActionEvent) {
        e.presentation.isEnabledAndVisible = e.project != null
    }

    override fun actionPerformed(e: AnActionEvent) {
        val project = e.project ?: return
        val editor = e.getData(CommonDataKeys.EDITOR)
        val file = e.getData(CommonDataKeys.VIRTUAL_FILE)
        if (editor != null && file != null && file.extension == "byd") {
            Glowjar.show(project, URI("file", "", file.path, null).toString(), editor.caretModel.logicalPosition.line)
            return
        }
        val base = project.basePath ?: return
        Glowjar.show(project, URI("file", "", base, null).toString(), 0)
    }
}

/** Sends the caret of a `.byd` editor to byld-lsp, at most every 50 ms. */
@Service(Service.Level.PROJECT)
class CursorSync(private val project: Project) : Disposable {
    private val alarm = Alarm(Alarm.ThreadToUse.POOLED_THREAD, this)

    /** Listens to every editor of the project. */
    fun start() {
        EditorFactory.getInstance().eventMulticaster.addCaretListener(object : CaretListener {
            override fun caretPositionChanged(event: CaretEvent) {
                val editor = event.editor
                if (editor.project != project) return
                val file = FileDocumentManager.getInstance().getFile(editor.document) ?: return
                if (file.extension != "byd") return
                val position = event.newPosition
                val params = CursorParams(
                    TextDocumentIdentifier(URI("file", "", file.path, null).toString()),
                    Position(position.line, position.column),
                )
                alarm.cancelAllRequests()
                alarm.addRequest({ send(params) }, Glowjar.CURSOR_INTERVAL_MS)
            }
        }, this)
    }

    private fun send(params: CursorParams) {
        Glowjar.server(project)?.sendNotification { (it as ByldLanguageServer).cursor(params) }
    }

    override fun dispose() {}
}

/** Starts the cursor's sync when a project opens. */
class CursorSyncStartup : ProjectActivity {
    override suspend fun execute(project: Project) {
        project.service<CursorSync>().start()
    }
}
