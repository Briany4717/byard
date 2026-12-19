package com.byld.plugin

import com.intellij.openapi.components.PersistentStateComponent
import com.intellij.openapi.components.Service
import com.intellij.openapi.components.State
import com.intellij.openapi.components.Storage
import com.intellij.openapi.components.service
import com.intellij.openapi.fileChooser.FileChooserDescriptorFactory
import com.intellij.openapi.options.BoundConfigurable
import com.intellij.openapi.ui.DialogPanel
import com.intellij.ui.dsl.builder.AlignX
import com.intellij.ui.dsl.builder.bindText
import com.intellij.ui.dsl.builder.panel

/**
 * The plugin's settings, kept for the user: where `byld-lsp` and Glowjar are.
 * Empty means "look for it" (see [Executables]).
 */
@Service(Service.Level.APP)
@State(name = "ByldSettings", storages = [Storage("byld.xml")])
class ByldSettings : PersistentStateComponent<ByldSettings.Paths> {
    /** The paths, as the settings page edits them. */
    class Paths {
        /** `byld.lsp.serverPath`: the language server's executable. */
        var serverPath: String = ""

        /** `byld.glowjar.path`: Glowjar's executable. */
        var glowjarPath: String = ""
    }

    private var paths = Paths()

    override fun getState(): Paths = paths

    override fun loadState(state: Paths) {
        paths = state
    }

    companion object {
        /** The settings of this user. */
        fun get(): ByldSettings = service()
    }
}

/** Settings | Tools | Byld: the two paths, side by side. */
class ByldConfigurable : BoundConfigurable("Byld") {
    override fun createPanel(): DialogPanel {
        val paths = ByldSettings.get().state
        return panel {
            row("byld-lsp:") {
                textFieldWithBrowseButton(
                    "The byld-lsp Executable",
                    null,
                    FileChooserDescriptorFactory.createSingleFileNoJarsDescriptor(),
                ).bindText(paths::serverPath)
                    .align(AlignX.FILL)
                    .comment("Empty: on PATH, then in ~/.cargo/bin, then in the project's target folder. Restart the server after a change.")
            }
            row("Glowjar:") {
                textFieldWithBrowseButton(
                    "The Glowjar Executable",
                    null,
                    FileChooserDescriptorFactory.createSingleFileNoJarsDescriptor(),
                ).bindText(paths::glowjarPath)
                    .align(AlignX.FILL)
                    .comment("Empty: next to byld-lsp, on PATH, then in ~/.cargo/bin.")
            }
        }
    }
}
